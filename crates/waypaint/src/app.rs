//! Waypaint document/UI model: menus, toolbar, Tools/Colors/
//! Layers/History panels, canvas interaction and dialogs, drawn
//! with the shared `waygui` widgets over `waypaint-core` pixels.
//!
//! Paint.NET layout being cloned (minimal): menu bar + toolbar on
//! top, Tools window left, canvas centre, Colors/Layers/History
//! windows right, status bar bottom. One document (no image tabs),
//! layers and unlimited-feeling history included, no effects.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::OnceLock;

use waygui::{
    CursorKind, FieldOutcome, FontKind, MenuDef, MenuHit, MenuItem, Rect, Ui, UiState,
    PALETTE_DARK, PALETTE_LIGHT,
};
use waypaint_core::{
    alpha_lut, blend_over, blend_row_lut, ellipse_shape, flood_fill, rect_shape, scale_alpha,
    stamp, stamp_erase, trim_transparent, Color, Document, IRect, Raster, ShapeMode, TRANSPARENT,
    WHITE,
};
use xkbcommon::xkb::keysyms::*;

use crate::App;

const TITLE_H: f64 = 30.0;
const MENU_H: f64 = 26.0;
const TOOLBAR_H: f64 = 38.0;
const STATUS_H: f64 = 26.0;
const TOOLS_W: f64 = 104.0;
const RIGHT_W: f64 = 252.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    Select,
    Brush,
    Pencil,
    Eraser,
    Fill,
    Picker,
    Line,
    Rectangle,
    Ellipse,
    Text,
    Zoom,
    MoveLayer,
}

impl Tool {
    pub fn label(self) -> &'static str {
        match self {
            Tool::Select => "Select",
            Tool::Brush => "Brush",
            Tool::Pencil => "Pencil",
            Tool::Eraser => "Eraser",
            Tool::Fill => "Fill",
            Tool::Picker => "Picker",
            Tool::Line => "Line",
            Tool::Rectangle => "Rectangle",
            Tool::Ellipse => "Ellipse",
            Tool::Text => "Text",
            Tool::Zoom => "Zoom",
            Tool::MoveLayer => "Move Layer",
        }
    }
    pub fn hint(self) -> &'static str {
        match self {
            Tool::Select => "Drag on the canvas to select. Image > Crop to Selection crops to it.",
            Tool::Brush => "Drag to paint with the primary colour. [ ] changes brush size.",
            Tool::Pencil => "Drag to draw 1px lines with the primary colour.",
            Tool::Eraser => "Drag to erase to transparency.",
            Tool::Fill => "Click a region to fill it with the primary colour.",
            Tool::Picker => "Click to pick a colour (Shift-click: secondary).",
            Tool::Line => "Drag to draw a straight line.",
            Tool::Rectangle => "Drag to draw a rectangle (fill = tool bar setting).",
            Tool::Ellipse => "Drag to draw an ellipse (fill = tool bar setting).",
            Tool::Text => "Click or drag on the canvas, then type. Enter: new line; click away or switch tool: finish; Esc: cancel.",
            Tool::Zoom => "Click to zoom in; right-click to zoom out. Ctrl+wheel zooms too.",
            Tool::MoveLayer => "Drag to move the active layer's pixels.",
        }
    }
    /// Stable widget ids for the Tools panel (no per-frame format!).
    pub fn id(self) -> &'static str {
        match self {
            Tool::Select => "tool-select",
            Tool::Brush => "tool-brush",
            Tool::Pencil => "tool-pencil",
            Tool::Eraser => "tool-eraser",
            Tool::Fill => "tool-fill",
            Tool::Picker => "tool-picker",
            Tool::Line => "tool-line",
            Tool::Rectangle => "tool-rectangle",
            Tool::Ellipse => "tool-ellipse",
            Tool::Text => "tool-text",
            Tool::Zoom => "tool-zoom",
            Tool::MoveLayer => "tool-move-layer",
        }
    }
    pub const ALL: [Tool; 12] = [
        Tool::Select,
        Tool::Brush,
        Tool::Pencil,
        Tool::Eraser,
        Tool::Fill,
        Tool::Picker,
        Tool::Line,
        Tool::Rectangle,
        Tool::Ellipse,
        Tool::Text,
        Tool::Zoom,
        Tool::MoveLayer,
    ];
}

#[derive(Clone)]
pub enum Pending {
    Exit,
    New,
    OpenPath(PathBuf),
}

pub enum Dialog {
    New {
        w: String,
        h: String,
        bg: String,
        /// Trimmed size of the clipboard image when the dialog was
        /// opened (enables the "Clipboard (W × H)" preset).
        clipboard: Option<(u32, u32)>,
    },
    Resize {
        w: String,
        h: String,
    },
    ColorPicker {
        target_primary: bool,
        alpha: u8,
        h: f64,
        s: f64,
        v: f64,
        hue_s: String,
        sat_s: String,
        val_s: String,
        r_s: String,
        g_s: String,
        b_s: String,
        hex_s: String,
        dragging: bool,
    },
    About,
    Message(String),
    Confirm {
        text: String,
        pending: Pending,
    },
    /// Oversized paste prompt (Photoshop keeps the canvas size;
    /// we ask, and offer Paint.NET-style expansion): carries the
    /// trimmed raster and its centred placement rect.
    ExpandPaste {
        raster: Raster,
        placed: IRect,
        src_w: u32,
        src_h: u32,
    },
}

#[derive(Clone, Copy)]
pub enum Drag {
    Stroke {
        last: (i32, i32),
        erase: bool,
    },
    Shape {
        start: (i32, i32),
        cur: (i32, i32),
    },
    Select {
        start: (i32, i32),
    },
    Pan {
        start_ptr: (f64, f64),
        start_pan: (f64, f64),
    },
    Move {
        start: (i32, i32),
    },
}

/// Inline text-tool edit: anchor (top-left, canvas coords), the
/// opposite box corner from the placing drag, and the typed text
/// (`\n` separated). Previewed live; committed as one undo step.
#[derive(Clone)]
pub struct TextEdit {
    pub start: (i32, i32),
    pub cur: (i32, i32),
    pub text: String,
}

#[derive(Clone)]
enum Action {
    New,
    Open,
    Save,
    SaveAs,
    Exit,
    Undo,
    Redo,
    Copy,
    Paste,
    CropToSelection,
    ClearSelection,
    Resize,
    FlipHorizontal,
    FlipVertical,
    Rotate90,
    AddLayer,
    DuplicateLayer,
    DeleteLayer,
    MergeDown,
    ZoomIn,
    ZoomOut,
    Zoom100,
    ZoomFit,
    ToggleDark,
    About,
    OpenColorPicker,
    NewConfirm {
        w: String,
        h: String,
        bg: String,
    },
    ResizeConfirm {
        w: String,
        h: String,
    },
    // Carry the pending action: by the time actions run after the
    // frame, the (press-activated) dialog is already closed and
    // self.dialog no longer holds it.
    PasteExpand {
        raster: Raster,
        placed: IRect,
        src_w: u32,
        src_h: u32,
        expand: bool,
    },
    ConfirmSave(Pending),
    ConfirmDiscard(Pending),
    ConfirmCancel,
}

/// Decode a `text/uri-list` drop (file:// lines, %XX unescaped).
pub fn parse_uri_list(text: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(rest) = line.strip_prefix("file://") else {
            continue;
        };
        let path = rest.strip_prefix("localhost").unwrap_or(rest);
        let bytes = path.as_bytes();
        let mut decoded: Vec<u8> = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' && i + 2 < bytes.len() {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    decoded.push(v);
                    i += 3;
                    continue;
                }
            }
            decoded.push(bytes[i]);
            i += 1;
        }
        out.push(PathBuf::from(
            String::from_utf8_lossy(&decoded).into_owned(),
        ));
    }
    out
}

/// Straight RGBA pixels -> premultiplied cairo ARgb32 surface.
/// Rewrite `region` of the cached composite cairo surface directly
/// from the document layers (straight RGBA -> premultiplied ARgb32).
/// Row-sliced per visible layer: used for dirty-region updates
/// (strokes, clear selection, visibility/opacity changes). The old
/// per-pixel `composite_pixel` loop over the layer stack took
/// ~220-280ms for a full 4K canvas.
fn composite_region_to_surface(
    doc: &Document,
    surf: &mut cairo::ImageSurface,
    region: (i32, i32, i32, i32),
) {
    let x0 = region.0.max(0);
    let y0 = region.1.max(0);
    let x1 = region.2.min(doc.w as i32);
    let y1 = region.3.min(doc.h as i32);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let cols = (x1 - x0) as usize;
    let stride = surf.stride().max(0) as usize;
    let luts: Vec<Option<[u8; 256]>> = doc
        .layers
        .iter()
        .map(|l| {
            if l.opacity >= 1.0 {
                None
            } else {
                Some(alpha_lut(l.opacity))
            }
        })
        .collect();
    {
        let Ok(mut data) = surf.data() else { return };
        let d: &mut [u8] = &mut data;
        let mut acc = vec![0u8; cols * 4];
        for y in y0..y1 {
            acc.fill(0);
            for (li, layer) in doc.layers.iter().enumerate() {
                if !layer.visible {
                    continue;
                }
                let ly = y - layer.oy;
                if ly < 0 || ly as u32 >= layer.raster.h {
                    continue;
                }
                let lx0 = layer.ox.max(x0);
                let lx1 = (layer.ox + layer.raster.w as i32).min(x1);
                if lx1 <= lx0 {
                    continue;
                }
                let sx0 = (lx0 - layer.ox) as usize;
                let n = (lx1 - lx0) as usize;
                let row_off = (ly as usize * layer.raster.w as usize + sx0) * 4;
                let srow = &layer.raster.px[row_off..row_off + n * 4];
                let dst_off = (lx0 - x0) as usize * 4;
                let arow = &mut acc[dst_off..dst_off + n * 4];
                blend_row_lut(arow, srow, luts[li].as_ref());
            }
            let di = y as usize * stride + x0 as usize * 4;
            let drow = &mut d[di..di + cols * 4];
            for (dst, src) in drow.chunks_exact_mut(4).zip(acc.chunks_exact(4)) {
                let a = src[3] as u32;
                if a == 0 {
                    dst.fill(0);
                } else if a == 255 {
                    dst[0] = src[2];
                    dst[1] = src[1];
                    dst[2] = src[0];
                    dst[3] = 255;
                } else {
                    dst[0] = premul(src[2], a);
                    dst[1] = premul(src[1], a);
                    dst[2] = premul(src[0], a);
                    dst[3] = src[3];
                }
            }
        }
    }
    surf.mark_dirty();
}

/// Premultiply a channel by alpha/255 without division
/// (fast round-to-nearest div255; matches the old truncating
/// result within 1).
#[inline]
fn premul(c: u8, a: u32) -> u8 {
    if a == 255 {
        return c;
    }
    if a == 0 {
        return 0;
    }
    let q = c as u32 * a + 128;
    ((q + (q >> 8)) >> 8) as u8
}

fn raster_to_surface(r: &Raster) -> cairo::ImageSurface {
    let w = r.w.max(1) as i32;
    let h = r.h.max(1) as i32;
    let mut surf = cairo::ImageSurface::create(cairo::Format::ARgb32, w, h).expect("cairo surface");
    let stride = surf.stride().max(0) as usize;
    if let Ok(mut data) = surf.data() {
        let d: &mut [u8] = &mut data;
        let row_bytes = r.w as usize * 4;
        for y in 0..r.h as usize {
            let src_row = &r.px[y * row_bytes..(y + 1) * row_bytes];
            let dst_row = &mut d[y * stride..y * stride + row_bytes];
            for (dst, src) in dst_row.chunks_exact_mut(4).zip(src_row.chunks_exact(4)) {
                let a = src[3] as u32;
                if a == 255 {
                    dst[0] = src[2];
                    dst[1] = src[1];
                    dst[2] = src[0];
                    dst[3] = 255;
                } else if a > 0 {
                    dst[0] = premul(src[2], a);
                    dst[1] = premul(src[1], a);
                    dst[2] = premul(src[0], a);
                    dst[3] = src[3];
                } else {
                    dst.fill(0);
                }
            }
        }
    }
    surf.mark_dirty();
    surf
}

/// Button that fires on mouse-down (like menu items), for modal
/// dialogs: release-activated buttons make OK/Cancel feel laggy
/// (the box only closes after press+release+frame). Draws the
/// standard button face; `enabled` mirrors `Ui::button`'s shape.
fn press_button(ui: &mut Ui, id: &str, r: Rect, label: &str, enabled: bool) -> bool {
    press_button_styled(ui, id, r, label, enabled, None)
}

fn press_button_styled(
    ui: &mut Ui,
    id: &str,
    r: Rect,
    label: &str,
    _enabled: bool,
    border: Option<waygui::Rgb>,
) -> bool {
    let hit = ui.pressed(id, r);
    let bg = if ui.hovered(r) {
        ui.st.palette.button_hover
    } else {
        ui.st.palette.button
    };
    ui.fill_rrect(r, 4.0, bg);
    match border {
        // GIMP-style default-button highlight (orange edge).
        Some(c) => ui.stroke_rrect(r, 4.0, c, 2.0),
        None => ui.stroke_rrect(r, 4.0, ui.st.palette.border, 1.0),
    }
    let tw = ui.measure(label, FontKind::Sans, 13.0);
    ui.text(
        r.x + (r.w - tw) / 2.0,
        ui.line_top(r, 13.0),
        label,
        FontKind::Sans,
        13.0,
        ui.st.palette.text,
    );
    hit
}

/// Word-wrap `text` to lines of at most `max` chars (per paragraph,
/// split on '\n'); over-long words are hard-split on a char
/// boundary. For dialog message text (error paths can be long).
fn wrap_lines(text: &str, max: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for para in text.split('\n') {
        let mut line = String::new();
        for word in para.split_whitespace() {
            if line.is_empty() {
                line = word.to_string();
            } else if line.len() + 1 + word.len() <= max {
                line.push(' ');
                line.push_str(word);
            } else {
                out.push(std::mem::take(&mut line));
                line = word.to_string();
            }
            while line.len() > max {
                let mut cut = max;
                while cut > 0 && !line.is_char_boundary(cut) {
                    cut -= 1;
                }
                out.push(line[..cut].to_string());
                line = line[cut..].to_string();
            }
        }
        out.push(line);
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

/// HSV (h: 0..360, s/v: 0..1) -> RGB floats 0..1.
fn hsv_to_rgb(h: f64, s: f64, v: f64) -> (f64, f64, f64) {
    let h = h.rem_euclid(360.0);
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r, g, b) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    (r + m, g + m, b + m)
}

fn hsv_to_color(h: f64, s: f64, v: f64, a: u8) -> Color {
    let (r, g, b) = hsv_to_rgb(h, s, v);
    [
        (r * 255.0).round() as u8,
        (g * 255.0).round() as u8,
        (b * 255.0).round() as u8,
        a,
    ]
}

/// RGB8 -> HSV (h: 0..360, s/v: 0..1).
fn rgb_to_hsv(c: Color) -> (f64, f64, f64) {
    let (r, g, b) = (
        c[0] as f64 / 255.0,
        c[1] as f64 / 255.0,
        c[2] as f64 / 255.0,
    );
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d <= f64::EPSILON {
        0.0
    } else if max == r {
        (60.0 * ((g - b) / d) + 360.0) % 360.0
    } else if max == g {
        60.0 * ((b - r) / d) + 120.0
    } else {
        60.0 * ((r - g) / d) + 240.0
    };
    let s = if max <= f64::EPSILON { 0.0 } else { d / max };
    (h, s, max)
}

/// Refresh a picker dialog's field strings from (h, s, v), leaving
/// the focused field's typed text alone.
#[allow(clippy::too_many_arguments)]
fn sync_picker_fields(
    h: f64,
    s: f64,
    v: f64,
    hue_s: &mut String,
    sat_s: &mut String,
    val_s: &mut String,
    r_s: &mut String,
    g_s: &mut String,
    b_s: &mut String,
    hex_s: &mut String,
    focus: Option<&str>,
) {
    let c = hsv_to_color(h, s, v, 255);
    if focus != Some("pk-hue") {
        *hue_s = format!("{}", h.round() as i32);
    }
    if focus != Some("pk-sat") {
        *sat_s = format!("{}", (s * 100.0).round() as i32);
    }
    if focus != Some("pk-val") {
        *val_s = format!("{}", (v * 100.0).round() as i32);
    }
    if focus != Some("pk-r") {
        *r_s = c[0].to_string();
    }
    if focus != Some("pk-g") {
        *g_s = c[1].to_string();
    }
    if focus != Some("pk-b") {
        *b_s = c[2].to_string();
    }
    if focus != Some("pk-hex") {
        *hex_s = format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2]);
    }
}

/// Pointer position over the picker wheel: inside the HSV
/// triangle it sets saturation/value (barycentric: weights are
/// hue/white/black contributions, V = hue+white weights,
/// S = hue/(hue+white)); elsewhere it sets hue from the angle
/// around the centre.
fn picker_pointer(
    h: &mut f64,
    s: &mut f64,
    v: &mut f64,
    cx: f64,
    cy: f64,
    tri: [(f64, f64); 3],
    px: f64,
    py: f64,
) {
    let (ax, ay) = tri[0];
    let (bx, by) = tri[1];
    let (cx2, cy2) = tri[2];
    let den = (by - cy2) * (ax - cx2) + (cx2 - bx) * (ay - cy2);
    if den.abs() > f64::EPSILON {
        let wa = ((by - cy2) * (px - cx2) + (cx2 - bx) * (py - cy2)) / den;
        let wb = ((cy2 - ay) * (px - cx2) + (ax - cx2) * (py - cy2)) / den;
        let wc = 1.0 - wa - wb;
        if wa >= -0.02 && wb >= -0.02 && wc >= -0.02 {
            let hue_w = wb.clamp(0.0, 1.0);
            let white_w = wc.clamp(0.0, 1.0);
            let vv = (hue_w + white_w).clamp(0.0, 1.0);
            *v = vv;
            *s = if vv > 1e-6 {
                (hue_w / vv).clamp(0.0, 1.0)
            } else {
                0.0
            };
            return;
        }
    }
    let (dx, dy) = (px - cx, py - cy);
    if (dx * dx + dy * dy).sqrt() > 12.0 {
        *h = (-dy).atan2(dx).to_degrees().rem_euclid(360.0);
    }
}

/// Label + text field + up/down spinner triangles for one picker
/// row. Returns (outcome, up_pressed, down_pressed); spinners are
/// press-activated.
fn picker_field(
    ui: &mut Ui,
    x: f64,
    y: f64,
    label: &str,
    id: &str,
    val: &mut String,
) -> (FieldOutcome, bool, bool) {
    ui.text(
        x,
        ui.line_top(Rect::new(x, y, 68.0, 24.0), 13.0),
        label,
        FontKind::Sans,
        13.0,
        ui.st.palette.text,
    );
    let out = ui.text_field(id, Rect::new(x + 72.0, y, 54.0, 24.0), val, true);
    let sx = x + 130.0;
    let (up_r, down_r) = (
        Rect::new(sx, y, 16.0, 11.0),
        Rect::new(sx, y + 13.0, 16.0, 11.0),
    );
    let up_hit = ui.pressed(&format!("{id}-up"), up_r);
    let down_hit = ui.pressed(&format!("{id}-down"), down_r);
    for (r, up) in [(up_r, true), (down_r, false)] {
        ui.fill_rrect(r, 2.0, ui.st.palette.button);
        ui.stroke_rrect(r, 2.0, ui.st.palette.border, 1.0);
        let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        let c = ui.st.palette.text;
        ui.ctx.set_source_rgb(c.0, c.1, c.2);
        ui.ctx.new_path();
        if up {
            ui.ctx.move_to(cx - 4.0, cy + 2.0);
            ui.ctx.line_to(cx + 4.0, cy + 2.0);
            ui.ctx.line_to(cx, cy - 3.0);
        } else {
            ui.ctx.move_to(cx - 4.0, cy - 2.0);
            ui.ctx.line_to(cx + 4.0, cy - 2.0);
            ui.ctx.line_to(cx, cy + 3.0);
        }
        ui.ctx.close_path();
        let _ = ui.ctx.fill();
    }
    (out, up_hit, down_hit)
}

/// 44x27 thumbnail surface for the Layers panel, sampled (nearest)
/// from the raster. Layer surfaces are only ever drawn at thumb
/// size, so keeping full-resolution copies per layer (8M px
/// conversions on a 4K canvas) was pure waste.
fn raster_to_thumb(r: &Raster) -> cairo::ImageSurface {
    let (tw, th) = (44i32, 27i32);
    let mut surf =
        cairo::ImageSurface::create(cairo::Format::ARgb32, tw, th).expect("cairo surface");
    let stride = surf.stride().max(0) as usize;
    if r.w > 0 && r.h > 0 {
        if let Ok(mut data) = surf.data() {
            let d: &mut [u8] = &mut data;
            for ty in 0..th as usize {
                let sy = ((ty * r.h as usize) / th as usize).min(r.h as usize - 1);
                for tx in 0..tw as usize {
                    let sx = ((tx * r.w as usize) / tw as usize).min(r.w as usize - 1);
                    let c = r.get(sx as i32, sy as i32).unwrap_or(TRANSPARENT);
                    let a = c[3] as u32;
                    let di = ty * stride + tx * 4;
                    if di + 3 < d.len() {
                        d[di] = premul(c[2], a);
                        d[di + 1] = premul(c[1], a);
                        d[di + 2] = premul(c[0], a);
                        d[di + 3] = c[3];
                    }
                }
            }
        }
    }
    surf.mark_dirty();
    surf
}

/// Paint a surface at (x, y) scaled by `zoom`, clipped to
/// `clip` (the canvas viewport).
fn paint_surface_clipped(
    ctx: &cairo::Context,
    surf: &cairo::ImageSurface,
    clip: Rect,
    x: f64,
    y: f64,
    zoom: f64,
) {
    // Only paint the intersection of the viewport clip and the
    // image's on-screen rect: `paint()` with an EXTEND_NONE pattern
    // otherwise blends over the entire canvas viewport every frame.
    let dest = Rect::new(
        x,
        y,
        surf.width().max(1) as f64 * zoom,
        surf.height().max(1) as f64 * zoom,
    );
    let c = intersect_rect(clip, dest);
    if c.w <= 0.0 || c.h <= 0.0 {
        return;
    }
    let _ = ctx.save();
    ctx.rectangle(c.x, c.y, c.w, c.h);
    let _ = ctx.clip();
    ctx.translate(x, y);
    ctx.scale(zoom, zoom);
    let pat = cairo::SurfacePattern::create(surf);
    pat.set_filter(cairo::Filter::Nearest);
    let _ = ctx.set_source(&pat);
    ctx.rectangle(
        0.0,
        0.0,
        surf.width().max(1) as f64,
        surf.height().max(1) as f64,
    );
    let _ = ctx.fill();
    let _ = ctx.restore();
}

thread_local! {
    static PICKER_RING: std::cell::RefCell<Option<cairo::ImageSurface>> =
        const { std::cell::RefCell::new(None) };
    static PICKER_TRI: std::cell::RefCell<Option<(u64, cairo::ImageSurface)>> =
        const { std::cell::RefCell::new(None) };
}

fn render_hue_triangle(ctx: &cairo::Context, tri: [(f64, f64); 3], h: f64) {
    let hue_rgb = hsv_to_rgb(h, 1.0, 1.0);
    let n = 32i32;
    let pt = |i: i32, j: i32| -> (f64, f64) {
        (
            tri[0].0
                + (tri[1].0 - tri[0].0) * i as f64 / n as f64
                + (tri[2].0 - tri[0].0) * j as f64 / n as f64,
            tri[0].1
                + (tri[1].1 - tri[0].1) * i as f64 / n as f64
                + (tri[2].1 - tri[0].1) * j as f64 / n as f64,
        )
    };
    let wgt = |i: i32, j: i32| -> (f64, f64) {
        // (hue, white) weights at centroid; black weight contributes nothing.
        let nn = n as f64;
        (i as f64 / nn, j as f64 / nn)
    };
    let _ = ctx.save();
    ctx.new_path();
    ctx.move_to(tri[0].0, tri[0].1);
    ctx.line_to(tri[1].0, tri[1].1);
    ctx.line_to(tri[2].0, tri[2].1);
    ctx.close_path();
    let _ = ctx.clip();
    for i in 0..n {
        for j in 0..(n - i) {
            let cells: &[[(i32, i32); 3]] = if i + j + 1 < n {
                &[
                    [(i, j), (i + 1, j), (i, j + 1)],
                    [(i + 1, j), (i + 1, j + 1), (i, j + 1)],
                ]
            } else {
                &[[(i, j), (i + 1, j), (i, j + 1)]]
            };
            for pts in cells {
                let (mut wh, mut ww) = (0.0, 0.0);
                for &(i, j) in pts {
                    let (hh, w) = wgt(i, j);
                    wh += hh / 3.0;
                    ww += w / 3.0;
                }
                ctx.set_source_rgb(
                    wh * hue_rgb.0 + ww,
                    wh * hue_rgb.1 + ww,
                    wh * hue_rgb.2 + ww,
                );
                ctx.new_path();
                let (x0, y0) = pt(pts[0].0, pts[0].1);
                ctx.move_to(x0, y0);
                for &(i, j) in &pts[1..] {
                    let (x, y) = pt(i, j);
                    ctx.line_to(x, y);
                }
                ctx.close_path();
                let _ = ctx.fill();
            }
        }
    }
    let _ = ctx.restore();
}

/// 184x184 cached hue ring (drawn once per thread instead of 180
/// annular sector fills on every picker frame).
fn picker_ring_surface() -> cairo::ImageSurface {
    PICKER_RING.with(|cell| {
        if let Some(s) = cell.borrow().as_ref() {
            return s.clone();
        }
        let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 184, 184).unwrap();
        {
            let ctx = cairo::Context::new(&surf).unwrap();
            let (cx, cy, r_out, r_in) = (92.0, 92.0, 84.0, 66.0);
            for d in 0..180 {
                let hd = d as f64 * 2.0;
                let col = hsv_to_color(hd + 1.0, 1.0, 1.0, 255);
                ctx.set_source_rgb(
                    col[0] as f64 / 255.0,
                    col[1] as f64 / 255.0,
                    col[2] as f64 / 255.0,
                );
                let (a0, a1) = (-(hd + 2.0).to_radians(), -hd.to_radians());
                ctx.new_path();
                ctx.arc(cx, cy, r_out, a0, a1);
                ctx.arc_negative(cx, cy, r_in, a1, a0);
                ctx.close_path();
                let _ = ctx.fill();
            }
        }
        surf.mark_dirty();
        cell.borrow_mut().replace(surf.clone());
        surf
    })
}

/// 184x184 HSV gradient triangle for hue `h`, rebuilt only when the
/// hue changes (instead of 1,024 path fills on every mouse move).
fn picker_tri_surface(h: f64, r: [(f64, f64); 3]) -> cairo::ImageSurface {
    let key = h.to_bits();
    PICKER_TRI.with(|cell| {
        if let Some((k, s)) = cell.borrow().as_ref() {
            if *k == key {
                return s.clone();
            }
        }
        let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 184, 184).unwrap();
        {
            let ctx = cairo::Context::new(&surf).unwrap();
            render_hue_triangle(&ctx, r, h);
        }
        surf.mark_dirty();
        cell.borrow_mut().replace((key, surf.clone()));
        surf
    })
}

fn panel_header(ui: &Ui, rect: Rect, text: &str) {
    ui.fill(
        Rect::new(rect.x, rect.y, rect.w, 24.0),
        ui.st.palette.button,
    );
    ui.hline(rect.x, rect.right(), rect.y + 23.5, ui.st.palette.border);
    ui.text(
        rect.x + 8.0,
        ui.line_top(Rect::new(rect.x, rect.y, rect.w, 24.0), 12.0),
        text,
        FontKind::SansBold,
        12.0,
        ui.st.palette.text,
    );
}

const BRUSH_SIZES: [&str; 12] = [
    "1", "2", "3", "4", "6", "8", "12", "16", "24", "32", "48", "64",
];

const TEXT_SIZES: [&str; 11] = [
    "10", "12", "14", "18", "24", "32", "40", "48", "64", "96", "128",
];

/// Standard new-image presets (alternative to the clipboard size).
const NEW_PRESETS: [(u32, u32, &str); 9] = [
    (640, 480, "640 × 480"),
    (800, 600, "800 × 600"),
    (1024, 768, "1024 × 768"),
    (1280, 720, "1280 × 720 (HD)"),
    (1920, 1080, "1920 × 1080 (Full HD)"),
    (2560, 1440, "2560 × 1440 (QHD)"),
    (3840, 2160, "3840 × 2160 (4K UHD)"),
    (1080, 1080, "1080 × 1080 (Square)"),
    (1080, 1920, "1080 × 1920 (Portrait)"),
];

fn new_size_options(clipboard: Option<(u32, u32)>) -> Vec<String> {
    let mut opts = Vec::with_capacity(NEW_PRESETS.len() + 1);
    if let Some((cw, ch)) = clipboard {
        opts.push(format!("Clipboard ({cw} × {ch})"));
    }
    for (_, _, label) in NEW_PRESETS {
        opts.push(label.to_string());
    }
    opts
}

fn new_size_option_dims(clipboard: Option<(u32, u32)>, idx: usize) -> Option<(u32, u32)> {
    let offset = usize::from(clipboard.is_some());
    if clipboard.is_some() && idx == 0 {
        return clipboard;
    }
    NEW_PRESETS
        .get(idx.saturating_sub(offset))
        .map(|(w, h, _)| (*w, *h))
}

fn new_size_current_label(clipboard: Option<(u32, u32)>, w: &str, h: &str) -> String {
    let cw = w.trim().parse::<u32>().ok();
    let ch = h.trim().parse::<u32>().ok();
    if let (Some(cw), Some(ch), Some((kw, kh))) = (cw, ch, clipboard) {
        if cw == kw && ch == kh {
            return format!("Clipboard ({kw} × {kh})");
        }
    }
    if let (Some(cw), Some(ch)) = (cw, ch) {
        if let Some((_, _, label)) = NEW_PRESETS
            .iter()
            .find(|(pw, ph, _)| *pw == cw && *ph == ch)
        {
            return (*label).to_string();
        }
        return format!("Custom ({cw} × {ch})");
    }
    "Custom".to_string()
}

const RGBA_IDS: [&str; 4] = ["rgba-0", "rgba-1", "rgba-2", "rgba-3"];
const LAYER_BTN_IDS: [&str; 4] = ["layer-btn-0", "layer-btn-1", "layer-btn-2", "layer-btn-3"];

fn text_size_opts() -> &'static [String] {
    static OPTS: OnceLock<Vec<String>> = OnceLock::new();
    OPTS.get_or_init(|| TEXT_SIZES.iter().map(|s| s.to_string()).collect())
}

fn brush_size_opts() -> &'static [String] {
    static OPTS: OnceLock<Vec<String>> = OnceLock::new();
    OPTS.get_or_init(|| BRUSH_SIZES.iter().map(|s| s.to_string()).collect())
}

fn shape_opts() -> &'static [String] {
    static OPTS: OnceLock<Vec<String>> = OnceLock::new();
    OPTS.get_or_init(|| {
        vec![
            "Outline".to_string(),
            "Filled".to_string(),
            "Outline + Fill".to_string(),
        ]
    })
}

fn palette_ids() -> &'static [String] {
    static IDS: OnceLock<Vec<String>> = OnceLock::new();
    IDS.get_or_init(|| (0..PALETTE.len()).map(|i| format!("pal-{i}")).collect())
}

