//! Waypaint backend: RGBA rasters, layers, history and the bitmap
//! operations behind the tools. Platform-agnostic and GUI-free (the
//! frontend in `crates/waypaint` paints these pixels with Cairo).
//!
//! Paint.NET model, minimal edition: a document is a canvas size
//! plus a stack of layers (not necessarily canvas-sized; each has
//! an `ox`/`oy` offset and overflow pixels are retained); edits
//! snapshot onto an undo stack (the History window); pasting a
//! bigger image prompts to fit the canvas exactly to it or paste
//! clipped; Crop to Selection shrinks the canvas to the selection.
//! Image pixels are straight-alpha RGBA8.

use std::collections::HashSet;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::Arc;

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

/// Copy-on-write pixel buffer for a `Raster`. Cloning is cheap
/// (refcount bump) so history snapshots share unchanged layers
/// instead of deep-copying every layer on each edit; the bytes are
/// copied lazily only when a shared buffer is actually mutated.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Pixels(Arc<Vec<u8>>);

impl Pixels {
    #[inline]
    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        Arc::make_mut(&mut self.0).as_mut_slice()
    }
    fn alloc_id(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }
    fn into_vec(self) -> Vec<u8> {
        Arc::try_unwrap(self.0).unwrap_or_else(|a| (*a).clone())
    }
}

impl From<Vec<u8>> for Pixels {
    fn from(v: Vec<u8>) -> Self {
        Self(Arc::new(v))
    }
}

impl Deref for Pixels {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        self.0.as_slice()
    }
}

impl DerefMut for Pixels {
    fn deref_mut(&mut self) -> &mut [u8] {
        self.as_mut_slice()
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Raster {
    pub w: u32,
    pub h: u32,
    pub px: Pixels, // RGBA8, row-major, copy-on-write
}

impl Raster {
    pub fn new(w: u32, h: u32, fill: Color) -> Self {
        let n = (w as usize) * (h as usize) * 4;
        let mut px = vec![0u8; n];
        let row_bytes = w as usize * 4;
        if row_bytes > 0 && h > 0 {
            // Fill one row then memcpy the rest (much faster than a
            // per-pixel loop on large rasters).
            for p in px[..row_bytes].chunks_exact_mut(4) {
                p.copy_from_slice(&fill);
            }
            for y in 1..h as usize {
                px.copy_within(0..row_bytes, y * row_bytes);
            }
        }
        Self {
            w,
            h,
            px: Pixels::from(px),
        }
    }

    pub fn transparent(w: u32, h: u32) -> Self {
        // Don't call `new` with TRANSPARENT: `vec![0u8; n]` is
        // already transparent, no need to rewrite every zero.
        let n = (w as usize) * (h as usize) * 4;
        Self {
            w,
            h,
            px: Pixels::from(vec![0u8; n]),
        }
    }

    fn idx(&self, x: i32, y: i32) -> Option<usize> {
        if x < 0 || y < 0 || x as u32 >= self.w || y as u32 >= self.h {
            return None;
        }
        Some((y as usize * self.w as usize + x as usize) * 4)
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
        if src[3] == 0 {
            return;
        }
        let Some(i) = self.idx(x, y) else { return };
        if src[3] == 255 {
            // Opaque source-over is a straight replace: skip the
            // float blend. This is the common brush case.
            self.px[i..i + 4].copy_from_slice(&src);
            return;
        }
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
        let spx: &[u8] = &self.px;
        let dpx = out.px.as_mut_slice();
        for row in 0..r.h as usize {
            let s = ((r.y as usize + row) * self.w as usize + r.x as usize) * 4;
            let d = row * row_bytes;
            dpx[d..d + row_bytes].copy_from_slice(&spx[s..s + row_bytes]);
        }
        out
    }

    /// Blend `src` over this raster at `(ox, oy)` (may be negative;
    /// clipped). Fast paths per pixel: transparent src is skipped,
    /// opaque src (or transparent dst) is a straight copy -- the
    /// common case for full-canvas layers, turning this into row
    /// memcpy instead of per-pixel float blending.
    pub fn paste_over(&mut self, src: &Raster, ox: i32, oy: i32) {
        self.paste_over_alpha(src, ox, oy, None);
    }

    /// Like `paste_over`, optionally scaling the source alpha by
    /// `opacity` (0..=1). Avoids cloning and rescaling a whole layer
    /// raster just to composite it translucently.
    fn paste_over_alpha(&mut self, src: &Raster, ox: i32, oy: i32, opacity: Option<f64>) {
        // Intersection of the placed src with the dst bounds.
        let dx0 = ox.max(0);
        let dy0 = oy.max(0);
        let dx1 = (ox + src.w as i32).min(self.w as i32);
        let dy1 = (oy + src.h as i32).min(self.h as i32);
        if dx1 <= dx0 || dy1 <= dy0 {
            return;
        }
        let opacity = opacity.and_then(|f| {
            let f = f.clamp(0.0, 1.0);
            if f >= 1.0 {
                None
            } else {
                Some(f)
            }
        });
        if opacity.is_some_and(|f| f <= 0.0) {
            return;
        }
        let (sx0, sy0) = ((dx0 - ox) as usize, (dy0 - oy) as usize);
        let cols = (dx1 - dx0) as usize;
        let dw = self.w as usize * 4;
        let sw = src.w as usize * 4;
        let dpx = self.px.as_mut_slice();
        let spx: &[u8] = &src.px;
        let lut = opacity.map(alpha_lut);
        for row in 0..(dy1 - dy0) as usize {
            let dy = dy0 as usize + row;
            let sy = sy0 + row;
            let dstart = dy * dw + dx0 as usize * 4;
            let drow = &mut dpx[dstart..dstart + cols * 4];
            let srow = &spx[sy * sw + sx0 * 4..sy * sw + (sx0 + cols) * 4];
            blend_row_lut(drow, srow, lut.as_ref());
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
        let spx: &[u8] = &self.px;
        let dpx = out.px.as_mut_slice();
        for row in 0..(sy1 - sy0) as usize {
            let s = ((sy0 as usize + row) * self.w as usize + sx0 as usize) * 4;
            let d = (((sy0 + row as i32 + shift_y) as usize) * nw as usize
                + (sx0 + shift_x) as usize)
                * 4;
            dpx[d..d + row_bytes].copy_from_slice(&spx[s..s + row_bytes]);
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
        image::RgbaImage::from_raw(self.w, self.h, self.px.to_vec())
            .expect("raster buffer is w*h*4 by construction")
    }

    /// Consuming version of `to_image_buffer` (no pixel copy when the
    /// buffer isn't shared with a history snapshot).
    pub fn into_image_buffer(self) -> image::RgbaImage {
        image::RgbaImage::from_raw(self.w, self.h, self.px.into_vec())
            .expect("raster buffer is w*h*4 by construction")
    }

    pub fn from_image_buffer(img: image::RgbaImage) -> Self {
        let (w, h) = (img.width(), img.height());
        Self {
            w,
            h,
            px: Pixels::from(img.into_raw()),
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
///
/// Uses exact rational integer math with a precomputed 64-bit
/// reciprocal table so the per-pixel path is multiply/shift instead
/// of three float divisions and float round/clamp calls. Values match
/// the true straight-alpha source-over rounded to nearest (half up).
pub fn blend_over(dst: Color, src: Color) -> Color {
    let sa = src[3] as u32;
    let da = dst[3] as u32;
    if sa == 0 {
        return if da == 0 { TRANSPARENT } else { dst };
    }
    if sa == 255 || da == 0 {
        // Over fully transparent dst, source-over yields the source
        // colour and alpha (no premul/round trip needed).
        return src;
    }
    // oa_num = oa * 255^2 = sa*255 + da*(255-sa), in 1..=65025.
    let inv = 255 - sa;
    let oa_num = sa * 255 + da * inv;
    let out_a = ((oa_num + 127) / 255) as u8;
    let rec = blend_recip_table()[oa_num as usize];
    let half = oa_num / 2;
    // num_c = src_c*(sa*255) + dst_c*(da*(255-sa)); out = num_c / oa_num.
    let wsrc = sa * 255;
    let wdst = da * inv;
    let r =
        (((src[0] as u32 * wsrc + dst[0] as u32 * wdst + half) as u128 * rec as u128) >> 64) as u8;
    let g =
        (((src[1] as u32 * wsrc + dst[1] as u32 * wdst + half) as u128 * rec as u128) >> 64) as u8;
    let b =
        (((src[2] as u32 * wsrc + dst[2] as u32 * wdst + half) as u128 * rec as u128) >> 64) as u8;
    [r, g, b, out_a]
}

/// Source-over onto an opaque pixel (`dst_a == 255`): output alpha is
/// 255 and colour is plain integer lerp `src*a + dst*(255-a)` / 255.
#[inline]
fn blend_lerp_opaque(d: &mut [u8], src: Color, sa: u32) {
    let inv = 255 - sa;
    for i in 0..3 {
        let q = src[i] as u32 * sa + d[i] as u32 * inv + 128;
        d[i] = ((q + (q >> 8)) >> 8) as u8;
    }
    d[3] = 255;
}

/// 64-bit reciprocals `ceil(2^64 / d)` for `d` in 1..=65025.
/// For `0 <= num < 2^32`, `(num * rec[d]) >> 64` equals `floor(num/d)`
/// exactly (no division instruction in the blend hot loop).
fn blend_recip_table() -> &'static [u64] {
    static TABLE: std::sync::LazyLock<Box<[u64]>> = std::sync::LazyLock::new(|| {
        let mut v = vec![0u64; 65_026];
        v[1] = u64::MAX;
        for (d, slot) in v.iter_mut().enumerate().skip(2) {
            *slot = (u64::MAX / d as u64) + 1;
        }
        v.into_boxed_slice()
    });
    &TABLE
}

/// 256-entry source-alpha table for a constant layer opacity factor
/// (avoids an f64 multiply + round per pixel when compositing a
/// translucent layer).
pub fn alpha_lut(factor: f64) -> [u8; 256] {
    let f = factor.clamp(0.0, 1.0);
    let mut lut = [0u8; 256];
    for (i, slot) in lut.iter_mut().enumerate() {
        *slot = (i as f64 * f).round() as u8;
    }
    lut
}

/// Blend a straight-RGBA source row over a straight-RGBA destination
/// row, optionally scaling source alpha through a precomputed opacity
/// `lut` (`None` = layer opacity 1.0). Shared by document compositing
/// and the frontend's dirty-region surface compositor.
pub fn blend_row_lut(dst: &mut [u8], src: &[u8], lut: Option<&[u8; 256]>) {
    debug_assert_eq!(dst.len(), src.len());
    match lut {
        None => {
            // Fast path: fully opaque source row (common for
            // screenshot/background layers) -> straight memcpy.
            if src.chunks_exact(4).all(|s| s[3] == 255) {
                dst.copy_from_slice(src);
                return;
            }
            if src.chunks_exact(4).all(|s| s[3] == 0) {
                return;
            }
            for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                let sa = s[3];
                if sa == 0 {
                    continue;
                }
                if sa == 255 || d[3] == 0 {
                    d.copy_from_slice(s);
                } else if d[3] == 255 {
                    blend_lerp_opaque(d, [s[0], s[1], s[2], sa], sa as u32);
                } else {
                    d.copy_from_slice(&blend_over(
                        [d[0], d[1], d[2], d[3]],
                        [s[0], s[1], s[2], sa],
                    ));
                }
            }
        }
        Some(lut) => {
            for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                let a = lut[s[3] as usize];
                if a == 0 {
                    continue;
                }
                if a == 255 || d[3] == 0 {
                    d.copy_from_slice(&[s[0], s[1], s[2], a]);
                } else if d[3] == 255 {
                    blend_lerp_opaque(d, [s[0], s[1], s[2], a], a as u32);
                } else {
                    d.copy_from_slice(&blend_over([d[0], d[1], d[2], d[3]], [s[0], s[1], s[2], a]));
                }
            }
        }
    }
}

#[derive(Clone)]
pub struct Layer {
    pub name: String,
    pub visible: bool,
    pub opacity: f64, // 0..=1
    pub raster: Raster,
    /// Canvas-space position of the raster's top-left corner.
    /// Layers are not required to be canvas-sized (Photoshop
    /// model): a pasted layer is trimmed to its content and may
    /// overflow the canvas on any side; only the intersection
    /// with the canvas is composited/visible.
    pub ox: i32,
    pub oy: i32,
}

impl Layer {
    pub fn new(name: &str, w: u32, h: u32) -> Self {
        Self {
            name: name.to_string(),
            visible: true,
            opacity: 1.0,
            raster: Raster::transparent(w, h),
            ox: 0,
            oy: 0,
        }
    }
}

impl Layer {
    /// This layer's rect in canvas coordinates.
    pub fn canvas_rect(&self) -> IRect {
        IRect::new(self.ox, self.oy, self.raster.w, self.raster.h)
    }
}

#[derive(Clone)]
struct Snapshot {
    w: u32,
    h: u32,
    layers: Vec<Layer>,
    active: usize,
}

/// Undo caps: at most 64 snapshots AND at most ~256MB of retained
/// snapshot pixels. On a 4K multi-layer document one snapshot is
/// ~40MB, so the count cap alone would retain >2GB; the byte cap
/// bounds total history memory regardless of document size.
const HISTORY_CAP: usize = 64;
const HISTORY_CAP_BYTES: usize = 256 * 1024 * 1024;

/// Unique retained pixel bytes across snapshots (COW buffers shared
/// by several snapshots/layers are counted once), excluding buffers
/// still used by the live document -- those bytes would be resident
/// regardless of history. This measures the extra memory history
/// actually retains.
fn unique_snapshot_bytes<'a>(
    snapshots: impl Iterator<Item = &'a Snapshot>,
    excluded: &HashSet<usize>,
) -> usize {
    let mut seen = HashSet::new();
    let mut total = 0usize;
    for s in snapshots {
        for l in &s.layers {
            let id = l.raster.px.alloc_id();
            if !excluded.contains(&id) && seen.insert(id) {
                total += l.raster.px.len();
            }
        }
    }
    total
}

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
    /// True once a cap dropped the oldest undo snapshot: the shown
    /// base entry is no longer the freshly opened image.
    history_base_lost: bool,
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
            history_base_lost: false,
        }
    }

