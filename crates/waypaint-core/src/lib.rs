//! Waypaint backend: RGBA rasters, layers, history and the bitmap
//! operations behind the tools. Platform-agnostic and GUI-free (the
//! frontend in `crates/waypaint` paints these pixels with Cairo).
//!
//! Paint.NET model, minimal edition: a document is a canvas size
//! plus a stack of same-sized layers; edits snapshot onto an undo
//! stack (the History window); pasting a bigger image grows the
//! canvas to fit it; Crop to Selection shrinks the canvas to the
//! selection. Image pixels are straight-alpha RGBA8.

use std::path::{Path, PathBuf};

pub type Color = [u8; 4]; // R, G, B, A (straight alpha)

pub const TRANSPARENT: Color = [0, 0, 0, 0];
pub const WHITE: Color = [255, 255, 255, 255];
pub const BLACK: Color = [0, 0, 0, 255];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IRect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

impl IRect {
    pub fn new(x: i32, y: i32, w: u32, h: u32) -> Self {
        Self { x, y, w, h }
    }
    /// Rect spanned by two corners (drag selection / shapes), min 1x1.
    pub fn span(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        Self {
            x: x0.min(x1),
            y: y0.min(y1),
            w: (x0 - x1).unsigned_abs() + 1,
            h: (y0 - y1).unsigned_abs() + 1,
        }
    }
    pub fn right(&self) -> i32 {
        self.x + self.w as i32
    }
    pub fn bottom(&self) -> i32 {
        self.y + self.h as i32
    }
    pub fn is_empty(&self) -> bool {
        self.w == 0 || self.h == 0
    }
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }
    /// Intersection with the canvas bounds `0..w, 0..h`.
    pub fn clamp(&self, w: u32, h: u32) -> IRect {
        let x0 = self.x.clamp(0, w as i32);
        let y0 = self.y.clamp(0, h as i32);
        let x1 = self.right().clamp(0, w as i32);
        let y1 = self.bottom().clamp(0, h as i32);
        IRect::new(x0, y0, (x1 - x0).max(0) as u32, (y1 - y0).max(0) as u32)
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Raster {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u8>, // RGBA8, row-major
}

impl Raster {
    pub fn new(w: u32, h: u32, fill: Color) -> Self {
        let mut px = vec![0u8; (w as usize) * (h as usize) * 4];
        for p in px.chunks_exact_mut(4) {
            p.copy_from_slice(&fill);
        }
        Self { w, h, px }
    }

    pub fn transparent(w: u32, h: u32) -> Self {
        Self::new(w, h, TRANSPARENT)
    }

    fn idx(&self, x: i32, y: i32) -> Option<usize> {
        if x < 0 || y < 0 || x as u32 >= self.w || y as u32 >= self.h {
            return None;
        }
        Some(((y as u32 * self.w + x as u32) * 4) as usize)
    }

    pub fn get(&self, x: i32, y: i32) -> Option<Color> {
        self.idx(x, y)
            .map(|i| [self.px[i], self.px[i + 1], self.px[i + 2], self.px[i + 3]])
    }

    pub fn set(&mut self, x: i32, y: i32, c: Color) {
        if let Some(i) = self.idx(x, y) {
            self.px[i..i + 4].copy_from_slice(&c);
        }
    }

    /// Source-over blend of `src` onto the pixel at (x, y).
    pub fn blend(&mut self, x: i32, y: i32, src: Color) {
        let Some(i) = self.idx(x, y) else { return };
        let d = [self.px[i], self.px[i + 1], self.px[i + 2], self.px[i + 3]];
        let out = blend_over(d, src);
        self.px[i..i + 4].copy_from_slice(&out);
    }

    /// Destination-out erase: scale alpha down (`strength` 0..=255).
    pub fn erase(&mut self, x: i32, y: i32, strength: u8) {
        let Some(i) = self.idx(x, y) else { return };
        let a = self.px[i + 3] as u32 * (255 - strength as u32) / 255;
        self.px[i + 3] = a as u8;
        if a == 0 {
            self.px[i] = 0;
            self.px[i + 1] = 0;
            self.px[i + 2] = 0;
        }
    }

    /// Copy of the `rect` region (clamped to this raster).
    pub fn crop(&self, rect: IRect) -> Raster {
        let r = rect.clamp(self.w, self.h);
        let mut out = Raster::transparent(r.w, r.h);
        if r.is_empty() {
            return out;
        }
        // Row memcpy: the clamped rect is fully in bounds.
        let row_bytes = (r.w * 4) as usize;
        for row in 0..r.h as usize {
            let s = ((r.y as usize + row) * self.w as usize + r.x as usize) * 4;
            let d = row * row_bytes;
            out.px[d..d + row_bytes].copy_from_slice(&self.px[s..s + row_bytes]);
        }
        out
    }

    /// Blend `src` over this raster at `(ox, oy)` (may be negative;
    /// clipped). Fast paths per pixel: transparent src is skipped,
    /// opaque src (or transparent dst) is a straight copy -- the
    /// common case for full-canvas layers, turning this into row
    /// memcpy instead of per-pixel float blending.
    pub fn paste_over(&mut self, src: &Raster, ox: i32, oy: i32) {
        // Intersection of the placed src with the dst bounds.
        let dx0 = ox.max(0);
        let dy0 = oy.max(0);
        let dx1 = (ox + src.w as i32).min(self.w as i32);
        let dy1 = (oy + src.h as i32).min(self.h as i32);
        if dx1 <= dx0 || dy1 <= dy0 {
            return;
        }
        let (sx0, sy0) = ((dx0 - ox) as usize, (dy0 - oy) as usize);
        let cols = (dx1 - dx0) as usize;
        let dw = self.w as usize * 4;
        let sw = src.w as usize * 4;
        for row in 0..(dy1 - dy0) as usize {
            let dy = dy0 as usize + row;
            let sy = sy0 + row;
            let dstart = dy * dw + dx0 as usize * 4;
            let drow = &mut self.px[dstart..dstart + cols * 4];
            let srow = &src.px[sy * sw + sx0 * 4..sy * sw + (sx0 + cols) * 4];
            for (d, s) in drow.chunks_exact_mut(4).zip(srow.chunks_exact(4)) {
                let sa = s[3];
                if sa == 0 {
                    continue;
                }
                if sa == 255 || d[3] == 0 {
                    d.copy_from_slice(s);
                } else {
                    let out = blend_over([d[0], d[1], d[2], d[3]], [s[0], s[1], s[2], sa]);
                    d.copy_from_slice(&out);
                }
            }
        }
    }

    /// New raster of size (nw, nh) with this image placed at
    /// (shift_x, shift_y) (the rest transparent).
    pub fn resized(&self, nw: u32, nh: u32, shift_x: i32, shift_y: i32) -> Raster {
        let mut out = Raster::transparent(nw, nh);
        // Source/destination intersection of the shifted placement.
        let sx0 = (-shift_x).max(0);
        let sy0 = (-shift_y).max(0);
        let sx1 = (nw as i32 - shift_x).min(self.w as i32);
        let sy1 = (nh as i32 - shift_y).min(self.h as i32);
        if sx1 <= sx0 || sy1 <= sy0 {
            return out;
        }
        let cols = (sx1 - sx0) as usize;
        let row_bytes = cols * 4;
        for row in 0..(sy1 - sy0) as usize {
            let s = ((sy0 as usize + row) * self.w as usize + sx0 as usize) * 4;
            let d = (((sy0 + row as i32 + shift_y) as usize) * nw as usize
                + (sx0 + shift_x) as usize)
                * 4;
            out.px[d..d + row_bytes].copy_from_slice(&self.px[s..s + row_bytes]);
        }
        out
    }

    /// Box-average downscale by an integer `factor` (1 = clone;
    /// edge blocks may be partial). Used for clipboard pastes:
    /// screenshots arrive in physical pixels (2× at 200% display
    /// scaling) while the canvas the user works in is logical.
    pub fn downscaled(&self, factor: u32) -> Raster {
        if factor <= 1 {
            return self.clone();
        }
        let nw = ((self.w + factor - 1) / factor).max(1);
        let nh = ((self.h + factor - 1) / factor).max(1);
        let mut out = Raster::transparent(nw, nh);
        for oy in 0..nh {
            for ox in 0..nw {
                let (mut r, mut g, mut b, mut a, mut n) = (0u32, 0u32, 0u32, 0u32, 0u32);
                for sy in oy * factor..((oy + 1) * factor).min(self.h) {
                    for sx in ox * factor..((ox + 1) * factor).min(self.w) {
                        if let Some(c) = self.get(sx as i32, sy as i32) {
                            r += c[0] as u32;
                            g += c[1] as u32;
                            b += c[2] as u32;
                            a += c[3] as u32;
                            n += 1;
                        }
                    }
                }
                if n > 0 {
                    out.set(
                        ox as i32,
                        oy as i32,
                        [(r / n) as u8, (g / n) as u8, (b / n) as u8, (a / n) as u8],
                    );
                }
            }
        }
        out
    }

    pub fn to_image_buffer(&self) -> image::RgbaImage {
        image::RgbaImage::from_raw(self.w, self.h, self.px.clone())
            .expect("raster buffer is w*h*4 by construction")
    }

    pub fn from_image_buffer(img: image::RgbaImage) -> Self {
        let (w, h) = (img.width(), img.height());
        Self {
            w,
            h,
            px: img.into_raw(),
        }
    }

    /// Flatten over an opaque background (JPEG has no alpha).
    pub fn flatten_on(&self, bg: Color) -> Raster {
        let mut out = Raster::new(self.w, self.h, [bg[0], bg[1], bg[2], 255]);
        out.paste_over(self, 0, 0);
        out
    }
}

/// Straight-alpha source-over.
pub fn blend_over(dst: Color, src: Color) -> Color {
    let sa = src[3] as f32 / 255.0;
    let da = dst[3] as f32 / 255.0;
    let oa = sa + da * (1.0 - sa);
    if oa <= 0.0 {
        return TRANSPARENT;
    }
    let mut out = [0u8; 4];
    for i in 0..3 {
        let v = (src[i] as f32 * sa + dst[i] as f32 * da * (1.0 - sa)) / oa;
        out[i] = v.round().clamp(0.0, 255.0) as u8;
    }
    out[3] = (oa * 255.0).round() as u8;
    out
}

#[derive(Clone)]
pub struct Layer {
    pub name: String,
    pub visible: bool,
    pub opacity: f64, // 0..=1
    pub raster: Raster,
}

impl Layer {
    pub fn new(name: &str, w: u32, h: u32) -> Self {
        Self {
            name: name.to_string(),
            visible: true,
            opacity: 1.0,
            raster: Raster::transparent(w, h),
        }
    }
}

#[derive(Clone)]
struct Snapshot {
    w: u32,
    h: u32,
    layers: Vec<Layer>,
    active: usize,
}

/// Undo depth cap: Paint.NET history is bounded by memory/disk; a
/// 64-snapshot stack of full rasters is our memory budget.
const HISTORY_CAP: usize = 64;

pub struct Document {
    pub w: u32,
    pub h: u32,
    /// Bottom layer first (index 0), top layer last.
    pub layers: Vec<Layer>,
    pub active: usize,
    pub path: Option<PathBuf>,
    pub dirty: bool,
    undo_stack: Vec<(String, Snapshot)>,
    redo_stack: Vec<(String, Snapshot)>,
}

impl Document {
    pub fn new(w: u32, h: u32, background: Option<Color>) -> Self {
        let w = w.max(1);
        let h = h.max(1);
        let mut layer = Layer::new("Layer 1", w, h);
        if let Some(c) = background {
            layer.raster = Raster::new(w, h, c);
        }
        Self {
            w,
            h,
            layers: vec![layer],
            active: 0,
            path: None,
            dirty: false,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    pub fn from_raster(raster: Raster, path: Option<PathBuf>) -> Self {
        let mut doc = Self::new(raster.w.max(1), raster.h.max(1), None);
        doc.layers[0].raster = raster;
        doc.path = path;
        doc
    }

    pub fn active_layer(&self) -> &Layer {
        &self.layers[self.active.min(self.layers.len() - 1)]
    }

    pub fn active_layer_mut(&mut self) -> &mut Layer {
        let i = self.active.min(self.layers.len() - 1);
        &mut self.layers[i]
    }

    pub fn with_raster_mut(&mut self, f: impl FnOnce(&mut Raster)) {
        f(&mut self.active_layer_mut().raster);
    }

    // ---- history ----

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            w: self.w,
            h: self.h,
            layers: self.layers.clone(),
            active: self.active,
        }
    }

    fn restore(&mut self, s: Snapshot) {
        self.w = s.w;
        self.h = s.h;
        self.layers = s.layers;
        self.active = s.active.min(self.layers.len() - 1);
        self.dirty = true;
    }

    /// Call before mutating: records the pre-edit state so the edit
    /// can be undone. `label` is the History-window entry name.
    pub fn push_history(&mut self, label: impl Into<String>) {
        self.undo_stack.push((label.into(), self.snapshot()));
        if self.undo_stack.len() > HISTORY_CAP {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
        self.dirty = true;
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn undo(&mut self) -> Option<String> {
        let (label, snap) = self.undo_stack.pop()?;
        let cur = (label.clone(), self.snapshot());
        self.restore(snap);
        self.redo_stack.push(cur);
        Some(label)
    }

    pub fn redo(&mut self) -> Option<String> {
        let (label, snap) = self.redo_stack.pop()?;
        let cur = (label.clone(), self.snapshot());
        self.restore(snap);
        self.undo_stack.push(cur);
        Some(label)
    }

    /// History entries for display plus the current index into them:
    /// entry 0 is the freshly opened/new image, then each edit.
    pub fn history_entries(&self) -> (Vec<String>, usize) {
        let mut labels = vec!["New / Open Image".to_string()];
        labels.extend(self.undo_stack.iter().map(|(l, _)| l.clone()));
        // Redo stack top is the *next* edit; display in edit order.
        for (l, _) in self.redo_stack.iter().rev() {
            labels.push(l.clone());
        }
        (labels, self.undo_stack.len())
    }

    /// Step the current state to history entry `idx` (undo/redo).
    pub fn goto_history(&mut self, idx: usize) {
        while self.undo_stack.len() > idx {
            if self.undo().is_none() {
                break;
            }
        }
        while self.undo_stack.len() < idx {
            // Entries beyond the undo stack live on the redo stack,
            // capped at the total number of entries.
            if self.redo().is_none() {
                break;
            }
        }
    }

    // ---- canvas-level ops (call push_history first) ----

    /// Resize the canvas keeping the top-left anchor (Image >
    /// Resize, without resampling).
    pub fn resize_canvas(&mut self, nw: u32, nh: u32) {
        let (nw, nh) = (nw.max(1), nh.max(1));
        for layer in &mut self.layers {
            layer.raster = layer.raster.resized(nw, nh, 0, 0);
        }
        self.w = nw;
        self.h = nh;
    }

    /// Crop every layer to `rect` (clamped): the canvas shrinks to
    /// the selection (Image > Crop to Selection).
    pub fn crop(&mut self, rect: IRect) {
        let r = rect.clamp(self.w, self.h);
        if r.is_empty() {
            return;
        }
        for layer in &mut self.layers {
            layer.raster = layer.raster.crop(r);
        }
        self.w = r.w;
        self.h = r.h;
    }

    /// Grow the canvas (shifting all layers) so the rect
    /// `(x, y, w, h)` fits, in any direction. Returns the rect's
    /// origin in the grown canvas.
    pub fn expand_to_fit(&mut self, x: i32, y: i32, w: u32, h: u32) -> (i32, i32) {
        let nx0 = x.min(0);
        let ny0 = y.min(0);
        let nx1 = (x + w as i32).max(self.w as i32);
        let ny1 = (y + h as i32).max(self.h as i32);
        let (nw, nh) = ((nx1 - nx0) as u32, (ny1 - ny0) as u32);
        if nw != self.w || nh != self.h {
            for layer in &mut self.layers {
                layer.raster = layer.raster.resized(nw, nh, -nx0, -ny0);
            }
            self.w = nw;
            self.h = nh;
        }
        (x - nx0, y - ny0)
    }

    /// Paste `src` as a new layer at `(x, y)`, growing the canvas
    /// first when the pasted image sticks out (Paint.NET enlarges
    /// the image rather than clipping the paste). Returns the
    /// origin the paste landed at after any growth.
    pub fn paste(&mut self, src: &Raster, x: i32, y: i32, name: &str) -> (i32, i32) {
        let (ox, oy) = self.expand_to_fit(x, y, src.w, src.h);
        let mut layer = Layer::new(name, self.w, self.h);
        layer.raster.paste_over(src, ox, oy);
        self.layers.push(layer);
        self.active = self.layers.len() - 1;
        (ox, oy)
    }

    pub fn flip_horizontal(&mut self) {
        for layer in &mut self.layers {
            flip_h(&mut layer.raster);
        }
    }

    pub fn flip_vertical(&mut self) {
        for layer in &mut self.layers {
            flip_v(&mut layer.raster);
        }
    }

    pub fn rotate90_cw(&mut self) {
        for layer in &mut self.layers {
            layer.raster = rotate_cw(&layer.raster);
        }
        std::mem::swap(&mut self.w, &mut self.h);
    }

    // ---- layers ----

    pub fn add_layer(&mut self, name: &str) -> usize {
        let n = self.layers.len() + 1;
        let layer = Layer::new(&format!("{} {}", name, n), self.w, self.h);
        self.layers.push(layer);
        self.active = self.layers.len() - 1;
        self.active
    }

    pub fn duplicate_layer(&mut self) {
        let src = self.active_layer().clone();
        let mut copy = src;
        copy.name = format!("{} copy", copy.name);
        self.layers.insert(self.active + 1, copy);
        self.active += 1;
    }

    pub fn delete_layer(&mut self) {
        if self.layers.len() <= 1 {
            // Paint.NET always keeps at least one layer.
            let (w, h) = (self.w, self.h);
            self.layers[0] = Layer::new("Layer 1", w, h);
            self.active = 0;
            return;
        }
        self.layers.remove(self.active);
        self.active = self.active.min(self.layers.len() - 1);
    }

    /// Blend the active layer over the one below and remove it
    /// (no-op on the bottom layer).
    pub fn merge_down(&mut self) {
        if self.active == 0 || self.layers.len() < 2 {
            return;
        }
        let top = self.layers[self.active].clone();
        let below = &mut self.layers[self.active - 1];
        if top.visible {
            let mut scaled = top.raster.clone();
            if top.opacity < 1.0 {
                scale_alpha(&mut scaled, top.opacity);
            }
            below.raster.paste_over(&scaled, 0, 0);
        }
        self.layers.remove(self.active);
        self.active -= 1;
    }

    /// Visible layers composited bottom-to-top.
    pub fn composite(&self) -> Raster {
        let mut out = Raster::transparent(self.w, self.h);
        for layer in &self.layers {
            if !layer.visible {
                continue;
            }
            if layer.opacity >= 1.0 {
                out.paste_over(&layer.raster, 0, 0);
            } else {
                let mut scaled = layer.raster.clone();
                scale_alpha(&mut scaled, layer.opacity);
                out.paste_over(&scaled, 0, 0);
            }
        }
        out
    }

    /// Color the user sees at (x, y) (eyedropper).
    pub fn pick(&self, x: i32, y: i32) -> Option<Color> {
        self.composite().get(x, y)
    }
}

fn scale_alpha(r: &mut Raster, factor: f64) {
    let f = factor.clamp(0.0, 1.0);
    for p in r.px.chunks_exact_mut(4) {
        p[3] = (p[3] as f64 * f).round() as u8;
    }
}

fn flip_h(r: &mut Raster) {
    for y in 0..r.h {
        for x in 0..r.w / 2 {
            let a = ((y * r.w + x) * 4) as usize;
            let b = ((y * r.w + (r.w - 1 - x)) * 4) as usize;
            for i in 0..4 {
                r.px.swap(a + i, b + i);
            }
        }
    }
}

fn flip_v(r: &mut Raster) {
    let row = (r.w * 4) as usize;
    for y in 0..r.h / 2 {
        let y = y as usize;
        for i in 0..row {
            r.px.swap(y * row + i, (r.h as usize - 1 - y) * row + i);
        }
    }
}

fn rotate_cw(r: &Raster) -> Raster {
    let mut out = Raster::transparent(r.h, r.w);
    for y in 0..r.h as i32 {
        for x in 0..r.w as i32 {
            if let Some(c) = r.get(x, y) {
                out.set(r.h as i32 - 1 - y, x, c);
            }
        }
    }
    out
}

// ---- painting primitives (active-layer raster passed in) ----

/// Round brush dab of diameter `size` (>=1) centred at (cx, cy).
pub fn stamp(r: &mut Raster, cx: i32, cy: i32, size: u32, color: Color) {
    let size = size.max(1) as i32;
    let r0 = size / 2;
    let rad = size as f64 / 2.0;
    for y in cy - r0..=cy - r0 + size - 1 {
        for x in cx - r0..=cx - r0 + size - 1 {
            let dx = x as f64 - cx as f64 + 0.5;
            let dy = y as f64 - cy as f64 + 0.5;
            // size 1-2: fill the whole block; larger: round dab.
            if size <= 2 || dx * dx + dy * dy <= rad * rad {
                r.blend(x, y, color);
            }
        }
    }
}

/// Eraser dab (destination-out) of diameter `size`.
pub fn stamp_erase(r: &mut Raster, cx: i32, cy: i32, size: u32, strength: u8) {
    let size = size.max(1) as i32;
    let r0 = size / 2;
    let rad = size as f64 / 2.0;
    for y in cy - r0..=cy - r0 + size - 1 {
        for x in cx - r0..=cx - r0 + size - 1 {
            let dx = x as f64 - cx as f64 + 0.5;
            let dy = y as f64 - cy as f64 + 0.5;
            if size <= 2 || dx * dx + dy * dy <= rad * rad {
                r.erase(x, y, strength);
            }
        }
    }
}

/// Straight line from (x0,y0) to (x1,y1) with brush dabs along it.
pub fn draw_line(r: &mut Raster, x0: i32, y0: i32, x1: i32, y1: i32, size: u32, color: Color) {
    let dx = (x1 - x0) as f64;
    let dy = (y1 - y0) as f64;
    let steps = (dx.abs().max(dy.abs()).max(1.0)) as i32;
    for i in 0..=steps {
        let t = i as f64 / steps as f64;
        let x = (x0 as f64 + dx * t).round() as i32;
        let y = (y0 as f64 + dy * t).round() as i32;
        stamp(r, x, y, size, color);
    }
}

/// Flood fill from (x, y) with `color`; neighbour pixels within
/// `tolerance` (per channel, vs the seed colour) count as the same
/// region. Blends by replacement so the fill colour is exact.
pub fn flood_fill(r: &mut Raster, x: i32, y: i32, color: Color, tolerance: u8) {
    let Some(seed) = r.get(x, y) else { return };
    if seed == color {
        return;
    }
    let tol = tolerance as i32;
    let close = |c: Color| (0..4).all(|i| (c[i] as i32 - seed[i] as i32).abs() <= tol);
    let mut visited = vec![false; (r.w * r.h) as usize];
    let mut stack = vec![(x, y)];
    while let Some((cx, cy)) = stack.pop() {
        if cx < 0 || cy < 0 || cx as u32 >= r.w || cy as u32 >= r.h {
            continue;
        }
        let vi = (cy as u32 * r.w + cx as u32) as usize;
        if visited[vi] {
            continue;
        }
        visited[vi] = true;
        let Some(c) = r.get(cx, cy) else { continue };
        if !close(c) {
            continue;
        }
        r.set(cx, cy, color);
        stack.push((cx + 1, cy));
        stack.push((cx - 1, cy));
        stack.push((cx, cy + 1));
        stack.push((cx, cy - 1));
    }
}

/// Shape fill/outline mode (the Paint.NET "Fill" setting).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ShapeMode {
    Outline,
    Filled,
    Both,
}

/// Axis-aligned rectangle from `rect`: filled interior and/or a
/// border `outline_width` px thick drawn inside the rect.
pub fn rect_shape(
    r: &mut Raster,
    rect: IRect,
    mode: ShapeMode,
    fill: Color,
    outline: Color,
    outline_width: u32,
) {
    let b = rect.clamp(r.w, r.h);
    // Draw in canvas coords; inset borders sit inside the rect.
    let x0 = rect.x;
    let y0 = rect.y;
    let x1 = rect.right() - 1;
    let y1 = rect.bottom() - 1;
    let w = outline_width.max(1) as i32;
    for y in y0..=y1 {
        for x in x0..=x1 {
            if x < 0 || y < 0 || x as u32 >= r.w || y as u32 >= r.h {
                continue;
            }
            let edge = (x - x0).min(y - y0).min(x1 - x).min(y1 - y);
            let is_border = edge < w;
            match mode {
                ShapeMode::Filled => r.set(x, y, fill),
                ShapeMode::Outline => {
                    if is_border {
                        r.blend(x, y, outline);
                    }
                }
                ShapeMode::Both => {
                    if is_border {
                        r.blend(x, y, outline);
                    } else {
                        r.set(x, y, fill);
                    }
                }
            }
            let _ = b;
        }
    }
}

/// Ellipse inscribed in `rect` (Paint.NET draws the ellipse that
/// fits the drag rect). Outline is the band between the outer
/// ellipse and the one shrunk by `outline_width`.
pub fn ellipse_shape(
    r: &mut Raster,
    rect: IRect,
    mode: ShapeMode,
    fill: Color,
    outline: Color,
    outline_width: u32,
) {
    if rect.is_empty() {
        return;
    }
    let cx = rect.x as f64 + rect.w as f64 / 2.0;
    let cy = rect.y as f64 + rect.h as f64 / 2.0;
    let rx = rect.w as f64 / 2.0;
    let ry = rect.h as f64 / 2.0;
    let w = outline_width.max(1) as f64;
    let (irx, iry) = ((rx - w).max(0.0), (ry - w).max(0.0));
    let inside = |x: i32, y: i32, erx: f64, ery: f64| -> bool {
        if erx <= 0.0 || ery <= 0.0 {
            return false;
        }
        let dx = (x as f64 + 0.5 - cx) / erx;
        let dy = (y as f64 + 0.5 - cy) / ery;
        dx * dx + dy * dy <= 1.0
    };
    for y in rect.y..rect.bottom() {
        for x in rect.x..rect.right() {
            if x < 0 || y < 0 || x as u32 >= r.w || y as u32 >= r.h {
                continue;
            }
            let outer = inside(x, y, rx, ry);
            if !outer {
                continue;
            }
            let border = !inside(x, y, irx, iry);
            match mode {
                ShapeMode::Filled => r.set(x, y, fill),
                ShapeMode::Outline => {
                    if border {
                        r.blend(x, y, outline);
                    }
                }
                ShapeMode::Both => {
                    if border {
                        r.blend(x, y, outline);
                    } else {
                        r.set(x, y, fill);
                    }
                }
            }
        }
    }
}

// ---- file / clipboard image IO ----

pub fn load_raster(path: &Path) -> Result<Raster, String> {
    let img = image::ImageReader::open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?
        .decode()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(Raster::from_image_buffer(img.to_rgba8()))
}

pub fn decode_bytes(bytes: &[u8]) -> Result<Raster, String> {
    let img = image::load_from_memory(bytes).map_err(|e| format!("{e}"))?;
    Ok(Raster::from_image_buffer(img.to_rgba8()))
}

pub fn encode_png(r: &Raster) -> Result<Vec<u8>, String> {
    let mut buf = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(r.to_image_buffer())
        .write_to(&mut buf, image::ImageFormat::Png)
        .map_err(|e| format!("{e}"))?;
    Ok(buf.into_inner())
}

/// Save by extension (png/jpg/jpeg/bmp/gif). JPEG flattens onto
/// white so transparency does not turn black.
pub fn save_raster(path: &Path, r: &Raster) -> Result<(), String> {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let img = if ext == "jpg" || ext == "jpeg" {
        image::DynamicImage::ImageRgba8(r.flatten_on(WHITE).to_image_buffer())
    } else {
        image::DynamicImage::ImageRgba8(r.to_image_buffer())
    };
    img.save(path)
        .map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc_with(w: u32, h: u32) -> Document {
        Document::new(w, h, None)
    }

    #[test]
    fn crop_shrinks_canvas_and_layers() {
        let mut doc = doc_with(10, 8);
        doc.active_layer_mut().raster.set(3, 4, [255, 0, 0, 255]);
        doc.active_layer_mut().raster.set(0, 0, [0, 255, 0, 255]);
        doc.crop(IRect::new(2, 3, 4, 3));
        assert_eq!((doc.w, doc.h), (4, 3));
        assert_eq!(doc.active_layer().raster.get(1, 1), Some([255, 0, 0, 255]));
        assert_eq!(doc.active_layer().raster.get(0, 0), Some(TRANSPARENT));
    }

    #[test]
    fn paste_bigger_than_canvas_expands_right_and_bottom() {
        let mut doc = doc_with(10, 10);
        let src = Raster::new(14, 6, [9, 9, 9, 255]);
        let (ox, oy) = doc.paste(&src, 4, 2, "Pasted");
        assert_eq!((ox, oy), (4, 2));
        assert_eq!((doc.w, doc.h), (18, 10)); // 4+14 wide, 2+6 fits height
        assert_eq!(doc.layers.len(), 2);
        let top = &doc.layers[1].raster;
        assert_eq!(top.get(17, 7), Some([9, 9, 9, 255]));
        assert_eq!(top.get(3, 2), Some(TRANSPARENT));
    }

    #[test]
    fn paste_bigger_in_both_dims_centered_expands_everywhere() {
        // Big paste anchored at a negative offset (centered paste):
        // the canvas grows left/top too, shifting existing pixels.
        let mut doc = doc_with(10, 10);
        doc.active_layer_mut().raster.set(0, 0, [255, 0, 0, 255]);
        let src = Raster::new(20, 20, [0, 0, 255, 255]);
        let (ox, oy) = doc.paste(&src, -5, -5, "Pasted");
        assert_eq!((ox, oy), (0, 0));
        assert_eq!((doc.w, doc.h), (20, 20));
        // Existing red pixel shifted by the left/top growth.
        assert_eq!(doc.layers[0].raster.get(5, 5), Some([255, 0, 0, 255]));
        assert_eq!(doc.layers[1].raster.get(0, 0), Some([0, 0, 255, 255]));
    }

    #[test]
    fn paste_inside_canvas_does_not_grow_it() {
        let mut doc = doc_with(10, 10);
        let src = Raster::new(4, 4, [1, 2, 3, 255]);
        let (ox, oy) = doc.paste(&src, 3, 3, "Pasted");
        assert_eq!((ox, oy), (3, 3));
        assert_eq!((doc.w, doc.h), (10, 10));
        // Pixels land at the requested offset (not shifted to 0,0).
        assert_eq!(doc.layers[1].raster.get(3, 3), Some([1, 2, 3, 255]));
        assert_eq!(doc.layers[1].raster.get(6, 6), Some([1, 2, 3, 255]));
        assert_eq!(doc.layers[1].raster.get(2, 3), Some(TRANSPARENT));
    }

    #[test]
    fn paste_preserves_alpha_on_new_layer() {
        // Pasted layer must keep exact alpha: semi-transparent
        // pixels stay semi-transparent, fully transparent src
        // pixels stay transparent (revealing layers below), and
        // the area outside the pasted rect is transparent.
        let mut doc = Document::new(10, 10, Some(WHITE));
        let mut src = Raster::transparent(4, 2);
        src.set(0, 0, [255, 0, 0, 128]);
        src.set(1, 0, [0, 255, 0, 0]);
        src.set(2, 0, [0, 0, 255, 255]);
        doc.paste(&src, 3, 3, "Pasted Layer");
        let top = &doc.layers[1].raster;
        assert_eq!(
            top.get(3, 3),
            Some([255, 0, 0, 128]),
            "semi-transparent preserved"
        );
        assert_eq!(
            top.get(4, 3),
            Some(TRANSPARENT),
            "transparent stays transparent"
        );
        assert_eq!(top.get(5, 3), Some([0, 0, 255, 255]));
        assert_eq!(
            top.get(0, 0),
            Some(TRANSPARENT),
            "outside paste is transparent"
        );
        // Composite: semi red over white blends; transparent
        // src reveals the white layer below untouched.
        let flat = doc.composite();
        assert_eq!(flat.get(3, 3), Some([255, 127, 127, 255]));
        assert_eq!(flat.get(4, 3), Some(WHITE));
    }

    #[test]
    fn resize_canvas_pads_and_truncates() {
        let mut doc = doc_with(4, 4);
        doc.active_layer_mut().raster.set(3, 3, [255, 0, 0, 255]);
        doc.resize_canvas(6, 2);
        assert_eq!((doc.w, doc.h), (6, 2));
        assert_eq!(doc.active_layer().raster.get(3, 1), Some(TRANSPARENT));
    }

    #[test]
    fn flood_fill_respects_region_and_tolerance() {
        let mut r = Raster::new(5, 5, WHITE);
        for y in 0..5 {
            r.set(2, y, BLACK);
        }
        flood_fill(&mut r, 0, 0, [255, 0, 0, 255], 0);
        assert_eq!(r.get(1, 4), Some([255, 0, 0, 255]));
        assert_eq!(r.get(3, 0), Some(WHITE)); // other side of the wall
                                              // Near-white pixel joins at tolerance 8, not at 0.
        let mut r2 = Raster::new(3, 1, WHITE);
        r2.set(1, 0, [250, 250, 250, 255]);
        flood_fill(&mut r2, 0, 0, [0, 0, 255, 255], 0);
        assert_eq!(r2.get(1, 0), Some([250, 250, 250, 255]));
        assert_eq!(r2.get(2, 0), Some(WHITE));
        let mut r3 = Raster::new(3, 1, WHITE);
        r3.set(1, 0, [250, 250, 250, 255]);
        flood_fill(&mut r3, 0, 0, [0, 0, 255, 255], 8);
        assert_eq!(r3.get(1, 0), Some([0, 0, 255, 255]));
        assert_eq!(r3.get(2, 0), Some([0, 0, 255, 255]));
    }

    #[test]
    fn line_pencil_and_brush_stamp() {
        let mut r = Raster::transparent(10, 10);
        draw_line(&mut r, 0, 0, 4, 4, 1, [255, 0, 0, 255]);
        assert_eq!(r.get(2, 2), Some([255, 0, 0, 255]));
        assert_eq!(r.get(2, 1), Some(TRANSPARENT));
        // Semi-transparent brush accumulates alpha.
        stamp(&mut r, 8, 8, 3, [0, 0, 255, 128]);
        assert!(r.get(8, 8).unwrap()[3] > 0);
        stamp_erase(&mut r, 8, 8, 3, 255);
        assert_eq!(r.get(8, 8), Some(TRANSPARENT));
    }

    #[test]
    fn rect_and_ellipse_shapes() {
        let mut r = Raster::transparent(10, 10);
        rect_shape(
            &mut r,
            IRect::new(2, 2, 4, 3),
            ShapeMode::Both,
            [0, 0, 255, 255],
            [255, 0, 0, 255],
            1,
        );
        assert_eq!(r.get(2, 2), Some([255, 0, 0, 255])); // border
        assert_eq!(r.get(3, 3), Some([0, 0, 255, 255])); // fill
        assert_eq!(r.get(1, 2), Some(TRANSPARENT));

        let mut e = Raster::transparent(11, 11);
        ellipse_shape(
            &mut e,
            IRect::new(0, 0, 11, 11),
            ShapeMode::Filled,
            [0, 255, 0, 255],
            BLACK,
            1,
        );
        assert_eq!(e.get(5, 5), Some([0, 255, 0, 255])); // centre
        assert_eq!(e.get(0, 0), Some(TRANSPARENT)); // corner outside
    }

    #[test]
    fn undo_redo_and_history_goto() {
        let mut doc = doc_with(4, 4);
        doc.push_history("Fill");
        doc.active_layer_mut().raster.set(0, 0, [255, 0, 0, 255]);
        doc.push_history("Dot");
        doc.active_layer_mut().raster.set(1, 0, [0, 255, 0, 255]);
        let (labels, cur) = doc.history_entries();
        assert_eq!(labels.len(), 3);
        assert_eq!(cur, 2);
        doc.goto_history(0);
        assert_eq!(doc.active_layer().raster.get(0, 0), Some(TRANSPARENT));
        assert!(doc.can_redo());
        doc.goto_history(2);
        assert_eq!(doc.active_layer().raster.get(1, 0), Some([0, 255, 0, 255]));
        doc.undo();
        assert_eq!(doc.active_layer().raster.get(1, 0), Some(TRANSPARENT));
        assert_eq!(doc.active_layer().raster.get(0, 0), Some([255, 0, 0, 255]));
        doc.redo();
        assert_eq!(doc.active_layer().raster.get(1, 0), Some([0, 255, 0, 255]));
    }

    #[test]
    fn layers_composite_merge_and_delete_floor() {
        let mut doc = doc_with(3, 3);
        doc.active_layer_mut().raster.set(0, 0, [255, 0, 0, 255]);
        doc.push_history("Add Layer");
        let top = doc.add_layer("Layer");
        doc.layers[top].raster.set(0, 0, [0, 0, 255, 128]);
        doc.layers[top].opacity = 1.0;
        // Half-alpha blue over red.
        let c = doc.composite().get(0, 0).unwrap();
        assert!(c[2] > 100 && c[0] > 100, "composite {c:?}");
        doc.push_history("Merge Down");
        doc.merge_down();
        assert_eq!(doc.layers.len(), 1);
        assert!(doc.composite().get(0, 0).unwrap()[2] > 100);
        // Deleting the last layer clears it instead of removing it.
        doc.delete_layer();
        assert_eq!(doc.layers.len(), 1);
        assert_eq!(doc.layers[0].raster.get(0, 0), Some(TRANSPARENT));
    }

    #[test]
    fn flip_and_rotate() {
        let mut doc = doc_with(3, 2);
        doc.active_layer_mut().raster.set(0, 0, [255, 0, 0, 255]);
        doc.flip_horizontal();
        assert_eq!(doc.active_layer().raster.get(2, 0), Some([255, 0, 0, 255]));
        doc.rotate90_cw();
        assert_eq!((doc.w, doc.h), (2, 3));
        assert_eq!(doc.active_layer().raster.get(1, 2), Some([255, 0, 0, 255]));
        doc.flip_vertical();
        assert_eq!(doc.active_layer().raster.get(1, 0), Some([255, 0, 0, 255]));
    }

    #[test]
    fn downscale_by_two_averages_blocks() {
        // 4x2 -> 2x1 at factor 2: each output averages a 2x2 block.
        let mut r = Raster::transparent(4, 2);
        let vals = [
            [0u8, 10, 20, 255],
            [100, 10, 20, 255],
            [200, 30, 40, 255],
            [50, 30, 40, 255],
            [0, 110, 20, 255],
            [100, 110, 20, 255],
            [200, 130, 40, 255],
            [50, 130, 40, 255],
        ];
        for (i, c) in vals.iter().enumerate() {
            r.set((i % 4) as i32, (i / 4) as i32, *c);
        }
        let d = r.downscaled(2);
        assert_eq!((d.w, d.h), (2, 1));
        assert_eq!(d.get(0, 0), Some([50, 60, 20, 255]));
        assert_eq!(d.get(1, 0), Some([125, 80, 40, 255]));
        // Factor 1 is the identity.
        assert_eq!(r.downscaled(1), r);
        // Odd widths: 3x1 -> 2x1, last block is the single pixel.
        let mut r3 = Raster::transparent(3, 1);
        r3.set(0, 0, [0, 0, 0, 255]);
        r3.set(1, 0, [100, 100, 100, 255]);
        r3.set(2, 0, [200, 200, 200, 255]);
        let d3 = r3.downscaled(2);
        assert_eq!((d3.w, d3.h), (2, 1));
        assert_eq!(d3.get(0, 0), Some([50, 50, 50, 255]));
        assert_eq!(d3.get(1, 0), Some([200, 200, 200, 255]));
    }

    #[test]
    fn png_bytes_roundtrip() {
        let mut r = Raster::transparent(4, 3);
        r.set(1, 1, [10, 20, 30, 128]);
        let bytes = encode_png(&r).unwrap();
        let back = decode_bytes(&bytes).unwrap();
        assert_eq!((back.w, back.h), (4, 3));
        let c = back.get(1, 1).unwrap();
        assert_eq!(c[3], 128);
        assert!((c[0] as i32 - 10).abs() <= 1);
    }
}