const PALETTE: [Color; 32] = [
    [0, 0, 0, 255],
    [64, 64, 64, 255],
    [128, 128, 128, 255],
    [192, 192, 192, 255],
    [255, 255, 255, 255],
    [255, 0, 0, 255],
    [255, 128, 0, 255],
    [255, 255, 0, 255],
    [128, 255, 0, 255],
    [0, 255, 0, 255],
    [0, 255, 128, 255],
    [0, 255, 255, 255],
    [0, 128, 255, 255],
    [0, 0, 255, 255],
    [128, 0, 255, 255],
    [255, 0, 255, 255],
    [128, 0, 0, 255],
    [128, 64, 0, 255],
    [128, 128, 0, 255],
    [0, 128, 0, 255],
    [0, 128, 128, 255],
    [0, 0, 128, 255],
    [64, 0, 128, 255],
    [128, 0, 64, 255],
    [192, 128, 64, 255],
    [255, 192, 128, 255],
    [255, 128, 192, 255],
    [192, 192, 255, 255],
    [160, 200, 255, 255],
    [160, 255, 200, 255],
    [255, 255, 160, 255],
    [255, 200, 160, 255],
];

impl App {
    // ---- view helpers ----

    pub fn fit_to_window(&mut self) {
        let r = self.canvas_rect;
        if r.w < 10.0 || r.h < 10.0 {
            return;
        }
        let zx = (r.w - 32.0) / self.doc.w.max(1) as f64;
        let zy = (r.h - 32.0) / self.doc.h.max(1) as f64;
        self.zoom = zx.min(zy).clamp(0.01, 64.0);
        self.pan = (
            (r.w - self.doc.w as f64 * self.zoom) / 2.0,
            (r.h - self.doc.h as f64 * self.zoom) / 2.0,
        );
    }

    /// Centre the image in the canvas viewport at `zoom`
    /// (pan goes negative when the image is larger than the view).
    fn center_view(&mut self, zoom: f64) {
        self.zoom = zoom.clamp(0.01, 64.0);
        let r = self.canvas_rect;
        if r.w > 0.0 && r.h > 0.0 {
            self.pan = (
                (r.w - self.doc.w as f64 * self.zoom) / 2.0,
                (r.h - self.doc.h as f64 * self.zoom) / 2.0,
            );
        } else {
            self.pan = (0.0, 0.0);
        }
    }

    /// Logical zoom at which 1 image pixel maps to exactly 1
    /// device pixel (1/output scale). This is what "100%" means
    /// here: at 200% display scaling a 4K image at logical 100%
    /// would span 8K device pixels.
    fn device_zoom(&self) -> f64 {
        1.0 / self.scale.max(1) as f64
    }

    /// Displayed zoom percentage (device pixels, see `device_zoom`).
    fn zoom_percent(&self) -> i32 {
        (self.zoom * self.scale.max(1) as f64 * 100.0).round() as i32
    }

    /// Device-pixel 100% zoom, image centred in the viewport
    /// (used after cropping).
    fn zoom_100_centered(&mut self) {
        let z = self.device_zoom();
        self.center_view(z);
    }

    fn img_origin(&self) -> (f64, f64) {
        (
            self.canvas_rect.x + self.pan.0,
            self.canvas_rect.y + self.pan.1,
        )
    }

    fn screen_to_img(&self, x: f64, y: f64) -> (i32, i32) {
        let (ox, oy) = self.img_origin();
        (
            ((x - ox) / self.zoom).floor() as i32,
            ((y - oy) / self.zoom).floor() as i32,
        )
    }

    pub fn zoom_at_pointer(&mut self, x: f64, y: f64, factor: f64) {
        if self.canvas_rect.w <= 0.0 {
            return;
        }
        let (ox, oy) = self.img_origin();
        // Exact (fractional) image point under the cursor so it stays
        // stationary; the old floor-to-pixel version drifted by up to
        // a pixel per zoom step (and had leftover dead arithmetic).
        let ix = (x - ox) / self.zoom;
        let iy = (y - oy) / self.zoom;
        let nz = (self.zoom * factor).clamp(0.01, 64.0);
        self.pan.0 = x - self.canvas_rect.x - ix * nz;
        self.pan.1 = y - self.canvas_rect.y - iy * nz;
        self.zoom = nz;
        self.mark_dirty();
    }

    fn zoom_center(&mut self, factor: f64) {
        let r = self.canvas_rect;
        self.zoom_at_pointer(r.x + r.w / 2.0, r.y + r.h / 2.0, factor);
    }

    fn reset_view_after_doc_change(&mut self) {
        self.selection = None;
        self.text_edit = None;
        self.drag = None;
        self.drag_orig = None;
        self.drag_below = None;
        self.drag_surface = None;
        self.history_seen = -1;
        self.layers_scroll = 0.0;
        self.history_scroll = 0.0;
        self.surfaces_dirty = true;
        self.fit_to_window();
        self.mark_dirty();
    }

    pub fn set_tool(&mut self, t: Tool) {
        if t != Tool::Text {
            self.commit_text_edit();
        }
        if t != Tool::Picker {
            self.prev_tool = t;
        }
        self.tool = t;
        self.drag = None;
        self.drag_orig = None;
        self.drag_below = None;
        self.drag_surface = None;
    }

    fn active_color(&self) -> Color {
        if self.color_target_primary {
            self.primary
        } else {
            self.secondary
        }
    }

    fn set_active_color(&mut self, c: Color) {
        if self.color_target_primary {
            self.primary = c;
        } else {
            self.secondary = c;
        }
    }