    pub fn from_raster(raster: Raster, path: Option<PathBuf>) -> Self {
        let (w, h) = (raster.w.max(1), raster.h.max(1));
        Self {
            w,
            h,
            layers: vec![Layer {
                name: "Layer 1".to_string(),
                visible: true,
                opacity: 1.0,
                raster,
                ox: 0,
                oy: 0,
            }],
            active: 0,
            path,
            dirty: false,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            history_base_lost: false,
        }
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
        self.redo_stack.clear();
        self.trim_history();
        self.dirty = true;
    }

    /// Drop oldest snapshots until both caps hold (always keeping
    /// at least the newest entry in each stack).
    fn trim_history(&mut self) {
        while self.undo_stack.len() > 1 && self.history_bytes() > HISTORY_CAP_BYTES {
            self.undo_stack.remove(0);
            self.history_base_lost = true;
        }
        while self.undo_stack.len() > HISTORY_CAP {
            self.undo_stack.remove(0);
            self.history_base_lost = true;
        }
        let doc_ids: HashSet<usize> = self.layers.iter().map(|l| l.raster.px.alloc_id()).collect();
        while self.redo_stack.len() > 1
            && unique_snapshot_bytes(self.redo_stack.iter().map(|(_, s)| s), &doc_ids)
                > HISTORY_CAP_BYTES
        {
            self.redo_stack.remove(0);
        }
    }

    /// Extra pixel bytes retained only by history (undo + redo
    /// stacks), counting copy-on-write-shared buffers once and
    /// excluding buffers still referenced by the live document.
    pub fn history_bytes(&self) -> usize {
        let doc_ids: HashSet<usize> = self.layers.iter().map(|l| l.raster.px.alloc_id()).collect();
        unique_snapshot_bytes(
            self.undo_stack
                .iter()
                .chain(self.redo_stack.iter())
                .map(|(_, s)| s),
            &doc_ids,
        )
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
        self.trim_history();
        Some(label)
    }

    pub fn redo(&mut self) -> Option<String> {
        let (label, snap) = self.redo_stack.pop()?;
        let cur = (label.clone(), self.snapshot());
        self.restore(snap);
        self.undo_stack.push(cur);
        self.trim_history();
        Some(label)
    }

    /// Number of History-window entries (base + undo + redo).
    pub fn history_len(&self) -> usize {
        1 + self.undo_stack.len() + self.redo_stack.len()
    }

    /// Current index into the history entries (== undo depth).
    pub fn history_current(&self) -> usize {
        self.undo_stack.len()
    }

    /// Label of history entry `idx` without allocating a Vec.
    /// Entry 0 is the base state, then undo entries, then redo entries
    /// in edit order (redo top is the next edit).
    pub fn history_label(&self, idx: usize) -> Option<&str> {
        if idx == 0 {
            return Some(if self.history_base_lost {
                "Earlier state (history trimmed)"
            } else {
                "New / Open Image"
            });
        }
        let u = self.undo_stack.len();
        if idx <= u {
            return self.undo_stack.get(idx - 1).map(|(l, _)| l.as_str());
        }
        let j = idx - u - 1;
        if j < self.redo_stack.len() {
            Some(self.redo_stack[self.redo_stack.len() - 1 - j].0.as_str())
        } else {
            None
        }
    }

    /// History entries for display plus the current index into them:
    /// entry 0 is the freshly opened/new image, then each edit.
    pub fn history_entries(&self) -> (Vec<&str>, usize) {
        let labels = (0..self.history_len())
            .map(|i| self.history_label(i).unwrap_or(""))
            .collect();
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

    /// Resize the canvas (Photoshop Canvas Size semantics):
    /// only the canvas bounds change. Layer pixels are retained
    /// as-is -- newly exposed area reveals layer content that
    /// overflowed, shrunk bounds clip it in the composite.
    pub fn resize_canvas(&mut self, nw: u32, nh: u32) {
        self.w = nw.max(1);
        self.h = nh.max(1);
    }

    /// Crop the canvas to `rect` (clamped): every layer is
    /// intersected with the new canvas (pixels outside are
    /// discarded) and re-offset relative to the new origin
    /// (Image > Crop to Selection).
    pub fn crop(&mut self, rect: IRect) {
        let r = rect.clamp(self.w, self.h);
        if r.is_empty() {
            return;
        }
        for layer in &mut self.layers {
            let lr = layer.canvas_rect();
            let ix0 = lr.x.max(r.x);
            let iy0 = lr.y.max(r.y);
            let ix1 = lr.right().min(r.right());
            let iy1 = lr.bottom().min(r.bottom());
            if ix1 <= ix0 || iy1 <= iy0 {
                // Entirely outside the new canvas: keep a 1x1
                // transparent raster at the relative offset.
                layer.raster = Raster::transparent(1, 1);
                layer.ox -= r.x;
                layer.oy -= r.y;
            } else {
                let local = IRect::new(
                    ix0 - lr.x,
                    iy0 - lr.y,
                    (ix1 - ix0) as u32,
                    (iy1 - iy0) as u32,
                );
                layer.raster = layer.raster.crop(local);
                layer.ox = ix0 - r.x;
                layer.oy = iy0 - r.y;
            }
        }
        self.w = r.w;
        self.h = r.h;
    }

    /// Fit the canvas exactly to `rect` (the pasted image's bounds,
    /// in canvas coords), shifting every existing layer by the same
    /// amount so old content stays aligned relative to the new
    /// origin. Unlike taking the union with the old canvas, this
    /// never leaves the canvas larger than the pasted image when the
    /// old canvas was wider/taller on one axis. Returns the shift
    /// applied (add it to `rect`'s origin). Old layer pixels that
    /// fall outside the new bounds are retained on the layers (they
    /// reappear if the canvas is resized again).
    pub fn expand_to_fit(&mut self, rect: IRect) -> (i32, i32) {
        let (shx, shy) = (-rect.x, -rect.y);
        if shx != 0 || shy != 0 {
            for layer in &mut self.layers {
                layer.ox += shx;
                layer.oy += shy;
            }
        }
        self.w = rect.w.max(1);
        self.h = rect.h.max(1);
        (shx, shy)
    }

    /// Where a pasted layer of the given size lands when centred
    /// on the canvas (Photoshop Paste behaviour; may overflow
    /// the canvas on any side).
    pub fn placed_paste_rect(&self, tw: u32, th: u32) -> IRect {
        IRect::new(
            (self.w as i32 - tw as i32).div_euclid(2),
            (self.h as i32 - th as i32).div_euclid(2),
            tw,
            th,
        )
    }

    /// Paste `raster` as a new layer at canvas offset `(ox, oy)`
    /// (Photoshop model: the layer is exactly the pasted image --
    /// typically pre-trimmed via `trim_transparent` -- centred by
    /// the caller, possibly overflowing the canvas). Returns the
    /// new layer index (now active).
    pub fn paste_at(&mut self, raster: Raster, ox: i32, oy: i32, name: &str) -> usize {
        // Build the layer straight from the pasted raster: going
        // through Layer::new would allocate and zero a second
        // canvas-sized transparent raster (33MB at 4K) just to
        // replace it on the next line.
        let layer = Layer {
            name: name.to_string(),
            visible: true,
            opacity: 1.0,
            raster,
            ox,
            oy,
        };
        self.layers.push(layer);
        self.active = self.layers.len() - 1;
        self.active
    }

    pub fn flip_horizontal(&mut self) {
        let w = self.w as i32;
        for layer in &mut self.layers {
            flip_h(&mut layer.raster);
            layer.ox = w - (layer.ox + layer.raster.w as i32);
        }
    }

    pub fn flip_vertical(&mut self) {
        let h = self.h as i32;
        for layer in &mut self.layers {
            flip_v(&mut layer.raster);
            layer.oy = h - (layer.oy + layer.raster.h as i32);
        }
    }

    pub fn rotate90_cw(&mut self) {
        let old_h = self.h as i32;
        for layer in &mut self.layers {
            let (oox, ooy) = (layer.ox, layer.oy);
            let oh = layer.raster.h as i32;
            layer.raster = rotate_cw(&layer.raster);
            // CW: rect (ox, oy, w, h) -> (oldH - oy - h, ox, h, w).
            layer.ox = old_h - (ooy + oh);
            layer.oy = oox;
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
    /// (no-op on the bottom layer). The merged layer covers the
    /// union of both layers' canvas rects.
    pub fn merge_down(&mut self) {
        if self.active == 0 || self.layers.len() < 2 {
            return;
        }
        let ai = self.active;
        let bi = ai - 1;
        if self.layers[ai].visible {
            let (brect, trect) = (self.layers[bi].canvas_rect(), self.layers[ai].canvas_rect());
            if self.layers[bi].visible {
                // Bake the lower layer's opacity into its pixels first: the
                // merged layer must represent the combined appearance, not
                // have the lower opacity re-applied to merged-in top pixels
                // (which dimmed opaque top content after merging). By
                // source-over associativity over(below*bop, top*topop)
                // composited at opacity 1 matches the pre-merge stack.
                {
                    let below = &mut self.layers[bi];
                    if below.opacity < 1.0 {
                        scale_alpha(&mut below.raster, below.opacity);
                    }
                    below.opacity = 1.0;
                }
                let fits_inside = trect.x >= brect.x
                    && trect.y >= brect.y
                    && trect.right() <= brect.right()
                    && trect.bottom() <= brect.bottom();
                if fits_inside {
                    // Contained top layer (e.g. a small pasted image merged
                    // into a 4K background): blend in place, zero new alloc.
                    let (left, right) = self.layers.split_at_mut(ai);
                    let below = &mut left[bi];
                    let top = &right[0];
                    below.raster.paste_over_alpha(
                        &top.raster,
                        top.ox - below.ox,
                        top.oy - below.oy,
                        Some(top.opacity),
                    );
                } else {
                    let (ux0, uy0) = (brect.x.min(trect.x), brect.y.min(trect.y));
                    let (ux1, uy1) = (
                        brect.right().max(trect.right()),
                        brect.bottom().max(trect.bottom()),
                    );
                    let mut grown = Raster::transparent((ux1 - ux0) as u32, (uy1 - uy0) as u32);
                    {
                        let below = &self.layers[bi];
                        grown.paste_over(&below.raster, below.ox - ux0, below.oy - uy0);
                    }
                    {
                        let top = &self.layers[ai];
                        grown.paste_over_alpha(
                            &top.raster,
                            top.ox - ux0,
                            top.oy - uy0,
                            Some(top.opacity),
                        );
                    }
                    let below = &mut self.layers[bi];
                    below.raster = grown;
                    below.ox = ux0;
                    below.oy = uy0;
                }
            } else {
                // Hidden lower layer contributes nothing visible: the
                // merged content is the top layer alone (pre-scaled by
                // its opacity) and the merged layer becomes visible.
                // (Blending the hidden pixels in, or keeping the merged
                // layer hidden, would make visible top content vanish.)
                let (ux0, uy0) = (brect.x.min(trect.x), brect.y.min(trect.y));
                let (ux1, uy1) = (
                    brect.right().max(trect.right()),
                    brect.bottom().max(trect.bottom()),
                );
                let mut grown = Raster::transparent((ux1 - ux0) as u32, (uy1 - uy0) as u32);
                {
                    let top = &self.layers[ai];
                    grown.paste_over_alpha(
                        &top.raster,
                        top.ox - ux0,
                        top.oy - uy0,
                        Some(top.opacity),
                    );
                }
                let below = &mut self.layers[bi];
                below.raster = grown;
                below.ox = ux0;
                below.oy = uy0;
                below.opacity = 1.0;
                below.visible = true;
            }
        }
        self.layers.remove(ai);
        self.active = bi;
    }

    /// Visible layers composited bottom-to-top.
    pub fn composite(&self) -> Raster {
        self.composite_excluding(usize::MAX)
    }

    /// Composite of all visible layers except index `skip`
    /// (used to render under a layer being moved by drag).
    pub fn composite_excluding(&self, skip: usize) -> Raster {
        let mut out = Raster::transparent(self.w, self.h);
        for (i, layer) in self.layers.iter().enumerate() {
            if !layer.visible || i == skip {
                continue;
            }
            if layer.opacity >= 1.0 {
                out.paste_over(&layer.raster, layer.ox, layer.oy);
            } else {
                out.paste_over_alpha(&layer.raster, layer.ox, layer.oy, Some(layer.opacity));
            }
        }
        out
    }

    /// Composite only the `rect` region (clamped to the canvas):
    /// used when copying a selection without compositing the whole
    /// canvas first.
    pub fn composite_region(&self, rect: IRect) -> Raster {
        let r = rect.clamp(self.w, self.h);
        let mut out = Raster::transparent(r.w, r.h);
        if r.is_empty() {
            return out;
        }
        for layer in &self.layers {
            if !layer.visible {
                continue;
            }
            let ox = layer.ox - r.x;
            let oy = layer.oy - r.y;
            if layer.opacity >= 1.0 {
                out.paste_over(&layer.raster, ox, oy);
            } else {
                out.paste_over_alpha(&layer.raster, ox, oy, Some(layer.opacity));
            }
        }
        out
    }

    /// Color the user sees at (x, y) (eyedropper). Computes just
    /// that pixel over the visible layers instead of allocating and
    /// compositing the whole canvas (33MB at 4K per pick).
    pub fn pick(&self, x: i32, y: i32) -> Option<Color> {
        if x < 0 || y < 0 || x as u32 >= self.w || y as u32 >= self.h {
            return None;
        }
        let mut acc = TRANSPARENT;
        for layer in &self.layers {
            if !layer.visible {
                continue;
            }
            let lx = x - layer.ox;
            let ly = y - layer.oy;
            if lx < 0 || ly < 0 || lx as u32 >= layer.raster.w || ly as u32 >= layer.raster.h {
                continue;
            }
            let idx = (ly as usize * layer.raster.w as usize + lx as usize) * 4;
            let c = &layer.raster.px[idx..idx + 4];
            let a = if layer.opacity >= 1.0 {
                c[3]
            } else {
                (c[3] as f64 * layer.opacity).round() as u8
            };
            if a > 0 {
                acc = blend_over(acc, [c[0], c[1], c[2], a]);
            }
        }
        Some(acc)
    }
}

/// Whether a pixel counts as visible content for paste trimming.
/// Fully transparent pixels and dark semi-transparent pixels (the
/// window drop-shadow fringe, even its denser part near the window
/// edge) are treated as empty margin; fully opaque pixels and
/// coloured semi-transparent pixels are content (preserves pasted
/// alpha art and interior transparency).
#[inline]
fn trim_content_px(p: &[u8]) -> bool {
    let a = p[3];
    if a == 0 {
        return false;
    }
    a == 255 || p[0].max(p[1]).max(p[2]) >= 16
}

/// Trim transparent/shadow padding from an image's borders. Returns
/// (trimmed, trim_x, trim_y); an all-empty raster trims to 1x1
/// transparent at (0,0). Window screenshots (e.g. Spectacle/KWin)
/// carry a dark semi-transparent shadow margin around the actual
/// window; this is trimmed so paste + Expand fits the visible image
/// rather than the shadow box. Interior transparent pixels are kept.
pub fn trim_transparent(src: Raster) -> (Raster, i32, i32) {
    if src.w == 0 || src.h == 0 {
        return (Raster::transparent(1, 1), 0, 0);
    }
    // Fast path: every border pixel is visible content (opaque
    // screenshots) -> nothing to trim, no full scan.
    {
        let content = |x: u32, y: u32| {
            let i = (y as usize * src.w as usize + x as usize) * 4;
            trim_content_px(&src.px[i..i + 4])
        };
        if (0..src.w).all(|x| content(x, 0))
            && (0..src.w).all(|x| content(x, src.h - 1))
            && (0..src.h).all(|y| content(0, y))
            && (0..src.h).all(|y| content(src.w - 1, y))
        {
            return (src, 0, 0);
        }
    }
    let (mut cx0, mut cy0, mut cx1, mut cy1) = (src.w, src.h, 0u32, 0u32);
    let (mut ax0, mut ay0, mut ax1, mut ay1) = (src.w, src.h, 0u32, 0u32);
    let mut found_content = false;
    let mut found_any = false;
    for y in 0..src.h {
        let row = y as usize * src.w as usize * 4;
        for x in 0..src.w {
            let i = row + x as usize * 4;
            let p = &src.px[i..i + 4];
            if p[3] > 0 {
                found_any = true;
                ax0 = ax0.min(x);
                ay0 = ay0.min(y);
                ax1 = ax1.max(x);
                ay1 = ay1.max(y);
            }
            if trim_content_px(p) {
                found_content = true;
                cx0 = cx0.min(x);
                cy0 = cy0.min(y);
                cx1 = cx1.max(x);
                cy1 = cy1.max(y);
            }
        }
    }
    if !found_any {
        return (Raster::transparent(1, 1), 0, 0);
    }
    // If the image is only shadow-like/low-alpha content, fall back
    // to the any-alpha bounds rather than cropping everything away.
    let (x0, y0, x1, y1) = if found_content {
        (cx0, cy0, cx1, cy1)
    } else {
        (ax0, ay0, ax1, ay1)
    };
    if x0 == 0 && y0 == 0 && x1 == src.w - 1 && y1 == src.h - 1 {
        // Nothing to trim: hand the raster back without copying it.
        return (src, 0, 0);
    }
    let rect = IRect::new(x0 as i32, y0 as i32, x1 - x0 + 1, y1 - y0 + 1);
    let trimmed = src.crop(rect);
    (trimmed, x0 as i32, y0 as i32)
}

/// Scale every pixel's alpha by `factor` (0..=1), rounding.
pub fn scale_alpha(r: &mut Raster, factor: f64) {
    let lut = alpha_lut(factor);
    let px = r.px.as_mut_slice();
    for p in px.chunks_exact_mut(4) {
        p[3] = lut[p[3] as usize];
    }
}

fn flip_h(r: &mut Raster) {
    let row_bytes = r.w as usize * 4;
    let w = r.w as usize;
    for y in 0..r.h as usize {
        let row = &mut r.px[y * row_bytes..(y + 1) * row_bytes];
        for x in 0..w / 2 {
            let a = x * 4;
            let b = (w - 1 - x) * 4;
            for i in 0..4 {
                row.swap(a + i, b + i);
            }
        }
    }
}

fn flip_v(r: &mut Raster) {
    let row_bytes = r.w as usize * 4;
    let h = r.h as usize;
    for y in 0..h / 2 {
        let split = (h - 1 - y) * row_bytes;
        let (top, bottom) = r.px.split_at_mut(split);
        let a = &mut top[y * row_bytes..(y + 1) * row_bytes];
        let b = &mut bottom[..row_bytes];
        a.swap_with_slice(b);
    }
}

fn rotate_cw(r: &Raster) -> Raster {
    let (w, h) = (r.w as usize, r.h as usize);
    let mut out = Raster::transparent(r.h, r.w);
    let src_stride = w * 4;
    let dst_stride = h * 4;
    let spx: &[u8] = &r.px;
    let dpx = out.px.as_mut_slice();
    // CW maps source (x, y) -> dest (h - 1 - y, x): a fixed source x
    // with consecutive source y writes contiguous pixels along one
    // destination row. Tiling 32x32 keeps reads and writes L1-resident
    // instead of 16KB-stride scattered writes across 4K columns.
    const TILE: usize = 32;
    for bx in (0..w).step_by(TILE) {
        let x_end = (bx + TILE).min(w);
        for by in (0..h).step_by(TILE) {
            let y_end = (by + TILE).min(h);
            for x in bx..x_end {
                let dstart = x * dst_stride + (h - y_end) * 4;
                let dend = x * dst_stride + (h - by) * 4;
                for (chunk, y) in dpx[dstart..dend].chunks_exact_mut(4).zip((by..y_end).rev()) {
                    let si = y * src_stride + x * 4;
                    chunk.copy_from_slice(&spx[si..si + 4]);
                }
            }
        }
    }
    out
}

// ---- painting primitives (active-layer raster passed in) ----

/// Round brush dab of diameter `size` (>=1) centred at (cx, cy).
pub fn stamp(r: &mut Raster, cx: i32, cy: i32, size: u32, color: Color) {
    if color[3] == 0 {
        return;
    }
    let size = size.max(1) as i32;
    let r0 = size / 2;
    let x0 = (cx - r0).max(0);
    let y0 = (cy - r0).max(0);
    let x1 = (cx - r0 + size - 1).min(r.w as i32 - 1);
    let y1 = (cy - r0 + size - 1).min(r.h as i32 - 1);
    if x1 < x0 || y1 < y0 {
        return;
    }
    let opaque = color[3] == 255;
    let lw = r.w as usize;
    let px = r.px.as_mut_slice();
    if size <= 2 {
        // 1-2 px brush fills the square block; no circle test needed.
        for y in y0..=y1 {
            let start = (y as usize * lw + x0 as usize) * 4;
            let s = &mut px[start..start + (x1 - x0 + 1) as usize * 4];
            if opaque {
                for p in s.chunks_exact_mut(4) {
                    p.copy_from_slice(&color);
                }
            } else {
                for p in s.chunks_exact_mut(4) {
                    blend_px(p, color);
                }
            }
        }
        return;
    }
    // Row spans: one sqrt per row instead of f64 dx*dx+dy*dy + branch
    // per pixel, and the inner loop is a contiguous slice. Odd sizes
    // centre on pixel (cx, cy) (offset 0); even sizes centre between
    // pixels (offset 0.5) so the dab is symmetric instead of shifted.
    let rad = size as f64 / 2.0;
    let rad2 = rad * rad;
    let center = cx as f64 - if size % 2 == 0 { 0.5 } else { 0.0 };
    let center_y = cy as f64 - if size % 2 == 0 { 0.5 } else { 0.0 };
    for y in y0..=y1 {
        let dy = y as f64 - center_y;
        let rem = rad2 - dy * dy;
        if rem < 0.0 {
            continue;
        }
        let half = rem.sqrt();
        let mut xa = (center - half).ceil() as i32;
        let mut xb = (center + half).floor() as i32;
        while xa <= xb && {
            let dx = xa as f64 - center;
            dx * dx + dy * dy > rad2
        } {
            xa += 1;
        }
        while xb >= xa && {
            let dx = xb as f64 - center;
            dx * dx + dy * dy > rad2
        } {
            xb -= 1;
        }
        if xa < x0 {
            xa = x0;
        }
        if xb > x1 {
            xb = x1;
        }
        if xb < xa {
            continue;
        }
        let start = (y as usize * lw + xa as usize) * 4;
        let s = &mut px[start..start + (xb - xa + 1) as usize * 4];
        if opaque {
            for p in s.chunks_exact_mut(4) {
                p.copy_from_slice(&color);
            }
        } else {
            for p in s.chunks_exact_mut(4) {
                blend_px(p, color);
            }
        }
    }
}

/// Eraser dab (destination-out) of diameter `size`.
pub fn stamp_erase(r: &mut Raster, cx: i32, cy: i32, size: u32, strength: u8) {
    if strength == 0 {
        return;
    }
    let size = size.max(1) as i32;
    let r0 = size / 2;
    let x0 = (cx - r0).max(0);
    let y0 = (cy - r0).max(0);
    let x1 = (cx - r0 + size - 1).min(r.w as i32 - 1);
    let y1 = (cy - r0 + size - 1).min(r.h as i32 - 1);
    if x1 < x0 || y1 < y0 {
        return;
    }
    let lw = r.w as usize;
    let keep = 255 - strength as u32;
    let px = r.px.as_mut_slice();
    let rad = size as f64 / 2.0;
    let rad2 = rad * rad;
    for y in y0..=y1 {
        let row = y as usize * lw;
        let (xa, xb) = if size <= 2 {
            (x0, x1)
        } else {
            let half_off = if size % 2 == 0 { 0.5 } else { 0.0 };
            let ccx = cx as f64 - half_off;
            let ccy = cy as f64 - half_off;
            let dy = y as f64 - ccy;
            let rem = rad2 - dy * dy;
            if rem < 0.0 {
                continue;
            }
            let half = rem.sqrt();
            let mut xa = (ccx - half).ceil() as i32;
            let mut xb = (ccx + half).floor() as i32;
            while xa <= xb && {
                let dx = xa as f64 - ccx;
                dx * dx + dy * dy > rad2
            } {
                xa += 1;
            }
            while xb >= xa && {
                let dx = xb as f64 - ccx;
                dx * dx + dy * dy > rad2
            } {
                xb -= 1;
            }
            (xa.max(x0), xb.min(x1))
        };
        if xb < xa {
            continue;
        }
        for x in xa..=xb {
            let i = (row + x as usize) * 4;
            let a = px[i + 3] as u32 * keep / 255;
            px[i + 3] = a as u8;
            if a == 0 {
                px[i] = 0;
                px[i + 1] = 0;
                px[i + 2] = 0;
            }
        }
    }
}

/// Source-over blend of `src` into a single 4-byte pixel slice.
#[inline]
fn blend_px(d: &mut [u8], src: Color) {
    if src[3] == 0 {
        return;
    }
    if src[3] == 255 || d[3] == 0 {
        d.copy_from_slice(&src);
        return;
    }
    if d[3] == 255 {
        blend_lerp_opaque(d, src, src[3] as u32);
        return;
    }
    let out = blend_over([d[0], d[1], d[2], d[3]], src);
    d.copy_from_slice(&out);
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
/// Span/scanline based: pushes one seed per contiguous run on the
/// adjacent rows instead of four neighbours per pixel, keeping the
/// stack and visited work small on large 4K fills.
/// Returns the canvas/raster bounds `(x, y, w, h)` (as `IRect`) that
/// were actually changed, or an empty `IRect` when nothing matched.
pub fn flood_fill(r: &mut Raster, x: i32, y: i32, color: Color, tolerance: u8) -> IRect {
    let w = r.w as i32;
    let h = r.h as i32;
    if x < 0 || y < 0 || x >= w || y >= h {
        return IRect::new(0, 0, 0, 0);
    }
    let seed = r.get(x, y).unwrap();
    if seed == color && tolerance == 0 {
        return IRect::new(0, 0, 0, 0);
    }
    let (l0, l1, l2, l3) = (
        seed[0].saturating_sub(tolerance),
        seed[1].saturating_sub(tolerance),
        seed[2].saturating_sub(tolerance),
        seed[3].saturating_sub(tolerance),
    );
    let (h0, h1, h2, h3) = (
        seed[0].saturating_add(tolerance),
        seed[1].saturating_add(tolerance),
        seed[2].saturating_add(tolerance),
        seed[3].saturating_add(tolerance),
    );
    let close = |p: &[u8]| -> bool {
        p[0] >= l0
            && p[0] <= h0
            && p[1] >= l1
            && p[1] <= h1
            && p[2] >= l2
            && p[2] <= h2
            && p[3] >= l3
            && p[3] <= h3
    };
    let wu = w as usize;
    let row_bytes = wu * 4;
    let mut visited = vec![false; wu * h as usize];
    let mut stack: Vec<(i32, i32)> = vec![(x, y)];
    let (mut bx0, mut by0, mut bx1, mut by1) = (x, y, x + 1, y + 1);
    let px = r.px.as_mut_slice();
    while let Some((sx, sy)) = stack.pop() {
        let row = sy as usize * row_bytes;
        let vrow = sy as usize * wu;
        let si = sx as usize;
        if sx < 0 || sx >= w || visited[vrow + si] {
            continue;
        }
        let pi = row + si * 4;
        if !close(&px[pi..pi + 4]) {
            continue;
        }
        // Find the maximal contiguous matching, unvisited run.
        let mut lx = sx as usize;
        while lx > 0 {
            let l = lx - 1;
            let i = row + l * 4;
            if visited[vrow + l] || !close(&px[i..i + 4]) {
                break;
            }
            lx = l;
        }
        let mut rx = sx as usize;
        while rx + 1 < wu {
            let rxi = rx + 1;
            let i = row + rxi * 4;
            if visited[vrow + rxi] || !close(&px[i..i + 4]) {
                break;
            }
            rx = rxi;
        }
        visited[vrow + lx..=vrow + rx].fill(true);
        let run_start = row + lx * 4;
        for chunk in px[run_start..row + (rx + 1) * 4].chunks_exact_mut(4) {
            chunk.copy_from_slice(&color);
        }
        bx0 = bx0.min(lx as i32);
        bx1 = bx1.max(rx as i32 + 1);
        by0 = by0.min(sy);
        by1 = by1.max(sy + 1);
        // Push one seed per contiguous candidate run on adjacent rows.
        for ny in [sy - 1, sy + 1] {
            if ny < 0 || ny >= h {
                continue;
            }
            let nrow = ny as usize * row_bytes;
            let nv = ny as usize * wu;
            let mut xx = lx;
            while xx <= rx {
                let i = nrow + xx * 4;
                if !visited[nv + xx] && close(&px[i..i + 4]) {
                    stack.push((xx as i32, ny));
                    xx += 1;
                    while xx <= rx {
                        let j = nrow + xx * 4;
                        if visited[nv + xx] || !close(&px[j..j + 4]) {
                            break;
                        }
                        xx += 1;
                    }
                } else {
                    xx += 1;
                }
            }
        }
    }
    IRect::new(bx0, by0, (bx1 - bx0) as u32, (by1 - by0) as u32)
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
/// Fill a clipped axis-aligned rect span-by-span with `color`
/// (source-over; opaque colour writes full rows directly).
fn fill_area(r: &mut Raster, rect: IRect, color: Color) {
    if rect.is_empty() || color[3] == 0 {
        return;
    }
    let cr = rect.clamp(r.w, r.h);
    if cr.is_empty() {
        return;
    }
    let lw = r.w as usize;
    let px = r.px.as_mut_slice();
    let row_bytes = cr.w as usize * 4;
    for y in cr.y..cr.y + cr.h as i32 {
        let s = (y as usize * lw + cr.x as usize) * 4;
        let row = &mut px[s..s + row_bytes];
        if color[3] == 255 {
            for p in row.chunks_exact_mut(4) {
                p.copy_from_slice(&color);
            }
        } else {
            for p in row.chunks_exact_mut(4) {
                blend_px(p, color);
            }
        }
    }
}

/// Axis-aligned rectangle from `rect`: filled interior and/or a
/// border `outline_width` px thick drawn inside the rect. Both fill
/// and outline composite source-over (matching the Cairo preview).
pub fn rect_shape(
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
    let w = outline_width.max(1);
    let min_dim = rect.w.min(rect.h);
    // A pixel's distance to the nearest edge peaks at floor((min_dim-1)/2),
    // so the outline covers the whole rect once 2*w >= min_dim.
    let full_border = (w as u64) * 2 >= min_dim as u64;
    match mode {
        ShapeMode::Filled => fill_area(r, rect, fill),
        ShapeMode::Outline => {
            if full_border {
                fill_area(r, rect, outline);
            } else {
                let b = w as i32;
                // Top and bottom bands across full width, plus left and
                // right bands between them: perimeter work only.
                fill_area(r, IRect::new(rect.x, rect.y, rect.w, w), outline);
                fill_area(r, IRect::new(rect.x, rect.bottom() - b, rect.w, w), outline);
                let ih = (rect.h - 2 * w).max(0);
                if ih > 0 {
                    fill_area(r, IRect::new(rect.x, rect.y + b, w, ih as u32), outline);
                    fill_area(
                        r,
                        IRect::new(rect.right() - b, rect.y + b, w, ih as u32),
                        outline,
                    );
                }
            }
        }
        ShapeMode::Both => {
            if full_border {
                fill_area(r, rect, outline);
            } else {
                let b = w as i32;
                fill_area(
                    r,
                    IRect::new(rect.x + b, rect.y + b, rect.w - 2 * w, rect.h - 2 * w),
                    fill,
                );
                fill_area(r, IRect::new(rect.x, rect.y, rect.w, w), outline);
                fill_area(r, IRect::new(rect.x, rect.bottom() - b, rect.w, w), outline);
                let ih = (rect.h - 2 * w).max(0);
                if ih > 0 {
                    fill_area(r, IRect::new(rect.x, rect.y + b, w, ih as u32), outline);
                    fill_area(
                        r,
                        IRect::new(rect.right() - b, rect.y + b, w, ih as u32),
                        outline,
                    );
                }
            }
        }
    }
}

/// Ellipse inscribed in `rect` (Paint.NET draws the ellipse that
/// fits the drag rect). Outline is the band between the outer
/// ellipse and the one shrunk by `outline_width`. Fill and outline
/// both composite source-over (matching the Cairo preview).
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
    // Horizontal span of the ellipse on row y, verified at the two
    // endpoints with `inside` so the pixel set matches exactly.
    let row_span = |y: i32, erx: f64, ery: f64| -> Option<(i32, i32)> {
        if erx <= 0.0 || ery <= 0.0 {
            return None;
        }
        let ny = (y as f64 + 0.5 - cy) / ery;
        let rem = 1.0 - ny * ny;
        if rem < 0.0 {
            return None;
        }
        let half_w = erx * rem.sqrt();
        let mut xa = (cx - half_w - 0.5).ceil() as i32;
        let mut xb = (cx + half_w - 0.5).floor() as i32;
        while xa <= xb && !inside(xa, y, erx, ery) {
            xa += 1;
        }
        while xb >= xa && !inside(xb, y, erx, ery) {
            xb -= 1;
        }
        if xb < xa {
            None
        } else {
            Some((xa, xb))
        }
    };
    let draw_run = |r: &mut Raster, y: i32, xa: i32, xb: i32, color: Color| {
        if xb >= xa {
            fill_area(r, IRect::new(xa, y, (xb - xa + 1) as u32, 1), color);
        }
    };
    let y_start = rect.y.max(0);
    let y_end = (rect.bottom() - 1).min(r.h as i32 - 1);
    for y in y_start..=y_end {
        let Some((oxa, oxb)) = row_span(y, rx, ry) else {
            continue;
        };
        let oxa = oxa.max(0);
        let oxb = oxb.min(r.w as i32 - 1);
        if oxb < oxa {
            continue;
        }
        match mode {
            ShapeMode::Filled => draw_run(r, y, oxa, oxb, fill),
            ShapeMode::Outline | ShapeMode::Both => {
                let inner = row_span(y, irx, iry);
                match inner {
                    Some((ixa, ixb)) => {
                        let ixa = ixa.max(oxa);
                        let ixb = ixb.min(oxb);
                        if ixa <= ixb {
                            draw_run(r, y, oxa, ixa - 1, outline);
                            draw_run(r, y, ixb + 1, oxb, outline);
                            if mode == ShapeMode::Both {
                                draw_run(r, y, ixa, ixb, fill);
                            }
                        } else {
                            draw_run(r, y, oxa, oxb, outline);
                        }
                    }
                    None => draw_run(r, y, oxa, oxb, outline),
                }
            }
        }
    }
}

// ---- file / clipboard image IO ----

/// Strict decode limits so a malformed or hostile image/clipboard
/// payload cannot request an unbounded multi-gigabyte canvas and
/// abort the process (allocation failure bypasses panic hooks).
fn image_limits() -> image::Limits {
    let mut l = image::Limits::default();
    l.max_image_width = Some(16_384);
    l.max_image_height = Some(16_384);
    l
}

pub fn load_raster(path: &Path) -> Result<Raster, String> {
    let mut reader =
        image::ImageReader::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    reader.limits(image_limits());
    let img = reader
        .decode()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(Raster::from_image_buffer(img.into_rgba8()))
}

pub fn decode_bytes(bytes: &[u8]) -> Result<Raster, String> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| format!("{e}"))?;
    reader.limits(image_limits());
    let img = reader.decode().map_err(|e| format!("{e}"))?;
    Ok(Raster::from_image_buffer(img.into_rgba8()))
}

pub fn encode_png(r: Raster) -> Result<Vec<u8>, String> {
    let mut buf = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(r.into_image_buffer())
        .write_to(&mut buf, image::ImageFormat::Png)
        .map_err(|e| format!("{e}"))?;
    Ok(buf.into_inner())
}

/// Save by extension (png/jpg/jpeg/bmp/gif). JPEG flattens onto
/// white so transparency does not turn black. Writes to a sibling
/// temp file and renames atomically so a mid-save error (e.g. disk
/// full) never destroys an existing good file.
pub fn save_raster(path: &Path, r: Raster) -> Result<(), String> {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let img = if ext == "jpg" || ext == "jpeg" {
        image::DynamicImage::ImageRgba8(r.flatten_on(WHITE).into_image_buffer())
    } else {
        image::DynamicImage::ImageRgba8(r.into_image_buffer())
    };
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "image".into());
    let tmp_name = match path.extension() {
        Some(e) => format!(".{stem}.waypaint-tmp.{}", e.to_string_lossy()),
        None => format!(".{stem}.waypaint-tmp"),
    };
    let tmp = path.with_file_name(tmp_name);
    let write_res = img
        .save(&tmp)
        .map_err(|e| format!("{}: {e}", path.display()));
    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("{}: {e}", path.display())
    })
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
    fn paste_bigger_overflows_without_expanding_canvas() {
        // Photoshop model: canvas size unchanged, pasted layer
        // centred and overflowing (pixels retained on the layer).
        let mut doc = doc_with(10, 10);
        let src = Raster::new(14, 6, [9, 9, 9, 255]);
        let (trimmed, _, _) = trim_transparent(src);
        let placed = doc.placed_paste_rect(trimmed.w, trimmed.h);
        assert_eq!(placed, IRect::new(-2, 2, 14, 6));
        doc.paste_at(trimmed, placed.x, placed.y, "Pasted");
        assert_eq!((doc.w, doc.h), (10, 10), "canvas unchanged");
        assert_eq!(doc.layers.len(), 2);
        let top = &doc.layers[1];
        assert_eq!((top.ox, top.oy), (-2, 2));
        assert_eq!(top.raster.get(13, 5), Some([9, 9, 9, 255]));
        assert_eq!(doc.composite().get(0, 2), Some([9, 9, 9, 255]));
        assert_eq!(doc.composite().get(9, 7), Some([9, 9, 9, 255]));
    }

    #[test]
    fn paste_trimmed_centered_alpha() {
        // Transparent borders are trimmed; semi-transparent and
        // transparent pixels inside the bounds keep exact alpha.
        let mut doc = Document::new(10, 10, Some(WHITE));
        let mut src = Raster::transparent(6, 4);
        src.set(2, 1, [255, 0, 0, 128]);
        src.set(4, 2, [0, 0, 255, 255]);
        let (trimmed, tx, ty) = trim_transparent(src);
        assert_eq!((tx, ty), (2, 1));
        assert_eq!((trimmed.w, trimmed.h), (3, 2));
        let placed = doc.placed_paste_rect(trimmed.w, trimmed.h);
        assert_eq!(placed, IRect::new(3, 4, 3, 2));
        doc.paste_at(trimmed, placed.x, placed.y, "Pasted Layer");
        let top = &doc.layers[1];
        assert_eq!(top.raster.get(0, 0), Some([255, 0, 0, 128]));
        assert_eq!(top.raster.get(1, 0), Some(TRANSPARENT));
        assert_eq!(top.raster.get(2, 1), Some([0, 0, 255, 255]));
        let flat = doc.composite();
        assert_eq!(
            flat.get(3, 4),
            Some([255, 127, 127, 255]),
            "semi red over white"
        );
        assert_eq!(flat.get(4, 4), Some(WHITE), "transparent reveals below");
        assert_eq!(flat.get(5, 5), Some([0, 0, 255, 255]));
        assert_eq!((doc.w, doc.h), (10, 10));
    }

    #[test]
    fn paste_inside_centered() {
        let mut doc = doc_with(10, 10);
        let src = Raster::new(4, 4, [1, 2, 3, 255]);
        let (trimmed, _, _) = trim_transparent(src);
        let placed = doc.placed_paste_rect(trimmed.w, trimmed.h);
        assert_eq!(placed, IRect::new(3, 3, 4, 4));
        doc.paste_at(trimmed, placed.x, placed.y, "Pasted");
        assert_eq!(doc.layers[1].raster.get(0, 0), Some([1, 2, 3, 255]));
        assert_eq!(doc.composite().get(3, 3), Some([1, 2, 3, 255]));
        assert_eq!(doc.composite().get(6, 6), Some([1, 2, 3, 255]));
        assert_eq!(doc.composite().get(2, 3), Some(TRANSPARENT));
    }

    #[test]
    fn expand_canvas_fits_pasted_rect_exactly_and_shifts_layers() {
        // Old canvas 10x10, pasted image 14x6 centred at (-2, 2):
        // the expanded canvas must be exactly the image size (14x6),
        // not the 14x10 union with the old canvas.
        let mut doc = doc_with(10, 10);
        doc.active_layer_mut().raster.set(4, 4, [255, 0, 0, 255]);
        let placed = IRect::new(-2, 2, 14, 6);
        let (shx, shy) = doc.expand_to_fit(placed);
        assert_eq!((shx, shy), (2, -2));
        assert_eq!((doc.w, doc.h), (14, 6));
        assert_eq!((doc.layers[0].ox, doc.layers[0].oy), (2, -2));
        // Old content stays aligned relative to the pasted image origin.
        assert_eq!(doc.composite().get(6, 2), Some([255, 0, 0, 255]));
        assert!(placed.x + shx == 0 && placed.y + shy == 0);
        assert_eq!((placed.w, placed.h), (doc.w, doc.h));
    }

    #[test]
    fn crop_intersects_offset_layers() {
        let mut doc = doc_with(10, 10);
        let mut l = Layer::new("P", 8, 4);
        l.raster = Raster::new(8, 4, [255, 0, 0, 255]);
        l.ox = -3;
        l.oy = 3;
        doc.layers.push(l);
        doc.crop(IRect::new(0, 0, 10, 10));
        assert_eq!((doc.layers[1].ox, doc.layers[1].oy), (0, 3));
        assert_eq!((doc.layers[1].raster.w, doc.layers[1].raster.h), (5, 4));
        assert_eq!(doc.composite().get(4, 6), Some([255, 0, 0, 255]));
        assert_eq!(doc.composite().get(5, 6), Some(TRANSPARENT));
        // Crop to the right half: the layer falls entirely outside.
        doc.crop(IRect::new(5, 0, 5, 10));
        assert_eq!((doc.w, doc.h), (5, 10));
        assert_eq!((doc.layers[1].raster.w, doc.layers[1].raster.h), (1, 1));
        assert_eq!((doc.layers[1].ox, doc.layers[1].oy), (-5, 3));
    }

    #[test]
    fn resize_canvas_only_changes_bounds() {
        // Photoshop Canvas Size: layer pixels are retained even
        // outside the new bounds (revealed again if regrown).
        let mut doc = doc_with(4, 4);
        doc.active_layer_mut().raster.set(3, 3, [255, 0, 0, 255]);
        doc.resize_canvas(6, 2);
        assert_eq!((doc.w, doc.h), (6, 2));
        assert_eq!(doc.active_layer().raster.get(3, 3), Some([255, 0, 0, 255]));
        assert_eq!(doc.composite().get(3, 1), Some(TRANSPARENT));
        doc.resize_canvas(4, 4);
        assert_eq!(doc.composite().get(3, 3), Some([255, 0, 0, 255]));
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
    fn history_bytes_are_capped() {
        // 1024x1024 x 2 layers = 8MB per snapshot; 40 pushes would
        // retain 320MB uncapped. The byte cap must bound it.
        let mut doc = Document::new(1024, 1024, None);
        doc.add_layer("L2");
        for i in 0..40u8 {
            doc.push_history("x");
            doc.active_layer_mut().raster.set(0, 0, [i, 0, 0, 255]);
        }
        let one = 1024 * 1024 * 4 * 2;
        assert!(
            doc.history_bytes() <= HISTORY_CAP_BYTES + one,
            "retained {} bytes",
            doc.history_bytes()
        );
        assert!(doc.can_undo());
    }

    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            self.0 >> 33
        }
        fn range(&mut self, n: u32) -> u32 {
            (self.next() % n as u64) as u32
        }
        fn byte(&mut self) -> u8 {
            (self.next() % 256) as u8
        }
    }

    fn assert_doc_invariants(doc: &Document) {
        assert!(doc.w >= 1 && doc.h >= 1, "canvas dims {}x{}", doc.w, doc.h);
        assert!(!doc.layers.is_empty());
        assert!(doc.active < doc.layers.len());
        for l in &doc.layers {
            assert!(l.raster.w >= 1 && l.raster.h >= 1, "layer raster dims");
            assert_eq!(
                l.raster.px.len(),
                (l.raster.w * l.raster.h * 4) as usize,
                "raster buffer size"
            );
            assert!((0.0..=1.0).contains(&l.opacity));
        }
        let (labels, cur) = doc.history_entries();
        assert!(cur < labels.len());
        assert!(
            doc.history_bytes() <= HISTORY_CAP_BYTES + 1024 * 1024,
            "history retained {} bytes",
            doc.history_bytes()
        );
        let flat = doc.composite();
        assert_eq!((flat.w, flat.h), (doc.w, doc.h));
    }

    fn random_op(doc: &mut Document, rng: &mut Lcg) {
        match rng.range(12) {
            0 => {
                let (lw, lh) = {
                    let l = doc.active_layer();
                    (l.raster.w, l.raster.h)
                };
                let (x, y) = (rng.range(lw) as i32, rng.range(lh) as i32);
                let col = [rng.byte(), rng.byte(), rng.byte(), 255];
                doc.push_history("stamp");
                stamp(
                    &mut doc.active_layer_mut().raster,
                    x,
                    y,
                    1 + rng.range(4),
                    col,
                );
            }
            1 => {
                let (lw, lh) = {
                    let l = doc.active_layer();
                    (l.raster.w, l.raster.h)
                };
                let (x0, y0) = (rng.range(lw) as i32, rng.range(lh) as i32);
                let (x1, y1) = (rng.range(lw) as i32, rng.range(lh) as i32);
                let col = [rng.byte(), rng.byte(), rng.byte(), 255];
                doc.push_history("line");
                draw_line(
                    &mut doc.active_layer_mut().raster,
                    x0,
                    y0,
                    x1,
                    y1,
                    1 + rng.range(3),
                    col,
                );
            }
            2 => {
                let (lw, lh) = {
                    let l = doc.active_layer();
                    (l.raster.w, l.raster.h)
                };
                let (x, y) = (rng.range(lw) as i32, rng.range(lh) as i32);
                let tol = [0u8, 16, 64][rng.range(3) as usize];
                doc.push_history("fill");
                flood_fill(
                    &mut doc.active_layer_mut().raster,
                    x,
                    y,
                    [rng.byte(), rng.byte(), rng.byte(), 255],
                    tol,
                );
            }
            3 => {
                if doc.w >= 2 && doc.h >= 2 {
                    let x = rng.range(doc.w);
                    let y = rng.range(doc.h);
                    let r = IRect::new(
                        x as i32,
                        y as i32,
                        1 + rng.range(doc.w - x),
                        1 + rng.range(doc.h - y),
                    );
                    doc.push_history("crop");
                    doc.crop(r);
                }
            }
            4 => {
                doc.push_history("resize");
                doc.resize_canvas(8 + rng.range(33), 8 + rng.range(25));
            }
            5 => {
                doc.push_history("flip");
                if rng.range(2) == 0 {
                    doc.flip_horizontal();
                } else {
                    doc.flip_vertical();
                }
            }
            6 => {
                doc.push_history("rotate");
                doc.rotate90_cw();
            }
            7 => {
                doc.push_history("layer op");
                match rng.range(4) {
                    0 => {
                        if doc.layers.len() < 5 {
                            doc.add_layer("L");
                        }
                    }
                    1 => {
                        if doc.layers.len() < 6 {
                            doc.duplicate_layer();
                        }
                    }
                    2 => doc.delete_layer(),
                    _ => doc.merge_down(),
                }
            }
            8 => {
                let (sw, sh) = (1 + rng.range(12), 1 + rng.range(12));
                let mut src = Raster::transparent(sw, sh);
                for yy in 0..sh as i32 {
                    for xx in 0..sw as i32 {
                        let a = [0u8, 128, 255][rng.range(3) as usize];
                        src.set(xx, yy, [rng.byte(), rng.byte(), rng.byte(), a]);
                    }
                }
                let (trimmed, _, _) = trim_transparent(src);
                let placed = doc.placed_paste_rect(trimmed.w, trimmed.h);
                doc.push_history("paste");
                doc.paste_at(trimmed, placed.x, placed.y, "Pasted");
            }
            9 => {
                doc.undo();
            }
            10 => {
                doc.redo();
            }
            _ => {
                let (labels, _) = doc.history_entries();
                if !labels.is_empty() {
                    doc.goto_history(rng.range(labels.len() as u32) as usize);
                }
            }
        }
    }

    #[test]
    fn fuzz_random_document_ops_keep_invariants() {
        // Deterministic seeded fuzz (no external crates): random
        // document ops incl. undo/redo/goto must keep structural
        // invariants, and undoing a short run restores the start.
        let mut rng = Lcg(0x853c49e6748fea9b);
        let mut doc = Document::new(24, 16, Some(WHITE));
        let initial = doc.composite();
        for _ in 0..40 {
            random_op(&mut doc, &mut rng);
            assert_doc_invariants(&doc);
        }
        while doc.can_undo() {
            doc.undo();
        }
        assert_eq!((doc.w, doc.h), (24, 16), "undo-all restores canvas size");
        assert_eq!(
            doc.composite(),
            initial,
            "undo-all restores the initial image"
        );
        for _ in 0..1500 {
            random_op(&mut doc, &mut rng);
            assert_doc_invariants(&doc);
        }
    }

    #[test]
    fn pick_matches_composite_pixel_with_offsets_and_opacity() {
        let mut doc = doc_with(20, 16);
        doc.active_layer_mut().raster = Raster::new(20, 16, [10, 20, 30, 255]);
        let mut top = Layer::new("Top", 10, 8);
        top.raster = Raster::transparent(10, 8);
        top.raster.set(2, 3, [255, 0, 0, 255]);
        top.raster.set(4, 4, [0, 255, 0, 128]);
        top.ox = -3;
        top.oy = 5;
        top.opacity = 0.5;
        doc.layers.push(top);
        let flat = doc.composite();
        for y in 0..16 {
            for x in 0..20 {
                assert_eq!(
                    doc.pick(x, y),
                    flat.get(x, y),
                    "pick mismatch at ({x}, {y})"
                );
            }
        }
        assert_eq!(doc.pick(-1, 0), None);
        assert_eq!(doc.pick(20, 0), None);
        assert_eq!(doc.pick(0, 16), None);
    }

    #[test]
    fn stamp_and_erase_clip_to_raster_bounds() {
        let mut r = Raster::transparent(8, 8);
        stamp(&mut r, -1, -1, 5, [255, 0, 0, 255]);
        assert_eq!(r.get(0, 0), Some([255, 0, 0, 255]));
        assert_eq!(r.get(4, 4), Some(TRANSPARENT));
        stamp(&mut r, 7, 7, 4, [0, 255, 0, 255]);
        assert_eq!(r.get(7, 7), Some([0, 255, 0, 255]));
        stamp_erase(&mut r, 7, 7, 4, 255);
        assert_eq!(r.get(7, 7), Some(TRANSPARENT));
        // Semi-transparent stamp blends once per dab.
        let mut s = Raster::new(3, 3, WHITE);
        stamp(&mut s, 1, 1, 1, [255, 0, 0, 128]);
        assert_eq!(s.get(1, 1), Some(blend_over(WHITE, [255, 0, 0, 128])));
    }

    #[test]
    fn history_trim_marks_base_as_lost() {
        let mut doc = doc_with(4, 4);
        for i in 0..(HISTORY_CAP + 6) {
            doc.push_history(format!("Edit {i}"));
            doc.active_layer_mut()
                .raster
                .set(0, 0, [i as u8, 0, 0, 255]);
        }
        let (labels, cur) = doc.history_entries();
        assert_eq!(doc.undo_stack.len(), HISTORY_CAP);
        assert_eq!(cur, HISTORY_CAP);
        assert_eq!(labels.len(), HISTORY_CAP + 1);
        assert_ne!(
            labels[0], "New / Open Image",
            "base label must not claim the original image once trimmed"
        );
        // Undoing all retained history lands on the oldest retained
        // snapshot, which is still labelled as an earlier state.
        while doc.can_undo() {
            doc.undo();
        }
        let (labels, cur) = doc.history_entries();
        assert_eq!(cur, 0);
        assert_ne!(labels[0], "New / Open Image");
    }

    #[test]
    fn history_snapshots_share_unchanged_layers_cow() {
        let mut doc = Document::new(64, 64, Some(WHITE));
        doc.add_layer("Top");
        let bottom_before = doc.layers[0].raster.px.alloc_id();
        doc.push_history("Edit");
        // Snapshot shares both rasters with the live document.
        assert_eq!(
            doc.undo_stack[0].1.layers[0].raster.px.alloc_id(),
            bottom_before
        );
        assert_eq!(doc.history_bytes(), 0, "no extra bytes retained yet");
        let top_before = doc.layers[1].raster.px.alloc_id();
        doc.active_layer_mut().raster.set(0, 0, [1, 2, 3, 255]);
        // Mutating the active layer copied it once; bottom stayed shared.
        assert_eq!(doc.layers[0].raster.px.alloc_id(), bottom_before);
        assert_ne!(doc.layers[1].raster.px.alloc_id(), top_before);
        assert_eq!(
            doc.undo_stack[0].1.layers[0].raster.px.alloc_id(),
            bottom_before
        );
        assert_eq!(
            doc.undo_stack[0].1.layers[1].raster.px.alloc_id(),
            top_before
        );
        let one = 64 * 64 * 4;
        assert_eq!(
            doc.history_bytes(),
            one,
            "only the replaced layer is retained"
        );
        // Second edit keeps the bottom shared; two active copies retained.
        doc.push_history("Edit 2");
        doc.active_layer_mut().raster.set(1, 0, [9, 9, 9, 255]);
        assert_eq!(doc.history_bytes(), 2 * one);
        doc.undo().unwrap();
        assert_eq!(doc.active_layer().raster.get(0, 0), Some([1, 2, 3, 255]));
        assert_eq!(doc.active_layer().raster.get(1, 0), Some(TRANSPARENT));
        doc.undo().unwrap();
        assert_eq!(doc.active_layer().raster.get(0, 0), Some(TRANSPARENT));
    }

    #[test]
    fn composite_region_matches_full_composite_crop() {
        let mut doc = Document::new(30, 24, Some(WHITE));
        let mut top = Layer::new("Top", 16, 12);
        top.raster = Raster::transparent(16, 12);
        for y in 0..12 {
            for x in 0..16 {
                let a = if (x + y) % 3 == 0 { 0 } else { 140 };
                top.raster.set(x, y, [200, 30, 60, a]);
            }
        }
        top.ox = -4;
        top.oy = 5;
        top.opacity = 0.6;
        doc.layers.push(top);
        let mut hidden = Layer::new("Hidden", 10, 10);
        hidden.raster = Raster::new(10, 10, [0, 255, 0, 255]);
        hidden.visible = false;
        doc.layers.push(hidden);
        let flat = doc.composite();
        for rect in [
            IRect::new(0, 0, 30, 24),
            IRect::new(3, 4, 11, 9),
            IRect::new(-5, -5, 10, 10),
            IRect::new(25, 20, 20, 20),
        ] {
            let want = flat.crop(rect);
            assert_eq!(doc.composite_region(rect), want, "rect {rect:?}");
        }
    }

    #[test]
    fn flood_fill_scanline_fills_region_and_leaves_barrier() {
        let mut r = Raster::new(120, 90, WHITE);
        for y in 0..90 {
            r.set(60, y, BLACK);
        }
        for x in 0..120 {
            r.set(x, 45, BLACK);
        }
        flood_fill(&mut r, 5, 5, [255, 0, 0, 255], 0);
        assert_eq!(r.get(59, 0), Some([255, 0, 0, 255]));
        assert_eq!(r.get(59, 44), Some([255, 0, 0, 255]));
        assert_eq!(r.get(60, 0), Some(BLACK));
        assert_eq!(r.get(0, 45), Some(BLACK));
        assert_eq!(r.get(61, 0), Some(WHITE));
        assert_eq!(r.get(5, 46), Some(WHITE));
    }

    #[test]
    fn trim_transparent_drops_window_shadow_margin_but_keeps_alpha_content() {
        // Dark low-alpha shadow border around an opaque window, plus
        // a bright semi-transparent pixel outside the opaque box:
        // shadow is trimmed, coloured semi-transparency preserved.
        let mut r = Raster::transparent(30, 24);
        for y in 0..24 {
            for x in 0..30 {
                r.set(x, y, [0, 0, 0, 20]); // shadow-like dark fringe
            }
        }
        for y in 6..18 {
            for x in 5..25 {
                r.set(x, y, [10, 20, 30, 255]); // opaque window
            }
        }
        // Semi-transparent coloured pixel at the edge: content.
        r.set(25, 10, [255, 0, 0, 60]);
        // Dense dark shadow right under the window (high alpha but
        // still black shadow, not content): must be trimmed too.
        for x in 5..26 {
            r.set(x, 18, [0, 0, 0, 200]);
        }
        let (trimmed, tx, ty) = trim_transparent(r);
        assert_eq!((tx, ty), (5, 6));
        assert_eq!((trimmed.w, trimmed.h), (21, 12));
        assert_eq!(trimmed.get(0, 0), Some([10, 20, 30, 255]));
        assert_eq!(trimmed.get(20, 4), Some([255, 0, 0, 60]));
        // Interior transparency preserved.
        let mut s = Raster::transparent(10, 10);
        for y in 0..10 {
            for x in 0..10 {
                s.set(x, y, [0, 0, 0, 20]);
            }
        }
        s.set(3, 3, [255, 255, 255, 255]);
        s.set(6, 6, [255, 255, 255, 255]);
        let (t2, tx2, ty2) = trim_transparent(s);
        assert_eq!((tx2, ty2), (3, 3));
        assert_eq!((t2.w, t2.h), (4, 4));
        assert_eq!(t2.get(1, 1), Some([0, 0, 0, 20]));
    }

    #[test]
    fn merge_down_preserves_composite_for_visibility_combinations() {
        for bvis in [true, false] {
            for tvis in [true, false] {
                for inside in [true, false] {
                    let mut doc = Document::new(12, 10, None);
                    {
                        let b = &mut doc.layers[0];
                        b.raster = Raster::new(12, 10, [30, 90, 180, 255]);
                        b.opacity = 0.5;
                        b.visible = bvis;
                    }
                    let mut l = Layer::new("Top", 5, 4);
                    l.raster = Raster::new(5, 4, [220, 40, 20, 255]);
                    l.opacity = 0.6;
                    l.visible = tvis;
                    if inside {
                        l.ox = 3;
                        l.oy = 2;
                    } else {
                        l.ox = 9;
                        l.oy = 7;
                    }
                    doc.layers.push(l);
                    doc.active = 1;
                    let before = doc.composite();
                    doc.merge_down();
                    assert_eq!(doc.layers.len(), 1);
                    let after = doc.composite();
                    assert_close_raster(
                        &before,
                        &after,
                        1,
                        &format!("merge vis below={bvis} top={tvis} inside={inside}"),
                    );
                }
            }
        }
    }

    fn blend_over_float_ref(dst: Color, src: Color) -> Color {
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

    fn assert_close_raster(a: &Raster, b: &Raster, tol: u8, ctx: &str) {
        assert_eq!((a.w, a.h), (b.w, b.h), "{ctx} size");
        let mut worst = 0i32;
        for (pa, pb) in a.px.chunks_exact(4).zip(b.px.chunks_exact(4)) {
            for i in 0..4 {
                worst = worst.max((pa[i] as i32 - pb[i] as i32).abs());
            }
        }
        assert!(
            worst <= tol as i32,
            "{ctx}: worst channel diff {worst} > {tol}"
        );
    }

    #[test]
    fn blend_over_fixed_point_matches_reference() {
        let mut rng = Lcg(0x1234_5678_9abc_def0);
        for _ in 0..300_000 {
            let dst = [rng.byte(), rng.byte(), rng.byte(), rng.byte()];
            let src = [rng.byte(), rng.byte(), rng.byte(), rng.byte()];
            let got = blend_over(dst, src);
            let want = blend_over_float_ref(dst, src);
            for i in 0..4 {
                assert!(
                    (got[i] as i32 - want[i] as i32).abs() <= 1,
                    "blend {src:?} over {dst:?}: got {got:?}, want {want:?}"
                );
            }
        }
        assert_eq!(blend_over(WHITE, [255, 0, 0, 128]), [255, 127, 127, 255]);
        assert_eq!(blend_over([1, 2, 3, 0], [9, 8, 7, 40]), [9, 8, 7, 40]);
        for sa in 1..255u32 {
            for c in [0u8, 1, 17, 63, 128, 200, 254, 255] {
                for d in [0u8, 1, 17, 63, 128, 200, 254, 255] {
                    let mut px = [d, d, d, 255];
                    blend_lerp_opaque(&mut px, [c, c, c, sa as u8], sa);
                    let want = blend_over([d, d, d, 255], [c, c, c, sa as u8]);
                    assert!(
                        (px[0] as i32 - want[0] as i32).abs() <= 1 && px[3] == 255,
                        "lerp sa={sa} c={c} d={d}: {px:?} vs {want:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn merge_down_preserves_composite_for_layer_opacities_and_overlap() {
        for bop in [1.0, 0.5, 0.25] {
            for top in [1.0, 0.6] {
                for inside in [true, false] {
                    let mut doc = Document::new(12, 10, Some([20, 40, 60, 255]));
                    {
                        let b = &mut doc.layers[0];
                        b.raster = Raster::new(12, 10, [30, 90, 180, 255]);
                        b.opacity = bop;
                    }
                    let mut l = Layer::new("Top", 5, 4);
                    l.raster = Raster::new(5, 4, [220, 40, 20, 255]);
                    l.raster.set(0, 0, [220, 40, 20, 128]);
                    l.opacity = top;
                    if inside {
                        l.ox = 3;
                        l.oy = 2;
                    } else {
                        l.ox = 9;
                        l.oy = 7;
                    }
                    doc.layers.push(l);
                    doc.active = 1;
                    let before = doc.composite();
                    doc.merge_down();
                    assert_eq!(doc.layers.len(), 1);
                    assert_eq!(doc.layers[0].opacity, 1.0);
                    let after = doc.composite();
                    assert_close_raster(
                        &before,
                        &after,
                        1,
                        &format!("merge bop={bop} top={top} inside={inside}"),
                    );
                }
            }
        }
    }

    #[test]
    fn stamp_odd_sizes_are_symmetric() {
        for size in [3u32, 5, 7, 9] {
            let mut r = Raster::transparent(31, 31);
            stamp(&mut r, 15, 15, size, [10, 20, 30, 255]);
            for dy in 0..size as i32 / 2 + 1 {
                for dx in 0..size as i32 / 2 + 1 {
                    let c1 = r.get(15 - dx, 15 - dy);
                    let c2 = r.get(15 + dx, 15 - dy);
                    let c3 = r.get(15 - dx, 15 + dy);
                    let c4 = r.get(15 + dx, 15 + dy);
                    assert_eq!(c1, c2, "size {size} horizontal symmetry");
                    assert_eq!(c1, c3, "size {size} vertical symmetry");
                    assert_eq!(c1, c4, "size {size} diagonal symmetry");
                }
            }
            let half = size as i32 / 2;
            assert_eq!(
                r.get(15, 15 - half),
                Some([10, 20, 30, 255]),
                "size {size} touches top"
            );
            assert_eq!(
                r.get(15, 15 + half),
                Some([10, 20, 30, 255]),
                "size {size} touches bottom"
            );
        }
    }

    #[test]
    fn flood_fill_with_tolerance_fills_near_seed_even_when_seed_is_fill_color() {
        let mut r = Raster::new(3, 1, [255, 0, 0, 255]);
        r.set(1, 0, [250, 0, 0, 255]);
        flood_fill(&mut r, 0, 0, [255, 0, 0, 255], 10);
        assert_eq!(r.get(1, 0), Some([255, 0, 0, 255]));
    }

    #[test]
    fn shapes_source_over_semitransparent_fill_and_exact_spans() {
        // Semi-transparent fill composites over existing pixels (not replace).
        let mut r = Raster::new(20, 20, WHITE);
        let fill = [0, 0, 255, 128];
        rect_shape(
            &mut r,
            IRect::new(2, 2, 10, 10),
            ShapeMode::Filled,
            fill,
            BLACK,
            2,
        );
        let expected = blend_over(WHITE, fill);
        assert_eq!(r.get(6, 6), Some(expected));

        // Compare span-based shapes against brute-force per-pixel reference.
        for (mode, bw, rect) in [
            (ShapeMode::Outline, 5u32, IRect::new(-3, 4, 33, 25)),
            (ShapeMode::Filled, 5, IRect::new(-3, 4, 33, 25)),
            (ShapeMode::Both, 5, IRect::new(-3, 4, 33, 25)),
            (ShapeMode::Both, 20, IRect::new(2, 2, 10, 30)),
            (ShapeMode::Outline, 7, IRect::new(3, 2, 10, 30)),
            (ShapeMode::Both, 2, IRect::new(3, 2, 10, 30)),
        ] {
            let (mut a, mut b) = (
                Raster::new(40, 35, [50, 60, 70, 255]),
                Raster::new(40, 35, [50, 60, 70, 255]),
            );
            let (f, o) = ([200, 10, 30, 140], [10, 200, 30, 180]);
            rect_shape(&mut a, rect, mode, f, o, bw);
            for y in 0..35 {
                for x in 0..40 {
                    if !rect.contains(x, y) {
                        continue;
                    }
                    let edge = (x - rect.x)
                        .min(y - rect.y)
                        .min(rect.right() - 1 - x)
                        .min(rect.bottom() - 1 - y);
                    let border = edge < bw.max(1) as i32;
                    match mode {
                        ShapeMode::Filled => blend_px(
                            &mut b.px[((y * 40 + x) * 4) as usize..((y * 40 + x) * 4) as usize + 4],
                            f,
                        ),
                        ShapeMode::Outline if border => blend_px(
                            &mut b.px[((y * 40 + x) * 4) as usize..((y * 40 + x) * 4) as usize + 4],
                            o,
                        ),
                        ShapeMode::Both if border => blend_px(
                            &mut b.px[((y * 40 + x) * 4) as usize..((y * 40 + x) * 4) as usize + 4],
                            o,
                        ),
                        ShapeMode::Both => blend_px(
                            &mut b.px[((y * 40 + x) * 4) as usize..((y * 40 + x) * 4) as usize + 4],
                            f,
                        ),
                        ShapeMode::Outline => {}
                    }
                }
            }
            assert_eq!(a, b, "rect_shape span mismatch mode={mode:?}");

            let (mut ea, mut eb) = (a.clone(), a.clone());
            ellipse_shape(&mut ea, rect, mode, f, o, bw);
            let cx = rect.x as f64 + rect.w as f64 / 2.0;
            let cy = rect.y as f64 + rect.h as f64 / 2.0;
            let (rx, ry) = (rect.w as f64 / 2.0, rect.h as f64 / 2.0);
            let (irx, iry) = ((rx - bw as f64).max(0.0), (ry - bw as f64).max(0.0));
            for y in 0..35 {
                for x in 0..40 {
                    if x < 0 || y < 0 {
                        continue;
                    }
                    let outer = {
                        let dx = (x as f64 + 0.5 - cx) / rx;
                        let dy = (y as f64 + 0.5 - cy) / ry;
                        dx * dx + dy * dy <= 1.0
                    };
                    if !outer {
                        continue;
                    }
                    let inner = if irx <= 0.0 || iry <= 0.0 {
                        false
                    } else {
                        let dx = (x as f64 + 0.5 - cx) / irx;
                        let dy = (y as f64 + 0.5 - cy) / iry;
                        dx * dx + dy * dy <= 1.0
                    };
                    let idx = (y as usize * 40 + x as usize) * 4;
                    match mode {
                        ShapeMode::Filled => blend_px(&mut eb.px[idx..idx + 4], f),
                        ShapeMode::Outline if !inner => blend_px(&mut eb.px[idx..idx + 4], o),
                        ShapeMode::Both if !inner => blend_px(&mut eb.px[idx..idx + 4], o),
                        ShapeMode::Both => blend_px(&mut eb.px[idx..idx + 4], f),
                        _ => {}
                    }
                }
            }
            assert_eq!(ea, eb, "ellipse_shape span mismatch mode={mode:?}");
        }
    }

    #[test]
    fn png_bytes_roundtrip() {
        let mut r = Raster::transparent(4, 3);
        r.set(1, 1, [10, 20, 30, 128]);
        let bytes = encode_png(r).unwrap();
        let back = decode_bytes(&bytes).unwrap();
        assert_eq!((back.w, back.h), (4, 3));
        let c = back.get(1, 1).unwrap();
        assert_eq!(c[3], 128);
        assert!((c[0] as i32 - 10).abs() <= 1);
    }
}