    fn write_window_title(&self, out: &mut String) {
        out.clear();
        if self.doc.dirty {
            out.push('*');
        }
        if let Some(name) = self
            .doc
            .path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy())
        {
            out.push_str(&name);
        } else {
            out.push_str("untitled");
        }
        out.push_str(" - Waypaint");
    }

    fn ensure_surfaces(&mut self) {
        let size_mismatch = match &self.composite_surface {
            Some(s) => {
                s.width() != self.doc.w.max(1) as i32 || s.height() != self.doc.h.max(1) as i32
            }
            None => true,
        };
        let layers_ok = self.layer_surfaces.len() == self.doc.layers.len()
            && self.layer_surfaces.iter().all(|s| s.is_some());
        if self.surfaces_dirty || size_mismatch || !layers_ok {
            // Full rebuild (open/undo/structural changes): one-off cost.
            self.composite_surface = Some(raster_to_surface(&self.doc.composite()));
            self.layer_surfaces = self
                .doc
                .layers
                .iter()
                .map(|l| Some(raster_to_thumb(&l.raster)))
                .collect();
            self.surfaces_dirty = false;
            self.dirty_region = None;
            return;
        }
        if let Some(region) = self.dirty_region.take() {
            self.update_region_surfaces(region);
        }
    }

    /// Accumulate changed image pixels (a stroke segment) so the
    /// next frame only rewrites that region of the cached surfaces.
    fn mark_region_dirty(&mut self, region: (i32, i32, i32, i32)) {
        self.dirty_region = Some(match self.dirty_region {
            Some((x0, y0, x1, y1)) => (
                x0.min(region.0),
                y0.min(region.1),
                x1.max(region.2),
                y1.max(region.3),
            ),
            None => region,
        });
        // No App::mark_dirty here: canvas_pointer runs before
        // ensure_surfaces in draw_canvas, so the changed region is
        // painted in this same frame. Callers outside a frame
        // (keyboard/actions) mark dirty themselves.
    }

    fn update_region_surfaces(&mut self, region: (i32, i32, i32, i32)) {
        let x0 = region.0.max(0);
        let y0 = region.1.max(0);
        let x1 = region.2.min(self.doc.w as i32);
        let y1 = region.3.min(self.doc.h as i32);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let active = self.doc.active.min(self.doc.layers.len() - 1);
        let thumb = raster_to_thumb(&self.doc.layers[active].raster);
        if let Some(slot) = self.layer_surfaces.get_mut(active) {
            *slot = Some(thumb);
        }
        // Composite: recompute the changed rows from the stack.
        let doc = &self.doc;
        if let Some(surf) = &mut self.composite_surface {
            composite_region_to_surface(doc, surf, (x0, y0, x1, y1));
        }
    }

    /// Cached 2x2-cell (20x20) checkerboard tile for the canvas
    /// transparency backdrop. Painting it with EXTEND_REPEAT is one
    /// Cairo fill instead of path-building ~70k cell rectangles per
    /// frame on a 4K window.
    fn checker_tile(&mut self) -> &cairo::ImageSurface {
        let stale = match &self.checker_surface {
            Some((dark, _)) => *dark != self.dark_theme,
            None => true,
        };
        if stale {
            let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 20, 20)
                .expect("checker surface");
            {
                let ctx = cairo::Context::new(&surf).expect("checker ctx");
                let (c1, c2) = if self.dark_theme {
                    ((0.32, 0.32, 0.34), (0.22, 0.22, 0.24))
                } else {
                    ((0.94, 0.94, 0.94), (0.76, 0.76, 0.78))
                };
                ctx.set_source_rgb(c1.0, c1.1, c1.2);
                ctx.rectangle(0.0, 0.0, 10.0, 10.0);
                let _ = ctx.fill();
                ctx.rectangle(10.0, 10.0, 10.0, 10.0);
                let _ = ctx.fill();
                ctx.set_source_rgb(c2.0, c2.1, c2.2);
                ctx.rectangle(10.0, 0.0, 10.0, 10.0);
                let _ = ctx.fill();
                ctx.rectangle(0.0, 10.0, 10.0, 10.0);
                let _ = ctx.fill();
            }
            surf.mark_dirty();
            self.checker_surface = Some((self.dark_theme, surf));
        }
        &self.checker_surface.as_ref().unwrap().1
    }

    // ---- menus ----

    fn build_menus(&self) -> Vec<MenuDef> {
        let sel = self
            .selection
            .is_some_and(|s| !s.clamp(self.doc.w, self.doc.h).is_empty());
        vec![
            MenuDef {
                label: "File",
                items: vec![
                    MenuItem::action("New...", "Ctrl+N"),
                    MenuItem::action("Open...", "Ctrl+O"),
                    MenuItem::sep(),
                    MenuItem::action_enabled("Save", "Ctrl+S", true),
                    MenuItem::action("Save As...", "Ctrl+Shift+S"),
                    MenuItem::sep(),
                    MenuItem::action("Exit", "Ctrl+Q"),
                ],
            },
            MenuDef {
                label: "Edit",
                items: vec![
                    MenuItem::action_enabled("Undo", "Ctrl+Z", self.doc.can_undo()),
                    MenuItem::action_enabled("Redo", "Ctrl+Y", self.doc.can_redo()),
                    MenuItem::sep(),
                    MenuItem::action("Copy", "Ctrl+C"),
                    MenuItem::action("Paste", "Ctrl+V"),
                    MenuItem::sep(),
                    MenuItem::action_enabled("Crop to Selection", "Ctrl+Shift+X", sel),
                    MenuItem::action_enabled("Clear Selection", "Del", sel),
                ],
            },
            MenuDef {
                label: "Image",
                items: vec![
                    MenuItem::action("Resize Canvas...", ""),
                    MenuItem::action_enabled("Crop to Selection", "", sel),
                    MenuItem::sep(),
                    MenuItem::action("Flip Horizontal", ""),
                    MenuItem::action("Flip Vertical", ""),
                    MenuItem::action("Rotate 90° Clockwise", ""),
                    MenuItem::sep(),
                    MenuItem::action("Add Layer", ""),
                    MenuItem::action("Duplicate Layer", ""),
                    MenuItem::action_enabled("Delete Layer", "", self.doc.layers.len() > 1),
                    MenuItem::action_enabled("Merge Layer Down", "", self.doc.active > 0),
                ],
            },
            MenuDef {
                label: "View",
                items: vec![
                    MenuItem::action("Zoom In", "Ctrl++"),
                    MenuItem::action("Zoom Out", "Ctrl+-"),
                    MenuItem::action("Zoom 100%", "Ctrl+0"),
                    MenuItem::action("Zoom to Fit", "Ctrl+Shift+F"),
                    MenuItem::sep(),
                    MenuItem::check_sc("Dark Theme", "", self.dark_theme),
                ],
            },
            MenuDef {
                label: "Help",
                items: vec![MenuItem::action("About Waypaint", "")],
            },
        ]
    }

    // ---- frame ----

    fn compute_menus_key(&self) -> u32 {
        let sel = self
            .selection
            .is_some_and(|s| !s.clamp(self.doc.w, self.doc.h).is_empty());
        (self.doc.can_undo() as u32)
            | (self.doc.can_redo() as u32) << 1
            | (sel as u32) << 2
            | ((self.doc.layers.len() > 1) as u32) << 3
            | ((self.doc.active > 0) as u32) << 4
            | (self.dark_theme as u32) << 5
    }

    pub fn draw_frame(&mut self, ctx: &cairo::Context, w: f64, h: f64) {
        let mut title = std::mem::take(&mut self.title_buf);
        self.write_window_title(&mut title);
        let menu_key = self.compute_menus_key();
        let menus = match (self.menus_key, self.menus_cache.take()) {
            (Some(k), Some(m)) if k == menu_key => m,
            _ => {
                self.menus_key = Some(menu_key);
                self.build_menus()
            }
        };
        let mut ui_state = std::mem::take(&mut self.ui);
        ui_state.palette = if self.dark_theme {
            PALETTE_DARK
        } else {
            PALETTE_LIGHT
        };
        let mut actions: Vec<Action> = Vec::new();
        let mut dialog_taken = self.dialog.take();
        let dialog_open = dialog_taken.is_some();
        let mut dialog_closed = false;
        let (ui_changed, combo_pick) = {
            let mut ui = Ui::new(ctx, &mut ui_state);
            ui.begin_frame();
            ui.st.modal = dialog_open;
            let win = Rect::new(0.0, 0.0, w, h);
            ui.fill(win, ui.st.palette.window);
            if self.toplevel_decoration.is_none() {
                self.csd_active = self.decoration_manager.is_none();
            }
            let title_h = if self.csd_active { TITLE_H } else { 0.0 };
            let menu_y = title_h;
            let toolbar_y = title_h + MENU_H;
            let content_y = toolbar_y + TOOLBAR_H;
            let status_y = (h - STATUS_H).max(content_y);
            let content_h = (status_y - content_y).max(0.0);

            let tools_rect = Rect::new(0.0, content_y, TOOLS_W, content_h);
            let right_rect = Rect::new(w - RIGHT_W, content_y, RIGHT_W, content_h);
            let canvas_rect = Rect::new(
                TOOLS_W,
                content_y,
                (w - TOOLS_W - RIGHT_W).max(0.0),
                content_h,
            );
            let first_canvas = self.canvas_rect.w == 0.0;
            let viewport_changed = !first_canvas && self.canvas_rect != canvas_rect;
            self.canvas_rect = canvas_rect;
            if first_canvas {
                if self.fit_first_layout {
                    // Launched with an image file: fit it to the window.
                    self.fit_to_window();
                } else {
                    // Empty startup canvas: show actual size (100%),
                    // centred -- no automatic zoom.
                    self.zoom_100_centered();
                }
                self.fit_first_layout = false;
            } else if viewport_changed {
                // Window maximized/restored/resized: keep the canvas
                // centred at the current zoom instead of leaving it
                // anchored to the old top-left viewport offset.
                self.center_view(self.zoom);
            }
            ui.register_scroll("canvas", canvas_rect);

            // Register dropdown press-blocking rects BEFORE drawing
            // titlebar/toolbar/panels/canvas. Then dismiss an open menu
            // on a press outside the menu bar and dropdown *before*
            // widgets see it, swallowing that press so closing the menu
            // can't accidentally draw on the canvas or fire a panel
            // action underneath (Waypad's outside-click menu close).
            ui.block_open_menu(&menus, menu_y + MENU_H);
            if ui.st.open_menu.is_some() {
                if let Some((px, py)) = ui.st.press {
                    let in_bar = py >= menu_y && py <= menu_y + MENU_H;
                    let in_dropdown = ui.st.block_rects.iter().any(|r| r.contains(px, py));
                    if !in_bar && !in_dropdown {
                        ui.st.open_menu = None;
                        ui.st.open_submenu = None;
                        ui.st.menu_sel = None;
                        ui.st.press_claimed = true;
                    }
                }
            }
            if self.csd_active {
                let _ = self.draw_titlebar(&mut ui, w, h, &title);
            }
            ui.menu_bar(0.0, menu_y, w, &menus);

            self.draw_toolbar(
                &mut ui,
                Rect::new(0.0, toolbar_y, w, TOOLBAR_H),
                &mut actions,
            );
            self.draw_tools_panel(&mut ui, tools_rect);
            self.draw_right_panels(&mut ui, right_rect, &mut actions);
            // Pre-block open combo dropdowns (and dismiss outside press)
            // before canvas_pointer runs so option clicks over the
            // canvas don't paint on it.
            // On opening a modal dialog close any background combo
            // (without clobbering a combo inside the dialog itself).
            if dialog_open && !self.dialog_open_prev {
                ui.st.open_combo = None;
            }
            self.dialog_open_prev = dialog_open;
            // A modal dialog does not discard a pending text edit:
            // keys route to the dialog while it's open and the edit
            // resumes afterwards (document replacement clears it).
            ui.block_open_combo();
            self.draw_canvas(&mut ui, canvas_rect);
            self.draw_status_bar(&mut ui, Rect::new(0.0, status_y, w, STATUS_H), title_h);

            if let Some(hit) = ui.menu_dropdown(&menus, menu_y + MENU_H) {
                if let Some(a) = action_from_path(&hit) {
                    actions.push(a);
                }
            }

            if dialog_taken.is_some() {
                ui.st.modal = false;
                let dlg = dialog_taken.as_mut().unwrap();
                dialog_closed = !self.draw_dialog(&mut ui, dlg, win, &mut actions);
                ui.st.modal = false;
                ui.block_open_combo();
            }
            let combo_pick = ui.combo_overlay();
            ui.end_frame();
            (ui.st.changed, combo_pick)
        };
        self.menus_cache = Some(menus);
        self.ui = ui_state;
        self.dialog = if dialog_closed { None } else { dialog_taken };
        if dialog_closed {
            // Dialog buttons use press-activation which never clears
            // field focus; don't leave a dangling field id focused.
            self.ui.focus = None;
            self.mark_dirty();
        }
        // Apply combo selections after the dialog is restored: the
        // dialog was taken out of `self.dialog` during the draw, so
        // applying inside the frame silently dropped dialog combos
        // (new-preset / new-bg).
        if let Some((id, idx)) = combo_pick {
            self.combo_chosen(&id, idx);
        }

        // Text-field clipboard plumbing (ui toolkit queues these).
        if let Some(text) = self.ui.clipboard_out.take() {
            if let Some(qh) = self.qh_stored.clone() {
                self.set_clipboard_text(&qh, text);
            }
        }
        if let Some(id) = self.ui.paste_request.take() {
            if let Some(conn) = self.conn_stored.clone() {
                let text = self.clipboard_text(&conn);
                if !text.is_empty() {
                    self.ui.pending_paste = Some((id, text));
                    self.mark_dirty();
                }
            }
        }

        self.write_window_title(&mut title);
        self.set_title(&title);
        self.title_buf = title;

        for a in actions {
            self.do_action(a);
        }
        // A widget fired during the frame (checkbox, swatch, tool
        // button, text edit...). Some of its visuals were drawn before
        // the state change, so request one follow-up repaint.
        if ui_changed {
            self.mark_dirty();
        }
    }

    fn combo_chosen(&mut self, id: &str, idx: usize) {
        match id {
            "brush-size" => {
                if let Some(s) = BRUSH_SIZES.get(idx) {
                    self.brush_str = s.to_string();
                    self.brush_size = s.parse().unwrap_or(4);
                }
            }
            "text-size" => {
                if let Some(s) = TEXT_SIZES.get(idx) {
                    self.text_size_str = s.to_string();
                    self.text_size = s.parse().unwrap_or(24);
                }
            }
            "shape-mode" => {
                self.shape_mode = match idx {
                    1 => ShapeMode::Filled,
                    2 => ShapeMode::Both,
                    _ => ShapeMode::Outline,
                };
            }
            "new-bg" => {
                const BGS: [&str; 3] = ["Transparent", "White", "Black"];
                if let Some(Dialog::New { bg, .. }) = &mut self.dialog {
                    if let Some(b) = BGS.get(idx) {
                        *bg = b.to_string();
                    }
                }
            }
            "new-preset" => {
                if let Some(Dialog::New {
                    w, h, clipboard, ..
                }) = &mut self.dialog
                {
                    if let Some((pw, ph)) = new_size_option_dims(*clipboard, idx) {
                        *w = pw.to_string();
                        *h = ph.to_string();
                    }
                }
            }
            _ => {}
        }
        self.mark_dirty();
    }

    fn draw_toolbar(&mut self, ui: &mut Ui, rect: Rect, actions: &mut Vec<Action>) {
        ui.fill(rect, ui.st.palette.window);
        ui.hline(
            rect.x,
            rect.right(),
            rect.bottom() - 0.5,
            ui.st.palette.border,
        );
        let by = rect.y + 5.0;
        let bh = 28.0;
        let mut x = 8.0;
        macro_rules! tbtn {
            ($id:expr, $label:expr, $enabled:expr, $bw:expr, $act:expr) => {{
                let r = Rect::new(x, by, $bw, bh);
                if ui.tool_button($id, r, $label, $enabled) {
                    actions.push($act);
                }
                x += $bw + 4.0;
            }};
        }
        tbtn!("tb-new", "New", true, 52.0, Action::New);
        tbtn!("tb-open", "Open", true, 56.0, Action::Open);
        tbtn!("tb-save", "Save", true, 52.0, Action::Save);
        tbtn!("tb-saveas", "Save As", true, 68.0, Action::SaveAs);
        x += 6.0;
        ui.ctx.set_source_rgb(
            ui.st.palette.border.0,
            ui.st.palette.border.1,
            ui.st.palette.border.2,
        );
        ui.ctx.set_line_width(1.0);
        ui.ctx.move_to(x, rect.y + 7.0);
        ui.ctx.line_to(x, rect.bottom() - 7.0);
        let _ = ui.ctx.stroke();
        x += 10.0;
        tbtn!("tb-undo", "Undo", self.doc.can_undo(), 56.0, Action::Undo);
        tbtn!("tb-redo", "Redo", self.doc.can_redo(), 56.0, Action::Redo);
        // Dedicated Crop button (Crop to Selection), enabled only
        // with a non-empty selection (same predicate as the menus).
        let has_sel = self
            .selection
            .is_some_and(|s| !s.clamp(self.doc.w, self.doc.h).is_empty());
        tbtn!("tb-crop", "Crop", has_sel, 56.0, Action::CropToSelection);
        tbtn!("tb-copy", "Copy", true, 52.0, Action::Copy);
        tbtn!(
            "tb-paste",
            "Paste",
            self.clipboard_has_image(),
            52.0,
            Action::Paste
        );
        x += 10.0;
        // Size control: Font size for the Text tool, Brush size otherwise.
        let text_mode = self.tool == Tool::Text;
        let size_label = if text_mode { "Font:" } else { "Brush:" };
        let tw = ui.measure(size_label, FontKind::Sans, 12.0);
        ui.text(
            x,
            ui.line_top(Rect::new(x, by, tw, bh), 12.0),
            size_label,
            FontKind::Sans,
            12.0,
            ui.st.palette.text_dim,
        );
        x += tw + 4.0;
        if text_mode {
            let mut tmp = std::mem::take(&mut self.text_size_str);
            let out = ui.combo_edit(
                "text-size",
                Rect::new(x, by + 2.0, 62.0, 24.0),
                &mut tmp,
                text_size_opts(),
            );
            self.text_size_str = tmp;
            if matches!(out, FieldOutcome::Changed) {
                if let Ok(v) = self.text_size_str.trim().parse::<u32>() {
                    self.text_size = v.clamp(6, 256);
                    self.text_size_str = self.text_size.to_string();
                }
            }
        } else {
            let mut tmp = std::mem::take(&mut self.brush_str);
            let out = ui.combo_edit(
                "brush-size",
                Rect::new(x, by + 2.0, 62.0, 24.0),
                &mut tmp,
                brush_size_opts(),
            );
            self.brush_str = tmp;
            if matches!(out, FieldOutcome::Changed) {
                if let Ok(v) = self.brush_str.trim().parse::<u32>() {
                    self.brush_size = v.clamp(1, 128);
                    self.brush_str = self.brush_size.to_string();
                }
            }
        }
        x += 70.0;
        if !text_mode {
            let sw = ui.measure("Shape:", FontKind::Sans, 12.0);
            ui.text(
                x,
                ui.line_top(Rect::new(x, by, sw, bh), 12.0),
                "Shape:",
                FontKind::Sans,
                12.0,
                ui.st.palette.text_dim,
            );
            x += sw + 4.0;
            let cur = match self.shape_mode {
                ShapeMode::Outline => "Outline",
                ShapeMode::Filled => "Filled",
                ShapeMode::Both => "Outline + Fill",
            };
            ui.combo(
                "shape-mode",
                Rect::new(x, by + 2.0, 110.0, 24.0),
                cur,
                shape_opts(),
            );
            x += 118.0;
        }
        // Zoom controls, right-aligned.
        let zw = 66.0;
        let zx = rect.right() - 8.0 - zw - 4.0 - 34.0 - 4.0 - 34.0;
        if ui.tool_button("tb-zout", Rect::new(zx, by, 34.0, bh), "-", true) {
            actions.push(Action::ZoomOut);
        }
        self.zoom_label.clear();
        let zp = self.zoom_percent();
        let _ = write!(&mut self.zoom_label, "{zp}%");
        if ui.tool_button(
            "tb-zpct",
            Rect::new(zx + 38.0, by, zw, bh),
            &self.zoom_label,
            true,
        ) {
            actions.push(Action::Zoom100);
        }
        if ui.tool_button(
            "tb-zin",
            Rect::new(zx + 38.0 + zw + 4.0, by, 34.0, bh),
            "+",
            true,
        ) {
            actions.push(Action::ZoomIn);
        }
        let _ = x;
    }

    fn draw_tools_panel(&mut self, ui: &mut Ui, rect: Rect) {
        ui.fill(rect, ui.st.palette.panel);
        ui.ctx.set_source_rgb(
            ui.st.palette.border.0,
            ui.st.palette.border.1,
            ui.st.palette.border.2,
        );
        ui.ctx.set_line_width(1.0);
        ui.ctx.move_to(rect.right() - 0.5, rect.y);
        ui.ctx.line_to(rect.right() - 0.5, rect.bottom());
        let _ = ui.ctx.stroke();
        panel_header(ui, rect, "Tools");
        let row_h = 27.0;
        for (i, tool) in Tool::ALL.iter().enumerate() {
            let ry = rect.y + 28.0 + i as f64 * row_h;
            if ry + row_h > rect.bottom() {
                break;
            }
            let r = Rect::new(rect.x + 4.0, ry, rect.w - 8.0, row_h - 3.0);
            let active = self.tool == *tool;
            if active {
                ui.fill_rrect(r, 4.0, ui.st.palette.sel_bg);
            } else if ui.hovered(r) {
                ui.fill_rrect(r, 4.0, ui.st.palette.button_hover);
            }
            let fg = if active {
                ui.st.palette.on_accent
            } else {
                ui.st.palette.text
            };
            draw_tool_glyph(ui, *tool, Rect::new(r.x + 3.0, r.y + 2.0, 20.0, 20.0), fg);
            ui.text(
                r.x + 27.0,
                ui.line_top(r, 12.0),
                tool.label(),
                FontKind::Sans,
                12.0,
                fg,
            );
            if ui.pressed(tool.id(), r) {
                self.set_tool(*tool);
            }
        }
        // Tip at the bottom of the (possibly tall) panel.
        let tip_y = rect.bottom() - 56.0;
        if tip_y > rect.y + 28.0 + 10.0 * row_h {
            ui.text(
                rect.x + 8.0,
                tip_y,
                "Middle-drag: pan",
                FontKind::Sans,
                11.0,
                ui.st.palette.text_dim,
            );
            ui.text(
                rect.x + 8.0,
                tip_y + 16.0,
                "Ctrl+wheel: zoom",
                FontKind::Sans,
                11.0,
                ui.st.palette.text_dim,
            );
            ui.text(
                rect.x + 8.0,
                tip_y + 32.0,
                "Del: clear selection",
                FontKind::Sans,
                11.0,
                ui.st.palette.text_dim,
            );
        }
    }

    fn draw_right_panels(&mut self, ui: &mut Ui, rect: Rect, actions: &mut Vec<Action>) {
        ui.fill(rect, ui.st.palette.panel);
        ui.ctx.set_source_rgb(
            ui.st.palette.border.0,
            ui.st.palette.border.1,
            ui.st.palette.border.2,
        );
        ui.ctx.set_line_width(1.0);
        ui.ctx.move_to(rect.x + 0.5, rect.y);
        ui.ctx.line_to(rect.x + 0.5, rect.bottom());
        let _ = ui.ctx.stroke();
        let colors_h: f64 = 248.0;
        let history_h: f64 = 168.0;
        let colors_rect = Rect::new(rect.x, rect.y, rect.w, colors_h.min(rect.h));
        let history_rect = Rect::new(
            rect.x,
            rect.bottom() - history_h,
            rect.w,
            history_h.min(rect.h),
        );
        let layers_rect = Rect::new(
            rect.x,
            rect.y + colors_rect.h,
            rect.w,
            (history_rect.y - (rect.y + colors_rect.h)).max(0.0),
        );
        self.draw_colors_panel(ui, colors_rect, actions);
        self.draw_layers_panel(ui, layers_rect);
        self.draw_history_panel(ui, history_rect);
    }

    fn draw_colors_panel(&mut self, ui: &mut Ui, rect: Rect, actions: &mut Vec<Action>) {
        panel_header(ui, rect, "Colors");
        let _ = ui.ctx.save();
        ui.ctx.rectangle(rect.x, rect.y, rect.w, rect.h);
        let _ = ui.ctx.clip();
        let x = rect.x + 10.0;
        let ys = rect.y + 30.0;
        // Secondary behind, primary in front (Paint.NET swatches).
        let sec = Rect::new(x + 34.0, ys, 46.0, 32.0);
        let prim = Rect::new(x, ys + 16.0, 54.0, 38.0);
        for (r, c, is_prim) in [(sec, self.secondary, false), (prim, self.primary, true)] {
            ui.fill_rrect(r, 3.0, (1.0, 1.0, 1.0));
            if c[3] < 255 {
                // checker hint for transparency
                ui.ctx.set_source_rgb(0.8, 0.8, 0.8);
                ui.ctx.rectangle(r.x + 2.0, r.y + 2.0, r.w - 4.0, r.h - 4.0);
                let _ = ui.ctx.fill();
            }
            ui.fill_rgba(
                r.inset(2.0),
                (
                    c[0] as f64 / 255.0,
                    c[1] as f64 / 255.0,
                    c[2] as f64 / 255.0,
                    c[3] as f64 / 255.0,
                ),
            );
            let targeted = self.color_target_primary == is_prim;
            ui.stroke_rrect(
                r,
                3.0,
                if targeted {
                    ui.st.palette.accent
                } else {
                    ui.st.palette.border_strong
                },
                if targeted { 2.0 } else { 1.0 },
            );
        }
        ui.text(
            x + 2.0,
            ys + 58.0,
            "Primary",
            FontKind::Sans,
            10.0,
            ui.st.palette.text_dim,
        );
        ui.text(
            x + 64.0,
            ys + 58.0,
            "Secondary (X: swap)",
            FontKind::Sans,
            10.0,
            ui.st.palette.text_dim,
        );
        if ui.clickable("swatch-primary", prim) {
            self.color_target_primary = true;
        }
        let sec_visible = Rect::new(sec.x, sec.y, sec.right() - prim.right().max(sec.x), sec.h);
        if ui.clickable("swatch-secondary", sec_visible) {
            self.color_target_primary = false;
        }
        if ui.tool_button(
            "colors-swap",
            Rect::new(x + 88.0, ys + 20.0, 44.0, 24.0),
            "Swap",
            true,
        ) {
            std::mem::swap(&mut self.primary, &mut self.secondary);
        }
        if ui.tool_button(
            "colors-pick",
            Rect::new(x + 136.0, ys + 20.0, 48.0, 24.0),
            "Pick",
            true,
        ) {
            actions.push(Action::OpenColorPicker);
        }

        // Hex + RGBA fields for the targeted colour.
        let cur = self.active_color();
        let focus_hex = ui.st.focus.as_deref() == Some("hex");
        let focus_rgba: [bool; 4] =
            std::array::from_fn(|i| ui.st.focus.as_deref() == Some(RGBA_IDS[i]));
        if !focus_hex {
            self.hex_str.clear();
            let _ = write!(
                &mut self.hex_str,
                "#{:02X}{:02X}{:02X}",
                cur[0], cur[1], cur[2]
            );
        }
        let names = ["R", "G", "B", "A"];
        let mut fx = x;
        for i in 0..4 {
            if !focus_rgba[i] {
                self.rgba_strs[i].clear();
                let _ = write!(&mut self.rgba_strs[i], "{}", cur[i]);
            }
            ui.text(
                fx,
                rect.y + 108.0,
                names[i],
                FontKind::Sans,
                10.0,
                ui.st.palette.text_dim,
            );
            let id = RGBA_IDS[i];
            let mut tmp = std::mem::take(&mut self.rgba_strs[i]);
            let out = ui.text_field(
                id,
                Rect::new(fx, rect.y + 124.0, 34.0, 22.0),
                &mut tmp,
                true,
            );
            self.rgba_strs[i] = tmp;
            if matches!(out, FieldOutcome::Changed) {
                if let Ok(v) = self.rgba_strs[i].trim().parse::<u8>() {
                    let mut c = self.active_color();
                    c[i] = v;
                    self.set_active_color(c);
                }
            }
            fx += 38.0;
        }
        ui.text(
            fx + 4.0,
            rect.y + 108.0,
            "Hex",
            FontKind::Sans,
            10.0,
            ui.st.palette.text_dim,
        );
        let mut hex_tmp = std::mem::take(&mut self.hex_str);
        let hex_out = ui.text_field(
            "hex",
            Rect::new(fx + 4.0, rect.y + 124.0, 70.0, 22.0),
            &mut hex_tmp,
            true,
        );
        self.hex_str = hex_tmp;
        if matches!(hex_out, FieldOutcome::Changed | FieldOutcome::Submitted) {
            let s = self.hex_str.trim().trim_start_matches('#');
            if s.len() == 6 {
                if let Ok(v) = u32::from_str_radix(s, 16) {
                    let mut c = self.active_color();
                    c[0] = (v >> 16) as u8;
                    c[1] = (v >> 8) as u8;
                    c[2] = v as u8;
                    self.set_active_color(c);
                    self.sync_color_fields();
                }
            }
        }

        // Palette grid.
        let py = rect.y + 156.0;
        let cell_w = 26.0;
        let cell_h = 18.0;
        for (i, c) in PALETTE.iter().enumerate() {
            let col = (i % 8) as f64;
            let row = (i / 8) as f64;
            let cx = x + col * (cell_w + 3.0);
            let cy = py + row * (cell_h + 2.0);
            let cell = Rect::new(cx, cy, cell_w, cell_h);
            ui.fill_rgba(
                cell,
                (
                    c[0] as f64 / 255.0,
                    c[1] as f64 / 255.0,
                    c[2] as f64 / 255.0,
                    1.0,
                ),
            );
            ui.stroke_rrect(cell, 2.0, ui.st.palette.border, 1.0);
            if ui.pressed(&palette_ids()[i], cell) {
                self.set_active_color(*c);
                self.sync_color_fields();
            }
            if let Some((rx, ry)) = ui.st.right_press {
                if cell.contains(rx, ry) && !ui.st.modal {
                    self.secondary = *c;
                    self.sync_color_fields();
                }
            }
        }
        let _ = ui.ctx.restore();
    }

    /// Toggle/change a layer's visibility with an undo snapshot.
    fn set_layer_visibility(&mut self, idx: usize, visible: bool) {
        if idx >= self.doc.layers.len() || self.doc.layers[idx].visible == visible {
            return;
        }
        self.commit_text_edit();
        self.doc.push_history("Toggle Layer Visibility");
        self.doc.layers[idx].visible = visible;
        let r = self.doc.layers[idx].canvas_rect();
        self.mark_region_dirty((r.x, r.y, r.right(), r.bottom()));
        self.mark_dirty();
    }

    /// Set the active layer's opacity. The first change in a focused
    /// editing session pushes one history snapshot; further keystrokes
    /// coalesce into that same undo step.
    fn set_layer_opacity(&mut self, opacity: f64) {
        let active = self.doc.active.min(self.doc.layers.len() - 1);
        let new_op = opacity.clamp(0.0, 1.0);
        let old_op = self.doc.layers[active].opacity;
        if (new_op - old_op).abs() <= f64::EPSILON {
            return;
        }
        self.commit_text_edit();
        if self.opacity_edit_layer != Some(active) {
            self.doc.push_history("Layer Opacity");
            self.opacity_edit_layer = Some(active);
        }
        self.doc.layers[active].opacity = new_op;
        let r = self.doc.layers[active].canvas_rect();
        self.mark_region_dirty((r.x, r.y, r.right(), r.bottom()));
        self.mark_dirty();
    }

    fn sync_color_fields(&mut self) {
        let c = self.active_color();
        self.hex_str.clear();
        let _ = write!(&mut self.hex_str, "#{:02X}{:02X}{:02X}", c[0], c[1], c[2]);
        for i in 0..4 {
            self.rgba_strs[i].clear();
            let _ = write!(&mut self.rgba_strs[i], "{}", c[i]);
        }
    }

    fn draw_layers_panel(&mut self, ui: &mut Ui, rect: Rect) {
        panel_header(ui, rect, "Layers");
        let by = rect.y + 28.0;
        let bh = 24.0;
        let labels = ["+ Add", "Copy", "Delete", "Merge"];
        let mut bx = rect.x + 6.0;
        for (i, label) in labels.iter().enumerate() {
            let enabled = match i {
                2 => self.doc.layers.len() > 1,
                3 => self.doc.active > 0,
                _ => true,
            };
            if ui.tool_button(
                LAYER_BTN_IDS[i],
                Rect::new(bx, by, 54.0, bh),
                label,
                enabled,
            ) {
                self.commit_text_edit();
                match i {
                    0 => {
                        self.doc.push_history("Add Layer");
                        let _ = self.doc.add_layer("Layer");
                        self.mark_canvas_dirty();
                        self.status_msg = "Layer added".into();
                    }
                    1 => {
                        self.doc.push_history("Duplicate Layer");
                        self.doc.duplicate_layer();
                        self.mark_canvas_dirty();
                    }
                    2 => {
                        self.doc.push_history("Delete Layer");
                        self.doc.delete_layer();
                        self.mark_canvas_dirty();
                    }
                    _ => {
                        self.doc.push_history("Merge Layer Down");
                        self.doc.merge_down();
                        self.mark_canvas_dirty();
                    }
                }
            }
            bx += 58.0;
        }
        let list_y = by + bh + 6.0;
        let opacity_row_h = 30.0;
        let list = Rect::new(
            rect.x + 4.0,
            list_y,
            rect.w - 8.0,
            (rect.bottom() - opacity_row_h - list_y).max(0.0),
        );
        let row_h = 36.0;
        let total_h = self.doc.layers.len() as f64 * row_h;
        let max_scroll = (total_h - list.h).max(0.0);
        if ui.hovered(list) && ui.st.wheel != 0 {
            self.layers_scroll =
                (self.layers_scroll + ui.st.wheel as f64 * row_h * 3.0).clamp(0.0, max_scroll);
        }
        self.layers_scroll = self.layers_scroll.clamp(0.0, max_scroll);
        let _ = ui.ctx.save();
        ui.ctx.rectangle(list.x, list.y, list.w, list.h);
        let _ = ui.ctx.clip();
        for (disp, idx) in (0..self.doc.layers.len()).rev().enumerate() {
            let ry = list.y + disp as f64 * row_h - self.layers_scroll;
            if ry + row_h < list.y || ry > list.bottom() {
                continue;
            }
            let row = Rect::new(list.x, ry, list.w, row_h - 3.0);
            let is_active = idx == self.doc.active.min(self.doc.layers.len() - 1);
            if is_active {
                ui.fill_rrect(row, 4.0, ui.st.palette.button_down);
            } else if ui.hovered(row) {
                ui.fill_rrect(row, 4.0, ui.st.palette.button_hover);
            }
            // Thumbnail over a checkerboard so the layer's
            // transparency is visible (a white backing made
            // pasted layers look opaque around the image).
            let thumb = Rect::new(row.x + 4.0, row.y + 3.0, 44.0, row.h - 6.0);
            {
                let ctx = ui.ctx;
                let _ = ctx.save();
                ctx.rectangle(thumb.x, thumb.y, thumb.w, thumb.h);
                let _ = ctx.clip();
                let (c1, c2) = if self.dark_theme {
                    ((0.30, 0.30, 0.32), (0.20, 0.20, 0.22))
                } else {
                    ((0.80, 0.80, 0.82), (0.94, 0.94, 0.96))
                };
                let cell = 7.0;
                let mut yy = thumb.y;
                let mut row_i = 0;
                while yy < thumb.bottom() {
                    let mut xx = thumb.x;
                    let mut col_i = 0;
                    while xx < thumb.right() {
                        let c = if (row_i + col_i) % 2 == 0 { c1 } else { c2 };
                        ctx.set_source_rgb(c.0, c.1, c.2);
                        ctx.rectangle(xx, yy, cell, cell);
                        let _ = ctx.fill();
                        xx += cell;
                        col_i += 1;
                    }
                    yy += cell;
                    row_i += 1;
                }
                let _ = ctx.restore();
            }
            if let Some(surf) = self.layer_surfaces.get(idx).and_then(|o| o.as_ref()) {
                let _ = ui.ctx.save();
                ui.ctx.rectangle(thumb.x, thumb.y, thumb.w, thumb.h);
                let _ = ui.ctx.clip();
                let pat = cairo::SurfacePattern::create(surf);
                pat.set_filter(cairo::Filter::Nearest);
                ui.ctx.translate(thumb.x, thumb.y);
                ui.ctx.scale(
                    thumb.w / surf.width().max(1) as f64,
                    thumb.h / surf.height().max(1) as f64,
                );
                let _ = ui.ctx.set_source(&pat);
                let _ = ui.ctx.paint();
                let _ = ui.ctx.restore();
            }
            ui.stroke_rrect(thumb, 2.0, ui.st.palette.border, 1.0);
            // Name (top layer first).
            let vis = self.doc.layers[idx].visible;
            ui.text(
                thumb.right() + 6.0,
                ui.line_top(row, 12.0),
                &self.doc.layers[idx].name,
                FontKind::Sans,
                12.0,
                if is_active {
                    ui.st.palette.text
                } else {
                    ui.st.palette.text_dim
                },
            );
            // Visibility toggle (right end; excluded from row press).
            // Clamp interactive rects to the visible list bottom so a
            // partially scrolled-off row cannot steal clicks from the
            // Opacity strip below the Cairo clip.
            let hit_bottom = list.bottom().min(ry + row_h - 3.0);
            let vis_rect = Rect::new(
                row.right() - 52.0,
                row.y + 4.0,
                48.0,
                (hit_bottom - (row.y + 4.0)).max(0.0),
            );
            let mut v = vis;
            if ui.checkbox(&format!("layer-vis-{idx}"), vis_rect, "Vis", &mut v) {
                self.set_layer_visibility(idx, v);
            }
            let click_rect = Rect::new(row.x, row.y, row.w - 56.0, (hit_bottom - row.y).max(0.0));
            if ui.pressed(&format!("layer-row-{idx}"), click_rect) {
                self.commit_text_edit();
                self.doc.active = idx;
                self.mark_dirty();
            }
        }
        let _ = ui.ctx.restore();
        // Opacity of the active layer.
        let oy = rect.bottom() - opacity_row_h;
        ui.text(
            rect.x + 8.0,
            ui.line_top(Rect::new(rect.x, oy, 70.0, 24.0), 12.0),
            "Opacity",
            FontKind::Sans,
            12.0,
            ui.st.palette.text_dim,
        );
        let opacity_focused = ui.st.focus.as_deref() == Some("layer-opacity");
        if !opacity_focused {
            self.opacity_edit_layer = None;
            let pct = (self.doc.active_layer().opacity * 100.0).round() as i32;
            self.opacity_str.clear();
            let _ = write!(&mut self.opacity_str, "{pct}");
        }
        let mut tmp = std::mem::take(&mut self.opacity_str);
        let out = ui.text_field(
            "layer-opacity",
            Rect::new(rect.x + 64.0, oy + 2.0, 52.0, 22.0),
            &mut tmp,
            true,
        );
        if matches!(out, FieldOutcome::Changed) {
            if let Ok(p) = tmp.trim().parse::<f64>() {
                self.set_layer_opacity(p / 100.0);
            }
        }
        self.opacity_str = tmp;
        ui.text(
            rect.x + 120.0,
            ui.line_top(Rect::new(rect.x + 120.0, oy, 16.0, 24.0), 12.0),
            "%",
            FontKind::Sans,
            12.0,
            ui.st.palette.text_dim,
        );
    }

    fn draw_history_panel(&mut self, ui: &mut Ui, rect: Rect) {
        panel_header(ui, rect, "History");
        let list = Rect::new(
            rect.x + 4.0,
            rect.y + 28.0,
            rect.w - 8.0,
            (rect.h - 32.0).max(0.0),
        );
        let row_h = 19.0;
        ui.register_scroll("history", list);
        let total = self.doc.history_len();
        let current = self.doc.history_current();
        if self.history_seen != current as i32 {
            self.history_seen = current as i32;
            // Keep the current entry visible.
            let list_h = (rect.h - 30.0).max(0.0);
            let cur_y = current as f64 * row_h;
            if cur_y + row_h > self.history_scroll + list_h {
                self.history_scroll = cur_y + row_h - list_h;
            } else if cur_y < self.history_scroll {
                self.history_scroll = cur_y;
            }
        }
        let max_scroll = (total as f64 * row_h - list.h).max(0.0);
        if ui.hovered(list) && ui.st.wheel != 0 {
            self.history_scroll =
                (self.history_scroll + ui.st.wheel as f64 * row_h * 3.0).clamp(0.0, max_scroll);
        }
        self.history_scroll = self.history_scroll.clamp(0.0, max_scroll);
        let mut clicked: Option<(usize, String)> = None;
        {
            let _ = ui.ctx.save();
            ui.ctx.rectangle(list.x, list.y, list.w, list.h);
            let _ = ui.ctx.clip();
            for i in 0..total {
                let ry = list.y + i as f64 * row_h - self.history_scroll;
                if ry + row_h < list.y || ry > list.bottom() {
                    continue;
                }
                let Some(label) = self.doc.history_label(i) else {
                    continue;
                };
                let row = Rect::new(list.x, ry, list.w, row_h - 2.0);
                if i == current {
                    ui.fill_rrect(row, 3.0, ui.st.palette.sel_bg);
                } else if ui.hovered(row) {
                    ui.fill_rrect(row, 3.0, ui.st.palette.button_hover);
                }
                let fg = if i == current {
                    ui.st.palette.on_accent
                } else {
                    ui.st.palette.text
                };
                ui.text(
                    list.x + 8.0,
                    ui.line_top(row, 12.0),
                    label,
                    FontKind::Sans,
                    12.0,
                    fg,
                );
                if ui.pressed(&format!("hist-{i}"), row) {
                    clicked = Some((i, label.to_string()));
                }
            }
            let _ = ui.ctx.restore();
        }
        if let Some((i, label)) = clicked {
            self.commit_text_edit();
            self.doc.goto_history(i);
            self.history_seen = i as i32;
            self.selection = self
                .selection
                .filter(|s| !s.clamp(self.doc.w, self.doc.h).is_empty());
            self.mark_canvas_dirty();
            self.status_msg = format!("History: {label}");
        }
    }

    fn draw_status_bar(&mut self, ui: &mut Ui, rect: Rect, _title_h: f64) {
        ui.fill(rect, ui.st.palette.panel);
        ui.hline(rect.x, rect.right(), rect.y + 0.5, ui.st.palette.border);
        let left: &str = if !self.status_msg.is_empty() {
            &self.status_msg
        } else {
            self.tool.hint()
        };
        ui.text(
            rect.x + 8.0,
            ui.line_top(rect, 12.0),
            left,
            FontKind::Sans,
            12.0,
            ui.st.palette.text_dim,
        );
        self.status_mid.clear();
        match self.selection {
            Some(s) => {
                let _ = write!(
                    &mut self.status_mid,
                    "Selection: {}×{} @ {},{}",
                    s.w, s.h, s.x, s.y
                );
            }
            None => {
                let _ = write!(&mut self.status_mid, "{}×{}", self.doc.w, self.doc.h);
            }
        }
        let mw = ui.measure(&self.status_mid, FontKind::Sans, 12.0);
        ui.text(
            rect.x + (rect.w - mw) / 2.0,
            ui.line_top(rect, 12.0),
            &self.status_mid,
            FontKind::Sans,
            12.0,
            ui.st.palette.text_dim,
        );
        let (px, py) = ui.st.pointer;
        let (ix, iy) = self.screen_to_img(px, py);
        self.status_right.clear();
        if self.canvas_rect.contains(px, py) {
            let _ = write!(&mut self.status_right, "({ix}, {iy})  ");
        }
        let (dw, dh, zp) = (self.doc.w, self.doc.h, self.zoom_percent());
        let _ = write!(&mut self.status_right, "{dw}×{dh}  {zp}%");
        let rw = ui.measure(&self.status_right, FontKind::Sans, 12.0);
        ui.text(
            rect.right() - rw - 10.0,
            ui.line_top(rect, 12.0),
            &self.status_right,
            FontKind::Sans,
            12.0,
            ui.st.palette.text_dim,
        );
    }

    fn draw_canvas(&mut self, ui: &mut Ui, rect: Rect) {
        // Pointer handling first, then surface updates: a stroke frame
        // then paints the pixels it just drew (no one-frame lag) and
        // doesn't leave App::dirty set, so drags only repaint once per
        // event instead of twice. Runs after the panels so their
        // widgets claim presses first.
        self.canvas_pointer(ui, rect);
        // Register the canvas/active-drag cursor. Overlays drawn
        // later (menus, dialogs, combo popups) push their own rects
        // after this and therefore win where they overlap.
        if matches!(self.drag, Some(Drag::Pan { .. }) | Some(Drag::Move { .. })) {
            let win = Rect::new(0.0, 0.0, self.size.0 as f64, self.size.1 as f64);
            ui.set_cursor(win, CursorKind::Grabbing);
        } else {
            let kind = match self.tool {
                Tool::Text => CursorKind::Text,
                Tool::MoveLayer => CursorKind::Move,
                Tool::Zoom => {
                    if self.alt_down {
                        CursorKind::ZoomOut
                    } else {
                        CursorKind::ZoomIn
                    }
                }
                _ => CursorKind::Crosshair,
            };
            ui.set_cursor(rect, kind);
        }
        self.ensure_surfaces();
        // Canvas backdrop.
        ui.fill(
            rect,
            if self.dark_theme {
                (0.16, 0.16, 0.17)
            } else {
                (0.78, 0.78, 0.80)
            },
        );
        let (ox, oy) = self.img_origin();
        let img_rect = Rect::new(
            ox,
            oy,
            self.doc.w as f64 * self.zoom,
            self.doc.h as f64 * self.zoom,
        );

        // Checkerboard inside the image rect: one repeated tile fill.
        let clip = intersect_rect(img_rect, rect);
        if clip.w > 0.0 && clip.h > 0.0 {
            let pat = {
                let tile = self.checker_tile();
                cairo::SurfacePattern::create(tile)
            };
            pat.set_extend(cairo::Extend::Repeat);
            pat.set_filter(cairo::Filter::Nearest);
            let ctx = ui.ctx;
            let _ = ctx.save();
            ctx.rectangle(clip.x, clip.y, clip.w, clip.h);
            let _ = ctx.clip();
            let _ = ctx.set_source(&pat);
            let _ = ctx.paint();
            let _ = ctx.restore();
        }

        // Composite image. During a Move Layer drag the doc is
        // untouched (offset commits on release): paint the cached
        // below-composite plus the active layer's own surface at
        // the dragged offset instead of recomputing the composite
        // over the whole canvas on every motion frame.
        let move_drag = match self.drag {
            Some(Drag::Move { start }) => match (&self.drag_below, &self.drag_surface) {
                (Some(below), Some(active_surf)) => Some((start, below, active_surf)),
                _ => None,
            },
            _ => None,
        };
        if let Some((start, below, active_surf)) = move_drag {
            paint_surface_clipped(ui.ctx, below, rect, ox, oy, self.zoom);
            let (cx_img, cy_img) = self.screen_to_img(ui.st.pointer.0, ui.st.pointer.1);
            let layer = self.doc.active_layer();
            let ax = ox + (layer.ox + (cx_img - start.0)) as f64 * self.zoom;
            let ay = oy + (layer.oy + (cy_img - start.1)) as f64 * self.zoom;
            paint_surface_clipped(ui.ctx, active_surf, rect, ax, ay, self.zoom);
        } else if let Some(surf) = &self.composite_surface {
            paint_surface_clipped(ui.ctx, surf, rect, ox, oy, self.zoom);
        }
        // Border + overlays below are clipped to the canvas rect:
        // a zoomed/panned image larger than the viewport must not
        // paint its frame over the side panels (drawn earlier).
        let _ = ui.ctx.save();
        ui.ctx.rectangle(rect.x, rect.y, rect.w, rect.h);
        let _ = ui.ctx.clip();
        ui.stroke_rrect(img_rect, 0.0, ui.st.palette.border_strong, 1.0);

        // Shape drag preview.
        if let Some(Drag::Shape { start, cur }) = self.drag {
            self.draw_shape_preview(ui, start, cur);
        }

        // Inline text preview (not yet committed to the raster).
        if let Some(edit) = &self.text_edit {
            self.draw_text_preview(ui, edit);
        }

        // Selection outline (dashed).
        if let Some(sel) = self.selection {
            let sr = img_to_screen_rect(sel, ox, oy, self.zoom);
            let ctx = ui.ctx;
            let _ = ctx.save();
            ctx.set_dash(&[5.0, 4.0], 0.0);
            ctx.set_line_width(1.0);
            ctx.set_source_rgb(0.0, 0.0, 0.0);
            ctx.rectangle(sr.x - 1.0, sr.y - 1.0, sr.w + 2.0, sr.h + 2.0);
            let _ = ctx.stroke();
            ctx.set_source_rgb(1.0, 1.0, 1.0);
            ctx.rectangle(sr.x, sr.y, sr.w.max(0.0), sr.h.max(0.0));
            let _ = ctx.stroke();
            let _ = ctx.restore();
        }

        // Brush cursor ring.
        let (px, py) = ui.st.pointer;
        if rect.contains(px, py) && matches!(self.tool, Tool::Brush | Tool::Eraser | Tool::Pencil) {
            let (ix, iy) = self.screen_to_img(px, py);
            let r = (self.brush_size as f64 * self.zoom / 2.0).max(2.0);
            let cx = ox + (ix as f64 + 0.5) * self.zoom;
            let cy = oy + (iy as f64 + 0.5) * self.zoom;
            let ctx = ui.ctx;
            let _ = ctx.save();
            ctx.set_line_width(1.0);
            ctx.set_source_rgba(0.0, 0.0, 0.0, 0.7);
            ctx.arc(cx, cy, r, 0.0, std::f64::consts::TAU);
            let _ = ctx.stroke();
            let _ = ctx.restore();
        }
        let _ = ui.ctx.restore();
    }

    fn canvas_pointer(&mut self, ui: &mut Ui, rect: Rect) {
        let (px, py) = ui.st.pointer;
        let modal = ui.st.modal;
        // Middle-drag pan (anywhere on the canvas).
        if !modal && self.middle_down && self.drag.is_none() {
            if let Some((mx, my)) = ui.st.middle_press {
                if rect.contains(mx, my) {
                    self.drag = Some(Drag::Pan {
                        start_ptr: (mx, my),
                        start_pan: self.pan,
                    });
                }
            }
        }
        if let Some(Drag::Pan {
            start_ptr,
            start_pan,
        }) = self.drag
        {
            if self.middle_down {
                let next = (
                    start_pan.0 + (px - start_ptr.0),
                    start_pan.1 + (py - start_ptr.1),
                );
                if next != self.pan {
                    self.pan = next;
                    self.mark_dirty();
                }
            } else {
                self.drag = None;
            }
        }

        // Zoom tool right-click zoom-out.
        if self.tool == Tool::Zoom && !modal {
            if let Some((rx, ry)) = ui.st.right_press {
                if rect.contains(rx, ry) {
                    self.zoom_at_pointer(rx, ry, 1.0 / 1.5);
                    return;
                }
            }
        }

        let press_pos = ui.st.press.filter(|(x, y)| rect.contains(*x, *y));
        let press_ok =
            !modal && !ui.st.press_claimed && press_pos.is_some_and(|(x, y)| !ui.st.blocked(x, y));
        let (ix, iy) = self.screen_to_img(px, py);
        // Start drags at the press coordinates, not the latest pointer:
        // when Wayland batches Press+Motion before a frame, `pointer`
        // has already moved past the click position.
        let (six, siy) = match press_pos {
            Some((spx, spy)) => self.screen_to_img(spx, spy),
            None => (ix, iy),
        };
        let start_in_image =
            six >= 0 && siy >= 0 && (six as u32) < self.doc.w && (siy as u32) < self.doc.h;
        // When Press and Release both arrive before a frame (a fast
        // click during a slow frame), `left_down` is already false;
        // still run the click through start + release.
        let gesture_active = self.left_down || (press_pos.is_some() && ui.st.release.is_some());

        // Start a drag on press.
        if press_ok && self.drag.is_none() && gesture_active {
            match self.tool {
                Tool::Brush => {
                    self.doc.push_history("Brush Stroke");
                    self.stroke_to(six, siy, 255, false);
                    self.drag = Some(Drag::Stroke {
                        last: (six, siy),
                        erase: false,
                    });
                }
                Tool::Pencil => {
                    self.doc.push_history("Pencil Stroke");
                    self.stroke_to(six, siy, 255, true);
                    self.drag = Some(Drag::Stroke {
                        last: (six, siy),
                        erase: false,
                    });
                }
                Tool::Eraser => {
                    self.doc.push_history("Eraser Stroke");
                    self.stroke_to(six, siy, 255, false);
                    self.drag = Some(Drag::Stroke {
                        last: (six, siy),
                        erase: true,
                    });
                }
                Tool::Fill => {
                    if start_in_image {
                        let col = self.primary;
                        // Current colour at the click in the active layer
                        // (transparent outside its raster bounds).
                        let (lx0, ly0) = self.to_layer(six, siy);
                        let cur_px = self
                            .doc
                            .active_layer()
                            .raster
                            .get(lx0, ly0)
                            .unwrap_or(TRANSPARENT);
                        // Avoid pushing a no-op history entry and
                        // recompositing the canvas when seed == fill.
                        if cur_px != col {
                            self.doc.push_history("Fill with Color");
                            // Grow layer bounds like painting does, so a
                            // click outside the raster still fills (the
                            // grown area starts transparent).
                            self.ensure_active_bounds(IRect::new(six, siy, 1, 1));
                            let (lx, ly) = self.to_layer(six, siy);
                            let r = &mut self.doc.active_layer_mut().raster;
                            let changed = flood_fill(r, lx, ly, col, 0);
                            if !changed.is_empty() {
                                // flood_fill bounds are layer-local; offset
                                // them into canvas coords for the region
                                // compositor.
                                let layer = self.doc.active_layer();
                                self.mark_region_dirty((
                                    changed.x + layer.ox,
                                    changed.y + layer.oy,
                                    changed.right() + layer.ox,
                                    changed.bottom() + layer.oy,
                                ));
                                self.status_msg = "Filled region".into();
                            }
                        }
                    }
                }
                Tool::Picker => {
                    if start_in_image {
                        if let Some(c) = self.doc.pick(six, siy) {
                            if self.shift_down {
                                self.secondary = c;
                            } else {
                                self.primary = c;
                            }
                            self.color_target_primary = !self.shift_down;
                            self.sync_color_fields();
                            self.status_msg =
                                format!("Picked #{:02X}{:02X}{:02X}", c[0], c[1], c[2]);
                        }
                        self.set_tool(self.prev_tool);
                        self.mark_dirty();
                    }
                }
                Tool::Text => {
                    self.commit_text_edit();
                    self.text_edit = Some(TextEdit {
                        start: (six, siy),
                        cur: (six, siy),
                        text: String::new(),
                    });
                    self.status_msg =
                        "Type text - Enter: new line; click away or switch tool: finish; Esc: cancel"
                            .into();
                    self.mark_dirty();
                }
                Tool::Line | Tool::Rectangle | Tool::Ellipse => {
                    self.drag = Some(Drag::Shape {
                        start: (six, siy),
                        cur: (six, siy),
                    });
                }
                Tool::Select => {
                    self.drag = Some(Drag::Select { start: (six, siy) });
                    self.selection = None;
                }
                Tool::Zoom => {
                    let (zx, zy) = press_pos.unwrap_or((px, py));
                    let f = if self.alt_down { 1.0 / 1.5 } else { 1.5 };
                    self.zoom_at_pointer(zx, zy, f);
                }
                Tool::MoveLayer => {
                    // History snapshot and full-res drag surfaces are
                    // deferred until the layer actually moves (a plain
                    // click must not push a no-op undo step or clear redo).
                    self.drag_orig = Some({
                        let l = self.doc.active_layer();
                        (l.ox, l.oy)
                    });
                    self.drag = Some(Drag::Move { start: (six, siy) });
                    self.drag_below = None;
                    self.drag_surface = None;
                }
            }
        }

        // Track the placing-drag corner of an in-progress text box.
        if !modal && self.text_edit.is_some() && (self.left_down || ui.st.release.is_some()) {
            if let Some(edit) = &mut self.text_edit {
                edit.cur = (ix, iy);
            }
        }

        // Continue an active drag on motion OR on release: when a
        // Motion+Release pair arrives in one dispatch batch `left_down`
        // is already false, and the final segment still belongs to the
        // stroke / shape preview.
        if !modal && self.drag.is_some() && (self.left_down || ui.st.release.is_some()) {
            match self.drag {
                Some(Drag::Stroke { last, erase }) => {
                    // Clamp wild excursions so stroke interpolation
                    // stays bounded when the pointer leaves the image.
                    let cx = ix.clamp(-64, self.doc.w as i32 + 64);
                    let cy = iy.clamp(-64, self.doc.h as i32 + 64);
                    // A repaint without pointer motion must not stamp
                    // the last dab again (semi-transparent brushes
                    // would double-blend).
                    if (cx, cy) != last {
                        self.stroke_line(last.0, last.1, cx, cy, erase);
                        if let Some(Drag::Stroke { last: l, .. }) = &mut self.drag {
                            *l = (cx, cy);
                        }
                    }
                }
                Some(Drag::Shape { cur, .. }) => {
                    if (ix, iy) != cur {
                        if let Some(Drag::Shape { cur: c, .. }) = &mut self.drag {
                            *c = (ix, iy);
                        }
                    }
                }
                Some(Drag::Select { start }) => {
                    if (ix, iy) != start {
                        let r = IRect::span(start.0, start.1, ix, iy).clamp(self.doc.w, self.doc.h);
                        self.selection = if r.is_empty() { None } else { Some(r) };
                    }
                }
                Some(Drag::Move { start }) => {
                    // No doc mutation during the drag: draw_canvas
                    // paints the cached drag surfaces at the pointer
                    // delta; the offset commits on release below.
                    if (ix, iy) != start {
                        self.ensure_move_surfaces();
                    }
                }
                _ => {}
            }
        }

        // Finish on release.
        if ui.st.release.is_some() {
            match self.drag.take() {
                Some(Drag::Shape { start, cur }) => {
                    self.commit_shape(start, cur);
                }
                Some(Drag::Move { start }) => {
                    if let Some((oox, ooy)) = self.drag_orig.take() {
                        let (dx, dy) = (ix - start.0, iy - start.1);
                        if dx != 0 || dy != 0 {
                            self.doc.push_history("Move Layer");
                            let prev = self.doc.active_layer().canvas_rect();
                            let layer = self.doc.active_layer_mut();
                            layer.ox = oox + dx;
                            layer.oy = ooy + dy;
                            let newr = layer.canvas_rect();
                            let (ux0, uy0) = (prev.x.min(newr.x), prev.y.min(newr.y));
                            let (ux1, uy1) = (
                                prev.right().max(newr.right()),
                                prev.bottom().max(newr.bottom()),
                            );
                            self.mark_region_dirty((ux0, uy0, ux1, uy1));
                            self.mark_dirty();
                            self.status_msg = "Layer moved".into();
                        }
                    }
                    self.drag_surface = None;
                    self.drag_below = None;
                }
                Some(Drag::Select { .. }) => {
                    if let Some(s) = self.selection {
                        if s.w < 2 || s.h < 2 {
                            self.selection = None;
                        } else {
                            self.status_msg =
                                format!("Selection {}×{} @ {},{}", s.w, s.h, s.x, s.y);
                        }
                    }
                    self.mark_dirty();
                }
                Some(Drag::Stroke { .. }) => {
                    // History entry was pushed at press; refresh the
                    // toolbar Undo state and History panel now.
                    self.mark_dirty();
                }
                _ => {}
            }
        }
    }

    fn ensure_move_surfaces(&mut self) {
        if self.drag_below.is_some() && self.drag_surface.is_some() {
            return;
        }
        self.drag_below = Some(raster_to_surface(
            &self.doc.composite_excluding(self.doc.active),
        ));
        let opacity = self.doc.active_layer().opacity;
        if opacity < 1.0 {
            // Preview must match the committed composite.
            let mut scaled = self.doc.active_layer().raster.clone();
            scale_alpha(&mut scaled, opacity);
            self.drag_surface = Some(raster_to_surface(&scaled));
        } else {
            self.drag_surface = Some(raster_to_surface(&self.doc.active_layer().raster));
        }
    }

    /// Canvas image coords -> active-layer local coords.
    fn to_layer(&self, ix: i32, iy: i32) -> (i32, i32) {
        let l = self.doc.active_layer();
        (ix - l.ox, iy - l.oy)
    }

    /// Grow the active layer's bounds (with padding, clamped to
    /// the canvas) so `need` (canvas coords) is inside them:
    /// Photoshop grows layer bounds when painting past them.
    fn ensure_active_bounds(&mut self, need: IRect) {
        let need = need.clamp(self.doc.w, self.doc.h);
        if need.is_empty() {
            return;
        }
        let cur = self.doc.active_layer().canvas_rect();
        // Pad only the sides `need` actually extends beyond the current
        // rect; padding the union unconditionally ratcheted small offset
        // layers +128px on every interior stroke event.
        let ux0 = if need.x < cur.x {
            (need.x - 128).max(0)
        } else {
            cur.x
        };
        let uy0 = if need.y < cur.y {
            (need.y - 128).max(0)
        } else {
            cur.y
        };
        let ux1 = if need.right() > cur.right() {
            (need.right() + 128).min(self.doc.w as i32)
        } else {
            cur.right()
        };
        let uy1 = if need.bottom() > cur.bottom() {
            (need.bottom() + 128).min(self.doc.h as i32)
        } else {
            cur.bottom()
        };
        if ux0 == cur.x && uy0 == cur.y && ux1 == cur.right() && uy1 == cur.bottom() {
            return;
        }
        let layer = self.doc.active_layer_mut();
        let mut grown = Raster::transparent((ux1 - ux0) as u32, (uy1 - uy0) as u32);
        grown.paste_over(&layer.raster, layer.ox - ux0, layer.oy - uy0);
        layer.raster = grown;
        layer.ox = ux0;
        layer.oy = uy0;
        // The caller marks the painted region dirty right after:
        // update_region_surfaces refreshes the active thumbnail and
        // the composite region, so no full surface rebuild is needed.
    }

    fn stroke_to(&mut self, x: i32, y: i32, _strength: u8, pencil: bool) {
        let size = if pencil { 1 } else { self.brush_size };
        let mut col = if self.tool == Tool::Eraser {
            TRANSPARENT
        } else {
            self.primary
        };
        if pencil {
            col[3] = 255;
        }
        let half0 = (size as i32) / 2;
        self.ensure_active_bounds(IRect::new(x - half0 - 1, y - half0 - 1, size + 2, size + 2));
        let (lx, ly) = self.to_layer(x, y);
        let raster = &mut self.doc.active_layer_mut().raster;
        if self.tool == Tool::Eraser {
            stamp_erase(raster, lx, ly, size, 255);
        } else {
            stamp(raster, lx, ly, size, col);
        }
        let half = (size as i32) / 2;
        self.mark_region_dirty((
            x - half - 1,
            y - half - 1,
            x - half + size as i32 + 1,
            y - half + size as i32 + 1,
        ));
    }

    fn stroke_line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, erase: bool) {
        let size = self.brush_size;
        let col = if erase || self.tool == Tool::Eraser {
            TRANSPARENT
        } else {
            let mut c = self.primary;
            if self.tool == Tool::Pencil {
                c[3] = 255;
            }
            c
        };
        let size = if self.tool == Tool::Pencil && !erase {
            1
        } else {
            size
        };
        let half0 = (size as i32) / 2;
        self.ensure_active_bounds(IRect::new(
            x0.min(x1) - half0 - 1,
            y0.min(y1) - half0 - 1,
            ((x0.max(x1) - x0.min(x1)) + size as i32 + 2).max(0) as u32,
            ((y0.max(y1) - y0.min(y1)) + size as i32 + 2).max(0) as u32,
        ));
        let (lx0, ly0) = self.to_layer(x0, y0);
        let (lx1, ly1) = self.to_layer(x1, y1);
        let raster = &mut self.doc.active_layer_mut().raster;
        if erase || self.tool == Tool::Eraser {
            // Interpolate eraser dabs along the segment (local coords).
            let steps = ((lx1 - lx0).abs().max((ly1 - ly0).abs()).max(1)) as f64;
            for i in 0..=steps as i32 {
                let t = i as f64 / steps;
                let x = (lx0 as f64 + (lx1 - lx0) as f64 * t).round() as i32;
                let y = (ly0 as f64 + (ly1 - ly0) as f64 * t).round() as i32;
                stamp_erase(raster, x, y, size, 255);
            }
        } else {
            waypaint_core::draw_line(raster, lx0, ly0, lx1, ly1, size, col);
        }
        let half = (size as i32) / 2;
        self.mark_region_dirty((
            x0.min(x1) - half - 1,
            y0.min(y1) - half - 1,
            x0.max(x1) - half + size as i32 + 1,
            y0.max(y1) - half + size as i32 + 1,
        ));
    }

    fn commit_shape(&mut self, start: (i32, i32), cur: (i32, i32)) {
        let (prim, sec, mode, size) = (
            self.primary,
            self.secondary,
            self.shape_mode,
            self.brush_size,
        );
        let label = match self.tool {
            Tool::Line => "Line",
            Tool::Rectangle => "Rectangle",
            Tool::Ellipse => "Ellipse",
            _ => "Shape",
        };
        let half = (size as i32) / 2;
        let region = match self.tool {
            Tool::Line => (
                start.0.min(cur.0) - half - 1,
                start.1.min(cur.1) - half - 1,
                start.0.max(cur.0) - half + size as i32 + 1,
                start.1.max(cur.1) - half + size as i32 + 1,
            ),
            _ => {
                let r = IRect::span(start.0, start.1, cur.0, cur.1);
                (
                    r.x - half - 1,
                    r.y - half - 1,
                    r.right() + half + 1,
                    r.bottom() + half + 1,
                )
            }
        };
        self.doc.push_history(label);
        self.ensure_active_bounds(IRect::new(
            region.0,
            region.1,
            (region.2 - region.0).max(0) as u32,
            (region.3 - region.1).max(0) as u32,
        ));
        let (ls, lc) = (self.to_layer(start.0, start.1), self.to_layer(cur.0, cur.1));
        let raster = &mut self.doc.active_layer_mut().raster;
        match self.tool {
            Tool::Line => {
                waypaint_core::draw_line(raster, ls.0, ls.1, lc.0, lc.1, size, prim);
            }
            Tool::Rectangle => {
                let r = IRect::span(ls.0, ls.1, lc.0, lc.1);
                rect_shape(raster, r, mode, sec, prim, size);
            }
            Tool::Ellipse => {
                let r = IRect::span(ls.0, ls.1, lc.0, lc.1);
                ellipse_shape(raster, r, mode, sec, prim, size);
            }
            _ => {}
        }
        self.mark_region_dirty(region);
        self.mark_dirty();
        self.status_msg = format!("{label} drawn");
    }

    fn insert_text(&mut self, s: &str) {
        let Some(edit) = &mut self.text_edit else {
            return;
        };
        let normalized = s.replace("\r\n", "\n").replace('\r', "\n");
        for ch in normalized.chars() {
            if edit.text.len() > 100_000 {
                break;
            }
            match ch {
                '\t' => edit.text.push_str("    "),
                '\n' => edit.text.push('\n'),
                '\u{0}' => edit.text.push('\u{fffd}'),
                c if !c.is_control() => edit.text.push(c),
                _ => {}
            }
        }
    }

    /// Commit the pending inline text edit onto the active layer as
    /// one undoable "Text" step. Returns true when pixels changed.
    fn commit_text_edit(&mut self) -> bool {
        let Some(edit) = self.text_edit.take() else {
            return false;
        };
        if edit.text.trim().is_empty() {
            self.mark_dirty();
            return false;
        }
        match render_text_raster(&edit.text, self.text_size, self.primary) {
            Some((mask, true)) => {
                // render_text_raster pads glyphs by (2, 2); offset the
                // paste back so committed text aligns with the preview.
                let origin = (edit.start.0 - 2, edit.start.1 - 2);
                let region = IRect::new(origin.0, origin.1, mask.w, mask.h);
                self.doc.push_history("Text");
                self.ensure_active_bounds(region);
                let (lx, ly) = self.to_layer(origin.0, origin.1);
                self.doc.active_layer_mut().raster.paste_over(&mask, lx, ly);
                self.mark_region_dirty((region.x, region.y, region.right(), region.bottom()));
                self.mark_dirty();
                self.status_msg = "Text added".into();
                true
            }
            _ => {
                self.status_msg = "Text could not be rendered".into();
                self.mark_dirty();
                false
            }
        }
    }

    fn draw_text_preview(&self, ui: &Ui, edit: &TextEdit) {
        let (ox, oy) = self.img_origin();
        let ctx = ui.ctx;
        let size = self.text_size as f64;
        let (tw, th, line_h, ascent) = measure_text_block(&edit.text, size);
        let zoom = self.zoom;
        let sx = ox + edit.start.0 as f64 * zoom;
        let sy = oy + edit.start.1 as f64 * zoom;
        let dx0 = ox + edit.start.0 as f64 * zoom;
        let dy0 = oy + edit.start.1 as f64 * zoom;
        let dx1 = ox + (edit.cur.0 as f64 + 1.0) * zoom;
        let dy1 = oy + (edit.cur.1 as f64 + 1.0) * zoom;
        let bx0 = dx0.min(sx);
        let by0 = dy0.min(sy);
        let bx1 = dx1.max(sx + tw * zoom);
        let by1 = dy1.max(sy + th * zoom);
        // Dashed edit box around the placing drag and the text extent.
        let _ = ctx.save();
        ctx.set_dash(&[4.0, 3.0], 0.0);
        ctx.set_line_width(1.0);
        let acc = ui.st.palette.accent;
        ctx.set_source_rgb(acc.0, acc.1, acc.2);
        ctx.rectangle(bx0, by0, (bx1 - bx0).max(1.0), (by1 - by0).max(1.0));
        let _ = ctx.stroke();
        let _ = ctx.restore();
        // Text in image coordinates (scaled by zoom), primary colour.
        let _ = ctx.save();
        ctx.translate(sx, sy);
        ctx.scale(zoom, zoom);
        ctx.set_font_size(size);
        ctx.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Normal);
        let c = self.primary;
        ctx.set_source_rgba(
            c[0] as f64 / 255.0,
            c[1] as f64 / 255.0,
            c[2] as f64 / 255.0,
            c[3] as f64 / 255.0,
        );
        let mut y = ascent;
        for line in edit.text.split('\n') {
            ctx.move_to(0.0, y);
            let _ = ctx.show_text(&cairo_safe_line(line));
            y += line_h;
        }
        // End-of-text caret.
        let last = edit.text.rsplit('\n').next().unwrap_or("");
        let caret_x = measure_text_block(last, size).0;
        let lines = edit.text.split('\n').count().max(1);
        let caret_top = (lines - 1) as f64 * line_h;
        ctx.set_line_width((1.0 / zoom.max(0.01)).max(0.25));
        ctx.set_source_rgb(acc.0, acc.1, acc.2);
        ctx.move_to(caret_x, caret_top);
        ctx.line_to(caret_x, caret_top + line_h);
        let _ = ctx.stroke();
        let _ = ctx.restore();
    }

    fn draw_shape_preview(&self, ui: &Ui, start: (i32, i32), cur: (i32, i32)) {
        let (ox, oy) = self.img_origin();
        let ctx = ui.ctx;
        let prim = self.primary;
        let fill = self.secondary;
        let mode = self.shape_mode;
        let size = self.brush_size.max(1) as f64;
        let zoom = self.zoom;
        let set_color = |c: Color| {
            ctx.set_source_rgba(
                c[0] as f64 / 255.0,
                c[1] as f64 / 255.0,
                c[2] as f64 / 255.0,
                c[3] as f64 / 255.0,
            );
        };
        let _ = ctx.save();
        match self.tool {
            Tool::Line => {
                let x0 = ox + (start.0 as f64 + 0.5) * zoom;
                let y0 = oy + (start.1 as f64 + 0.5) * zoom;
                let x1 = ox + (cur.0 as f64 + 0.5) * zoom;
                let y1 = oy + (cur.1 as f64 + 0.5) * zoom;
                set_color(prim);
                ctx.set_line_width((size * zoom).max(1.0));
                ctx.set_line_cap(cairo::LineCap::Round);
                ctx.new_path();
                ctx.move_to(x0, y0);
                ctx.line_to(x1, y1);
                let _ = ctx.stroke();
            }
            Tool::Rectangle => {
                // Same bounds/raster semantics as rect_shape: the
                // drag spans both endpoint pixels (span includes
                // +1 px), and the outline is an inside band of
                // `brush_size` pixels rather than a centred stroke.
                let r = IRect::span(start.0, start.1, cur.0, cur.1);
                let sr = img_to_screen_rect(r, ox, oy, zoom);
                let bw = size * zoom;
                let inner = {
                    let iw = sr.w - 2.0 * bw;
                    let ih = sr.h - 2.0 * bw;
                    if iw > 0.0 && ih > 0.0 {
                        Some(Rect::new(sr.x + bw, sr.y + bw, iw, ih))
                    } else {
                        None
                    }
                };
                match mode {
                    ShapeMode::Filled => {
                        set_color(fill);
                        ctx.new_path();
                        ctx.rectangle(sr.x, sr.y, sr.w, sr.h);
                        let _ = ctx.fill();
                    }
                    ShapeMode::Outline => {
                        set_color(prim);
                        ctx.new_path();
                        ctx.rectangle(sr.x, sr.y, sr.w, sr.h);
                        if let Some(ir) = inner {
                            ctx.rectangle(ir.x, ir.y, ir.w, ir.h);
                        }
                        ctx.set_fill_rule(cairo::FillRule::EvenOdd);
                        let _ = ctx.fill();
                    }
                    ShapeMode::Both => {
                        set_color(prim);
                        ctx.new_path();
                        ctx.rectangle(sr.x, sr.y, sr.w, sr.h);
                        let _ = ctx.fill();
                        if let Some(ir) = inner {
                            set_color(fill);
                            ctx.new_path();
                            ctx.rectangle(ir.x, ir.y, ir.w, ir.h);
                            let _ = ctx.fill();
                        }
                    }
                }
            }
            Tool::Ellipse => {
                // Same ellipse/border geometry as ellipse_shape:
                // outer ellipse inscribed in the pixel-span rect,
                // outline band = outer minus ellipse shrunk by
                // brush_size pixels, exact fill/outline colours.
                let r = IRect::span(start.0, start.1, cur.0, cur.1);
                let sr = img_to_screen_rect(r, ox, oy, zoom);
                let cx = sr.x + sr.w / 2.0;
                let cy = sr.y + sr.h / 2.0;
                let rx = sr.w / 2.0;
                let ry = sr.h / 2.0;
                let bw = size * zoom;
                let (irx, iry) = (rx - bw, ry - bw);
                match mode {
                    ShapeMode::Filled => {
                        set_color(fill);
                        ctx.new_path();
                        ellipse_subpath(ctx, cx, cy, rx, ry);
                        let _ = ctx.fill();
                    }
                    ShapeMode::Outline => {
                        set_color(prim);
                        ctx.new_path();
                        ellipse_subpath(ctx, cx, cy, rx, ry);
                        ellipse_subpath(ctx, cx, cy, irx, iry);
                        ctx.set_fill_rule(cairo::FillRule::EvenOdd);
                        let _ = ctx.fill();
                    }
                    ShapeMode::Both => {
                        set_color(prim);
                        ctx.new_path();
                        ellipse_subpath(ctx, cx, cy, rx, ry);
                        let _ = ctx.fill();
                        if irx > 0.0 && iry > 0.0 {
                            set_color(fill);
                            ctx.new_path();
                            ellipse_subpath(ctx, cx, cy, irx, iry);
                            let _ = ctx.fill();
                        }
                    }
                }
            }
            _ => {}
        }
        let _ = ctx.restore();
    }

    fn draw_titlebar(&mut self, ui: &mut Ui, w: f64, h: f64, title: &str) -> f64 {
        let r = Rect::new(0.0, 0.0, w, TITLE_H);
        ui.fill(r, ui.st.palette.window);
        ui.hline(0.0, w, r.bottom() - 0.5, ui.st.palette.border);
        let bw = 36.0;
        let buttons = [
            ("csd-min", Rect::new(w - 3.0 * bw, 0.0, bw, TITLE_H)),
            ("csd-max", Rect::new(w - 2.0 * bw, 0.0, bw, TITLE_H)),
            ("csd-close", Rect::new(w - bw, 0.0, bw, TITLE_H)),
        ];
        for (id, rect) in buttons {
            let hovered = ui.hovered(rect);
            if hovered {
                let col = if id == "csd-close" {
                    (0.85, 0.25, 0.25)
                } else {
                    ui.st.palette.button_hover
                };
                ui.fill(rect, col);
            }
            let c = if hovered && id == "csd-close" {
                (1.0, 1.0, 1.0)
            } else {
                ui.st.palette.text
            };
            ui.ctx.set_source_rgb(c.0, c.1, c.2);
            ui.ctx.set_line_width(1.3);
            let cx = rect.x + rect.w / 2.0;
            let cy = rect.y + rect.h / 2.0;
            match id {
                "csd-min" => {
                    ui.ctx.move_to(cx - 5.0, cy + 4.0);
                    ui.ctx.line_to(cx + 5.0, cy + 4.0);
                }
                "csd-max" => {
                    if self.toplevel_maximized {
                        ui.ctx.rectangle(cx - 4.5, cy - 4.5, 7.5, 7.5);
                        ui.ctx.rectangle(cx - 1.5, cy - 1.5, 7.5, 7.5);
                    } else {
                        ui.ctx.rectangle(cx - 5.0, cy - 4.5, 10.0, 9.0);
                    }
                }
                _ => {
                    ui.ctx.move_to(cx - 5.0, cy - 5.0);
                    ui.ctx.line_to(cx + 5.0, cy + 5.0);
                    ui.ctx.move_to(cx + 5.0, cy - 5.0);
                    ui.ctx.line_to(cx - 5.0, cy + 5.0);
                }
            }
            let _ = ui.ctx.stroke();
            if ui.clickable(id, rect) {
                match id {
                    "csd-min" => {
                        if let Some(tl) = self.toplevel.as_ref() {
                            tl.set_minimized();
                        }
                    }
                    "csd-max" => self.toggle_maximized(),
                    _ => self.request_exit(),
                }
            }
        }
        let tw = ui.measure(title, FontKind::Sans, 13.0);
        ui.text(
            ((w - tw) / 2.0).max(8.0),
            ui.line_top(r, 13.0),
            title,
            FontKind::Sans,
            13.0,
            ui.st.palette.text,
        );
        if let Some((px, py)) = ui.st.press {
            if !ui.st.press_claimed && !ui.st.modal {
                let edge = 8.0;
                let (left, right, top, bottom) =
                    (px < edge, px > w - edge, py < edge, py > h - edge);
                use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;
                let edges = match (left, right, top, bottom) {
                    (true, _, true, _) => Some(ResizeEdge::TopLeft),
                    (_, true, true, _) => Some(ResizeEdge::TopRight),
                    (true, _, _, true) => Some(ResizeEdge::BottomLeft),
                    (_, true, _, true) => Some(ResizeEdge::BottomRight),
                    (true, _, _, _) => Some(ResizeEdge::Left),
                    (_, true, _, _) => Some(ResizeEdge::Right),
                    (_, _, true, _) => Some(ResizeEdge::Top),
                    (_, _, _, true) => Some(ResizeEdge::Bottom),
                    _ => None,
                };
                if let Some(edges) = edges {
                    if !self.toplevel_maximized {
                        ui.st.press_claimed = true;
                        if let (Some(tl), Some(seat)) = (self.toplevel.as_ref(), self.seat.as_ref())
                        {
                            tl.resize(seat, self.serial, edges);
                        }
                    }
                } else if r.contains(px, py) {
                    ui.st.press_claimed = true;
                    if self.press_double {
                        self.press_double = false;
                        self.toggle_maximized();
                    } else if !self.toplevel_maximized {
                        if let (Some(tl), Some(seat)) = (self.toplevel.as_ref(), self.seat.as_ref())
                        {
                            tl._move(seat, self.serial);
                        }
                    }
                }
            }
        }
        TITLE_H
    }

    // ---- dialogs ----

    /// Returns true while the dialog stays open.
    fn draw_dialog(
        &mut self,
        ui: &mut Ui,
        dlg: &mut Dialog,
        win: Rect,
        actions: &mut Vec<Action>,
    ) -> bool {
        match dlg {
            Dialog::ExpandPaste {
                raster,
                placed,
                src_w,
                src_h,
            } => {
                let text = format!(
                    "Pasted image ({src_w}×{src_h}) is larger than the canvas ({}×{}).\nExpand the canvas to fit it, or paste it centred with the overflow kept on the new layer?",
                    self.doc.w, self.doc.h
                );
                let lines = wrap_lines(&text, 52);
                let dh = (lines.len() as f64 * 18.0 + 104.0).max(180.0);
                let (content, mut close) = ui.dialog(win, "Expand Canvas?", 440.0, dh);
                for (i, line) in lines.iter().enumerate() {
                    ui.text(
                        content.x + 4.0,
                        content.y + 6.0 + i as f64 * 18.0,
                        line,
                        FontKind::Sans,
                        13.0,
                        ui.st.palette.text,
                    );
                }
                let by2 = content.bottom() - 38.0;
                if press_button_styled(
                    ui,
                    "ep-expand",
                    Rect::new(content.x, by2, 140.0, 30.0),
                    "Expand Canvas",
                    true,
                    Some((0.93, 0.55, 0.13)),
                ) {
                    actions.push(Action::PasteExpand {
                        raster: std::mem::replace(raster, Raster::transparent(1, 1)),
                        placed: *placed,
                        src_w: *src_w,
                        src_h: *src_h,
                        expand: true,
                    });
                    close = true;
                }
                if press_button(
                    ui,
                    "ep-anyway",
                    Rect::new(content.x + 148.0, by2, 150.0, 30.0),
                    "Paste Anyway",
                    true,
                ) {
                    actions.push(Action::PasteExpand {
                        raster: std::mem::replace(raster, Raster::transparent(1, 1)),
                        placed: *placed,
                        src_w: *src_w,
                        src_h: *src_h,
                        expand: false,
                    });
                    close = true;
                }
                if press_button(
                    ui,
                    "ep-cancel",
                    Rect::new(content.right() - 84.0, by2, 80.0, 30.0),
                    "Cancel",
                    true,
                ) {
                    close = true;
                }
                !close
            }
            Dialog::ColorPicker {
                target_primary,
                alpha,
                h,
                s,
                v,
                hue_s,
                sat_s,
                val_s,
                r_s,
                g_s,
                b_s,
                hex_s,
                dragging,
            } => {
                let (content, mut close) = ui.dialog(win, "Pick a Color", 440.0, 356.0);
                let cx = content.x + 104.0;
                let cy = content.y + 104.0;
                let r_out = 84.0;
                let r_in = 66.0;
                // HSV triangle: left vertex black (V=0), top-right
                // the pure hue (S=1, V=1), bottom-right white (S=0).
                let tri = [
                    (cx - 58.0, cy),
                    (cx + 42.0, cy - 52.0),
                    (cx + 42.0, cy + 52.0),
                ];

                // Wheel/triangle pointer (drag).
                let (px, py) = ui.st.pointer;
                let wheel_rect = Rect::new(cx - 92.0, cy - 92.0, 184.0, 184.0);
                ui.set_cursor(wheel_rect, CursorKind::Crosshair);
                if ui.st.press.is_some_and(|(x, y)| wheel_rect.contains(x, y))
                    && !ui.st.press_claimed
                {
                    *dragging = true;
                }
                if *dragging {
                    if ui.st.release.is_some() {
                        *dragging = false;
                    } else if self.left_down {
                        picker_pointer(h, s, v, cx, cy, tri, px, py);
                    }
                }
                sync_picker_fields(
                    *h,
                    *s,
                    *v,
                    hue_s,
                    sat_s,
                    val_s,
                    r_s,
                    g_s,
                    b_s,
                    hex_s,
                    ui.st.focus.as_deref(),
                );

                let ctx = ui.ctx;
                // Dashed bounding box (like the GIMP picker).
                let _ = ctx.save();
                ctx.set_dash(&[3.0, 3.0], 0.0);
                ctx.set_source_rgb(
                    ui.st.palette.border_strong.0,
                    ui.st.palette.border_strong.1,
                    ui.st.palette.border_strong.2,
                );
                ctx.set_line_width(1.0);
                ctx.rectangle(wheel_rect.x, wheel_rect.y, wheel_rect.w, wheel_rect.h);
                let _ = ctx.stroke();
                let _ = ctx.restore();

                // Hue ring (cached 184x184 surface; one blit per frame).
                let ring_surf = picker_ring_surface();
                let _ = ctx.save();
                let _ = ctx.set_source_surface(&ring_surf, wheel_rect.x, wheel_rect.y);
                ctx.rectangle(wheel_rect.x, wheel_rect.y, wheel_rect.w, wheel_rect.h);
                ctx.set_operator(cairo::Operator::Over);
                let _ = ctx.fill();
                let _ = ctx.restore();
                // Ring marker (tick at the current hue).
                let ang = h.to_radians();
                let (ca, sa) = (ang.cos(), ang.sin());
                ctx.set_source_rgb(0.0, 0.0, 0.0);
                ctx.set_line_width(2.0);
                ctx.new_path();
                ctx.move_to(cx + (r_in + 3.0) * ca, cy - (r_in + 3.0) * sa);
                ctx.line_to(cx + (r_out - 3.0) * ca, cy - (r_out - 3.0) * sa);
                let _ = ctx.stroke();

                // HSV triangle gradient: cached by hue in an 184x184
                // surface local to `wheel_rect` (zero offset delta).
                let tri_local = [
                    (tri[0].0 - wheel_rect.x, tri[0].1 - wheel_rect.y),
                    (tri[1].0 - wheel_rect.x, tri[1].1 - wheel_rect.y),
                    (tri[2].0 - wheel_rect.x, tri[2].1 - wheel_rect.y),
                ];
                let tri_surf = picker_tri_surface(*h, tri_local);
                let _ = ctx.save();
                let _ = ctx.set_source_surface(&tri_surf, wheel_rect.x, wheel_rect.y);
                let _ = ctx.rectangle(wheel_rect.x, wheel_rect.y, wheel_rect.w, wheel_rect.h);
                let _ = ctx.fill();
                let _ = ctx.restore();
                ctx.new_path();
                ctx.move_to(tri[0].0, tri[0].1);
                ctx.line_to(tri[1].0, tri[1].1);
                ctx.line_to(tri[2].0, tri[2].1);
                ctx.close_path();
                ctx.set_source_rgb(
                    ui.st.palette.border_strong.0,
                    ui.st.palette.border_strong.1,
                    ui.st.palette.border_strong.2,
                );
                ctx.set_line_width(1.0);
                let _ = ctx.stroke();
                // Triangle marker at the current (S, V).
                let (hue_w, white_w, black_w) = (*s * *v, *v * (1.0 - *s), 1.0 - *v);
                let (mx, my) = (
                    hue_w * tri[1].0 + white_w * tri[2].0 + black_w * tri[0].0,
                    hue_w * tri[1].1 + white_w * tri[2].1 + black_w * tri[0].1,
                );
                ctx.new_path();
                ctx.arc(mx, my, 5.0, 0.0, std::f64::consts::TAU);
                ctx.set_source_rgb(1.0, 1.0, 1.0);
                let _ = ctx.fill();
                ctx.new_path();
                ctx.arc(mx, my, 5.0, 0.0, std::f64::consts::TAU);
                ctx.set_source_rgb(0.0, 0.0, 0.0);
                ctx.set_line_width(1.5);
                let _ = ctx.stroke();

                // Preview swatch + eyedropper (picks from canvas).
                let cur_col = hsv_to_color(*h, *s, *v, *alpha);
                let preview = Rect::new(content.x + 8.0, cy + 100.0, 148.0, 30.0);
                ui.fill_rgba(
                    preview,
                    (
                        cur_col[0] as f64 / 255.0,
                        cur_col[1] as f64 / 255.0,
                        cur_col[2] as f64 / 255.0,
                        cur_col[3] as f64 / 255.0,
                    ),
                );
                ui.stroke_rrect(preview, 3.0, ui.st.palette.border_strong, 1.0);
                let eye = Rect::new(content.x + 162.0, cy + 100.0, 34.0, 30.0);
                ui.fill_rrect(eye, 3.0, ui.st.palette.button);
                ui.stroke_rrect(eye, 3.0, ui.st.palette.border, 1.0);
                draw_tool_glyph(ui, Tool::Picker, eye.inset(4.0), ui.st.palette.text);
                if ui.pressed("pk-eyedrop", eye) {
                    self.set_tool(Tool::Picker);
                    close = true;
                }

                // Right-hand fields.
                let fx0 = content.x + 212.0;
                let mut yy = content.y + 8.0;
                macro_rules! prow {
                    ($label:expr, $id:expr, $val:expr) => {{
                        let r = picker_field(ui, fx0, yy, $label, $id, $val);
                        yy += 34.0;
                        r
                    }};
                }
                let (out, up, down) = prow!("Hue:", "pk-hue", &mut *hue_s);
                if matches!(out, FieldOutcome::Changed | FieldOutcome::Submitted) {
                    if let Ok(val) = hue_s.trim().parse::<f64>() {
                        *h = val.clamp(0.0, 360.0);
                    }
                }
                if up {
                    *h = (*h + 1.0) % 360.0;
                }
                if down {
                    *h = (*h + 359.0) % 360.0;
                }
                let (out, up, down) = prow!("Saturation:", "pk-sat", &mut *sat_s);
                if matches!(out, FieldOutcome::Changed | FieldOutcome::Submitted) {
                    if let Ok(val) = sat_s.trim().parse::<f64>() {
                        *s = (val / 100.0).clamp(0.0, 1.0);
                    }
                }
                if up {
                    *s = (*s + 0.01).min(1.0);
                }
                if down {
                    *s = (*s - 0.01).max(0.0);
                }
                let (out, up, down) = prow!("Value:", "pk-val", &mut *val_s);
                if matches!(out, FieldOutcome::Changed | FieldOutcome::Submitted) {
                    if let Ok(val) = val_s.trim().parse::<f64>() {
                        *v = (val / 100.0).clamp(0.0, 1.0);
                    }
                }
                if up {
                    *v = (*v + 0.01).min(1.0);
                }
                if down {
                    *v = (*v - 0.01).max(0.0);
                }
                ui.hline(fx0, content.right(), yy + 2.0, ui.st.palette.border);
                yy += 14.0;
                let rgb_rows = [
                    ("Red:", "pk-r", &mut *r_s, 0usize),
                    ("Green:", "pk-g", &mut *g_s, 1usize),
                    ("Blue:", "pk-b", &mut *b_s, 2usize),
                ];
                for (label, id, val, ch) in rgb_rows {
                    let (out, up, down) = prow!(label, id, val);
                    let cur8 = hsv_to_color(*h, *s, *v, 255);
                    let mut rgb = [cur8[0], cur8[1], cur8[2], 255];
                    if matches!(out, FieldOutcome::Changed | FieldOutcome::Submitted) {
                        if let Ok(parsed) = val.trim().parse::<f64>() {
                            rgb[ch] = parsed.clamp(0.0, 255.0).round() as u8;
                        }
                    }
                    if up {
                        rgb[ch] = rgb[ch].saturating_add(1);
                    }
                    if down {
                        rgb[ch] = rgb[ch].saturating_sub(1);
                    }
                    if (up || down)
                        || matches!(out, FieldOutcome::Changed | FieldOutcome::Submitted)
                    {
                        let (nh, ns, nv) = rgb_to_hsv(rgb);
                        *h = nh;
                        *s = ns;
                        *v = nv;
                    }
                    let _ = val;
                }
                ui.hline(fx0, content.right(), yy + 2.0, ui.st.palette.border);
                yy += 14.0;
                ui.text(
                    fx0,
                    ui.line_top(Rect::new(fx0, yy, 70.0, 24.0), 13.0),
                    "Color name:",
                    FontKind::Sans,
                    13.0,
                    ui.st.palette.text,
                );
                let hex_out = ui.text_field(
                    "pk-hex",
                    Rect::new(fx0 + 72.0, yy, 118.0, 24.0),
                    &mut *hex_s,
                    true,
                );
                if matches!(hex_out, FieldOutcome::Changed | FieldOutcome::Submitted) {
                    let t = hex_s.trim().trim_start_matches('#');
                    if t.len() == 6 {
                        if let Ok(parsed) = u32::from_str_radix(t, 16) {
                            let rgb =
                                [(parsed >> 16) as u8, (parsed >> 8) as u8, parsed as u8, 255];
                            let (nh, ns, nv) = rgb_to_hsv(rgb);
                            *h = nh;
                            *s = ns;
                            *v = nv;
                        }
                    }
                }
                sync_picker_fields(
                    *h,
                    *s,
                    *v,
                    hue_s,
                    sat_s,
                    val_s,
                    r_s,
                    g_s,
                    b_s,
                    hex_s,
                    ui.st.focus.as_deref(),
                );

                let by2 = content.bottom() - 38.0;
                if press_button(
                    ui,
                    "pk-cancel",
                    Rect::new(content.right() - 176.0, by2, 84.0, 30.0),
                    "Cancel",
                    true,
                ) {
                    close = true;
                }
                if press_button_styled(
                    ui,
                    "pk-ok",
                    Rect::new(content.right() - 88.0, by2, 80.0, 30.0),
                    "OK",
                    true,
                    Some((0.93, 0.55, 0.13)),
                ) {
                    let c = hsv_to_color(*h, *s, *v, *alpha);
                    self.color_target_primary = *target_primary;
                    self.set_active_color(c);
                    self.sync_color_fields();
                    close = true;
                }
                !close
            }
            Dialog::New {
                w: ws,
                h: hs,
                bg,
                clipboard,
            } => {
                let (content, x_clicked) = ui.dialog(win, "New Image", 360.0, 240.0);
                let mut y = content.y + 4.0;
                let row = |ui: &mut Ui,
                           label: &str,
                           id: &str,
                           val: &mut String,
                           y: &mut f64|
                 -> FieldOutcome {
                    ui.text(
                        content.x,
                        ui.line_top(Rect::new(content.x, *y, 90.0, 26.0), 13.0),
                        label,
                        FontKind::Sans,
                        13.0,
                        ui.st.palette.text,
                    );
                    let out =
                        ui.text_field(id, Rect::new(content.x + 96.0, *y, 110.0, 26.0), val, true);
                    *y += 34.0;
                    out
                };
                let size_opts = new_size_options(*clipboard);
                let size_cur = new_size_current_label(*clipboard, ws, hs);
                ui.text(
                    content.x,
                    ui.line_top(Rect::new(content.x, y, 90.0, 26.0), 13.0),
                    "Preset:",
                    FontKind::Sans,
                    13.0,
                    ui.st.palette.text,
                );
                let combo_w = ui
                    .combo_fit_width(&size_opts)
                    .clamp(160.0, (content.w - 96.0).min(240.0));
                ui.combo(
                    "new-preset",
                    Rect::new(content.x + 96.0, y + 1.0, combo_w, 24.0),
                    &size_cur,
                    &size_opts,
                );
                y += 34.0;
                let ow = row(ui, "Width:", "new-w", ws, &mut y);
                let oh = row(ui, "Height:", "new-h", hs, &mut y);
                ui.text(
                    content.x,
                    ui.line_top(Rect::new(content.x, y, 90.0, 26.0), 13.0),
                    "Background:",
                    FontKind::Sans,
                    13.0,
                    ui.st.palette.text,
                );
                ui.combo(
                    "new-bg",
                    Rect::new(content.x + 96.0, y + 1.0, 150.0, 24.0),
                    bg,
                    &[
                        "Transparent".to_string(),
                        "White".to_string(),
                        "Black".to_string(),
                    ],
                );
                y += 40.0;
                let mut close = x_clicked;
                let submit =
                    matches!(ow, FieldOutcome::Submitted) || matches!(oh, FieldOutcome::Submitted);
                if matches!(ow, FieldOutcome::Cancelled) || matches!(oh, FieldOutcome::Cancelled) {
                    close = true;
                }
                if press_button(
                    ui,
                    "dlg-cancel",
                    Rect::new(content.right() - 172.0, y, 80.0, 28.0),
                    "Cancel",
                    true,
                ) {
                    close = true;
                }
                if submit
                    || press_button(
                        ui,
                        "dlg-ok",
                        Rect::new(content.right() - 84.0, y, 80.0, 28.0),
                        "Create",
                        true,
                    )
                {
                    actions.push(Action::NewConfirm {
                        w: ws.clone(),
                        h: hs.clone(),
                        bg: bg.clone(),
                    });
                    close = true;
                }
                !close
            }
            Dialog::Resize { w: ws, h: hs } => {
                let (content, x_clicked) = ui.dialog(win, "Resize Canvas", 320.0, 182.0);
                let cur = format!("{} × {}", self.doc.w, self.doc.h);
                ui.text(
                    content.x,
                    content.y + 2.0,
                    &cur,
                    FontKind::Sans,
                    12.0,
                    ui.st.palette.text_dim,
                );
                let mut y = content.y + 28.0;
                let ow = {
                    ui.text(
                        content.x,
                        ui.line_top(Rect::new(content.x, y, 90.0, 26.0), 13.0),
                        "Width:",
                        FontKind::Sans,
                        13.0,
                        ui.st.palette.text,
                    );
                    let o = ui.text_field(
                        "rsz-w",
                        Rect::new(content.x + 96.0, y, 110.0, 26.0),
                        ws,
                        true,
                    );
                    y += 34.0;
                    o
                };
                let oh = {
                    ui.text(
                        content.x,
                        ui.line_top(Rect::new(content.x, y, 90.0, 26.0), 13.0),
                        "Height:",
                        FontKind::Sans,
                        13.0,
                        ui.st.palette.text,
                    );
                    let o = ui.text_field(
                        "rsz-h",
                        Rect::new(content.x + 96.0, y, 110.0, 26.0),
                        hs,
                        true,
                    );
                    o
                };
                y += 40.0;
                let mut close = x_clicked
                    || matches!(ow, FieldOutcome::Cancelled)
                    || matches!(oh, FieldOutcome::Cancelled);
                if press_button(
                    ui,
                    "dlg-cancel",
                    Rect::new(content.right() - 172.0, y, 80.0, 28.0),
                    "Cancel",
                    true,
                ) {
                    close = true;
                }
                if matches!(ow, FieldOutcome::Submitted)
                    || matches!(oh, FieldOutcome::Submitted)
                    || press_button(
                        ui,
                        "dlg-ok",
                        Rect::new(content.right() - 84.0, y, 80.0, 28.0),
                        "Resize",
                        true,
                    )
                {
                    actions.push(Action::ResizeConfirm {
                        w: ws.clone(),
                        h: hs.clone(),
                    });
                    close = true;
                }
                !close
            }
            Dialog::About => {
                let (content, mut close) = ui.dialog(win, "About Waypaint", 380.0, 238.0);
                let lines = [
                    "Waypaint 0.1.0",
                    "A minimal Paint.NET-style raster editor",
                    "for Wayland (Rust + Cairo, no toolkit).",
                    "",
                    "Tools: Select, Brush, Pencil, Eraser, Fill,",
                    "Picker, Line, Rectangle, Ellipse, Text, Zoom,",
                    "Move Layer. Crop: select, then Image > Crop.",
                    "Paste: centred new layer (asks before enlarging).",
                ];
                for (i, line) in lines.iter().enumerate() {
                    ui.text(
                        content.x + 4.0,
                        content.y + 4.0 + i as f64 * 17.0,
                        line,
                        FontKind::Sans,
                        13.0,
                        ui.st.palette.text,
                    );
                }
                if press_button(
                    ui,
                    "dlg-ok",
                    Rect::new(content.right() - 84.0, content.bottom() - 36.0, 80.0, 28.0),
                    "OK",
                    true,
                ) {
                    close = true;
                }
                !close
            }
            Dialog::Message(text) => {
                let lines = wrap_lines(text, 52);
                let dh = (lines.len() as f64 * 18.0 + 104.0).max(150.0);
                let (content, mut close) = ui.dialog(win, "Waypaint", 380.0, dh);
                for (i, line) in lines.iter().enumerate() {
                    ui.text(
                        content.x + 4.0,
                        content.y + 6.0 + i as f64 * 18.0,
                        line,
                        FontKind::Sans,
                        13.0,
                        ui.st.palette.text,
                    );
                }
                if press_button(
                    ui,
                    "dlg-ok",
                    Rect::new(content.right() - 84.0, content.bottom() - 36.0, 80.0, 28.0),
                    "OK",
                    true,
                ) {
                    close = true;
                }
                !close
            }
            Dialog::Confirm { text, pending } => {
                let (content, mut close) = ui.dialog(win, "Unsaved Changes", 380.0, 160.0);
                ui.text(
                    content.x + 4.0,
                    content.y + 8.0,
                    text,
                    FontKind::Sans,
                    13.0,
                    ui.st.palette.text,
                );
                let by = content.bottom() - 36.0;
                if press_button(
                    ui,
                    "cf-save",
                    Rect::new(content.x, by, 110.0, 28.0),
                    "Save",
                    true,
                ) {
                    actions.push(Action::ConfirmSave(pending.clone()));
                    close = true;
                }
                if press_button(
                    ui,
                    "cf-discard",
                    Rect::new(content.x + 118.0, by, 110.0, 28.0),
                    "Discard",
                    true,
                ) {
                    actions.push(Action::ConfirmDiscard(pending.clone()));
                    close = true;
                }
                if press_button(
                    ui,
                    "cf-cancel",
                    Rect::new(content.right() - 84.0, by, 80.0, 28.0),
                    "Cancel",
                    true,
                ) {
                    actions.push(Action::ConfirmCancel);
                    close = true;
                }
                !close
            }
        }
    }

    // ---- actions ----

    pub fn request_exit(&mut self) {
        if self.dialog.is_some() {
            return;
        }
        if self.doc.dirty {
            self.dialog = Some(Dialog::Confirm {
                text: "Save changes before exiting?".to_string(),
                pending: Pending::Exit,
            });
        } else {
            self.running = false;
        }
        self.mark_dirty();
    }

    fn confirm_if_dirty(&mut self, pending: Pending, what: &str) -> bool {
        if self.doc.dirty {
            self.dialog = Some(Dialog::Confirm {
                text: format!("Save changes before {what}?"),
                pending,
            });
            self.mark_dirty();
            true
        } else {
            false
        }
    }

    /// Open a dropped file path with the same unsaved-changes prompt
    /// as File > Open (drops must not silently discard dirty edits).
    pub fn request_open_path(&mut self, path: PathBuf) {
        if self.dialog.is_some() {
            return;
        }
        if !self.confirm_if_dirty(Pending::OpenPath(path.clone()), "opening an image") {
            self.open_path(path);
        }
    }

    pub fn open_path(&mut self, path: PathBuf) {
        match waypaint_core::load_raster(&path) {
            Ok(r) => {
                self.doc = Document::from_raster(r, Some(path.clone()));
                self.reset_view_after_doc_change();
                self.status_msg = format!("Opened {}", path.display());
            }
            Err(e) => {
                self.dialog = Some(Dialog::Message(format!("Cannot open image:\n{e}")));
            }
        }
        self.mark_dirty();
    }

    fn save_as_new(&mut self) -> bool {
        let name = self
            .doc
            .path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "untitled.png".to_string());
        let picked = rfd::FileDialog::new()
            .set_title("Save As")
            .add_filter("Images", &["png", "jpg", "jpeg", "bmp", "gif"])
            .set_file_name(&name)
            .save_file();
        match picked {
            Some(p) => self.save_to(p),
            None => false,
        }
    }

    fn save_to(&mut self, path: PathBuf) -> bool {
        let raster = self.doc.composite();
        match waypaint_core::save_raster(&path, raster) {
            Ok(()) => {
                self.doc.path = Some(path.clone());
                self.doc.dirty = false;
                self.status_msg = format!("Saved {}", path.display());
                true
            }
            Err(e) => {
                self.dialog = Some(Dialog::Message(format!("Cannot save image:\n{e}")));
                false
            }
        }
    }

    fn save_document(&mut self) -> bool {
        match self.doc.path.clone() {
            Some(p) => self.save_to(p),
            None => self.save_as_new(),
        }
    }

    fn proceed_pending(&mut self, pending: Pending) {
        match pending {
            Pending::Exit => self.running = false,
            Pending::New => self.open_new_dialog(),
            Pending::OpenPath(p) => self.open_path(p),
        }
    }

    /// Clipboard image bytes: cached own PNG or receive an external
    /// offer through the stored connection.
    fn fetch_clipboard_image(&mut self) -> Option<Vec<u8>> {
        match self.own_clipboard_image() {
            Some(b) => Some(b),
            None => match self.conn_stored.clone() {
                Some(conn) => self.clipboard_image(&conn),
                None => None,
            },
        }
    }

    /// Size of the visible clipboard image (same shadow-trimmed
    /// bounds that paste uses), if there is a decodable image.
    fn clipboard_image_dims(&mut self) -> Option<(u32, u32)> {
        if !self.clipboard_has_image() {
            return None;
        }
        let bytes = self.fetch_clipboard_image()?;
        let raster = waypaint_core::decode_bytes(&bytes).ok()?;
        let (trimmed, _, _) = trim_transparent(raster);
        Some((trimmed.w, trimmed.h))
    }

    fn open_new_dialog(&mut self) {
        // Default to the clipboard image's exact visible size so a
        // following paste fits without an overflow prompt; the preset
        // dropdown offers standard sizes instead.
        let clipboard = self.clipboard_image_dims();
        let (w, h) = clipboard.unwrap_or((800, 600));
        let w = w.to_string();
        let h = h.to_string();
        let len = w.len();
        self.dialog = Some(Dialog::New {
            w,
            h,
            bg: "White".to_string(),
            clipboard,
        });
        self.ui.focus_field("new-w", len, true);
        self.mark_dirty();
    }

    fn do_action(&mut self, action: Action) {
        if self.text_edit.is_some() {
            match action {
                Action::Undo | Action::Redo => return,
                _ => {
                    self.commit_text_edit();
                }
            }
        }
        match action {
            Action::New => {
                if !self.confirm_if_dirty(Pending::New, "creating a new image") {
                    self.open_new_dialog();
                }
            }
            Action::Open => {
                let picked = rfd::FileDialog::new()
                    .set_title("Open Image")
                    .add_filter("Images", &["png", "jpg", "jpeg", "bmp", "gif"])
                    .pick_file();
                if let Some(p) = picked {
                    if !self.confirm_if_dirty(Pending::OpenPath(p.clone()), "opening an image") {
                        self.open_path(p);
                    }
                }
            }
            Action::Save => {
                let _ = self.save_document();
            }
            Action::SaveAs => {
                let _ = self.save_as_new();
            }
            Action::Exit => self.request_exit(),
            Action::Undo => {
                if self.drag.is_some() {
                    return;
                }
                if let Some(label) = self.doc.undo() {
                    self.selection = self
                        .selection
                        .filter(|s| !s.clamp(self.doc.w, self.doc.h).is_empty());
                    self.mark_canvas_dirty();
                    self.status_msg = format!("Undid: {label}");
                }
            }
            Action::Redo => {
                if self.drag.is_some() {
                    return;
                }
                if let Some(label) = self.doc.redo() {
                    self.selection = self
                        .selection
                        .filter(|s| !s.clamp(self.doc.w, self.doc.h).is_empty());
                    self.mark_canvas_dirty();
                    self.status_msg = format!("Redid: {label}");
                }
            }
            Action::Copy => self.copy_image(),
            Action::Paste => self.paste_image(),
            Action::CropToSelection => self.crop_to_selection(),
            Action::ClearSelection => self.clear_selection(),
            Action::Resize => {
                self.dialog = Some(Dialog::Resize {
                    w: self.doc.w.to_string(),
                    h: self.doc.h.to_string(),
                });
                self.ui
                    .focus_field("rsz-w", self.doc.w.to_string().len(), true);
            }
            Action::FlipHorizontal => {
                self.doc.push_history("Flip Horizontal");
                self.doc.flip_horizontal();
                self.mark_canvas_dirty();
            }
            Action::FlipVertical => {
                self.doc.push_history("Flip Vertical");
                self.doc.flip_vertical();
                self.mark_canvas_dirty();
            }
            Action::Rotate90 => {
                self.doc.push_history("Rotate 90° Clockwise");
                self.doc.rotate90_cw();
                self.selection = None;
                self.mark_canvas_dirty();
                self.fit_to_window();
            }
            Action::AddLayer => {
                self.doc.push_history("Add Layer");
                let _ = self.doc.add_layer("Layer");
                self.mark_canvas_dirty();
            }
            Action::DuplicateLayer => {
                self.doc.push_history("Duplicate Layer");
                self.doc.duplicate_layer();
                self.mark_canvas_dirty();
            }
            Action::DeleteLayer => {
                self.doc.push_history("Delete Layer");
                self.doc.delete_layer();
                self.mark_canvas_dirty();
            }
            Action::MergeDown => {
                self.doc.push_history("Merge Layer Down");
                self.doc.merge_down();
                self.mark_canvas_dirty();
            }
            Action::ZoomIn => self.zoom_center(1.5),
            Action::ZoomOut => self.zoom_center(1.0 / 1.5),
            Action::Zoom100 => {
                let f = self.device_zoom() / self.zoom;
                self.zoom_center(f);
            }
            Action::ZoomFit => self.fit_to_window(),
            Action::ToggleDark => {
                self.dark_theme = !self.dark_theme;
            }
            Action::About => {
                self.dialog = Some(Dialog::About);
            }
            Action::OpenColorPicker => {
                let c = self.active_color();
                let (h, s, v) = rgb_to_hsv(c);
                let (mut hue_s, mut sat_s, mut val_s, mut r_s, mut g_s, mut b_s, mut hex_s) = (
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                );
                sync_picker_fields(
                    h, s, v, &mut hue_s, &mut sat_s, &mut val_s, &mut r_s, &mut g_s, &mut b_s,
                    &mut hex_s, None,
                );
                self.dialog = Some(Dialog::ColorPicker {
                    target_primary: self.color_target_primary,
                    alpha: c[3],
                    h,
                    s,
                    v,
                    hue_s,
                    sat_s,
                    val_s,
                    r_s,
                    g_s,
                    b_s,
                    hex_s,
                    dragging: false,
                });
            }
            Action::NewConfirm { w, h, bg } => {
                let nw = w.trim().parse::<u32>().unwrap_or(800).clamp(1, 8192);
                let nh = h.trim().parse::<u32>().unwrap_or(600).clamp(1, 8192);
                let background = match bg.as_str() {
                    "White" => Some(WHITE),
                    "Black" => Some([0, 0, 0, 255]),
                    _ => None,
                };
                self.doc = Document::new(nw, nh, background);
                self.reset_view_after_doc_change();
                // Show a new canvas at actual device-pixel 100%
                // centered instead of auto-zooming to fit the window.
                self.zoom_100_centered();
                self.status_msg = format!("New image {nw}×{nh}");
            }
            Action::ResizeConfirm { w, h } => {
                let nw = w.trim().parse::<u32>().unwrap_or(self.doc.w).clamp(1, 8192);
                let nh = h.trim().parse::<u32>().unwrap_or(self.doc.h).clamp(1, 8192);
                self.doc.push_history("Resize Canvas");
                self.doc.resize_canvas(nw, nh);
                self.selection = self.selection.filter(|s| !s.clamp(nw, nh).is_empty());
                self.mark_canvas_dirty();
                self.status_msg = format!("Canvas resized to {nw}×{nh}");
            }
            Action::PasteExpand {
                raster,
                placed,
                src_w,
                src_h,
                expand,
            } => {
                self.doc.push_history("Paste");
                let (ox, oy) = if expand {
                    let (shx, shy) = self.doc.expand_to_fit(placed);
                    (placed.x + shx, placed.y + shy)
                } else {
                    (placed.x, placed.y)
                };
                let (tw, th) = (raster.w, raster.h);
                self.doc.paste_at(raster, ox, oy, "Pasted Layer");
                self.selection = None;
                self.mark_canvas_dirty();
                if expand {
                    // Show the expanded paste at device-pixel
                    // 100%, centred (like post-crop zoom).
                    self.zoom_100_centered();
                }
                self.status_msg = if expand {
                    if (tw, th) != (src_w, src_h) {
                        format!(
                            "Pasted {tw}×{th} layer (trimmed from {src_w}×{src_h}), canvas expanded to {}×{}",
                            self.doc.w, self.doc.h
                        )
                    } else {
                        format!(
                            "Pasted {tw}×{th} layer, canvas expanded to {}×{}",
                            self.doc.w, self.doc.h
                        )
                    }
                } else if (tw, th) != (src_w, src_h) {
                    format!("Pasted {tw}×{th} layer (trimmed from {src_w}×{src_h})")
                } else {
                    format!("Pasted {tw}×{th} layer")
                };
            }
            Action::ConfirmSave(pending) => {
                self.dialog = None;
                if self.save_document() {
                    self.proceed_pending(pending);
                }
            }
            Action::ConfirmDiscard(pending) => {
                self.dialog = None;
                self.proceed_pending(pending);
            }
            Action::ConfirmCancel => {
                self.dialog = None;
                self.after_save = None;
            }
        }
        self.mark_dirty();
    }

    fn crop_to_selection(&mut self) {
        let Some(sel) = self.selection else { return };
        let r = sel.clamp(self.doc.w, self.doc.h);
        if r.is_empty() {
            return;
        }
        self.doc.push_history("Crop to Selection");
        self.doc.crop(r);
        self.selection = None;
        self.mark_canvas_dirty();
        // After cropping, show the result at 100% (centred), not
        // fit-to-window: a small crop would otherwise be blown up
        // to fill the window.
        self.zoom_100_centered();
        self.status_msg = format!("Cropped to {}×{}", r.w, r.h);
        self.mark_dirty();
    }

    fn clear_selection(&mut self) {
        let Some(sel) = self.selection else { return };
        let r = sel.clamp(self.doc.w, self.doc.h);
        if r.is_empty() {
            return;
        }
        self.doc.push_history("Clear Selection");
        let (ox, oy) = {
            let l = self.doc.active_layer();
            (l.ox, l.oy)
        };
        {
            let layer = self.doc.active_layer_mut();
            let lw = layer.raster.w as i32;
            let lh = layer.raster.h as i32;
            let lx0 = (r.x - ox).max(0);
            let ly0 = (r.y - oy).max(0);
            let lx1 = (r.right() - ox).min(lw);
            let ly1 = (r.bottom() - oy).min(lh);
            if lx1 > lx0 && ly1 > ly0 {
                let w = layer.raster.w as usize;
                for y in ly0..ly1 {
                    let start = (y as usize * w + lx0 as usize) * 4;
                    let end = (y as usize * w + lx1 as usize) * 4;
                    layer.raster.px[start..end].fill(0);
                }
            }
        }
        self.mark_region_dirty((r.x, r.y, r.right(), r.bottom()));
        self.status_msg = "Selection cleared".into();
    }

    fn copy_image(&mut self) {
        let raster = match self.selection {
            Some(sel) => {
                let r = sel.clamp(self.doc.w, self.doc.h);
                if r.is_empty() {
                    self.doc.composite()
                } else {
                    // Composite just the selected rect instead of the
                    // whole canvas + crop copy (large win at 4K).
                    self.doc.composite_region(r)
                }
            }
            None => self.doc.composite(),
        };
        let (rw, rh) = (raster.w, raster.h);
        match waypaint_core::encode_png(raster) {
            Ok(bytes) => {
                // Cache for the own-clipboard paste shortcut (see
                // clipboard_image in main.rs); publishing via
                // set_clipboard_image also caches. Without a
                // connection (tests) the cache still fills.
                if let Some(qh) = self.qh_stored.clone() {
                    self.set_clipboard_image(&qh, bytes);
                    self.status_msg = format!("Copied {rw}×{rh} image");
                } else {
                    self.clipboard_png = bytes;
                    self.own_clipboard = true;
                }
            }
            Err(e) => self.status_msg = format!("Copy failed: {e}"),
        }
        self.mark_dirty();
    }

    fn paste_image(&mut self) {
        // Own-clipboard cache needs no connection; external
        // offers receive through the stored connection.
        let bytes = self.fetch_clipboard_image();
        let Some(bytes) = bytes else {
            self.status_msg = "Clipboard has no image".into();
            self.mark_dirty();
            return;
        };
        match waypaint_core::decode_bytes(&bytes) {
            Ok(src) => {
                // Photoshop model: trim transparent borders, centre
                // the trimmed image as a new layer. Oversized pastes
                // would overflow -- ask before expanding the canvas
                // (the user can paste clipped instead, keeping the
                // overflow pixels on the layer to move into view).
                let (src_w0, src_h0) = (src.w, src.h);
                let (trimmed, _, _) = trim_transparent(src);
                let placed = self.doc.placed_paste_rect(trimmed.w, trimmed.h);
                let overflow = placed.x < 0
                    || placed.y < 0
                    || placed.right() > self.doc.w as i32
                    || placed.bottom() > self.doc.h as i32;
                if overflow {
                    self.dialog = Some(Dialog::ExpandPaste {
                        raster: trimmed,
                        placed,
                        src_w: src_w0,
                        src_h: src_h0,
                    });
                    self.status_msg = "Pasted image is larger than the canvas".into();
                } else {
                    self.doc.push_history("Paste");
                    let (tw, th) = (trimmed.w, trimmed.h);
                    self.doc
                        .paste_at(trimmed, placed.x, placed.y, "Pasted Layer");
                    self.selection = None;
                    self.mark_canvas_dirty();
                    self.status_msg = if (tw, th) != (src_w0, src_h0) {
                        format!(
                            "Pasted {tw}×{th} layer (trimmed from {}×{})",
                            src_w0, src_h0
                        )
                    } else {
                        format!("Pasted {tw}×{th} layer")
                    };
                }
            }
            Err(e) => {
                self.status_msg = format!("Paste failed: {e}");
            }
        }
        self.mark_dirty();
    }

    // ---- keyboard ----

    pub fn on_key(&mut self, sym: u32, ctrl: bool, shift: bool, alt: bool, utf8: &str) {
        // Escape closes a modal dialog regardless of field focus.
        if self.dialog.is_some() && sym == KEY_Escape {
            self.dialog = None;
            self.ui.focus = None;
            self.mark_dirty();
            return;
        }
        // Dialogs without a focused field: Esc/Return close them.
        if self.dialog.is_some() && self.ui.focus.is_none() {
            match sym {
                KEY_Escape => {
                    self.dialog = None;
                    self.ui.focus = None;
                }
                KEY_Return | KEY_KP_Enter => {
                    if matches!(self.dialog, Some(Dialog::About) | Some(Dialog::Message(_))) {
                        self.dialog = None;
                    }
                }
                _ => {}
            }
            self.mark_dirty();
            return;
        }
        // Inline text editing consumes keys before global shortcuts:
        // letters type, Enter makes a new line, Esc cancels, and
        // clicking away / switching tools commits (see set_tool).
        if self.text_edit.is_some() {
            if ctrl {
                match sym {
                    KEY_s | KEY_S if shift => {
                        self.commit_text_edit();
                        self.do_action(Action::SaveAs);
                    }
                    KEY_s | KEY_S => {
                        self.commit_text_edit();
                        self.do_action(Action::Save);
                    }
                    KEY_c | KEY_C => {
                        let text = self
                            .text_edit
                            .as_ref()
                            .map(|e| e.text.clone())
                            .unwrap_or_default();
                        if let Some(qh) = self.qh_stored.clone() {
                            self.set_clipboard_text(&qh, text);
                        }
                    }
                    KEY_n | KEY_N => {
                        self.commit_text_edit();
                        self.do_action(Action::New);
                    }
                    KEY_o | KEY_O => {
                        self.commit_text_edit();
                        self.do_action(Action::Open);
                    }
                    KEY_q | KEY_Q => {
                        self.commit_text_edit();
                        self.request_exit();
                    }
                    KEY_v | KEY_V => {
                        if let Some(conn) = self.conn_stored.clone() {
                            let text = self.clipboard_text(&conn);
                            if !text.is_empty() {
                                self.insert_text(&text);
                            }
                        }
                    }
                    _ => {}
                }
            } else if !alt {
                match sym {
                    KEY_Escape => {
                        self.text_edit = None;
                        self.status_msg = "Text cancelled".into();
                    }
                    KEY_BackSpace => {
                        if let Some(edit) = &mut self.text_edit {
                            edit.text.pop();
                        }
                    }
                    KEY_Return | KEY_KP_Enter => self.insert_text("\n"),
                    KEY_Tab => self.insert_text("    "),
                    _ => {
                        if !utf8.is_empty() {
                            self.insert_text(utf8);
                        }
                    }
                }
            }
            self.mark_dirty();
            return;
        }
        // Open-menu keyboard navigation.
        if self.ui.open_menu.is_some() && !ctrl && !alt {
            match sym {
                KEY_Escape => {
                    self.ui.open_menu = None;
                    self.ui.open_submenu = None;
                    self.ui.menu_sel = None;
                }
                KEY_Up | KEY_Down => {
                    let menus = self.build_menus();
                    if let Some(open) = self.ui.open_menu.clone() {
                        if let Some(menu) = menus.iter().find(|m| m.label == open) {
                            let enabled: Vec<usize> = menu
                                .items
                                .iter()
                                .enumerate()
                                .filter(|(_, it)| {
                                    matches!(it, MenuItem::Action { enabled: true, .. })
                                })
                                .map(|(i, _)| i)
                                .collect();
                            if !enabled.is_empty() {
                                let cur = self.ui.menu_sel;
                                let next = if sym == KEY_Down {
                                    enabled
                                        .iter()
                                        .copied()
                                        .find(|i| Some(*i) > cur)
                                        .unwrap_or(enabled[0])
                                } else {
                                    enabled
                                        .iter()
                                        .rev()
                                        .copied()
                                        .find(|i| Some(*i) < cur)
                                        .unwrap_or(*enabled.last().unwrap())
                                };
                                self.ui.menu_sel = Some(next);
                            }
                        }
                    }
                }
                KEY_Return | KEY_KP_Enter => {
                    let menus = self.build_menus();
                    if let (Some(open), Some(sel)) = (self.ui.open_menu.clone(), self.ui.menu_sel) {
                        if let Some(menu) = menus.iter().find(|m| m.label == open) {
                            if let Some(MenuItem::Action { label, .. }) = menu.items.get(sel) {
                                let hit = MenuHit {
                                    path: vec![open.clone(), label.clone()],
                                };
                                self.ui.open_menu = None;
                                self.ui.menu_sel = None;
                                if let Some(a) = action_from_path(&hit) {
                                    self.do_action(a);
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
            self.mark_dirty();
            return;
        }

        if ctrl {
            // Shifted chords report the uppercase keysym (KEY_S,
            // not KEY_s), so both cases must match.
            match sym {
                KEY_z | KEY_Z if shift => self.do_action(Action::Redo),
                KEY_z | KEY_Z => self.do_action(Action::Undo),
                KEY_y | KEY_Y => self.do_action(Action::Redo),
                KEY_s | KEY_S if shift => self.do_action(Action::SaveAs),
                KEY_s | KEY_S => self.do_action(Action::Save),
                KEY_o | KEY_O => self.do_action(Action::Open),
                KEY_n | KEY_N => self.do_action(Action::New),
                KEY_q | KEY_Q => self.request_exit(),
                KEY_c | KEY_C => self.copy_image(),
                KEY_v | KEY_V => self.paste_image(),
                KEY_x | KEY_X if shift => self.crop_to_selection(),
                KEY_a | KEY_A => {
                    self.selection = Some(IRect::new(0, 0, self.doc.w, self.doc.h));
                    self.status_msg = "Selected whole canvas".into();
                }
                KEY_equal | KEY_KP_Add => self.zoom_center(1.25),
                KEY_minus | KEY_KP_Subtract => self.zoom_center(1.0 / 1.25),
                KEY_0 => self.zoom_center(self.device_zoom() / self.zoom),
                KEY_f | KEY_F if shift => self.fit_to_window(),
                _ => {}
            }
            self.mark_dirty();
            return;
        }
        if alt {
            return;
        }
        match sym {
            KEY_Escape => {
                self.selection = None;
                self.drag = None;
                self.drag_orig = None;
                self.drag_surface = None;
                self.drag_below = None;
            }
            KEY_Delete | KEY_BackSpace => self.clear_selection(),
            KEY_bracketleft => {
                self.brush_size = self.brush_size.saturating_sub(1).max(1);
                self.brush_str = self.brush_size.to_string();
            }
            KEY_bracketright => {
                self.brush_size = (self.brush_size + 1).min(128);
                self.brush_str = self.brush_size.to_string();
            }
            KEY_x | KEY_X => {
                std::mem::swap(&mut self.primary, &mut self.secondary);
                self.sync_color_fields();
            }
            // Uppercase variants: Shift/Caps tool letters report
            // the uppercase keysym and should still switch tools.
            KEY_m | KEY_M | KEY_v | KEY_V => self.set_tool(Tool::Select),
            KEY_b | KEY_B => self.set_tool(Tool::Brush),
            KEY_p | KEY_P => self.set_tool(Tool::Pencil),
            KEY_e | KEY_E => self.set_tool(Tool::Eraser),
            KEY_g | KEY_G => self.set_tool(Tool::Fill),
            KEY_i | KEY_I => self.set_tool(Tool::Picker),
            KEY_l | KEY_L => self.set_tool(Tool::Line),
            KEY_r | KEY_R => self.set_tool(Tool::Rectangle),
            KEY_u | KEY_U => self.set_tool(Tool::Ellipse),
            KEY_z | KEY_Z => self.set_tool(Tool::Zoom),
            KEY_t | KEY_T => self.set_tool(Tool::MoveLayer),
            _ => {}
        }
        self.mark_dirty();
    }
}

fn action_from_path(hit: &MenuHit) -> Option<Action> {
    let label = hit.path.get(1)?.as_str();
    Some(match label {
        "New..." => Action::New,
        "Open..." => Action::Open,
        "Save" => Action::Save,
        "Save As..." => Action::SaveAs,
        "Exit" => Action::Exit,
        "Undo" => Action::Undo,
        "Redo" => Action::Redo,
        "Copy" => Action::Copy,
        "Paste" => Action::Paste,
        "Crop to Selection" => Action::CropToSelection,
        "Clear Selection" => Action::ClearSelection,
        "Resize Canvas..." => Action::Resize,
        "Flip Horizontal" => Action::FlipHorizontal,
        "Flip Vertical" => Action::FlipVertical,
        "Rotate 90° Clockwise" => Action::Rotate90,
        "Add Layer" => Action::AddLayer,
        "Duplicate Layer" => Action::DuplicateLayer,
        "Delete Layer" => Action::DeleteLayer,
        "Merge Layer Down" => Action::MergeDown,
        "Zoom In" => Action::ZoomIn,
        "Zoom Out" => Action::ZoomOut,
        "Zoom 100%" => Action::Zoom100,
        "Zoom to Fit" => Action::ZoomFit,
        "Dark Theme" => Action::ToggleDark,
        "About Waypaint" => Action::About,
        _ => return None,
    })
}

fn intersect_rect(a: Rect, b: Rect) -> Rect {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = a.right().min(b.right());
    let y1 = a.bottom().min(b.bottom());
    Rect::new(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
}

/// Add an ellipse subpath (cubic Bezier approximation) in the
/// current user-space coordinates. Used by the shape preview so
/// outline thickness is not distorted by a non-uniform scale.
fn ellipse_subpath(ctx: &cairo::Context, cx: f64, cy: f64, rx: f64, ry: f64) {
    if rx <= 0.0 || ry <= 0.0 {
        return;
    }
    let k = 0.552_284_749_830_793_6;
    ctx.move_to(cx + rx, cy);
    ctx.curve_to(cx + rx, cy + k * ry, cx + k * rx, cy + ry, cx, cy + ry);
    ctx.curve_to(cx - k * rx, cy + ry, cx - rx, cy + k * ry, cx - rx, cy);
    ctx.curve_to(cx - rx, cy - k * ry, cx - k * rx, cy - ry, cx, cy - ry);
    ctx.curve_to(cx + k * rx, cy - ry, cx + rx, cy - k * ry, cx + rx, cy);
    ctx.close_path();
}

fn img_to_screen_rect(r: IRect, ox: f64, oy: f64, zoom: f64) -> Rect {
    Rect::new(
        ox + r.x as f64 * zoom,
        oy + r.y as f64 * zoom,
        r.w as f64 * zoom,
        r.h as f64 * zoom,
    )
}

fn cairo_safe_line(line: &str) -> String {
    line.replace('\0', "\u{fffd}")
}

/// (width, height, line_height, ascent) of a text block at `size` px,
/// measured on a throwaway 1x1 Cairo context (identity transform).
fn measure_text_block(text: &str, size: f64) -> (f64, f64, f64, f64) {
    let Ok(surf) = cairo::ImageSurface::create(cairo::Format::ARgb32, 1, 1) else {
        return (0.0, size * 1.38, size * 1.38, size * 1.08);
    };
    let Ok(ctx) = cairo::Context::new(&surf) else {
        return (0.0, size * 1.38, size * 1.38, size * 1.08);
    };
    ctx.set_font_size(size);
    ctx.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Normal);
    let (line_h, ascent) = ctx
        .font_extents()
        .map(|e| (e.height().max(size), e.ascent()))
        .unwrap_or((size * 1.38, size * 1.08));
    let mut width = 0.0f64;
    let mut lines = 0usize;
    for line in text.split('\n') {
        lines += 1;
        let w = ctx
            .text_extents(&cairo_safe_line(line))
            .map(|e| e.x_advance().max(0.0))
            .unwrap_or(0.0);
        width = width.max(w);
    }
    (width, line_h * lines.max(1) as f64, line_h, ascent)
}

/// Render text as a straight-alpha coverage mask tinted with `color`:
/// glyphs are drawn white on a transparent surface, so each pixel's
/// premultiplied alpha is the glyph coverage, scaled by `color`'s
/// alpha. Returns `(raster, any_visible_pixel)`.
fn render_text_raster(text: &str, size: u32, color: Color) -> Option<(Raster, bool)> {
    if size == 0 || color[3] == 0 {
        return None;
    }
    let (tw, th, line_h, ascent) = measure_text_block(text, size as f64);
    let w = ((tw.ceil() as i32) + 4).clamp(1, 16_384) as u32;
    let h = ((th.ceil() as i32) + 4).clamp(1, 16_384) as u32;
    if (w as u64) * (h as u64) > 64_000_000 {
        return None;
    }
    let mut surf = cairo::ImageSurface::create(cairo::Format::ARgb32, w as i32, h as i32).ok()?;
    {
        let ctx = cairo::Context::new(&surf).ok()?;
        ctx.set_font_size(size as f64);
        ctx.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Normal);
        ctx.set_source_rgb(1.0, 1.0, 1.0);
        let mut y = 2.0 + ascent;
        for line in text.split('\n') {
            ctx.move_to(2.0, y);
            let _ = ctx.show_text(&cairo_safe_line(line));
            y += line_h;
        }
    }
    surf.flush();
    let stride = surf.stride().max(0) as usize;
    let mut data = surf.data().ok()?;
    let d: &[u8] = &mut data;
    let mut out = Raster::transparent(w, h);
    let px = out.px.as_mut_slice();
    let mut any = false;
    for y in 0..h as usize {
        for x in 0..w as usize {
            let si = y * stride + x * 4;
            if si + 3 >= d.len() {
                continue;
            }
            let cov = d[si + 3] as u32;
            if cov == 0 {
                continue;
            }
            let a = premul(cov as u8, color[3] as u32);
            if a == 0 {
                continue;
            }
            any = true;
            let oi = (y * w as usize + x) * 4;
            px[oi] = color[0];
            px[oi + 1] = color[1];
            px[oi + 2] = color[2];
            px[oi + 3] = a;
        }
    }
    Some((out, any))
}

/// Tiny line icons for the Tools panel (drawn, like waypad's).
fn draw_tool_glyph(ui: &Ui, tool: Tool, r: Rect, rgb: waygui::Rgb) {
    let ctx = ui.ctx;
    let _ = ctx.save();
    ctx.new_path();
    ctx.set_source_rgb(rgb.0, rgb.1, rgb.2);
    ctx.set_line_width(1.4);
    ctx.set_line_cap(cairo::LineCap::Round);
    ctx.set_line_join(cairo::LineJoin::Round);
    let cx = r.x + r.w / 2.0;
    let cy = r.y + r.h / 2.0;
    match tool {
        Tool::Select => {
            ctx.set_dash(&[3.0, 2.0], 0.0);
            ctx.rectangle(r.x + 3.0, r.y + 3.0, r.w - 6.0, r.h - 6.0);
            let _ = ctx.stroke();
            ctx.set_dash(&[], 0.0);
            for (hx, hy) in [(r.x + 3.0, r.y + 3.0), (r.right() - 3.0, r.bottom() - 3.0)] {
                ctx.rectangle(hx - 2.0, hy - 2.0, 4.0, 4.0);
                let _ = ctx.fill();
            }
        }
        Tool::Brush => {
            ctx.set_line_width(3.0);
            ctx.move_to(cx - 6.0, cy + 6.0);
            ctx.line_to(cx + 3.0, cy - 3.0);
            let _ = ctx.stroke();
            ctx.move_to(cx + 3.0, cy - 3.0);
            ctx.line_to(cx + 7.0, cy - 7.0);
            ctx.line_to(cx + 7.0, cy - 2.0);
            ctx.close_path();
            let _ = ctx.fill();
        }
        Tool::Pencil => {
            ctx.move_to(cx - 7.0, cy + 7.0);
            ctx.line_to(cx + 4.0, cy - 4.0);
            let _ = ctx.stroke();
            ctx.move_to(cx + 4.0, cy - 4.0);
            ctx.line_to(cx + 7.0, cy - 7.0);
            let _ = ctx.stroke();
        }
        Tool::Eraser => {
            ctx.save().ok();
            ctx.translate(cx, cy);
            ctx.rotate(-0.6);
            ctx.rectangle(-7.0, -4.0, 14.0, 8.0);
            let _ = ctx.stroke();
            let _ = ctx.restore();
        }
        Tool::Fill => {
            // Tipped bucket + drop.
            ctx.move_to(cx - 7.0, cy - 6.0);
            ctx.line_to(cx + 2.0, cy - 8.0);
            ctx.line_to(cx + 6.0, cy + 1.0);
            ctx.line_to(cx - 3.0, cy + 3.0);
            ctx.close_path();
            let _ = ctx.stroke();
            ctx.arc(cx + 5.0, cy + 6.0, 2.2, 0.0, std::f64::consts::TAU);
            let _ = ctx.fill();
        }
        Tool::Picker => {
            ctx.move_to(cx - 7.0, cy + 7.0);
            ctx.line_to(cx + 2.0, cy - 2.0);
            let _ = ctx.stroke();
            ctx.move_to(cx + 2.0, cy - 2.0);
            ctx.line_to(cx + 7.0, cy - 7.0);
            ctx.line_to(cx + 5.0, cy - 8.0);
            ctx.line_to(cx - 1.0, cy - 2.0);
            ctx.close_path();
            let _ = ctx.fill();
        }
        Tool::Line => {
            ctx.move_to(cx - 7.0, cy + 7.0);
            ctx.line_to(cx + 7.0, cy - 7.0);
            let _ = ctx.stroke();
        }
        Tool::Rectangle => {
            ctx.rectangle(cx - 7.0, cy - 5.0, 14.0, 10.0);
            let _ = ctx.stroke();
        }
        Tool::Ellipse => {
            ctx.save().ok();
            ctx.translate(cx, cy);
            ctx.scale(7.0, 5.0);
            ctx.arc(0.0, 0.0, 1.0, 0.0, std::f64::consts::TAU);
            let _ = ctx.stroke();
            let _ = ctx.restore();
        }
        Tool::Text => {
            // Capital T: top bar, stem, foot serifs.
            ctx.set_line_width(1.8);
            ctx.move_to(cx - 7.0, cy - 7.0);
            ctx.line_to(cx + 7.0, cy - 7.0);
            let _ = ctx.stroke();
            ctx.set_line_width(1.5);
            ctx.move_to(cx, cy - 7.0);
            ctx.line_to(cx, cy + 7.0);
            let _ = ctx.stroke();
            ctx.move_to(cx - 4.0, cy + 7.0);
            ctx.line_to(cx + 4.0, cy + 7.0);
            let _ = ctx.stroke();
        }
        Tool::MoveLayer => {
            // Four-way arrow: cross lines + arrowheads.
            ctx.set_line_width(1.4);
            ctx.move_to(cx, cy - 7.0);
            ctx.line_to(cx, cy + 7.0);
            ctx.move_to(cx - 7.0, cy);
            ctx.line_to(cx + 7.0, cy);
            let _ = ctx.stroke();
            for (dx, dy, rot) in [
                (0.0, -7.0, 0.0),
                (0.0, 7.0, std::f64::consts::PI),
                (-7.0, 0.0, -std::f64::consts::FRAC_PI_2),
                (7.0, 0.0, std::f64::consts::FRAC_PI_2),
            ] {
                let _ = ctx.save();
                ctx.translate(cx + dx, cy + dy);
                ctx.rotate(rot);
                ctx.move_to(0.0, -3.5);
                ctx.line_to(2.6, 1.8);
                ctx.line_to(-2.6, 1.8);
                ctx.close_path();
                let _ = ctx.fill();
                let _ = ctx.restore();
            }
        }
        Tool::Zoom => {
            ctx.arc(cx - 2.0, cy - 2.0, 5.0, 0.0, std::f64::consts::TAU);
            let _ = ctx.stroke();
            ctx.move_to(cx + 1.5, cy + 1.5);
            ctx.line_to(cx + 7.0, cy + 7.0);
            let _ = ctx.stroke();
            ctx.move_to(cx - 5.0, cy - 2.0);
            ctx.line_to(cx + 1.0, cy - 2.0);
            ctx.move_to(cx - 2.0, cy - 5.0);
            ctx.line_to(cx - 2.0, cy + 1.0);
            let _ = ctx.stroke();
        }
    }
    let _ = ctx.restore();
}

// FieldOutcome is re-used via pattern matching in dialogs; keep
// blend_over referenced for the (future) soft-brush path.
#[allow(dead_code)]
fn _unused_blend(c: Color) -> Color {
    blend_over(c, c)
}

// Silence unused UiState import warnings for the taken-state dance.
#[allow(dead_code)]
type _UiStateAlias = UiState;

#[cfg(test)]
mod tests {
    use super::*;

    // xkb keysyms used below (values from keysyms.h).
    const K_A: u32 = 0x61;
    const K_B: u32 = 0x62;
    const K_E: u32 = 0x65;
    const K_G: u32 = 0x67;
    const K_I: u32 = 0x69;
    const K_M: u32 = 0x6d;
    const K_Q: u32 = 0x71;
    const K_V: u32 = 0x76;
    const K_X: u32 = 0x78;
    const K_Z: u32 = 0x7a;
    const K_0: u32 = 0x30;
    const K_DELETE: u32 = 0xffff;

    fn test_app() -> App {
        let mut app = App::new(None);
        app.doc = Document::new(100, 80, Some(WHITE));
        app.canvas_rect = Rect::new(100.0, 0.0, 300.0, 240.0);
        app.zoom = 1.0;
        app.pan = (0.0, 0.0);
        app
    }

    fn frame(app: &mut App, st: &mut UiState) {
        let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 400, 300).unwrap();
        let ctx = cairo::Context::new(&surf).unwrap();
        let rect = app.canvas_rect;
        let mut ui = Ui::new(&ctx, st);
        ui.begin_frame();
        app.draw_canvas(&mut ui, rect);
        ui.end_frame();
    }

    fn press(app: &mut App, st: &mut UiState, x: f64, y: f64) {
        st.on_press(x, y);
        app.left_down = true;
        frame(app, st);
    }
    fn motion(app: &mut App, st: &mut UiState, x: f64, y: f64) {
        st.on_move(x, y);
        frame(app, st);
    }
    fn release(app: &mut App, st: &mut UiState, x: f64, y: f64) {
        st.on_release(x, y);
        app.left_down = false;
        frame(app, st);
    }

    #[test]
    fn tool_letter_keys_switch_tools() {
        let mut app = test_app();
        for (sym, want) in [
            (K_M, Tool::Select),
            (K_B, Tool::Brush),
            (K_V, Tool::Select),
            (K_E, Tool::Eraser),
            (K_G, Tool::Fill),
            (K_I, Tool::Picker),
            (K_B, Tool::Brush),
            (0x4d, Tool::Select), // 'M' (Shift/Caps)
            (0x42, Tool::Brush),  // 'B'
            (0x45, Tool::Eraser), // 'E'
        ] {
            app.on_key(sym, false, false, false, "");
            assert_eq!(app.tool, want, "keysym {sym:x}");
        }
    }

    #[test]
    fn x_swaps_colours() {
        let mut app = test_app();
        assert_eq!(app.primary, [0, 0, 0, 255]);
        app.on_key(K_X, false, false, false, "");
        assert_eq!(app.primary, WHITE);
        assert_eq!(app.secondary, [0, 0, 0, 255]);
    }

    #[test]
    fn brush_drag_paints_and_ctrl_z_undoes() {
        let mut app = test_app();
        let mut st = UiState::new();
        // Image coords (10,20) -> (30,20) on screen (canvas x=100).
        press(&mut app, &mut st, 110.0, 20.0);
        motion(&mut app, &mut st, 130.0, 20.0);
        release(&mut app, &mut st, 130.0, 20.0);
        assert_eq!(
            app.doc.active_layer().raster.get(20, 20),
            Some([0, 0, 0, 255]),
            "stroke painted the primary colour"
        );
        app.on_key(K_Z, true, false, false, "");
        assert_eq!(
            app.doc.active_layer().raster.get(20, 20),
            Some(WHITE),
            "Ctrl+Z undid the whole stroke"
        );
    }

    #[test]
    fn select_drag_then_crop_to_selection_via_keyboard() {
        let mut app = test_app();
        app.set_tool(Tool::Select);
        let mut st = UiState::new();
        press(&mut app, &mut st, 110.0, 10.0);
        motion(&mut app, &mut st, 130.0, 40.0);
        release(&mut app, &mut st, 130.0, 40.0);
        assert_eq!(
            app.selection,
            Some(IRect::new(10, 10, 21, 31)),
            "drag produced the selection rect"
        );
        // Ctrl+Shift+X. At 200% display scale the post-crop zoom
        // is device-pixel 100% (logical 0.5), centred.
        app.scale = 2;
        app.on_key(K_X, true, true, false, "");
        assert_eq!((app.doc.w, app.doc.h), (21, 31));
        assert_eq!(app.selection, None);
        assert_eq!(app.zoom, 0.5);
        assert_eq!(app.zoom_percent(), 100);
        assert_eq!(
            app.pan,
            ((300.0 - 21.0 * 0.5) / 2.0, (240.0 - 31.0 * 0.5) / 2.0)
        );
        app.on_key(K_Z, true, false, false, "");
        assert_eq!(
            (app.doc.w, app.doc.h),
            (100, 80),
            "undo restored the canvas"
        );
    }

    #[test]
    fn toolbar_crop_button_crops_selection() {
        // Toolbar layout in an 800x600 frame (CSD title 30 + menu
        // 26 + toolbar 38): Crop button centre is (416, 75).
        // Toolbar buttons are release-activated: press frame, then
        // release frame.
        let mut app = test_app();
        app.selection = Some(IRect::new(10, 10, 21, 31));
        app.ui.on_press(416.0, 75.0);
        app.left_down = true;
        let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 800, 600).unwrap();
        let ctx = cairo::Context::new(&surf).unwrap();
        app.draw_frame(&ctx, 800.0, 600.0);
        app.ui.on_release(416.0, 75.0);
        app.left_down = false;
        app.draw_frame(&ctx, 800.0, 600.0);
        assert_eq!((app.doc.w, app.doc.h), (21, 31), "Crop button cropped");
        assert_eq!(app.selection, None);

        // Disabled without a selection: clicking it is a no-op.
        let mut app = test_app();
        app.ui.on_press(416.0, 75.0);
        app.left_down = true;
        app.draw_frame(&ctx, 800.0, 600.0);
        app.ui.on_release(416.0, 75.0);
        app.left_down = false;
        app.draw_frame(&ctx, 800.0, 600.0);
        assert_eq!(
            (app.doc.w, app.doc.h),
            (100, 80),
            "disabled Crop does nothing"
        );
    }

    #[test]
    fn device_pixel_zoom_centers_at_inverse_scale() {
        // At 200% output scale, device-pixel-perfect zoom is 0.5:
        // one image pixel maps to exactly one device pixel.
        let mut app = test_app();
        app.scale = 2;
        app.center_view(1.0 / app.scale.max(1) as f64);
        assert_eq!(app.zoom, 0.5);
        // 100x80 image at zoom 0.5 in the 300x240 test canvas.
        assert_eq!(app.pan, ((300.0 - 50.0) / 2.0, (240.0 - 40.0) / 2.0));
    }

    #[test]
    fn zoom100_is_device_pixel_perfect() {
        // At 200% output scale, "100%" must be logical zoom 0.5
        // (1 image px = 1 device px), not logical 1.0 (which
        // would span 2 device px per image px: 4K -> 8K wide).
        let mut app = test_app();
        app.scale = 2;
        app.zoom = 0.33;
        app.do_action(Action::Zoom100);
        assert_eq!(app.zoom, 0.5);
        assert_eq!(app.zoom_percent(), 100);
        app.zoom = 0.25;
        app.on_key(K_0, true, false, false, "");
        assert_eq!(app.zoom, 0.5);
    }

    #[test]
    fn canvas_frame_is_clipped_to_viewport() {
        // Regression: the image border was stroked unclipped after
        // the side panels, so a zoomed/panned image larger than
        // the viewport painted its frame over Tools/Colors.
        let mut app = test_app();
        app.doc
            .active_layer_mut()
            .raster
            .set(86, 42, [0, 0, 0, 255]);
        app.canvas_rect = Rect::new(100.0, 0.0, 300.0, 240.0);
        app.zoom = 4.0;
        app.pan = (-50.0, -50.0);
        let mut surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 400, 300).unwrap();
        {
            let ctx = cairo::Context::new(&surf).unwrap();
            ctx.set_source_rgb(1.0, 1.0, 1.0);
            let _ = ctx.paint(); // white sentinel background
            let mut st = UiState::new();
            let mut ui = Ui::new(&ctx, &mut st);
            ui.begin_frame();
            let rect = app.canvas_rect;
            app.draw_canvas(&mut ui, rect);
            ui.end_frame();
        }
        let stride = surf.stride() as usize;
        let data = surf.data().unwrap();
        let px = |x: usize, y: usize| -> [u8; 4] {
            let off = y * stride + x * 4;
            [data[off], data[off + 1], data[off + 2], data[off + 3]]
        };
        // Left of the canvas (side-panel area): the image's left
        // frame edge sits at screen x=50 -- pixel must stay white.
        assert_eq!(
            px(50, 120),
            [255, 255, 255, 255],
            "frame must not paint over the side panel"
        );
        // Inside the canvas the black image pixel (86,42) renders.
        assert_eq!(px(395, 120), [0, 0, 0, 255]);
    }

    /// Perf probe (ignored by default): times draw_canvas frames
    /// for a brush stroke on a 3840x2160 two-layer document.
    /// Run: cargo test -p waypaint bench_4k_stroke -- --ignored --nocapture
    #[test]
    #[ignore = "bench: run with --ignored --nocapture"]
    fn bench_4k_stroke() {
        let mut app = test_app();
        app.doc = Document::new(3840, 2160, Some(WHITE));
        app.doc.add_layer("Layer");
        app.canvas_rect = Rect::new(104.0, 94.0, 1600.0, 900.0);
        app.zoom = 0.4;
        app.pan = (100.0, 50.0);
        let mut st = UiState::new();
        let frame = |app: &mut App, st: &mut UiState| {
            let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 1760, 1040).unwrap();
            let ctx = cairo::Context::new(&surf).unwrap();
            let rect = app.canvas_rect;
            let mut ui = Ui::new(&ctx, st);
            ui.begin_frame();
            app.draw_canvas(&mut ui, rect);
            ui.end_frame();
        };
        // First frame: press (pushes history clone + stamp).
        st.on_press(300.0, 300.0);
        app.left_down = true;
        let t = std::time::Instant::now();
        frame(&mut app, &mut st);
        let first_ms = t.elapsed().as_secs_f64() * 1000.0;
        // Motion frames: stroke segments across the canvas.
        let mut worst = 0f64;
        let mut total = 0f64;
        for i in 1..=8 {
            st.on_move(300.0 + i as f64 * 40.0, 300.0 + (i % 3) as f64 * 30.0);
            let t = std::time::Instant::now();
            frame(&mut app, &mut st);
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            worst = worst.max(ms);
            total += ms;
        }
        let rss = std::fs::read_to_string("/proc/self/status")
            .unwrap_or_default()
            .lines()
            .find(|l| l.starts_with("VmRSS"))
            .unwrap_or("VmRSS ?")
            .to_string();
        eprintln!(
            "BENCH 4k stroke: first={first_ms:.1}ms motion_avg={:.1}ms motion_worst={worst:.1}ms history_bytes={} {}",
            total / 8.0, app.doc.history_bytes(), rss
        );
    }

    #[test]
    fn copy_image_encodes_selection_and_caches_png() {
        let mut app = test_app();
        app.doc
            .active_layer_mut()
            .raster
            .set(15, 15, [255, 0, 0, 255]);
        app.selection = Some(IRect::new(10, 10, 21, 31));
        app.copy_image();
        assert!(app.own_clipboard, "copy marks the clipboard ours");
        assert!(!app.clipboard_png.is_empty(), "PNG bytes cached for paste");
        let raster = waypaint_core::decode_bytes(&app.clipboard_png).unwrap();
        assert_eq!((raster.w, raster.h), (21, 31), "copies the selection size");
        assert_eq!(raster.get(5, 5), Some([255, 0, 0, 255]));
    }

    #[test]
    fn toolbar_copy_paste_buttons_roundtrip_selection() {
        // 800x600 frame: Copy centre (474,75), Paste centre (530,75)
        // (toolbar buttons are release-activated).
        let mut app = test_app();
        app.doc
            .active_layer_mut()
            .raster
            .set(15, 15, [255, 0, 0, 255]);
        app.selection = Some(IRect::new(10, 10, 21, 31));
        let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 800, 600).unwrap();
        let ctx = cairo::Context::new(&surf).unwrap();
        let click = |app: &mut App, x: f64, y: f64| {
            app.ui.on_press(x, y);
            app.left_down = true;
            app.draw_frame(&ctx, 800.0, 600.0);
            app.ui.on_release(x, y);
            app.left_down = false;
            app.draw_frame(&ctx, 800.0, 600.0);
        };
        click(&mut app, 474.0, 75.0);
        assert!(
            app.own_clipboard && !app.clipboard_png.is_empty(),
            "Copy cached PNG"
        );
        assert_eq!(app.doc.layers.len(), 1);
        click(&mut app, 530.0, 75.0);
        assert_eq!(app.doc.layers.len(), 2, "Paste added the copied layer");
        assert_eq!(app.doc.active, 1);
    }

    #[test]
    fn move_layer_tool_moves_offset_and_undoes() {
        // Photoshop model: moving a layer changes its offset on
        // release (pixels retained verbatim); during the drag the
        // doc offset is untouched and cached surfaces are painted
        // at the pointer delta instead.
        let mut app = test_app();
        app.doc
            .active_layer_mut()
            .raster
            .set(20, 20, [255, 0, 0, 255]);
        app.set_tool(Tool::MoveLayer);
        let mut st = UiState::new();
        press(&mut app, &mut st, 130.0, 30.0); // grab at image (30,30)
        assert!(
            app.drag_surface.is_none(),
            "drag surfaces deferred until motion"
        );
        motion(&mut app, &mut st, 140.0, 35.0); // delta (+10,+5)
        assert!(app.drag_surface.is_some() && app.drag_below.is_some());
        assert_eq!(
            (app.doc.active_layer().ox, app.doc.active_layer().oy),
            (0, 0),
            "offset commits only on release"
        );
        // Dragging back to the start is also a no-op in the doc.
        motion(&mut app, &mut st, 130.0, 30.0);
        assert_eq!(
            (app.doc.active_layer().ox, app.doc.active_layer().oy),
            (0, 0)
        );
        motion(&mut app, &mut st, 140.0, 35.0);
        release(&mut app, &mut st, 140.0, 35.0);
        assert_eq!(
            (app.doc.active_layer().ox, app.doc.active_layer().oy),
            (10, 5),
            "release commits the offset"
        );
        assert!(app.drag_orig.is_none() && app.drag_surface.is_none());
        assert_eq!(
            app.doc.active_layer().raster.get(20, 20),
            Some([255, 0, 0, 255]),
            "raster pixels unchanged (offset move)"
        );
        assert_eq!(app.doc.composite().get(30, 25), Some([255, 0, 0, 255]));
        assert_eq!(
            app.doc.composite().get(5, 5),
            Some(TRANSPARENT),
            "area the layer moved away from is transparent"
        );
        assert_eq!(
            app.doc.composite().get(20, 20),
            Some(WHITE),
            "shifted white content now covers the origin"
        );
        app.on_key(K_Z, true, false, false, "");
        assert_eq!(
            (app.doc.active_layer().ox, app.doc.active_layer().oy),
            (0, 0),
            "Ctrl+Z undoes the whole move"
        );
        app.on_key(0x74, false, false, false, "");
        assert_eq!(app.tool, Tool::MoveLayer);
    }

    #[test]
    fn paste_shadow_padded_image_expands_to_visible_content() {
        // End-to-end: clipboard PNG with a dark semi-transparent
        // shadow margin (Spectacle/KWin window capture), larger than
        // the canvas. Paste trims the shadow margin, and Expand fits
        // the canvas exactly to the visible image.
        let mut app = test_app();
        app.doc = Document::new(10, 10, None);
        let mut src = Raster::transparent(30, 20);
        for y in 0..20 {
            for x in 0..30 {
                src.set(x, y, [0, 0, 0, 20]);
            }
        }
        for y in 3..15 {
            for x in 4..24 {
                src.set(x, y, [10, 20, 30, 255]);
            }
        }
        app.clipboard_png = waypaint_core::encode_png(src).unwrap();
        app.own_clipboard = true;
        app.paste_image();
        let Some(Dialog::ExpandPaste {
            raster,
            placed,
            src_w,
            src_h,
        }) = app.dialog.take()
        else {
            panic!("expected oversized paste prompt");
        };
        assert_eq!((src_w, src_h), (30, 20));
        assert_eq!((raster.w, raster.h), (20, 12), "shadow margin trimmed");
        app.do_action(Action::PasteExpand {
            raster,
            placed,
            src_w,
            src_h,
            expand: true,
        });
        assert_eq!((app.doc.w, app.doc.h), (20, 12));
        assert_eq!(app.doc.layers.len(), 2);
        assert_eq!((app.doc.layers[1].ox, app.doc.layers[1].oy), (0, 0));
        assert_eq!(
            app.doc.composite().get(19, 11),
            Some([10, 20, 30, 255]),
            "visible image fills the expanded canvas"
        );
    }

    fn overflow_paste_app() -> App {
        let mut app = test_app();
        app.doc = Document::new(10, 10, None);
        let raster = Raster::new(14, 6, [9, 9, 9, 255]);
        let placed = app.doc.placed_paste_rect(raster.w, raster.h);
        app.dialog = Some(Dialog::ExpandPaste {
            raster,
            placed,
            src_w: 14,
            src_h: 6,
        });
        app
    }

    // Expand dialog 440x180 in 800x600: buttons row y=340 (h=30):
    // Expand centre (262,355), Paste Anyway centre (415,355),
    // Cancel centre (564,355). Buttons are press-activated.

    #[test]
    fn expand_paste_prompt_expand_expands_canvas() {
        let mut app = overflow_paste_app();
        app.scale = 2; // 200% display: device-pixel 100% = zoom 0.5
        press_only(&mut app, 262.0, 355.0);
        // Canvas fits the pasted image exactly (14x6), not the old
        // canvas union (14x10); pasted layer sits at (0, 0).
        assert_eq!((app.doc.w, app.doc.h), (14, 6));
        assert_eq!(app.doc.layers.len(), 2);
        assert_eq!((app.doc.layers[1].ox, app.doc.layers[1].oy), (0, 0));
        assert_eq!((app.doc.layers[0].ox, app.doc.layers[0].oy), (2, -2));
        assert!(app.dialog.is_none());
        // View jumps to device-pixel 100%, centred in the
        // 444x480 canvas viewport of the 800x600 test window.
        assert_eq!(app.zoom, 0.5);
        assert_eq!(app.zoom_percent(), 100);
        assert_eq!(
            app.pan,
            ((444.0 - 14.0 * 0.5) / 2.0, (480.0 - 6.0 * 0.5) / 2.0)
        );
    }

    #[test]
    fn expand_paste_prompt_anyway_keeps_canvas_size() {
        let mut app = overflow_paste_app();
        press_only(&mut app, 415.0, 355.0);
        assert_eq!((app.doc.w, app.doc.h), (10, 10));
        assert_eq!(app.doc.layers.len(), 2);
        assert_eq!((app.doc.layers[1].ox, app.doc.layers[1].oy), (-2, 2));
        assert!(app.dialog.is_none());
        assert_eq!(app.zoom, 1.0, "Paste Anyway leaves the view alone");
    }

    #[test]
    fn expand_paste_prompt_cancel_aborts() {
        let mut app = overflow_paste_app();
        press_only(&mut app, 564.0, 355.0);
        assert_eq!((app.doc.w, app.doc.h), (10, 10));
        assert_eq!(app.doc.layers.len(), 1, "cancelled paste adds no layer");
        assert!(app.dialog.is_none());
    }

    /// Perf probe (ignored): Move Layer drag frames on a 4K doc
    /// with a full-screen opaque top layer.
    #[test]
    #[ignore = "bench: run with --ignored --nocapture"]
    fn bench_4k_move() {
        let mut app = test_app();
        app.doc = Document::new(3840, 2160, Some(WHITE));
        let top = app.doc.add_layer("Layer");
        app.doc.layers[top].raster = Raster::new(3840, 2160, [10, 20, 30, 255]);
        app.canvas_rect = Rect::new(104.0, 94.0, 1600.0, 900.0);
        app.zoom = 0.4;
        app.pan = (100.0, 50.0);
        app.set_tool(Tool::MoveLayer);
        let mut st = UiState::new();
        let frame = |app: &mut App, st: &mut UiState| {
            let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 1760, 1040).unwrap();
            let ctx = cairo::Context::new(&surf).unwrap();
            let rect = app.canvas_rect;
            let mut ui = Ui::new(&ctx, st);
            ui.begin_frame();
            app.draw_canvas(&mut ui, rect);
            ui.end_frame();
        };
        // Warm the composite/thumbnail surfaces (cold first-frame
        // build is not Move press work; Move press itself is O(1)).
        frame(&mut app, &mut st);
        st.on_press(300.0, 300.0);
        app.left_down = true;
        let t = std::time::Instant::now();
        frame(&mut app, &mut st);
        let press_ms = t.elapsed().as_secs_f64() * 1000.0;
        // First motion builds the lazy drag caches (not part of steady-state).
        st.on_move(308.0, 304.0);
        let t = std::time::Instant::now();
        frame(&mut app, &mut st);
        let first_motion_ms = t.elapsed().as_secs_f64() * 1000.0;
        let mut worst = 0f64;
        let mut total = 0f64;
        for i in 1..=8 {
            st.on_move(300.0 + i as f64 * 8.0, 300.0 + i as f64 * 4.0);
            let t = std::time::Instant::now();
            frame(&mut app, &mut st);
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            worst = worst.max(ms);
            total += ms;
        }
        eprintln!(
            "BENCH 4k move: press={press_ms:.1}ms first_motion={first_motion_ms:.1}ms motion_avg={:.1}ms motion_worst={worst:.1}ms layers={}",
            total / 8.0,
            app.doc.layers.len()
        );
    }

    fn read_surface_rgba(surf: &mut cairo::ImageSurface, x: u32, y: u32) -> [u8; 4] {
        let stride = surf.stride() as usize;
        let data = surf.data().unwrap();
        let d: &[u8] = &data;
        let i = y as usize * stride + x as usize * 4;
        // ARgb32 little-endian: B,G,R,A premultiplied.
        [d[i + 2], d[i + 1], d[i], d[i + 3]]
    }

    #[test]
    fn stroke_press_paints_cached_surface_in_same_frame() {
        let mut app = test_app();
        let mut st = UiState::new();
        press(&mut app, &mut st, 110.0, 20.0);
        let surf = app.composite_surface.as_mut().expect("composite surface");
        assert_eq!(
            read_surface_rgba(surf, 10, 20),
            [0, 0, 0, 255],
            "first dab is composited and shown in the press frame"
        );
    }

    #[test]
    fn repaint_without_pointer_motion_does_not_restamp() {
        let mut app = test_app();
        app.set_tool(Tool::Brush);
        app.primary = [255, 0, 0, 128];
        let mut st = UiState::new();
        press(&mut app, &mut st, 110.0, 20.0);
        motion(&mut app, &mut st, 130.0, 20.0);
        let before = app.doc.active_layer().raster.get(20, 20);
        assert!(before.is_some());
        // An extra repaint frame with the button still held and no
        // pointer movement must not stamp the same dab again.
        frame(&mut app, &mut st);
        assert_eq!(app.doc.active_layer().raster.get(20, 20), before);
    }

    #[test]
    fn painting_outside_small_layer_bounds_updates_surface() {
        // Small pasted-style layer; painting outside its bounds grows
        // the raster. That must still show up in the composite surface
        // in the same frame without forcing a full surface rebuild.
        let mut app = test_app();
        app.doc = Document::new(100, 80, Some(WHITE));
        let mut layer = waypaint_core::Layer::new("Small", 4, 4);
        layer.raster = Raster::transparent(4, 4);
        layer.ox = 10;
        layer.oy = 10;
        app.doc.layers = vec![layer];
        app.doc.active = 0;
        app.surfaces_dirty = true;
        app.ensure_surfaces();
        app.set_tool(Tool::Brush);
        app.brush_size = 1;
        app.primary = [255, 0, 0, 255];
        let mut st = UiState::new();
        press(&mut app, &mut st, 120.0, 20.0); // image (20, 20), outside 10..14
        let (lx, ly) = app.to_layer(20, 20);
        assert_eq!(
            app.doc.active_layer().raster.get(lx, ly),
            Some([255, 0, 0, 255]),
            "dab stored in the grown layer raster"
        );
        assert!(!app.surfaces_dirty, "no full rebuild was needed");
        let surf = app.composite_surface.as_mut().unwrap();
        assert_eq!(read_surface_rgba(surf, 20, 20), [255, 0, 0, 255]);
    }

    #[test]
    fn region_update_matches_full_rebuild() {
        let mut app = test_app();
        app.doc = Document::new(40, 30, Some(WHITE));
        // Translucent, offset, partially transparent top layer.
        let mut top = waypaint_core::Layer::new("Top", 18, 12);
        top.raster = Raster::transparent(18, 12);
        for y in 0..12 {
            for x in 0..18 {
                let a = if (x + y) % 3 == 0 { 0 } else { 140 };
                top.raster.set(x, y, [200, 30, 60, a]);
            }
        }
        top.ox = -5;
        top.oy = 7;
        top.opacity = 0.6;
        app.doc.layers.push(top);
        let mut hidden = waypaint_core::Layer::new("Hidden", 20, 20);
        hidden.raster = Raster::new(20, 20, [0, 255, 0, 255]);
        hidden.visible = false;
        hidden.ox = 10;
        hidden.oy = 5;
        app.doc.layers.push(hidden);

        app.ensure_surfaces(); // full rebuild
        let surf = app.composite_surface.as_mut().unwrap();
        let full: Vec<u8> = {
            let data = surf.data().unwrap();
            let d: &[u8] = &data;
            d.to_vec()
        };
        // Force a dirty-region pass over the whole canvas.
        app.surfaces_dirty = false;
        app.mark_region_dirty((0, 0, app.doc.w as i32, app.doc.h as i32));
        app.ensure_surfaces();
        let surf = app.composite_surface.as_mut().unwrap();
        let region: Vec<u8> = {
            let data = surf.data().unwrap();
            let d: &[u8] = &data;
            d.to_vec()
        };
        assert_eq!(region, full, "region update must match full rebuild");
    }

    #[test]
    fn brush_combo_selects_large_listed_sizes() {
        let mut app = test_app();
        for (idx, want) in [(0, 1), (4, 6), (10, 48), (11, 64)] {
            app.combo_chosen("brush-size", idx);
            assert_eq!(app.brush_size, want, "combo index {idx}");
        }
    }

    #[test]
    fn zoom_at_pointer_keeps_image_point_stationary() {
        let mut app = test_app();
        app.zoom = 1.0;
        app.pan = (0.0, 0.0);
        let (px, py) = (160.5, 70.25);
        let (ox, oy) = app.img_origin();
        let before = ((px - ox) / app.zoom, (py - oy) / app.zoom);
        app.zoom_at_pointer(px, py, 1.5);
        let (ox, oy) = app.img_origin();
        let after = ((px - ox) / app.zoom, (py - oy) / app.zoom);
        assert!((before.0 - after.0).abs() < 1e-9, "{before:?} vs {after:?}");
        assert!((before.1 - after.1).abs() < 1e-9, "{before:?} vs {after:?}");
    }

    #[test]
    fn visibility_toggle_is_undoable_and_marks_dirty() {
        let mut app = test_app();
        app.ensure_surfaces();
        assert!(app.doc.layers[0].visible);
        app.set_layer_visibility(0, false);
        assert!(!app.doc.layers[0].visible);
        assert!(app.doc.dirty);
        assert!(app.doc.can_undo());
        // Toggling to the same value is a no-op (no history spam).
        app.set_layer_visibility(0, false);
        let (labels, _) = app.doc.history_entries();
        assert_eq!(labels.len(), 2);
        app.doc.undo().unwrap();
        assert!(app.doc.layers[0].visible, "undo restores visibility");
    }

    #[test]
    fn opacity_edit_is_one_undo_step_per_focused_session() {
        let mut app = test_app();
        app.ensure_surfaces();
        app.set_layer_opacity(0.5);
        app.set_layer_opacity(0.25);
        assert_eq!(app.doc.layers[0].opacity, 0.25);
        let (labels, _) = app.doc.history_entries();
        assert_eq!(labels.len(), 2, "coalesced into one edit session");
        // Simulate losing focus and starting a new edit session.
        app.opacity_edit_layer = None;
        app.set_layer_opacity(0.75);
        let (labels, _) = app.doc.history_entries();
        assert_eq!(labels.len(), 3);
        app.doc.undo().unwrap();
        assert_eq!(app.doc.layers[0].opacity, 0.25);
        app.doc.undo().unwrap();
        assert_eq!(app.doc.layers[0].opacity, 1.0);
    }

    fn new_dialog_fields(app: &App) -> (String, String, Option<(u32, u32)>) {
        match app.dialog.as_ref().expect("dialog open") {
            Dialog::New {
                w, h, clipboard, ..
            } => (w.clone(), h.clone(), *clipboard),
            _ => panic!("expected New dialog"),
        }
    }

    #[test]
    fn maximize_and_restore_recenter_canvas_at_same_zoom() {
        let mut app = test_app();
        app.doc = Document::new(800, 600, Some(WHITE));
        app.scale = 2;
        app.zoom = 0.5;
        let draw = |app: &mut App, w: u32, h: u32| {
            let surf =
                cairo::ImageSurface::create(cairo::Format::ARgb32, w as i32, h as i32).unwrap();
            let ctx = cairo::Context::new(&surf).unwrap();
            app.draw_frame(&ctx, w as f64, h as f64);
        };
        draw(&mut app, 800, 600);
        app.pan = (-50.0, -30.0); // e.g. panned while small
                                  // Maximize (same zoom, bigger viewport): canvas must be centred.
        app.toplevel_maximized = true;
        draw(&mut app, 1280, 800);
        assert_eq!(app.zoom, 0.5, "maximize must not change zoom");
        assert_eq!(app.zoom_percent(), 100);
        assert_eq!(
            app.pan,
            (
                (app.canvas_rect.w - 800.0 * 0.5) / 2.0,
                (app.canvas_rect.h - 600.0 * 0.5) / 2.0
            ),
            "maximized viewport recentres the canvas"
        );
        // Restore back to the smaller window: still centred.
        app.toplevel_maximized = false;
        draw(&mut app, 800, 600);
        assert_eq!(
            app.pan,
            (
                (app.canvas_rect.w - 800.0 * 0.5) / 2.0,
                (app.canvas_rect.h - 600.0 * 0.5) / 2.0
            ),
            "restored viewport recentres the canvas"
        );
    }

    #[test]
    fn startup_empty_canvas_uses_100_percent_centered_not_fit_zoom() {
        let mut app = App::new(None);
        app.scale = 2; // 200% display: device-pixel 100% = logical 0.5
        let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 800, 600).unwrap();
        let ctx = cairo::Context::new(&surf).unwrap();
        app.draw_frame(&ctx, 800.0, 600.0);
        assert_eq!((app.doc.w, app.doc.h), (800, 600));
        assert_eq!(app.zoom, 0.5, "startup must not fit-zoom");
        assert_eq!(app.zoom_percent(), 100);
        assert_eq!(
            app.pan,
            (
                (app.canvas_rect.w - 800.0 * 0.5) / 2.0,
                (app.canvas_rect.h - 600.0 * 0.5) / 2.0
            ),
            "startup empty canvas is centred at 100%"
        );
    }

    #[test]
    fn creating_new_image_uses_100_percent_zoom_centered() {
        let mut app = test_app();
        app.scale = 2; // 200% display: device-pixel 100% = logical 0.5
        app.zoom = 3.25;
        app.pan = (123.0, -45.0);
        app.do_action(Action::NewConfirm {
            w: "40".into(),
            h: "30".into(),
            bg: "White".into(),
        });
        assert_eq!((app.doc.w, app.doc.h), (40, 30));
        assert_eq!(app.zoom, 0.5);
        assert_eq!(app.zoom_percent(), 100);
        assert_eq!(
            app.pan,
            (
                (app.canvas_rect.w - 40.0 * 0.5) / 2.0,
                (app.canvas_rect.h - 30.0 * 0.5) / 2.0
            ),
            "new canvas is centred at 100%, not fit-zoomed"
        );
    }

    #[test]
    fn new_dialog_defaults_to_clipboard_image_size_and_fits_paste() {
        let mut app = test_app();
        app.open_new_dialog();
        assert_eq!(
            new_dialog_fields(&app),
            ("800".into(), "600".into(), None),
            "no clipboard image -> default 800x600"
        );

        // Shadow-padded 30x20 screenshot with 20x12 visible content.
        let mut src = Raster::transparent(30, 20);
        for y in 0..20 {
            for x in 0..30 {
                src.set(x, y, [0, 0, 0, 20]);
            }
        }
        for y in 3..15 {
            for x in 4..24 {
                src.set(x, y, [10, 20, 30, 255]);
            }
        }
        app.clipboard_png = waypaint_core::encode_png(src).unwrap();
        app.own_clipboard = true;
        app.open_new_dialog();
        assert_eq!(
            new_dialog_fields(&app),
            ("20".into(), "12".into(), Some((20, 12))),
            "New defaults to trimmed clipboard image size"
        );

        // Dropdown presets override the dimensions; the Clipboard
        // entry restores them.
        app.combo_chosen("new-preset", 0);
        assert_eq!(new_dialog_fields(&app).0, "20");
        assert_eq!(new_dialog_fields(&app).1, "12");
        let preset_idx = NEW_PRESETS
            .iter()
            .position(|(w, h, _)| (*w, *h) == (1920, 1080))
            .unwrap()
            + 1; // clipboard option is index 0
        app.combo_chosen("new-preset", preset_idx);
        assert_eq!(
            (
                new_dialog_fields(&app).0.as_str(),
                new_dialog_fields(&app).1.as_str()
            ),
            ("1920", "1080")
        );
        app.combo_chosen("new-preset", 0);

        // Create with the clipboard size: pasting the same clipboard
        // image then fits exactly with no expand prompt.
        let (w, h, _) = new_dialog_fields(&app);
        app.do_action(Action::NewConfirm {
            w,
            h,
            bg: "White".to_string(),
        });
        app.dialog = None; // the Create button closes the dialog
        app.paste_image();
        assert!(app.dialog.is_none(), "clipboard image fits new canvas");
        assert_eq!((app.doc.w, app.doc.h), (20, 12));
        assert_eq!(app.doc.layers.len(), 2);
        assert_eq!((app.doc.layers[1].ox, app.doc.layers[1].oy), (0, 0));
        assert_eq!(app.doc.composite().get(19, 11), Some([10, 20, 30, 255]));
    }

    #[test]
    fn new_dialog_preset_combo_selection_applies_through_frame() {
        let mut app = test_app();
        app.open_new_dialog();
        let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 800, 600).unwrap();
        let ctx = cairo::Context::new(&surf).unwrap();
        let click = |app: &mut App, x: f64, y: f64| {
            app.ui.on_press(x, y);
            app.left_down = true;
            app.draw_frame(&ctx, 800.0, 600.0);
            app.ui.on_release(x, y);
            app.left_down = false;
            app.draw_frame(&ctx, 800.0, 600.0);
        };
        // New dialog 360x240 centred in 800x600: panel (220,180),
        // content (232,218); preset combo at (328, 223, w<=240, 24).
        click(&mut app, 340.0, 233.0);
        assert_eq!(app.ui.open_combo.as_deref(), Some("new-preset"));
        // Dropdown list starts at y=249; item 6 (3840x2160) spans
        // y=390..411, below dialog widgets in the padding area.
        app.ui.on_press(350.0, 400.0);
        app.left_down = true;
        app.draw_frame(&ctx, 800.0, 600.0);
        app.ui.on_release(350.0, 400.0);
        app.left_down = false;
        app.draw_frame(&ctx, 800.0, 600.0);
        assert_eq!(app.ui.open_combo, None);
        assert_eq!(
            (
                new_dialog_fields(&app).0.as_str(),
                new_dialog_fields(&app).1.as_str()
            ),
            ("3840", "2160"),
            "preset applied after dialog restored"
        );
    }

    #[test]
    fn ellipse_preview_matches_committed_geometry_and_colors() {
        // Preview of a Both-mode ellipse with 3px red outline and
        // blue fill must cover the same pixel-span bounds as the
        // committed raster, with solid fill and inside border band.
        let mut app = test_app();
        app.canvas_rect = Rect::new(0.0, 0.0, 100.0, 80.0);
        app.zoom = 1.0;
        app.pan = (0.0, 0.0);
        app.set_tool(Tool::Ellipse);
        app.shape_mode = ShapeMode::Both;
        app.primary = [255, 0, 0, 255];
        app.secondary = [0, 0, 255, 255];
        app.brush_size = 3;
        let mut surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 100, 80).unwrap();
        {
            let ctx = cairo::Context::new(&surf).unwrap();
            ctx.set_source_rgb(1.0, 1.0, 1.0);
            let _ = ctx.paint();
            let mut st = UiState::new();
            let ui = Ui::new(&ctx, &mut st);
            app.draw_shape_preview(&ui, (10, 10), (40, 30));
        }
        // Bounds match IRect::span(10,10,40,30) = 31x21 px: x 10..=40,
        // y 10..=30 (the old scaled-stroke preview was distorted).
        let mut min_x = 100;
        let mut min_y = 80;
        let mut max_x = 0;
        let mut max_y = 0;
        for y in 0..80 {
            for x in 0..100 {
                let c = read_surface_rgba(&mut surf, x, y);
                if c != [255, 255, 255, 255] {
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                }
            }
        }
        assert_eq!((min_x, min_y, max_x, max_y), (10, 10, 40, 30));
        // Solid fill at the centre; red on the inside band at all
        // four extremes (edge pixels are antialiased by Cairo, so
        // allow a few blended levels there).
        assert_eq!(read_surface_rgba(&mut surf, 25, 20), [0, 0, 255, 255]);
        let is_red = |c: [u8; 4]| c[0] >= 235 && c[1] <= 24 && c[2] <= 24;
        for (x, y) in [(10, 20), (40, 20), (25, 10), (25, 30)] {
            let c = read_surface_rgba(&mut surf, x, y);
            assert!(is_red(c), "border pixel ({x},{y}) = {c:?}");
        }
        // Interior just inside the 3px band is solid fill.
        assert_eq!(read_surface_rgba(&mut surf, 18, 20), [0, 0, 255, 255]);
    }

    #[test]
    fn cursor_shapes_for_canvas_tools_widgets_and_dialog_overlay() {
        let mut app = test_app();
        let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 800, 600).unwrap();
        let ctx = cairo::Context::new(&surf).unwrap();
        let draw = |app: &mut App| app.draw_frame(&ctx, 800.0, 600.0);
        let at = |app: &App, x: f64, y: f64| {
            app.ui
                .cursor_rects
                .iter()
                .rev()
                .find(|(r, _)| r.contains(x, y))
                .map(|(_, k)| *k)
        };
        // Canvas: crosshair for drawing tools, Move for Move Layer,
        // ZoomIn/ZoomOut for Zoom, Grabbing during a layer drag.
        draw(&mut app);
        assert_eq!(at(&app, 300.0, 300.0), Some(CursorKind::Crosshair));
        app.set_tool(Tool::MoveLayer);
        draw(&mut app);
        assert_eq!(at(&app, 300.0, 300.0), Some(CursorKind::Move));
        app.set_tool(Tool::Zoom);
        draw(&mut app);
        assert_eq!(at(&app, 300.0, 300.0), Some(CursorKind::ZoomIn));
        app.alt_down = true;
        draw(&mut app);
        assert_eq!(at(&app, 300.0, 300.0), Some(CursorKind::ZoomOut));
        app.alt_down = false;
        app.set_tool(Tool::Brush);
        app.drag = Some(Drag::Move { start: (0, 0) });
        draw(&mut app);
        assert_eq!(
            at(&app, 300.0, 300.0),
            Some(CursorKind::Grabbing),
            "active Move Layer drag grabs"
        );
        app.drag = None;
        draw(&mut app);
        // Toolbar New button centre (34, 75) is pointer.
        assert_eq!(at(&app, 34.0, 75.0), Some(CursorKind::Default));
        // Modal dialog overlays the canvas with default cursor,
        // while its fields/buttons keep text/pointer cursors.
        app.dialog = Some(Dialog::New {
            w: "800".into(),
            h: "600".into(),
            bg: "White".into(),
            clipboard: None,
        });
        draw(&mut app);
        assert_eq!(
            at(&app, 240.0, 350.0),
            Some(CursorKind::Default),
            "dialog background must not leak canvas crosshair"
        );
        assert_eq!(
            at(&app, 340.0, 265.0),
            Some(CursorKind::Text),
            "dialog width field is an I-beam"
        );
        assert_eq!(
            at(&app, 436.0, 378.0),
            Some(CursorKind::Default),
            "dialog Cancel button keeps the standard arrow"
        );
    }

    #[test]
    fn combo_option_click_over_canvas_selects_without_painting_or_undo_entry() {
        let mut app = test_app();
        app.set_tool(Tool::Brush);
        app.shape_mode = ShapeMode::Both;
        app.ui.open_combo = Some("shape-mode".to_string());
        let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 1200, 700).unwrap();
        let ctx = cairo::Context::new(&surf).unwrap();
        // Frame 1: open dropdown registers its rect and draws.
        app.draw_frame(&ctx, 1200.0, 700.0);
        // Locate the dropdown list rect registered in block_rects
        // (3 shape-mode items -> 3*23 + 6 = 75px tall).
        let list = app
            .ui
            .block_rects
            .iter()
            .copied()
            .find(|r| (r.h - 75.0).abs() < 0.01 && r.w >= 110.0)
            .expect("shape-mode dropdown rect registered");
        // Pick a point inside row 0 that lies over the canvas area.
        let pick_pt = (list.x + 20.0, (list.y + 16.0).max(app.canvas_rect.y + 6.0));
        assert!(
            app.canvas_rect.contains(pick_pt.0, pick_pt.1),
            "test point must overlap the canvas (got {:?} vs {:?})",
            pick_pt,
            app.canvas_rect
        );
        let before_px = app.doc.active_layer().raster.px.to_vec();
        app.ui.on_press(pick_pt.0, pick_pt.1);
        app.left_down = true;
        app.draw_frame(&ctx, 1200.0, 700.0);
        app.ui.on_release(pick_pt.0, pick_pt.1);
        app.left_down = false;
        app.draw_frame(&ctx, 1200.0, 700.0);
        assert_eq!(app.shape_mode, ShapeMode::Outline, "option 0 selected");
        assert_eq!(app.ui.open_combo, None, "dropdown closed");
        assert!(!app.doc.can_undo(), "no brush stroke pushed on canvas");
        assert_eq!(
            &app.doc.active_layer().raster.px[..],
            before_px.as_slice(),
            "canvas pixels under dropdown were not painted"
        );

        // Reopen and click outside on the canvas: closes without painting.
        app.ui.open_combo = Some("shape-mode".to_string());
        app.draw_frame(&ctx, 1200.0, 700.0);
        let sx = app.canvas_rect.x + app.canvas_rect.w * 0.5;
        let sy = app.canvas_rect.y + app.canvas_rect.h * 0.5;
        app.ui.on_press(sx, sy);
        app.left_down = true;
        app.draw_frame(&ctx, 1200.0, 700.0);
        app.ui.on_release(sx, sy);
        app.left_down = false;
        app.draw_frame(&ctx, 1200.0, 700.0);
        assert_eq!(app.ui.open_combo, None, "outside press closes combo");
        assert_eq!(&app.doc.active_layer().raster.px[..], before_px.as_slice());
        assert!(!app.doc.can_undo());
    }

    #[test]
    fn text_tool_types_multiline_and_commits_on_next_click() {
        let mut app = test_app();
        app.set_tool(Tool::Text);
        app.primary = [255, 0, 0, 255];
        app.text_size = 24;
        let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 800, 600).unwrap();
        let ctx = cairo::Context::new(&surf).unwrap();
        app.draw_frame(&ctx, 800.0, 600.0);
        let (ox, oy) = app.img_origin();
        let at = |app: &App, ix: i32, iy: i32| {
            (
                ox + (ix as f64 + 0.5) * app.zoom,
                oy + (iy as f64 + 0.5) * app.zoom,
            )
        };
        let (x0, y0) = at(&app, 20, 20);
        app.ui.on_press(x0, y0);
        app.left_down = true;
        app.draw_frame(&ctx, 800.0, 600.0);
        app.ui.on_release(x0, y0);
        app.left_down = false;
        app.draw_frame(&ctx, 800.0, 600.0);
        assert!(app.text_edit.is_some(), "click starts inline text edit");
        // I-beam cursor over the canvas for the Text tool.
        let top_kind = app
            .ui
            .cursor_rects
            .iter()
            .rev()
            .find(|(r, _)| r.contains(x0, y0))
            .map(|(_, k)| *k);
        assert_eq!(top_kind, Some(CursorKind::Text));

        app.on_key(KEY_A, false, false, false, "A");
        app.on_key(KEY_Return, false, false, false, "");
        app.on_key(KEY_B, false, false, false, "B");
        assert_eq!(app.text_edit.as_ref().unwrap().text, "A\nB");
        assert!(
            !app.doc.can_undo(),
            "uncommitted text is not in history yet"
        );

        // Clicking elsewhere commits the pending text as one undo step
        // and starts a fresh empty edit there.
        let (x1, y1) = at(&app, 70, 60);
        app.ui.on_press(x1, y1);
        app.left_down = true;
        app.draw_frame(&ctx, 800.0, 600.0);
        app.ui.on_release(x1, y1);
        app.left_down = false;
        app.draw_frame(&ctx, 800.0, 600.0);
        assert!(app.doc.can_undo(), "committed text is undoable");
        let raster = &app.doc.active_layer().raster;
        let red = raster
            .px
            .chunks_exact(4)
            .filter(|p| p[0] == 255 && p[1] == 0 && p[2] == 0 && p[3] == 255)
            .count();
        assert!(red > 0, "typed glyphs committed in primary colour");
        // Both lines present: content below the first line's band too.
        let below_first = (24..80i32)
            .any(|y| (20..60i32).any(|x| raster.get(x, y).map_or(false, |c| c != WHITE)));
        assert!(below_first, "second text line rendered");
        assert_eq!(app.text_edit.as_ref().unwrap().text, "");

        // Switching tools commits an empty edit without extra history.
        let hist = app.doc.history_len();
        app.on_key(KEY_X, false, false, false, "X");
        app.set_tool(Tool::Brush);
        assert!(app.text_edit.is_none());
        assert_eq!(app.doc.history_len(), hist + 1, "X committed as one step");
        app.doc.undo();
        let raster = &app.doc.active_layer().raster;
        assert_eq!(
            raster.get(70, 60),
            Some(WHITE),
            "undo removes the committed X glyph area"
        );
    }

    #[test]
    fn text_tool_escape_cancels_without_history() {
        let mut app = test_app();
        app.set_tool(Tool::Text);
        let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 800, 600).unwrap();
        let ctx = cairo::Context::new(&surf).unwrap();
        app.draw_frame(&ctx, 800.0, 600.0);
        let (ox, oy) = app.img_origin();
        let (x0, y0) = (ox + 20.5 * app.zoom, oy + 20.5 * app.zoom);
        app.ui.on_press(x0, y0);
        app.left_down = true;
        app.draw_frame(&ctx, 800.0, 600.0);
        app.ui.on_release(x0, y0);
        app.left_down = false;
        app.draw_frame(&ctx, 800.0, 600.0);
        let before = app.doc.active_layer().raster.px.to_vec();
        app.on_key(KEY_A, false, false, false, "A");
        app.on_key(KEY_BackSpace, false, false, false, "");
        app.on_key(KEY_B, false, false, false, "B");
        app.on_key(KEY_Escape, false, false, false, "");
        assert!(app.text_edit.is_none());
        assert!(!app.doc.can_undo());
        assert_eq!(&app.doc.active_layer().raster.px[..], before.as_slice());
    }

    #[test]
    fn fill_on_offset_layer_paints_and_matches_full_rebuild() {
        let mut app = test_app();
        app.doc = Document::new(40, 30, None);
        let mut top = waypaint_core::Layer::new("Top", 18, 12);
        top.raster = Raster::transparent(18, 12);
        top.ox = 10;
        top.oy = 7;
        app.doc.layers.push(top);
        app.doc.active = 1;
        app.set_tool(Tool::Fill);
        app.primary = [255, 0, 0, 255];
        let mut st = UiState::new();
        // Canvas image point (15, 10) is inside the offset top layer.
        press(&mut app, &mut st, 115.0, 10.0);
        assert_eq!(
            app.doc.composite().get(15, 10),
            Some([255, 0, 0, 255]),
            "fill painted the offset layer"
        );
        let surf = app.composite_surface.as_mut().unwrap();
        let region: Vec<u8> = {
            let data = surf.data().unwrap();
            data.to_vec()
        };
        app.surfaces_dirty = true;
        app.ensure_surfaces();
        let surf = app.composite_surface.as_mut().unwrap();
        let full: Vec<u8> = {
            let data = surf.data().unwrap();
            data.to_vec()
        };
        assert_eq!(region, full, "fill region update must match full rebuild");
    }

    #[test]
    fn ensure_active_bounds_does_not_ratchet_on_interior_needs() {
        let mut app = test_app();
        app.doc = Document::new(100, 80, Some(WHITE));
        let mut l = waypaint_core::Layer::new("Small", 20, 15);
        l.raster = Raster::transparent(20, 15);
        l.ox = 30;
        l.oy = 25;
        app.doc.layers.push(l);
        app.doc.active = 1;
        for _ in 0..5 {
            app.ensure_active_bounds(IRect::new(35, 30, 5, 5));
        }
        assert_eq!(
            app.doc.active_layer().canvas_rect(),
            IRect::new(30, 25, 20, 15),
            "interior needs must not grow the layer"
        );
        // A need past the right edge grows (with padding) exactly once.
        app.ensure_active_bounds(IRect::new(55, 30, 5, 5));
        let grown = app.doc.active_layer().canvas_rect();
        app.ensure_active_bounds(IRect::new(55, 30, 5, 5));
        assert_eq!(app.doc.active_layer().canvas_rect(), grown);
    }

    #[test]
    fn batched_press_motion_release_in_one_frame_paints_full_segment() {
        let mut app = test_app();
        app.set_tool(Tool::Brush);
        // Screen (200, 200) -> image (100? canvas_rect.x = 100 -> ix = 100)
        let surf_warm = cairo::ImageSurface::create(cairo::Format::ARgb32, 800, 600).unwrap();
        let ctx_warm = cairo::Context::new(&surf_warm).unwrap();
        app.draw_frame(&ctx_warm, 800.0, 600.0);
        let (ox, oy) = app.img_origin();
        let (x0, y0) = (ox + 20.5 * app.zoom, oy + 20.5 * app.zoom);
        let (x1, y1) = (ox + 45.5 * app.zoom, oy + 30.5 * app.zoom);
        app.ui.on_press(x0, y0);
        app.left_down = true;
        app.ui.on_move(x1, y1);
        // Release arrives before a frame: left_down becomes false first.
        app.ui.on_release(x1, y1);
        app.left_down = false;
        let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 800, 600).unwrap();
        let ctx = cairo::Context::new(&surf).unwrap();
        app.draw_frame(&ctx, 800.0, 600.0);
        let (a0x, a0y) = app.screen_to_img(x0, y0);
        let (a1x, a1y) = app.screen_to_img(x1, y1);
        assert_ne!(
            app.doc.active_layer().raster.get(a0x, a0y),
            Some(WHITE),
            "stroke start painted from press position"
        );
        assert_ne!(
            app.doc.active_layer().raster.get(a1x, a1y),
            Some(WHITE),
            "final segment to release position painted"
        );
        assert!(app.drag.is_none(), "drag ended on batched release");
        assert!(app.doc.can_undo());

        // Shape batched Press at A + Motion/Release at B commits to B.
        let mut app = test_app();
        app.set_tool(Tool::Line);
        app.brush_size = 1;
        app.primary = [0, 0, 0, 255];
        app.draw_frame(&ctx, 800.0, 600.0);
        let (ox, oy) = app.img_origin();
        let (x0, y0) = (ox + 20.5 * app.zoom, oy + 40.5 * app.zoom);
        let (x1, y1) = (ox + 55.5 * app.zoom, oy + 40.5 * app.zoom);
        app.ui.on_press(x0, y0);
        app.left_down = true;
        app.ui.on_move(x1, y1);
        app.ui.on_release(x1, y1);
        app.left_down = false;
        app.draw_frame(&ctx, 800.0, 600.0);
        let (sx0, sy0) = app.screen_to_img(x0, y0);
        let (sx1, sy1) = app.screen_to_img(x1, y1);
        assert_eq!(
            app.doc.active_layer().raster.get(sx0, sy0),
            Some([0, 0, 0, 255])
        );
        assert_eq!(
            app.doc.active_layer().raster.get(sx1, sy1),
            Some([0, 0, 0, 255]),
            "line commits to release x, not stale preview cur"
        );
    }

    #[test]
    fn move_layer_click_without_motion_pushes_no_history_or_redo_loss() {
        let mut app = test_app();
        // Seed redo stack by making an edit and undoing it.
        app.doc.push_history("edit");
        app.doc.active_layer_mut().raster.set(1, 1, [0, 0, 0, 255]);
        app.doc.undo();
        assert!(app.doc.can_redo());
        app.doc.dirty = false;

        app.set_tool(Tool::MoveLayer);
        let mut st = UiState::new();
        press(&mut app, &mut st, 130.0, 30.0);
        assert!(app.drag_below.is_none() && app.drag_surface.is_none());
        release(&mut app, &mut st, 130.0, 30.0);
        assert!(!app.doc.can_undo(), "no-op move click adds no undo entry");
        assert!(app.doc.can_redo(), "no-op move click keeps redo stack");
        assert!(!app.doc.dirty, "no-op move click keeps doc clean");

        // Switching tools mid-move frees full-res drag surfaces/caches.
        press(&mut app, &mut st, 130.0, 30.0);
        motion(&mut app, &mut st, 160.0, 45.0);
        assert!(app.drag_below.is_some());
        app.set_tool(Tool::Brush);
        assert!(app.drag_below.is_none() && app.drag_surface.is_none());
        assert!(app.drag_orig.is_none() && app.drag.is_none());
    }

    #[test]
    fn dialog_cancel_clears_focus_and_escape_works_with_background_focus() {
        let mut app = test_app();
        app.dialog = Some(Dialog::New {
            w: "800".into(),
            h: "600".into(),
            bg: "White".into(),
            clipboard: None,
        });
        app.ui.focus_field("new-w", 3, true);
        let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 800, 600).unwrap();
        let ctx = cairo::Context::new(&surf).unwrap();
        app.draw_frame(&ctx, 800.0, 600.0);
        assert_eq!(app.ui.focus.as_deref(), Some("new-w"));
        app.ui.focus = Some("hex".to_string());
        app.on_key(KEY_Escape, false, false, false, "");
        assert!(
            app.dialog.is_none(),
            "Escape closes modal dialog despite stale focus"
        );
        assert_eq!(app.ui.focus, None, "closing dialog clears focus");

        // Pressing any button/canvas outside text fields clears focus (waygui).
        app.dialog = Some(Dialog::New {
            w: "800".into(),
            h: "600".into(),
            bg: "White".into(),
            clipboard: None,
        });
        app.ui.focus_field("new-w", 3, true);
        app.draw_frame(&ctx, 800.0, 600.0);
        // Find Cancel button via text/click: press outside text fields on dialog
        // Cancel is drawn with press_button_styled; click at bottom-right of dialog.
        // Locate Cancel rect through a tiny probe: press Escape after focus on field
        // goes to text field; instead verify ui.focus clears after draw_frame when
        // dialog_closed path runs (exercised via pk-cancel style button). We assert
        // on_press clears focus directly:
        app.ui.on_press(5.0, 590.0);
        assert_eq!(
            app.ui.focus, None,
            "press outside text field drops stale focus"
        );
    }

    #[test]
    fn fill_noop_does_not_push_history_or_dirty_region() {
        let mut app = test_app();
        app.primary = WHITE;
        app.set_tool(Tool::Fill);
        // Point inside image whose pixel is already white.
        let pt = (app.canvas_rect.x + 5.0, app.canvas_rect.y + 5.0);
        let mut st = UiState::new();
        press(&mut app, &mut st, pt.0, pt.1);
        assert!(
            !app.doc.can_undo(),
            "fill with seed==color pushes no history"
        );
        assert!(
            app.dirty_region.is_none(),
            "no-op fill marks no dirty region"
        );
        assert_eq!(app.doc.history_len(), 1);
    }

    #[test]
    fn click_outside_menu_closes_it_without_activating_underlying_widgets() {
        let mut app = test_app();
        app.set_tool(Tool::Brush);
        app.ui.open_menu = Some("Edit".into());
        let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 800, 600).unwrap();
        let ctx = cairo::Context::new(&surf).unwrap();
        app.draw_frame(&ctx, 800.0, 600.0);
        assert_eq!(app.ui.open_menu.as_deref(), Some("Edit"));
        // Press on the canvas, below the dropdown: menu closes, and the
        // swallowed press must not start a stroke/history entry.
        app.ui.on_press(300.0, 300.0);
        app.left_down = true;
        app.draw_frame(&ctx, 800.0, 600.0);
        assert_eq!(app.ui.open_menu, None, "outside press closes the menu");
        assert_eq!(app.ui.open_submenu, None);
        assert!(app.drag.is_none(), "canvas drag must not start");
        assert!(!app.doc.can_undo(), "no history entry from swallowed press");
        let (ix, iy) = app.screen_to_img(300.0, 300.0);
        assert_eq!(app.doc.active_layer().raster.get(ix, iy), Some(WHITE));
        app.ui.on_release(300.0, 300.0);
        app.left_down = false;
        app.draw_frame(&ctx, 800.0, 600.0);
        assert!(!app.doc.can_undo());
    }

    #[test]
    fn click_inside_menu_dropdown_still_runs_item_and_closes() {
        let mut app = test_app();
        app.ui.open_menu = Some("File".into());
        let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 800, 600).unwrap();
        let ctx = cairo::Context::new(&surf).unwrap();
        app.draw_frame(&ctx, 800.0, 600.0);
        assert_eq!(app.ui.open_menu.as_deref(), Some("File"));
        // File > New... is the first item: menu_y = 30, MENU_H = 26,
        // dropdown item rect starts at bar_bottom - 1 + pad(4) = 59.
        app.ui.on_press(30.0, 70.0);
        app.left_down = true;
        app.draw_frame(&ctx, 800.0, 600.0);
        app.ui.on_release(30.0, 70.0);
        app.left_down = false;
        app.draw_frame(&ctx, 800.0, 600.0);
        assert_eq!(app.ui.open_menu, None, "item click closes menu");
        assert!(
            matches!(app.dialog, Some(Dialog::New { .. })),
            "New... item action ran"
        );
    }

    /// Deterministic GUI fuzz: seeded random pointer drags, tool
    /// keys, toolbar buttons and zooms through real draw_frame
    /// calls must never panic and must keep document invariants.
    /// (File-dialog buttons are deliberately not in the click
    /// pool -- rfd would block on a portal.)
    /// Run: cargo test --release -p waypaint bench_4k_ui_and_ops -- --ignored --nocapture
    /// Full-window repaint costs at 1080p/4K, full-canvas region
    /// updates (clear selection / composite dirty), large-brush
    /// strokes, and the per-frame clipboard enablement check.
    #[test]
    #[ignore = "bench: run with --ignored --nocapture"]
    fn bench_4k_ui_and_ops() {
        let mut app = test_app();
        app.doc = Document::new(3840, 2160, Some(WHITE));
        app.doc.add_layer("Top");
        let mut frames = Vec::new();
        for &(w, h) in &[(1920u32, 1080u32), (3840, 2160)] {
            let surf =
                cairo::ImageSurface::create(cairo::Format::ARgb32, w as i32, h as i32).unwrap();
            let ctx = cairo::Context::new(&surf).unwrap();
            app.draw_frame(&ctx, w as f64, h as f64);
            let t = std::time::Instant::now();
            for _ in 0..5 {
                app.draw_frame(&ctx, w as f64, h as f64);
            }
            frames.push(t.elapsed().as_secs_f64() * 1000.0 / 5.0);
        }
        app.selection = Some(IRect::new(0, 0, 3840, 2160));
        let t = std::time::Instant::now();
        app.clear_selection();
        app.ensure_surfaces();
        let clear_ms = t.elapsed().as_secs_f64() * 1000.0;
        let t = std::time::Instant::now();
        app.mark_region_dirty((0, 0, app.doc.w as i32, app.doc.h as i32));
        app.ensure_surfaces();
        let comp_ms = t.elapsed().as_secs_f64() * 1000.0;
        let t = std::time::Instant::now();
        waypaint_core::flood_fill(
            &mut app.doc.active_layer_mut().raster,
            0,
            0,
            [10, 200, 30, 255],
            0,
        );
        let fill_ms = t.elapsed().as_secs_f64() * 1000.0;

        let mut app = test_app();
        app.doc = Document::new(3840, 2160, Some(WHITE));
        app.doc.add_layer("Layer");
        app.canvas_rect = Rect::new(104.0, 94.0, 1600.0, 900.0);
        app.zoom = 0.4;
        app.pan = (100.0, 50.0);
        app.brush_size = 64;
        let mut st = UiState::new();
        let frame_at = |app: &mut App, st: &mut UiState| {
            let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 1760, 1040).unwrap();
            let ctx = cairo::Context::new(&surf).unwrap();
            let rect = app.canvas_rect;
            let mut ui = Ui::new(&ctx, st);
            ui.begin_frame();
            app.draw_canvas(&mut ui, rect);
            ui.end_frame();
        };
        st.on_press(300.0, 300.0);
        app.left_down = true;
        frame_at(&mut app, &mut st);
        let t = std::time::Instant::now();
        for i in 1..=8 {
            st.on_move(300.0 + i as f64 * 40.0, 300.0 + (i % 3) as f64 * 30.0);
            frame_at(&mut app, &mut st);
        }
        let brush64_ms = t.elapsed().as_secs_f64() * 1000.0 / 8.0;

        let mut app = test_app();
        app.clipboard_png = vec![0u8; 4 * 1024 * 1024];
        app.own_clipboard = true;
        let t = std::time::Instant::now();
        let mut hits = 0usize;
        for _ in 0..1000 {
            if app.clipboard_has_image() {
                hits += 1;
            }
        }
        let clip_us = t.elapsed().as_secs_f64() * 1000.0;
        eprintln!(
            "BENCH 4k ui: 1080p={:.2}ms 2160p={:.2}ms clear4k={clear_ms:.1}ms composite4k={comp_ms:.1}ms fill4k={fill_ms:.1}ms brush64={brush64_ms:.2}ms clipboard_x1000={clip_us:.2}ms ({hits})",
            frames[0], frames[1]
        );
    }

    #[test]
    fn fuzz_gui_events_no_panic() {
        struct Lcg(u64);
        impl Lcg {
            fn next(&mut self) -> u64 {
                self.0 = self
                    .0
                    .wrapping_mul(2862933555777941757)
                    .wrapping_add(3037000493);
                self.0 >> 33
            }
            fn range(&mut self, n: u32) -> u32 {
                (self.next() % n as u64) as u32
            }
        }
        // (sym, ctrl, shift) -- canvas-safe keys only.
        const KEYS: [(u32, bool, bool); 24] = [
            (K_M, false, false),
            (K_B, false, false),
            (0x70, false, false), // p pencil
            (0x74, false, false), // t move layer
            (K_E, false, false),
            (K_G, false, false),
            (K_I, false, false),
            (0x6c, false, false), // l line
            (0x72, false, false), // r rectangle
            (0x75, false, false), // u ellipse
            (0x7a, false, false), // z zoom tool
            (K_Z, true, false),   // undo
            (0x79, true, false),  // redo (y)
            (K_Z, true, true),    // redo (shift+z)
            (K_A, true, false),   // select all
            (0x63, true, false),  // copy (c)
            (0x76, true, false),  // paste (v)
            (K_X, true, true),    // crop to selection
            (K_0, true, false),   // zoom 100%
            (0x3d, true, false),  // zoom in (equal)
            (0x2d, true, false),  // zoom out (minus)
            (K_DELETE, false, false),
            (0xff1b, false, false), // Escape
            (0x78, false, false),   // x swap colours
        ];
        let mut app = test_app();
        app.doc = Document::new(48, 32, Some(WHITE));
        let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 800, 600).unwrap();
        let draw = |app: &mut App| {
            let ctx = cairo::Context::new(&surf).unwrap();
            app.draw_frame(&ctx, 800.0, 600.0);
        };
        let mut rng = Lcg(0x2545f4914f6cdd1d);
        for _iter in 0..160 {
            match rng.range(100) {
                0..=54 => {
                    // Pointer drag: canvas area (70%) or tools panel (30%).
                    let (mut x, mut y) = if rng.range(10) < 7 {
                        (110.0 + rng.range(430) as f64, 100.0 + rng.range(465) as f64)
                    } else {
                        (8.0 + rng.range(88) as f64, 125.0 + rng.range(265) as f64)
                    };
                    app.ui.on_press(x, y);
                    app.left_down = true;
                    draw(&mut app);
                    for _ in 0..(1 + rng.range(3)) {
                        x = (x + rng.range(121) as f64 - 60.0).clamp(0.0, 799.0);
                        y = (y + rng.range(121) as f64 - 60.0).clamp(0.0, 599.0);
                        app.ui.on_move(x, y);
                        draw(&mut app);
                    }
                    app.ui.on_release(x, y);
                    app.left_down = false;
                    draw(&mut app);
                }
                55..=74 => {
                    let (sym, ctrl, shift) = KEYS[rng.range(KEYS.len() as u32) as usize];
                    app.on_key(sym, ctrl, shift, false, "");
                    draw(&mut app);
                }
                75..=84 => {
                    let x = 110.0 + rng.range(430) as f64;
                    let y = 100.0 + rng.range(465) as f64;
                    app.zoom_at_pointer(x, y, if rng.range(2) == 0 { 0.9 } else { 1.111111 });
                    draw(&mut app);
                }
                _ => {
                    // Toolbar buttons: Undo, Redo, Crop, Copy, Paste.
                    let (bx, by) = [
                        (292.0, 75.0),
                        (356.0, 75.0),
                        (416.0, 75.0),
                        (474.0, 75.0),
                        (530.0, 75.0),
                    ][rng.range(5) as usize];
                    app.ui.on_press(bx, by);
                    app.left_down = true;
                    draw(&mut app);
                    app.ui.on_release(bx, by);
                    app.left_down = false;
                    draw(&mut app);
                }
            }
            // Invariants after every iteration.
            assert!(app.doc.w >= 1 && app.doc.h >= 1);
            assert!(!app.doc.layers.is_empty());
            assert!(app.doc.active < app.doc.layers.len());
            assert!(app.zoom.is_finite() && app.zoom > 0.0 && app.zoom < 1000.0);
            assert!(app.pan.0.is_finite() && app.pan.1.is_finite());
            if let Some(sel) = app.selection {
                assert!(
                    !sel.clamp(app.doc.w, app.doc.h).is_empty() || sel.w == 0 || sel.h == 0,
                    "selection {sel:?} outside {}x{} doc",
                    app.doc.w,
                    app.doc.h
                );
            }
            for l in &app.doc.layers {
                assert!(l.raster.w >= 1 && l.raster.h >= 1);
                assert_eq!(l.raster.px.len(), (l.raster.w * l.raster.h * 4) as usize);
            }
        }
    }

    #[test]
    fn ctrl_a_selects_all_and_delete_clears_pixels() {
        let mut app = test_app();
        app.on_key(K_A, true, false, false, "");
        assert_eq!(app.selection, Some(IRect::new(0, 0, 100, 80)));
        app.on_key(K_DELETE, false, false, false, "");
        assert_eq!(
            app.doc.active_layer().raster.get(0, 0),
            Some(TRANSPARENT),
            "Delete cleared the selection to transparency"
        );
        app.on_key(K_Z, true, false, false, "");
        assert_eq!(app.doc.active_layer().raster.get(0, 0), Some(WHITE));
    }

    #[test]
    fn ctrl_q_quits_clean_but_confirms_when_dirty() {
        let mut app = test_app();
        assert!(!app.doc.dirty);
        app.on_key(K_Q, true, false, false, "");
        assert!(!app.running, "clean document quits immediately");

        let mut app = test_app();
        app.doc.push_history("Dot");
        app.doc
            .active_layer_mut()
            .raster
            .set(0, 0, [255, 0, 0, 255]);
        app.on_key(K_Q, true, false, false, "");
        assert!(app.running, "dirty document must not quit silently");
        assert!(
            matches!(app.dialog, Some(Dialog::Confirm { .. })),
            "dirty quit asks first"
        );
    }

    #[test]
    fn about_ok_closes_on_press_without_release_frame() {
        // Regression: dialog buttons fired on release, so OK felt
        // laggy (press + release + frame before the box closed).
        // They are press-activated now: a single press frame must
        // already close the dialog.
        let mut app = test_app();
        app.dialog = Some(Dialog::About);
        // OK button centre for an 800x600 window: panel 380x238
        // centred at (210,181); content right=578, bottom=407;
        // button (494,371,80,28) -> centre (534,385).
        app.ui.on_press(534.0, 385.0);
        app.left_down = true;
        let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 800, 600).unwrap();
        let ctx = cairo::Context::new(&surf).unwrap();
        app.draw_frame(&ctx, 800.0, 600.0);
        assert!(
            app.dialog.is_none(),
            "About dialog closes on the press frame itself"
        );
    }

    #[test]
    fn message_dialog_wraps_long_text() {
        let lines = wrap_lines(
            "Cannot open image:\n/home/yuzer/some/really/long/path/to/the/file.png: No such file or directory",
            52,
        );
        assert!(lines.len() >= 3, "long path wraps: {lines:?}");
        assert!(lines.iter().all(|l| l.chars().count() <= 52), "{lines:?}");
        assert!(lines[0].starts_with("Cannot open"), "{lines:?}");

        // Drawing it (no press) keeps it open and must not panic.
        let mut app = test_app();
        app.dialog = Some(Dialog::Message(
            "Cannot open image:\n/home/yuzer/some/really/long/path/to/the/file.png: No such file or directory".to_string(),
        ));
        let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 800, 600).unwrap();
        let ctx = cairo::Context::new(&surf).unwrap();
        app.draw_frame(&ctx, 800.0, 600.0);
        assert!(matches!(app.dialog, Some(Dialog::Message(_))));
    }

    fn dirty_confirm_app() -> App {
        let mut app = test_app();
        app.doc.push_history("Dot");
        app.doc
            .active_layer_mut()
            .raster
            .set(0, 0, [255, 0, 0, 255]);
        app.dialog = Some(Dialog::Confirm {
            text: "Save changes before exiting?".to_string(),
            pending: Pending::Exit,
        });
        app
    }

    fn press_only(app: &mut App, x: f64, y: f64) {
        // One press frame, no release: press-activated dialog
        // buttons must act on this alone.
        app.ui.on_press(x, y);
        app.left_down = true;
        let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 800, 600).unwrap();
        let ctx = cairo::Context::new(&surf).unwrap();
        app.draw_frame(&ctx, 800.0, 600.0);
    }

    // Confirm panel 380x160 centred in 800x600: content right=578,
    // buttons at y=332 (28 tall): Save x=222, Discard x=340,
    // Cancel x=494. Centres used below (y=346).

    #[test]
    fn confirm_discard_press_exits() {
        // Regression: Discard closed the dialog but the pending
        // Exit was lost (read from the already-cleared dialog), so
        // the app stayed open.
        let mut app = dirty_confirm_app();
        press_only(&mut app, 395.0, 346.0);
        assert!(app.dialog.is_none(), "dialog closed");
        assert!(!app.running, "Discard proceeds with the pending exit");
    }

    #[test]
    fn confirm_save_press_saves_and_exits() {
        let path =
            std::env::temp_dir().join(format!("waypaint-confirm-save-{}.png", std::process::id()));
        let mut app = dirty_confirm_app();
        app.doc.path = Some(path.clone());
        press_only(&mut app, 277.0, 346.0);
        assert!(!app.running, "Save proceeds with the pending exit");
        assert!(!app.doc.dirty, "document was saved");
        assert!(path.exists(), "saved file exists");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn confirm_cancel_press_stays() {
        let mut app = dirty_confirm_app();
        press_only(&mut app, 534.0, 346.0);
        assert!(app.running, "Cancel aborts the exit");
        assert!(app.dialog.is_none(), "dialog closed");
        assert!(app.doc.dirty, "changes intact");
    }

    fn picker_dialog(h: f64, s: f64, v: f64) -> Dialog {
        let (mut hue_s, mut sat_s, mut val_s, mut r_s, mut g_s, mut b_s, mut hex_s) = (
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
        );
        sync_picker_fields(
            h, s, v, &mut hue_s, &mut sat_s, &mut val_s, &mut r_s, &mut g_s, &mut b_s, &mut hex_s,
            None,
        );
        Dialog::ColorPicker {
            target_primary: true,
            alpha: 255,
            h,
            s,
            v,
            hue_s,
            sat_s,
            val_s,
            r_s,
            g_s,
            b_s,
            hex_s,
            dragging: false,
        }
    }

    fn release_frame(app: &mut App, x: f64, y: f64) {
        app.ui.on_release(x, y);
        app.left_down = false;
        let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 800, 600).unwrap();
        let ctx = cairo::Context::new(&surf).unwrap();
        app.draw_frame(&ctx, 800.0, 600.0);
    }

    // Picker dialog 440x356 centred in 800x600: panel (180,122),
    // content right=608, bottom=466; wheel centre (296,264).
    // OK centre (560,443), Cancel centre (474,443).

    #[test]
    fn hsv_conversions_roundtrip() {
        assert_eq!(rgb_to_hsv([255, 0, 0, 255]), (0.0, 1.0, 1.0));
        assert_eq!(rgb_to_hsv([0, 255, 0, 255]), (120.0, 1.0, 1.0));
        assert_eq!(rgb_to_hsv([0, 0, 255, 255]), (240.0, 1.0, 1.0));
        assert_eq!(rgb_to_hsv([255, 255, 255, 255]), (0.0, 0.0, 1.0));
        assert_eq!(rgb_to_hsv([0, 0, 0, 255]), (0.0, 0.0, 0.0));
        assert_eq!(hsv_to_color(53.0, 0.69, 0.99, 255), [252, 232, 78, 255]);
        let c = [252u8, 233, 79, 255];
        let (h, s, v) = rgb_to_hsv(c);
        let back = hsv_to_color(h, s, v, 255);
        for i in 0..3 {
            assert!(
                (back[i] as i32 - c[i] as i32).abs() <= 1,
                "roundtrip channel {i}: {back:?} vs {c:?}"
            );
        }
    }

    #[test]
    fn picker_ok_applies_and_cancel_keeps() {
        let mut app = test_app();
        app.dialog = Some(picker_dialog(120.0, 1.0, 1.0));
        press_only(&mut app, 560.0, 443.0);
        assert_eq!(app.primary, [0, 255, 0, 255], "OK applies green");
        assert!(app.dialog.is_none());

        let mut app = test_app();
        app.dialog = Some(picker_dialog(120.0, 1.0, 1.0));
        press_only(&mut app, 474.0, 443.0);
        assert_eq!(app.primary, [0, 0, 0, 255], "Cancel keeps black");
        assert!(app.dialog.is_none());
    }

    #[test]
    fn picker_ring_press_sets_hue() {
        let mut app = test_app();
        app.dialog = Some(picker_dialog(0.0, 0.0, 0.0));
        // Hue 240 (blue) on the ring at radius 75 from (296,264).
        press_only(&mut app, 258.5, 329.0);
        release_frame(&mut app, 258.5, 329.0);
        // Saturation/value were black; pressing the pure-hue vertex
        // is covered separately. Here hue alone with s/v still 0
        // stays black, so also drag the triangle vertex first is
        // not needed: ring press sets hue, then OK on black stays
        // black. Instead verify via opening state s=v=1 below.
        press_only(&mut app, 560.0, 443.0);
        assert_eq!(app.primary, [0, 0, 0, 255]);

        let mut app = test_app();
        app.dialog = Some(picker_dialog(0.0, 1.0, 1.0));
        press_only(&mut app, 258.5, 329.0);
        release_frame(&mut app, 258.5, 329.0);
        press_only(&mut app, 560.0, 443.0);
        assert_eq!(app.primary, [0, 0, 255, 255], "ring press set hue 240");
    }

    #[test]
    fn picker_triangle_press_sets_saturation_value() {
        let mut app = test_app();
        app.dialog = Some(picker_dialog(0.0, 0.0, 0.0));
        // Pure-hue vertex (top-right of the triangle): (338,212).
        press_only(&mut app, 338.0, 212.0);
        release_frame(&mut app, 338.0, 212.0);
        press_only(&mut app, 560.0, 443.0);
        assert_eq!(
            app.primary,
            [255, 0, 0, 255],
            "vertex press gave S=V=1 at hue 0"
        );
    }
}
