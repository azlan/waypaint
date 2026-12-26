#![allow(non_upper_case_globals)]
//! Waypaint -- a minimal Paint.NET-style raster editor for Wayland.
//!
//! Frontend split: this file owns the Wayland connection and window
//! plumbing (registry, xdg-shell, SHM double buffer, seat, clipboard
//! data device, cursor shapes), `app.rs` owns the document model
//! (tools, canvas, panels, dialogs, menus) on top of
//! `waypaint-core`, and the widgets come from the shared `waygui`
//! crate (the toolkit waypad and hhd-wayland also use).

mod app;

use std::fs::File;
use std::io::{Read, Seek, Write};
use std::os::fd::{AsFd, AsRawFd, FromRawFd};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use waygui::{CursorKind, Rect, UiState};
use wayland_client::{
    delegate_noop,
    protocol::{
        wl_buffer, wl_compositor, wl_data_device, wl_data_device_manager, wl_data_offer,
        wl_data_source, wl_keyboard, wl_output, wl_pointer, wl_registry, wl_seat, wl_shm,
        wl_shm_pool, wl_surface,
    },
    Connection, Dispatch, Proxy, QueueHandle, WEnum,
};
use wayland_protocols::wp::cursor_shape::v1::client::{
    wp_cursor_shape_device_v1::Shape as CursorShapeEnum,
    wp_cursor_shape_device_v1::WpCursorShapeDeviceV1,
    wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
};
use wayland_protocols::xdg::decoration::zv1::client::{
    zxdg_decoration_manager_v1, zxdg_toplevel_decoration_v1,
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};
use waypaint_core::Document;
use xkbcommon::xkb::{
    self, Context, KeyDirection, Keymap, State, STATE_MODS_DEPRESSED, STATE_MODS_LATCHED,
    STATE_MODS_LOCKED,
};

use app::{Dialog, Drag, TextEdit, Tool};

// ---------------------------------------------------------------- SHM pool

struct PoolData {
    map: *mut u8,
    map_len: usize,
    pool: wl_shm_pool::WlShmPool,
    buffers: [wl_buffer::WlBuffer; 2],
    busy: [bool; 2],
    w: u32,
    h: u32,
    gen: usize,
}

impl Drop for PoolData {
    fn drop(&mut self) {
        unsafe {
            libc::munmap(self.map as *mut libc::c_void, self.map_len);
        }
    }
}

struct Kbd {
    state: State,
    keymap: Keymap,
    ctrl_mask: u32,
    shift_mask: u32,
    alt_mask: u32,
}

struct CursorDevice {
    pointer: wl_pointer::WlPointer,
    device: WpCursorShapeDeviceV1,
    enter_serial: u32,
    shape: Option<CursorShape>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum CursorShape {
    Arrow,
    Text,
    Pointer,
    Crosshair,
    Move,
    Grab,
    Grabbing,
    ZoomIn,
    ZoomOut,
    EwResize,
    NsResize,
    NwseResize,
    NeswResize,
}

/// Resize cursor for the CSD frame bands (8px window edges).
fn csd_edge_shape(x: f64, y: f64, w: f64, h: f64, maximized: bool) -> Option<CursorShape> {
    if maximized || w <= 0.0 || h <= 0.0 {
        return None;
    }
    let e = 8.0;
    let (l, r, t, b) = (x < e, x > w - e, y < e, y > h - e);
    match (l, r, t, b) {
        (true, _, true, _) => Some(CursorShape::NwseResize), // top-left \
        (_, true, true, _) => Some(CursorShape::NeswResize), // top-right /
        (true, _, _, true) => Some(CursorShape::NeswResize), // bottom-left /
        (_, true, _, true) => Some(CursorShape::NwseResize), // bottom-right \
        (true, _, _, _) | (_, true, _, _) => Some(CursorShape::EwResize),
        (_, _, true, _) | (_, _, _, true) => Some(CursorShape::NsResize),
        _ => None,
    }
}

fn cursor_shape_from_kind(kind: CursorKind) -> CursorShape {
    match kind {
        CursorKind::Default => CursorShape::Arrow,
        CursorKind::Pointer => CursorShape::Pointer,
        CursorKind::Text => CursorShape::Text,
        CursorKind::Crosshair => CursorShape::Crosshair,
        CursorKind::Move => CursorShape::Move,
        CursorKind::Grab => CursorShape::Grab,
        CursorKind::Grabbing => CursorShape::Grabbing,
        CursorKind::ZoomIn => CursorShape::ZoomIn,
        CursorKind::ZoomOut => CursorShape::ZoomOut,
        CursorKind::EwResize => CursorShape::EwResize,
        CursorKind::NsResize => CursorShape::NsResize,
        CursorKind::NwseResize => CursorShape::NwseResize,
        CursorKind::NeswResize => CursorShape::NeswResize,
    }
}

/// Resolve the pointer cursor: CSD resize bands take priority (when
/// active), then the topmost (last pushed) widget/overlay hit rect,
/// else the default arrow.
fn resolve_cursor(
    x: f64,
    y: f64,
    rects: &[(Rect, CursorKind)],
    edge: Option<CursorShape>,
) -> CursorShape {
    if let Some(e) = edge {
        return e;
    }
    rects
        .iter()
        .rev()
        .find(|(r, _)| r.contains(x, y))
        .map(|(_, k)| cursor_shape_from_kind(*k))
        .unwrap_or(CursorShape::Arrow)
}

/// Xcursor theme names (fallback chain) for a logical cursor shape.
fn cursor_shape_names(shape: CursorShape) -> &'static [&'static str] {
    match shape {
        CursorShape::Arrow => &["left_ptr", "default"],
        CursorShape::Text => &["xterm", "text", "ibeam"],
        CursorShape::Pointer => &["pointer", "hand2", "hand1", "pointing_hand"],
        CursorShape::Crosshair => &["crosshair", "tcross"],
        CursorShape::Move => &["move", "fleur", "all-scroll"],
        CursorShape::Grab => &["grab", "openhand", "hand1"],
        CursorShape::Grabbing => &["grabbing", "closedhand", "fleur"],
        CursorShape::ZoomIn => &["zoom-in", "magnifier"],
        CursorShape::ZoomOut => &["zoom-out", "magnifier"],
        CursorShape::EwResize => &["ew-resize", "col-resize", "sb_h_double_arrow"],
        CursorShape::NsResize => &["ns-resize", "row-resize", "sb_v_double_arrow"],
        CursorShape::NwseResize => &["nwse-resize", "fd_diagonal_resize", "size_fdiag"],
        CursorShape::NeswResize => &["nesw-resize", "bd_diagonal_resize", "size_bdiag"],
    }
}

/// Client-side key repeat (Wayland compositors do not repeat keys).
#[derive(Clone)]
pub struct KeyRepeat {
    pub key: u32,
    pub sym: u32,
    pub utf8: String,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub next: Instant,
    pub interval: Duration,
}

pub struct App {
    pub running: bool,
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    surface: Option<wl_surface::WlSurface>,
    xdg_surface: Option<xdg_surface::XdgSurface>,
    toplevel: Option<xdg_toplevel::XdgToplevel>,
    decoration_manager: Option<zxdg_decoration_manager_v1::ZxdgDecorationManagerV1>,
    toplevel_decoration: Option<zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1>,
    seat: Option<wl_seat::WlSeat>,
    keyboard: Option<Kbd>,
    keyboard_proxy: Option<wl_keyboard::WlKeyboard>,
    pointer_proxy: Option<wl_pointer::WlPointer>,
    /// Pointer currently inside our surface (last event Enter/Leave).
    pointer_inside: bool,
    data_manager: Option<wl_data_device_manager::WlDataDeviceManager>,
    data_device: Option<wl_data_device::WlDataDevice>,
    data_source: Option<wl_data_source::WlDataSource>,
    /// PNG bytes we currently own as the image clipboard.
    clipboard_png: Vec<u8>,
    clipboard_text: String,
    own_clipboard: bool,
    expect_own_offer: bool,
    data_offer: Option<(wl_data_offer::WlDataOffer, Vec<String>, bool)>,
    pending_offer: Option<(wl_data_offer::WlDataOffer, Vec<String>)>,
    drop_offer: Option<wl_data_offer::WlDataOffer>,
    drop_mimes: Vec<String>,
    serial: u32,
    cursor_shape_manager: Option<WpCursorShapeManagerV1>,
    cursor_devices: Vec<CursorDevice>,
    cursor_theme: Option<wayland_cursor::CursorTheme>,
    cursor_surface: Option<wl_surface::WlSurface>,
    cursor_shape: Option<CursorShape>,
    last_enter_serial: u32,
    pub scale: i32,
    applied_scale: i32,
    output_scales: std::collections::HashMap<u32, i32>,
    entered_outputs: std::collections::HashSet<u32>,
    pub size: (u32, u32),
    pub configured: bool,
    pool: Option<PoolData>,
    next_pool_gen: usize,
    pub pending_redraw: bool,
    pub dirty: bool,
    last_title: String,
    pub toplevel_maximized: bool,
    // ui + document model (app.rs)
    pub ui: UiState,
    pub doc: Document,
    pub tool: Tool,
    pub prev_tool: Tool,
    pub brush_size: u32,
    pub brush_str: String,
    /// Inline text-tool edit in progress (canvas coords), if any.
    pub text_edit: Option<TextEdit>,
    pub text_size: u32,
    pub text_size_str: String,
    pub shape_mode: waypaint_core::ShapeMode,
    pub primary: waypaint_core::Color,
    pub secondary: waypaint_core::Color,
    pub color_target_primary: bool,
    pub hex_str: String,
    pub rgba_strs: [String; 4],
    pub opacity_str: String,
    /// Active layer whose focused opacity edit already pushed a
    /// history snapshot (one undo step per edit session).
    pub opacity_edit_layer: Option<usize>,
    /// Reused per-frame label buffers (avoid allocations every frame).
    pub zoom_label: String,
    pub status_mid: String,
    pub status_right: String,
    pub title_buf: String,
    /// Cached menu definitions (rebuilt only when enabled/check state
    /// changes) and the key they were built for.
    pub menus_cache: Option<Vec<waygui::MenuDef>>,
    pub menus_key: Option<u32>,
    /// First-layout view mode: true when launched with an image file
    /// (fit-to-window), false for the empty startup canvas (100%
    /// device-pixel centered, no fit-zoom).
    pub fit_first_layout: bool,
    pub zoom: f64,
    /// Image origin offset from the canvas-rect origin, in screen px.
    pub pan: (f64, f64),
    pub canvas_rect: Rect,
    pub selection: Option<waypaint_core::IRect>,
    pub drag: Option<Drag>,
    /// Active layer offset at Move-Layer drag start (each motion
    /// re-applies the offset delta from it, so the drag is
    /// reversible until release commits).
    pub drag_orig: Option<(i32, i32)>,
    /// Full-res surfaces cached at Move-Layer drag start: the
    /// composite without the active layer, and the active layer
    /// itself. Painted directly (offset by the drag delta) so
    /// motion frames never recompute the composite.
    pub drag_below: Option<cairo::ImageSurface>,
    pub drag_surface: Option<cairo::ImageSurface>,
    pub dialog: Option<Dialog>,
    pub dialog_open_prev: bool,
    pub status_msg: String,
    pub dark_theme: bool,
    pub repeat: Option<KeyRepeat>,
    pub left_down: bool,
    pub middle_down: bool,
    pub shift_down: bool,
    pub ctrl_down: bool,
    pub alt_down: bool,
    pub press_double: bool,
    pub last_click: Option<(Instant, f64, f64)>,
    /// Composite cairo surface (full canvas) + per-layer
    /// thumbnail surfaces. `surfaces_dirty` = full
    /// rebuild needed (structural change); `dirty_region` = only
    /// these image pixels changed (a stroke segment) and just
    /// that region of the active-layer + composite surfaces is
    /// rewritten -- the difference between 270ms and ~5ms frames
    /// on a 4K canvas.
    pub composite_surface: Option<cairo::ImageSurface>,
    pub layer_surfaces: Vec<Option<cairo::ImageSurface>>,
    pub surfaces_dirty: bool,
    pub dirty_region: Option<(i32, i32, i32, i32)>,
    /// Cached canvas checkerboard tile + the theme it was built for.
    pub checker_surface: Option<(bool, cairo::ImageSurface)>,
    pub layers_scroll: f64,
    pub history_scroll: f64,
    /// History current index last drawn (auto-scroll trigger).
    pub history_seen: i32,
    pub csd_active: bool,
    pub conn_stored: Option<Connection>,
    pub qh_stored: Option<QueueHandle<App>>,
    /// After a successful Save from the unsaved-changes confirm,
    /// the pending New/Open/Exit resumes.
    pub after_save: Option<app::Pending>,
}

impl App {
    pub fn new(initial_file: Option<PathBuf>) -> Self {
        let (doc, opened_file) = match initial_file {
            Some(p) => match waypaint_core::load_raster(&p) {
                Ok(r) => (Document::from_raster(r, Some(p.clone())), true),
                Err(e) => {
                    eprintln!("waypaint: cannot open {}: {e}", p.display());
                    (Document::new(800, 600, Some(waypaint_core::WHITE)), false)
                }
            },
            None => (Document::new(800, 600, Some(waypaint_core::WHITE)), false),
        };
        Self {
            running: true,
            compositor: None,
            shm: None,
            wm_base: None,
            surface: None,
            xdg_surface: None,
            toplevel: None,
            decoration_manager: None,
            toplevel_decoration: None,
            seat: None,
            keyboard: None,
            keyboard_proxy: None,
            pointer_proxy: None,
            pointer_inside: false,
            data_manager: None,
            data_device: None,
            data_source: None,
            clipboard_png: Vec::new(),
            clipboard_text: String::new(),
            own_clipboard: false,
            expect_own_offer: false,
            data_offer: None,
            pending_offer: None,
            drop_offer: None,
            drop_mimes: Vec::new(),
            serial: 0,
            cursor_shape_manager: None,
            cursor_devices: Vec::new(),
            cursor_theme: None,
            cursor_surface: None,
            cursor_shape: None,
            last_enter_serial: 0,
            scale: 1,
            applied_scale: 1,
            output_scales: Default::default(),
            entered_outputs: Default::default(),
            size: (1280, 800),
            configured: false,
            pool: None,
            next_pool_gen: 0,
            pending_redraw: false,
            dirty: true,
            last_title: String::new(),
            toplevel_maximized: false,
            ui: UiState::new(),
            doc,
            tool: Tool::Brush,
            prev_tool: Tool::Brush,
            brush_size: 4,
            brush_str: "4".to_string(),
            text_edit: None,
            text_size: 24,
            text_size_str: "24".to_string(),
            shape_mode: waypaint_core::ShapeMode::Both,
            primary: [0, 0, 0, 255],
            secondary: waypaint_core::WHITE,
            color_target_primary: true,
            hex_str: "#000000".to_string(),
            rgba_strs: ["0".into(), "0".into(), "0".into(), "255".into()],
            opacity_str: "100".to_string(),
            opacity_edit_layer: None,
            zoom_label: String::new(),
            status_mid: String::new(),
            status_right: String::new(),
            title_buf: String::new(),
            menus_cache: None,
            menus_key: None,
            fit_first_layout: opened_file,
            zoom: 1.0,
            pan: (0.0, 0.0),
            canvas_rect: Rect::default(),
            selection: None,
            drag: None,
            drag_orig: None,
            drag_below: None,
            drag_surface: None,
            dialog: None,
            dialog_open_prev: false,
            status_msg: String::new(),
            dark_theme: false,
            repeat: None,
            left_down: false,
            middle_down: false,
            shift_down: false,
            ctrl_down: false,
            alt_down: false,
            press_double: false,
            last_click: None,
            composite_surface: None,
            layer_surfaces: Vec::new(),
            surfaces_dirty: true,
            dirty_region: None,
            checker_surface: None,
            layers_scroll: 0.0,
            history_scroll: 0.0,
            history_seen: -1,
            csd_active: false,
            conn_stored: None,
            qh_stored: None,
            after_save: None,
        }
    }

    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// The document changed: rebuild cairo surfaces next frame.
    pub fn mark_canvas_dirty(&mut self) {
        self.surfaces_dirty = true;
        self.dirty = true;
    }

    pub fn next_timeout_ms(&self) -> i32 {
        match &self.repeat {
            Some(r) => r.next.saturating_duration_since(Instant::now()).as_millis() as i32,
            None => -1,
        }
    }

    pub fn tick(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>) {
        if QUIT_SIGNAL.swap(false, std::sync::atomic::Ordering::SeqCst) && self.running {
            self.request_exit();
        }
        let mut fired = false;
        if let Some(r) = &mut self.repeat {
            let now = Instant::now();
            if r.next + Duration::from_millis(150) < now {
                r.next = now;
            }
            let mut n = 0;
            while r.next <= now && n < 8 {
                r.next += r.interval;
                n += 1;
            }
            fired = n > 0;
        }
        if fired {
            if let Some(r) = self.repeat.clone() {
                if self.ui.focus.is_some() {
                    self.ui.push_key(waygui::KeyEv {
                        sym: r.sym,
                        ctrl: r.ctrl,
                        shift: r.shift,
                        utf8: r.utf8.clone(),
                    });
                } else {
                    self.on_key(r.sym, r.ctrl, r.shift, r.alt, &r.utf8);
                }
                self.mark_dirty();
            }
        }
    }

    fn recompute_scale(&mut self) {
        let s = self
            .entered_outputs
            .iter()
            .filter_map(|id| self.output_scales.get(id))
            .copied()
            .max()
            .unwrap_or(1)
            .max(1);
        if s != self.scale {
            self.scale = s;
            self.mark_dirty();
        }
    }

    fn init_xdg_surface(&mut self, qh: &QueueHandle<Self>) {
        let Some(wm_base) = self.wm_base.as_ref() else {
            return;
        };
        let Some(surface) = self.surface.clone() else {
            return;
        };
        let xs = wm_base.get_xdg_surface(&surface, qh, ());
        let tl = xs.get_toplevel(qh, ());
        tl.set_app_id("waypaint".to_string());
        tl.set_title("Waypaint".to_string());
        if let Some(dm) = self.decoration_manager.as_ref() {
            let dec = dm.get_toplevel_decoration(&tl, qh, ());
            dec.set_mode(zxdg_toplevel_decoration_v1::Mode::ServerSide);
            self.toplevel_decoration = Some(dec);
        }
        surface.commit();
        self.xdg_surface = Some(xs);
        self.toplevel = Some(tl);
    }

    fn maybe_init_xdg_surface(&mut self, qh: &QueueHandle<Self>) {
        if self.xdg_surface.is_some() || self.surface.is_none() || self.wm_base.is_none() {
            return;
        }
        self.init_xdg_surface(qh);
    }

    pub fn set_title(&mut self, title: &str) {
        if self.last_title == title {
            return;
        }
        self.last_title = title.to_string();
        if let Some(tl) = self.toplevel.as_ref() {
            tl.set_title(title.to_string());
        }
    }

    pub fn toggle_maximized(&mut self) {
        if let Some(tl) = self.toplevel.as_ref() {
            if self.toplevel_maximized {
                tl.unset_maximized();
            } else {
                tl.set_maximized();
            }
        }
    }

    fn redraw(&mut self, qh: &QueueHandle<Self>) -> bool {
        if !self.configured || self.surface.is_none() || self.shm.is_none() {
            return false;
        }
        let scale = self.scale.clamp(1, 16) as u32;
        let Some(bw) = self.size.0.max(1).checked_mul(scale) else {
            return false;
        };
        let Some(bh) = self.size.1.max(1).checked_mul(scale) else {
            return false;
        };
        let need_new = match &self.pool {
            Some(p) if p.w == bw && p.h == bh => false,
            _ => true,
        };
        if need_new {
            self.make_pool(qh, bw, bh);
        }
        let idx = {
            let Some(p) = self.pool.as_ref() else {
                return false;
            };
            if p.w != bw || p.h != bh {
                return false;
            }
            if p.busy[0] && p.busy[1] {
                // Both SHM buffers are with the compositor: record that a
                // frame is owed and clear `dirty` so the main loop sleeps
                // in poll until a wl_buffer.Release instead of spinning.
                self.pending_redraw = true;
                self.dirty = false;
                return false;
            }
            if !p.busy[0] {
                0
            } else {
                1
            }
        };
        let (base, buffer) = {
            let Some(pool) = self.pool.as_ref() else {
                return false;
            };
            let one = (bw * bh * 4) as usize;
            (
                unsafe { pool.map.add(idx * one) },
                pool.buffers[idx].clone(),
            )
        };
        let img = match unsafe {
            cairo::ImageSurface::create_for_data_unsafe(
                base,
                cairo::Format::ARgb32,
                bw as i32,
                bh as i32,
                (bw * 4) as i32,
            )
        } {
            Ok(s) => s,
            Err(_) => return false,
        };
        {
            let ctx = cairo::Context::new(&img).unwrap();
            ctx.scale(scale as f64, scale as f64);
            self.dirty = false;
            self.draw_frame(&ctx, self.size.0 as f64, self.size.1 as f64);
        }
        drop(img);
        let Some(pool) = self.pool.as_mut() else {
            return false;
        };
        pool.busy[idx] = true;
        let surface = self.surface.as_ref().unwrap().clone();
        if self.applied_scale != self.scale {
            if surface.version() >= 3 {
                surface.set_buffer_scale(self.scale.clamp(1, 16));
            }
            self.applied_scale = self.scale;
        }
        surface.attach(Some(&buffer), 0, 0);
        damage(
            &surface,
            self.scale.max(1) as u32,
            0,
            0,
            bw as i32,
            bh as i32,
        );
        surface.commit();
        // Push commit/cursor requests to the compositor immediately
        // rather than leaving them buffered until the next empty poll.
        if let Some(conn) = self.conn_stored.clone() {
            let _ = conn.flush();
        }
        self.pending_redraw = false;
        // Layout/cursor hit-rects may have changed this frame (dialog
        // opened, combo overlay, tool switch) under a stationary
        // pointer: refresh the shape without waiting for motion.
        if self.pointer_inside {
            if let (Some(ptr), Some(conn)) = (self.pointer_proxy.clone(), self.conn_stored.clone())
            {
                self.update_pointer_cursor(&ptr, &conn, qh, false);
            }
        }
        true
    }

    fn make_pool(&mut self, qh: &QueueHandle<Self>, bw: u32, bh: u32) {
        let Some(shm) = self.shm.as_ref() else {
            return;
        };
        if let Some(old) = self.pool.take() {
            old.buffers[0].destroy();
            old.buffers[1].destroy();
            old.pool.destroy();
        }
        let memfd = {
            let name = std::ffi::CString::new("waypaint-shm").unwrap();
            let fd = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC) };
            if fd >= 0 {
                Some(unsafe { File::from_raw_fd(fd) })
            } else {
                None
            }
        };
        let file = match memfd {
            Some(f) => f,
            None => {
                let path = std::env::temp_dir().join(format!(
                    "waypaint-{}-{:x}.img",
                    std::process::id(),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_nanos())
                        .unwrap_or(0)
                ));
                let Ok(file) = std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create_new(true)
                    .open(&path)
                else {
                    return;
                };
                let _ = std::fs::remove_file(&path);
                file
            }
        };
        let Some(one) = (bw as u64)
            .checked_mul(bh as u64)
            .and_then(|v| v.checked_mul(4))
        else {
            return;
        };
        let total = one.saturating_mul(2);
        let Some(stride) = bw.checked_mul(4).filter(|s| *s <= i32::MAX as u32) else {
            return;
        };
        if total > i32::MAX as u64 {
            return;
        }
        if file.set_len(total).is_err() {
            return;
        }
        let Ok(map_len) = usize::try_from(total) else {
            return;
        };
        let map = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                map_len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                std::os::fd::AsRawFd::as_raw_fd(&file),
                0,
            )
        };
        if map == libc::MAP_FAILED {
            return;
        }
        let pool = shm.create_pool(file.as_fd(), total as i32, qh, ());
        let gen = self.next_pool_gen;
        self.next_pool_gen += 1;
        let mk = |qh: &QueueHandle<Self>, off: i32, ud: usize| {
            pool.create_buffer(
                off,
                bw as i32,
                bh as i32,
                stride as i32,
                wl_shm::Format::Argb8888,
                qh,
                ud,
            )
        };
        let buffers = [mk(qh, 0, gen * 2), mk(qh, one as i32, gen * 2 + 1)];
        self.pool = Some(PoolData {
            map: map as *mut u8,
            map_len,
            pool,
            buffers,
            busy: [false, false],
            w: bw,
            h: bh,
            gen,
        });
    }

    // ---- clipboard ----

    fn ensure_data_device(&mut self, qh: &QueueHandle<Self>) {
        if self.data_device.is_some() {
            return;
        }
        if let (Some(mgr), Some(seat)) = (self.data_manager.as_ref(), self.seat.as_ref()) {
            self.data_device = Some(mgr.get_data_device(seat, qh, ()));
        }
    }

    pub fn set_clipboard_image(&mut self, qh: &QueueHandle<Self>, png: Vec<u8>) {
        self.clipboard_png = png;
        // The new owned source publishes an image only: cached text
        // must not come back as a stale text paste.
        self.clipboard_text.clear();
        self.own_clipboard = true;
        let (Some(mgr), Some(dev)) = (self.data_manager.as_ref(), self.data_device.as_ref()) else {
            return;
        };
        if let Some(old) = self.data_source.take() {
            old.destroy();
        }
        let src = mgr.create_data_source(qh, ());
        src.offer("image/png".to_string());
        dev.set_selection(Some(&src), self.serial);
        self.expect_own_offer = true;
        self.data_source = Some(src);
    }

    pub fn set_clipboard_text(&mut self, qh: &QueueHandle<Self>, text: String) {
        self.clipboard_text = text;
        // The new owned source publishes text only: the old PNG must
        // not stay cached as "our clipboard image" (stale image Paste).
        self.clipboard_png.clear();
        self.own_clipboard = true;
        let (Some(mgr), Some(dev)) = (self.data_manager.as_ref(), self.data_device.as_ref()) else {
            return;
        };
        if let Some(old) = self.data_source.take() {
            old.destroy();
        }
        let src = mgr.create_data_source(qh, ());
        src.offer("text/plain;charset=utf-8".to_string());
        src.offer("text/plain".to_string());
        src.offer("UTF8_STRING".to_string());
        dev.set_selection(Some(&src), self.serial);
        self.expect_own_offer = true;
        self.data_source = Some(src);
    }

    /// Clipboard text for a focused field's Ctrl+V. Our own text
    /// takes priority; image clipboard yields nothing here.
    pub fn clipboard_text(&mut self, conn: &Connection) -> String {
        if self.own_clipboard
            && !self.clipboard_text.is_empty()
            && self.data_offer.as_ref().is_some_and(|(_, _, own)| *own)
        {
            return self.clipboard_text.clone();
        }
        let Some((offer, mimes, _)) = self.data_offer.as_ref() else {
            return String::new();
        };
        let mime = [
            "text/plain;charset=utf-8",
            "text/plain",
            "UTF8_STRING",
            "STRING",
        ]
        .into_iter()
        .find(|m| mimes.iter().any(|x| x.as_str() == *m));
        match mime {
            Some(m) => match self.receive_offer_bytes(conn, offer, m, 600) {
                Some(b) => String::from_utf8_lossy(&b).into_owned(),
                None => String::new(),
            },
            None => String::new(),
        }
    }

    /// Cached PNG bytes when we currently own the clipboard
    /// (no Wayland round-trip needed; see `clipboard_image`).
    pub fn own_clipboard_image(&self) -> Option<Vec<u8>> {
        let offer_own = self.data_offer.as_ref().map(|(_, _, own)| *own);
        let offer_img = self
            .data_offer
            .as_ref()
            .map(|(_, mimes, _)| mimes.iter().any(|m| m.starts_with("image/")));
        if own_cache_usable(
            self.own_clipboard,
            offer_own,
            offer_img,
            !self.clipboard_png.is_empty(),
        ) {
            Some(self.clipboard_png.clone())
        } else {
            None
        }
    }

    /// True when Paste would find an image (ours cached, or an
    /// external offer advertising image/*): toolbar enablement
    /// and the field-focus keyboard exception. Checks the cached
    /// PNG without cloning it -- the toolbar calls this every frame,
    /// and cloning a 4K screenshot's PNG there churned MBs per frame.
    pub fn clipboard_has_image(&self) -> bool {
        let offer_own = self.data_offer.as_ref().map(|(_, _, own)| *own);
        let offer_img = self
            .data_offer
            .as_ref()
            .map(|(_, mimes, _)| mimes.iter().any(|m| m.starts_with("image/")));
        own_cache_usable(
            self.own_clipboard,
            offer_own,
            offer_img,
            !self.clipboard_png.is_empty(),
        ) || self
            .data_offer
            .as_ref()
            .is_some_and(|(_, mimes, _)| mimes.iter().any(|m| m.starts_with("image/")))
    }

    /// Clipboard image bytes (png preferred, then jpeg/bmp/webp).
    pub fn clipboard_image(&mut self, conn: &Connection) -> Option<Vec<u8>> {
        // Our own clipboard: return the cached PNG bytes instead of
        // receiving through the pipe. Receiving from ourselves
        // deadlocks-ish: the compositor delivers our data_source
        // Send event on this same connection, but we're blocked
        // polling the pipe and never dispatch it (waypad's text
        // path caches the same way). External offers (Spectacle,
        // browsers) take the receive path below.
        if let Some(bytes) = self.own_clipboard_image() {
            return Some(bytes);
        }
        let (offer, mimes, _) = self.data_offer.as_ref()?;
        let mime = [
            "image/png",
            "image/jpeg",
            "image/bmp",
            "image/webp",
            "image/gif",
        ]
        .into_iter()
        .find(|m| mimes.iter().any(|x| x.as_str() == *m))?
        .to_string();
        self.receive_offer_bytes(conn, offer, &mime, 3000)
    }

    fn receive_offer_bytes(
        &self,
        conn: &Connection,
        offer: &wl_data_offer::WlDataOffer,
        mime: &str,
        timeout_ms: u64,
    ) -> Option<Vec<u8>> {
        let mut fds = [0i32; 2];
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return None;
        }
        unsafe {
            let flags = libc::fcntl(fds[0], libc::F_GETFL);
            libc::fcntl(fds[0], libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
        offer.receive(mime.to_string(), unsafe {
            std::os::fd::BorrowedFd::borrow_raw(fds[1])
        });
        unsafe { libc::close(fds[1]) };
        let _ = conn.flush();
        let mut rd = unsafe { File::from_raw_fd(fds[0]) };
        let mut out = Vec::new();
        let mut buf = [0u8; 8192];
        let mut eof = false;
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            if Instant::now() >= deadline {
                break;
            }
            let mut pfd = libc::pollfd {
                fd: rd.as_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let r = unsafe { libc::poll(&mut pfd, 1, 10) };
            if r > 0 {
                match rd.read(&mut buf) {
                    Ok(0) => {
                        eof = true;
                        break;
                    }
                    Ok(n) => {
                        out.extend_from_slice(&buf[..n]);
                        if out.len() > 512 * 1024 * 1024 {
                            break;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(_) => break,
                }
            } else {
                // Keep our data_source Send requests flowing while we
                // wait for a slow clipboard owner; only the overall
                // deadline bounds the transfer (no 50ms idle abort that
                // returned half-written PNGs).
                let _ = conn.flush();
            }
        }
        if eof && !out.is_empty() {
            Some(out)
        } else {
            None
        }
    }

    // ---- cursor ----

    fn note_pointer_enter(
        &mut self,
        pointer: &wl_pointer::WlPointer,
        qh: &QueueHandle<Self>,
        serial: u32,
    ) {
        if let Some(d) = self
            .cursor_devices
            .iter_mut()
            .find(|d| &d.pointer == pointer)
        {
            d.enter_serial = serial;
            return;
        }
        if let Some(manager) = self.cursor_shape_manager.clone() {
            let device = manager.get_pointer(pointer, qh, ());
            self.cursor_devices.push(CursorDevice {
                pointer: pointer.clone(),
                device,
                enter_serial: serial,
                shape: None,
            });
        }
    }

    fn update_pointer_cursor(
        &mut self,
        pointer: &wl_pointer::WlPointer,
        conn: &Connection,
        qh: &QueueHandle<Self>,
        force: bool,
    ) {
        let (x, y) = self.ui.pointer;
        // CSD frame resize bands apply unless a modal dialog blocks
        // resizing; otherwise the topmost widget/overlay cursor rect
        // (dialog default covers the whole window, combo/menu lists
        // are pushed after the canvas) decides.
        let edge = if self.csd_active && self.dialog.is_none() {
            csd_edge_shape(
                x,
                y,
                self.size.0 as f64,
                self.size.1 as f64,
                self.toplevel_maximized,
            )
        } else {
            None
        };
        let desired = resolve_cursor(x, y, &self.ui.cursor_rects, edge);
        if self.cursor_shape_manager.is_some() {
            let pos = self
                .cursor_devices
                .iter()
                .position(|d| &d.pointer == pointer);
            if let Some(pos) = pos {
                let d = &mut self.cursor_devices[pos];
                if !force && d.shape == Some(desired) {
                    return;
                }
                if d.enter_serial == 0 {
                    return;
                }
                let shape = match desired {
                    CursorShape::Arrow => CursorShapeEnum::Default,
                    CursorShape::Text => CursorShapeEnum::Text,
                    CursorShape::Pointer => CursorShapeEnum::Pointer,
                    CursorShape::Crosshair => CursorShapeEnum::Crosshair,
                    CursorShape::Move => CursorShapeEnum::Move,
                    CursorShape::Grab => CursorShapeEnum::Grab,
                    CursorShape::Grabbing => CursorShapeEnum::Grabbing,
                    CursorShape::ZoomIn => CursorShapeEnum::ZoomIn,
                    CursorShape::ZoomOut => CursorShapeEnum::ZoomOut,
                    CursorShape::EwResize => CursorShapeEnum::EwResize,
                    CursorShape::NsResize => CursorShapeEnum::NsResize,
                    CursorShape::NwseResize => CursorShapeEnum::NwseResize,
                    CursorShape::NeswResize => CursorShapeEnum::NeswResize,
                };
                d.device.set_shape(d.enter_serial, shape);
                d.shape = Some(desired);
                self.cursor_shape = Some(desired);
                return;
            }
        }
        if !force && self.cursor_shape == Some(desired) && self.cursor_surface.is_some() {
            return;
        }
        let Some(shm) = self.shm.clone() else {
            return;
        };
        let Some(compositor) = self.compositor.clone() else {
            return;
        };
        if self.cursor_theme.is_none() {
            self.cursor_theme = wayland_cursor::CursorTheme::load_or(conn, shm, "default", 24).ok();
        }
        let Some(theme) = self.cursor_theme.as_mut() else {
            return;
        };
        let mut grabbed = None;
        for name in cursor_shape_names(desired) {
            if let Some(c) = theme.get_cursor(name) {
                let img = &c[0];
                grabbed = Some((img.clone(), img.hotspot()));
                break;
            }
        }
        if grabbed.is_none() {
            grabbed = theme.get_cursor("left_ptr").map(|c| {
                let img = &c[0];
                (img.clone(), img.hotspot())
            });
        }
        let Some((buffer, hotspot)) = grabbed else {
            return;
        };
        if self.cursor_surface.is_none() {
            self.cursor_surface = Some(compositor.create_surface(qh, ()));
        }
        let surface = self.cursor_surface.as_ref().unwrap();
        surface.attach(Some(&buffer), 0, 0);
        surface.commit();
        let serial = if self.last_enter_serial != 0 {
            self.last_enter_serial
        } else {
            self.serial
        };
        pointer.set_cursor(serial, Some(surface), hotspot.0 as i32, hotspot.1 as i32);
        self.cursor_shape = Some(desired);
    }
}

static QUIT_SIGNAL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

extern "C" fn handle_quit_signal(_sig: i32) {
    QUIT_SIGNAL.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// Whether the cached own-clipboard PNG may be used for paste:
/// a present offer is authoritative (its `own` flag), the
/// `own_clipboard` flag only covers the window before the
/// Selection event for our offer has been dispatched.
fn own_cache_usable(
    own_flag: bool,
    offer_own: Option<bool>,
    offer_has_image: Option<bool>,
    cache_nonempty: bool,
) -> bool {
    cache_nonempty
        && offer_has_image != Some(false)
        && match offer_own {
            Some(true) => true,
            Some(false) => false,
            None => own_flag,
        }
}

/// Damage a surface region: `damage_buffer` is wl_surface v4+,
/// older compositors only know `damage` in surface coordinates.
fn damage(surface: &wl_surface::WlSurface, scale: u32, x: i32, y: i32, w: i32, h: i32) {
    if surface.version() >= 4 {
        surface.damage_buffer(x, y, w, h);
    } else {
        let s = scale.max(1) as i32;
        surface.damage(
            x / s,
            y / s,
            ((w + s - 1) / s).max(1),
            ((h + s - 1) / s).max(1),
        );
    }
}

// ---------------------------------------------------------------- dispatch

delegate_noop!(App: ignore wl_compositor::WlCompositor);
delegate_noop!(App: ignore WpCursorShapeManagerV1);
delegate_noop!(App: ignore WpCursorShapeDeviceV1);
delegate_noop!(App: ignore wl_shm::WlShm);
delegate_noop!(App: ignore wl_shm_pool::WlShmPool);
delegate_noop!(App: ignore wl_data_device_manager::WlDataDeviceManager);
delegate_noop!(App: ignore zxdg_decoration_manager_v1::ZxdgDecorationManagerV1);

impl Dispatch<wl_registry::WlRegistry, ()> for App {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match &interface[..] {
                "wl_compositor" => {
                    let comp = registry.bind::<wl_compositor::WlCompositor, _, _>(
                        name,
                        version.min(5),
                        qh,
                        (),
                    );
                    state.surface = Some(comp.create_surface(qh, ()));
                    state.compositor = Some(comp);
                }
                "wl_shm" => {
                    state.shm = Some(registry.bind::<wl_shm::WlShm, _, _>(name, 1, qh, ()));
                }
                "wl_seat" => {
                    state.seat =
                        Some(registry.bind::<wl_seat::WlSeat, _, _>(name, version.min(7), qh, ()));
                    state.ensure_data_device(qh);
                }
                "wl_data_device_manager" => {
                    state.data_manager = Some(
                        registry.bind::<wl_data_device_manager::WlDataDeviceManager, _, _>(
                            name,
                            version.min(3),
                            qh,
                            (),
                        ),
                    );
                    state.ensure_data_device(qh);
                }
                "wl_output" => {
                    registry.bind::<wl_output::WlOutput, _, _>(name, version.min(2), qh, ());
                }
                "wp_cursor_shape_manager_v1" => {
                    state.cursor_shape_manager = Some(
                        registry.bind::<WpCursorShapeManagerV1, _, _>(name, version.min(2), qh, ()),
                    );
                }
                "zxdg_decoration_manager_v1" => {
                    state.decoration_manager = Some(
                        registry.bind::<zxdg_decoration_manager_v1::ZxdgDecorationManagerV1, _, _>(
                            name,
                            version.min(1),
                            qh,
                            (),
                        ),
                    );
                }
                "xdg_wm_base" => {
                    state.wm_base = Some(registry.bind::<xdg_wm_base::XdgWmBase, _, _>(
                        name,
                        version.min(2),
                        qh,
                        (),
                    ));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1, ()> for App {
    fn event(
        state: &mut Self,
        _: &zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1,
        event: zxdg_toplevel_decoration_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zxdg_toplevel_decoration_v1::Event::Configure { mode } = event {
            if let WEnum::Value(mode) = mode {
                state.csd_active = mode == zxdg_toplevel_decoration_v1::Mode::ClientSide;
                state.mark_dirty();
            }
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for App {
    fn event(
        _: &mut Self,
        wm_base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for App {
    fn event(
        state: &mut Self,
        xs: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xs.ack_configure(serial);
            state.configured = true;
            state.mark_dirty();
            xs.set_window_geometry(0, 0, state.size.0 as i32, state.size.1 as i32);
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for App {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Close => {
                if state.dialog.is_none() {
                    state.request_exit();
                }
            }
            xdg_toplevel::Event::Configure {
                width,
                height,
                states,
            } => {
                let activated = states.iter().any(|s| *s == 4);
                if !activated {
                    state.repeat = None;
                    state.shift_down = false;
                    state.ctrl_down = false;
                    state.alt_down = false;
                }
                let maximized = states.iter().any(|s| *s == 1);
                if width > 0 && height > 0 {
                    state.size = (width as u32, height as u32);
                    state.mark_dirty();
                }
                state.toplevel_maximized = maximized;
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer, usize> for App {
    fn event(
        state: &mut Self,
        _: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        idx: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            if let Some(p) = state.pool.as_mut() {
                if *idx / 2 == p.gen {
                    p.busy[*idx % 2] = false;
                }
            }
            if state.pending_redraw || state.dirty {
                // Defer the draw to the main loop so we don't draw
                // mid-dispatch (and possibly again for later events in
                // the same batch). Clearing `dirty` in redraw's defer
                // path means this schedules exactly one redraw.
                state.pending_redraw = false;
                state.mark_dirty();
            }
        }
    }
}

impl Dispatch<wl_output::WlOutput, ()> for App {
    fn event(
        state: &mut Self,
        output: &wl_output::WlOutput,
        event: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Scale { factor } = event {
            if factor > 0 {
                state
                    .output_scales
                    .insert(output.id().protocol_id(), factor);
                state.recompute_scale();
            }
        }
    }
}

impl Dispatch<wl_surface::WlSurface, ()> for App {
    fn event(
        state: &mut Self,
        _: &wl_surface::WlSurface,
        event: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_surface::Event::Enter { output } => {
                state.entered_outputs.insert(output.id().protocol_id());
                state.recompute_scale();
            }
            wl_surface::Event::Leave { output } => {
                state.entered_outputs.remove(&output.id().protocol_id());
                state.recompute_scale();
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for App {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = event
        {
            if caps.contains(wl_seat::Capability::Keyboard) {
                if state.keyboard_proxy.is_none() {
                    state.keyboard_proxy = Some(seat.get_keyboard(qh, ()));
                }
            } else if let Some(old) = state.keyboard_proxy.take() {
                if old.version() >= 3 {
                    old.release();
                }
                state.keyboard = None;
                state.repeat = None;
                state.shift_down = false;
                state.ctrl_down = false;
                state.alt_down = false;
                state.mark_dirty();
            }
            if caps.contains(wl_seat::Capability::Pointer) {
                if state.pointer_proxy.is_none() {
                    state.pointer_proxy = Some(seat.get_pointer(qh, ()));
                }
            } else if let Some(old) = state.pointer_proxy.take() {
                if old.version() >= 3 {
                    old.release();
                }
                state.left_down = false;
                state.middle_down = false;
                state.drag = None;
                for d in state.cursor_devices.drain(..) {
                    d.device.destroy();
                }
                state.cursor_shape = None;
                state.last_enter_serial = 0;
                state.mark_dirty();
            }
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for App {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Keymap { format, fd, size } => {
                if let WEnum::Value(wl_keyboard::KeymapFormat::XkbV1) = format {
                    let mut bytes = vec![0u8; size as usize];
                    let mut file = File::from(fd);
                    let _ = file.seek(std::io::SeekFrom::Start(0));
                    let _ = file.read_exact(&mut bytes);
                    let text = String::from_utf8_lossy(&bytes)
                        .trim_end_matches('\0')
                        .to_string();
                    let ctx = Context::new(xkb::CONTEXT_NO_FLAGS);
                    if let Some(keymap) = Keymap::new_from_string(
                        &ctx,
                        text,
                        xkb::KEYMAP_FORMAT_TEXT_V1,
                        xkb::KEYMAP_COMPILE_NO_FLAGS,
                    ) {
                        let mask = |name: &str| {
                            let i = keymap.mod_get_index(name);
                            if i == xkb::MOD_INVALID {
                                0
                            } else {
                                1u32 << i
                            }
                        };
                        let (ctrl_mask, shift_mask, alt_mask) =
                            (mask("Control"), mask("Shift"), mask("Mod1"));
                        if std::env::var_os("WAYPAINT_DEBUG").is_some() {
                            eprintln!("kbd: keymap loaded");
                        }
                        state.keyboard = Some(Kbd {
                            state: State::new(&keymap),
                            keymap,
                            ctrl_mask,
                            shift_mask,
                            alt_mask,
                        });
                    }
                }
            }
            wl_keyboard::Event::Enter { serial, .. } => {
                state.serial = serial;
            }
            wl_keyboard::Event::Leave { .. } => {
                state.repeat = None;
                state.shift_down = false;
                state.ctrl_down = false;
                state.alt_down = false;
                if let Some(kbd) = state.keyboard.as_mut() {
                    kbd.state = State::new(&kbd.keymap);
                }
                state.mark_dirty();
            }
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                if let Some(kbd) = state.keyboard.as_mut() {
                    kbd.state.update_mask(
                        mods_depressed,
                        mods_latched,
                        mods_locked,
                        group,
                        group,
                        group,
                    );
                    let m = kbd.state.serialize_mods(
                        STATE_MODS_DEPRESSED | STATE_MODS_LATCHED | STATE_MODS_LOCKED,
                    );
                    let shift = kbd.shift_mask != 0 && m & kbd.shift_mask != 0;
                    let ctrl = kbd.ctrl_mask != 0 && m & kbd.ctrl_mask != 0;
                    let alt = kbd.alt_mask != 0 && m & kbd.alt_mask != 0;
                    if (shift, ctrl, alt) != (state.shift_down, state.ctrl_down, state.alt_down) {
                        state.shift_down = shift;
                        state.ctrl_down = ctrl;
                        state.alt_down = alt;
                        // Refresh tool cursors (e.g. ZoomIn <-> ZoomOut
                        // with Alt on the Zoom tool) even without motion.
                        state.mark_dirty();
                    }
                }
            }
            wl_keyboard::Event::Key {
                serial,
                key,
                state: key_state,
                ..
            } => {
                state.serial = serial;
                if let WEnum::Value(wl_keyboard::KeyState::Pressed) = key_state {
                    let Some(kbd) = state.keyboard.as_mut() else {
                        return;
                    };
                    let kc: xkb::Keycode = (key + 8).into();
                    kbd.state.update_key(kc, KeyDirection::Down);
                    let sym = kbd.state.key_get_one_sym(kc);
                    let mods = kbd.state.serialize_mods(
                        STATE_MODS_DEPRESSED | STATE_MODS_LATCHED | STATE_MODS_LOCKED,
                    );
                    let ctrl = kbd.ctrl_mask != 0 && mods & kbd.ctrl_mask != 0;
                    let shift = kbd.shift_mask != 0 && mods & kbd.shift_mask != 0;
                    let alt = kbd.alt_mask != 0 && mods & kbd.alt_mask != 0;
                    let utf8 = xkb::keysym_to_utf8(sym);
                    let raw = sym.raw();
                    if std::env::var_os("WAYPAINT_DEBUG").is_some() {
                        eprintln!("kbd: sym={raw:x} ctrl={ctrl} shift={shift} alt={alt} utf8={utf8:?} focus={:?}", state.ui.focus);
                    }
                    if !is_modifier_sym(raw) && repeatable(raw, ctrl, &utf8) {
                        state.repeat = Some(KeyRepeat {
                            key,
                            sym: raw,
                            utf8: utf8.clone(),
                            ctrl,
                            shift,
                            alt,
                            next: Instant::now() + Duration::from_millis(400),
                            interval: Duration::from_millis(33),
                        });
                    } else {
                        state.repeat = None;
                    }
                    let modal_escape =
                        state.dialog.is_some() && (raw == xkbcommon::xkb::keysyms::KEY_Escape);
                    let menu_key = state.ui.open_menu.is_some() && !ctrl;
                    if modal_escape || menu_key {
                        state.ui.focus = None;
                        state.on_key(raw, ctrl, shift, alt, &utf8);
                    } else if state.ui.focus.is_some() {
                        // File chords stay global while a field owns
                        // the keyboard; everything else types into it.
                        use xkbcommon::xkb::keysyms::*;
                        // Image copy/paste stay global while a
                        // field is focused when they'd actually do
                        // something (a canvas selection to copy, or
                        // an image on the clipboard to paste);
                        // otherwise the field keeps its text keys.
                        let image_offer = state.clipboard_has_image();
                        let global = ctrl
                            && state.dialog.is_none()
                            && state.ui.open_menu.is_none()
                            && (matches!(
                                raw,
                                KEY_s | KEY_S | KEY_o | KEY_O | KEY_n | KEY_N | KEY_q | KEY_Q
                            ) || ((raw == KEY_c || raw == KEY_C) && state.selection.is_some())
                                || ((raw == KEY_v || raw == KEY_V) && image_offer));
                        if global {
                            state.on_key(raw, ctrl, shift, alt, &utf8);
                        } else {
                            state.ui.push_key(waygui::KeyEv {
                                sym: raw,
                                ctrl,
                                shift,
                                utf8,
                            });
                        }
                    } else {
                        state.on_key(raw, ctrl, shift, alt, &utf8);
                    }
                    state.mark_dirty();
                } else if let Some(kbd) = state.keyboard.as_mut() {
                    let kc: xkb::Keycode = (key + 8).into();
                    kbd.state.update_key(kc, KeyDirection::Up);
                    if state.repeat.as_ref().is_some_and(|r| r.key == key) {
                        state.repeat = None;
                    }
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for App {
    fn event(
        state: &mut Self,
        pointer: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                serial,
                surface_x,
                surface_y,
                ..
            } => {
                state.serial = serial;
                state.last_enter_serial = serial;
                state.pointer_inside = true;
                state.ui.on_move(surface_x, surface_y);
                state.note_pointer_enter(pointer, qh, serial);
                state.update_pointer_cursor(pointer, conn, qh, true);
            }
            wl_pointer::Event::Leave { .. } => {
                state.pointer_inside = false;
                if !state.left_down && state.drag.is_none() {
                    // Clear hover state/brush ring/status coords when the
                    // pointer exits the window (keep position mid-drag).
                    state.ui.pointer = (-1.0, -1.0);
                    state.mark_dirty();
                }
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                state.ui.on_move(surface_x, surface_y);
                // Hover visuals (brush ring, hovered buttons/rows,
                // status-bar coordinates) depend on the pointer, so
                // every move needs a repaint.
                state.mark_dirty();
                state.update_pointer_cursor(pointer, conn, qh, false);
            }
            wl_pointer::Event::Button {
                serial,
                button,
                state: btn_state,
                ..
            } => {
                state.serial = serial;
                let (x, y) = state.ui.pointer;
                match btn_state {
                    WEnum::Value(wl_pointer::ButtonState::Pressed) => {
                        if button == 0x110 {
                            state.ui.on_press(x, y);
                            state.left_down = true;
                            let now = Instant::now();
                            state.press_double = state.last_click.is_some_and(|(t, lx, ly)| {
                                now.duration_since(t) < Duration::from_millis(400)
                                    && (lx - x).abs() < 4.0
                                    && (ly - y).abs() < 4.0
                            });
                            state.last_click = Some((now, x, y));
                        } else if button == 0x111 {
                            state.ui.on_right_press(x, y);
                        } else if button == 0x112 {
                            state.ui.on_middle_press(x, y);
                            state.middle_down = true;
                        }
                        state.update_pointer_cursor(pointer, conn, qh, true);
                    }
                    WEnum::Value(wl_pointer::ButtonState::Released) if button == 0x110 => {
                        state.ui.on_release(x, y);
                        state.left_down = false;
                    }
                    WEnum::Value(wl_pointer::ButtonState::Released) if button == 0x112 => {
                        state.middle_down = false;
                    }
                    _ => {}
                }
            }
            wl_pointer::Event::AxisDiscrete { .. } => {}
            wl_pointer::Event::Axis { axis, value, .. } => match axis {
                WEnum::Value(wl_pointer::Axis::VerticalScroll) => {
                    state.ui.wheel_y_acc += value / 10.0;
                    let steps = state.ui.wheel_y_acc.trunc() as i64;
                    if steps != 0 {
                        state.ui.wheel_y_acc -= steps as f64;
                        let (x, y) = state.ui.pointer;
                        if state.ctrl_down
                            && state.dialog.is_none()
                            && state.canvas_rect.contains(x, y)
                        {
                            state.zoom_at_pointer(x, y, if steps > 0 { 0.9 } else { 1.111111 });
                        } else if state.canvas_rect.contains(x, y) && state.dialog.is_none() {
                            state.pan.1 -= steps as f64 * 48.0;
                        } else {
                            state.ui.on_wheel(steps);
                        }
                    }
                }
                WEnum::Value(wl_pointer::Axis::HorizontalScroll) => {
                    state.ui.wheel_x_acc += value / 10.0;
                    let steps = state.ui.wheel_x_acc.trunc() as i64;
                    if steps != 0 {
                        state.ui.wheel_x_acc -= steps as f64;
                        let (x, y) = state.ui.pointer;
                        if state.canvas_rect.contains(x, y) && state.dialog.is_none() {
                            state.pan.0 -= steps as f64 * 48.0;
                        } else {
                            state.ui.on_wheel_x(steps);
                        }
                    }
                }
                _ => {}
            },
            _ => {}
        }
        state.mark_dirty();
    }
}

impl Dispatch<wl_data_device::WlDataDevice, ()> for App {
    wayland_client::event_created_child!(App, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ())
    ]);

    fn event(
        state: &mut Self,
        _: &wl_data_device::WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        conn: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_device::Event::Enter { serial, id, .. } => {
                // Accept file drops over our surface.
                if let Some(id) = id {
                    let mimes = match state.pending_offer.take() {
                        Some((pending, mimes)) if pending == id => mimes,
                        Some((stale, _)) => {
                            stale.destroy();
                            Vec::new()
                        }
                        None => Vec::new(),
                    };
                    if mimes.iter().any(|m| m == "text/uri-list") {
                        id.accept(serial, Some("text/uri-list".to_string()));
                        state.drop_offer = Some(id);
                        state.drop_mimes = mimes;
                    } else {
                        id.destroy();
                        state.drop_offer = None;
                        state.drop_mimes = Vec::new();
                    }
                }
            }
            wl_data_device::Event::Leave => {
                if let Some(offer) = state.drop_offer.take() {
                    offer.destroy();
                }
                state.drop_mimes = Vec::new();
            }
            wl_data_device::Event::Drop => {
                if let Some(offer) = state.drop_offer.take() {
                    let has_uri = state.drop_mimes.iter().any(|m| m == "text/uri-list");
                    state.drop_mimes = Vec::new();
                    if has_uri {
                        if let Some(bytes) =
                            state.receive_offer_bytes(conn, &offer, "text/uri-list", 1000)
                        {
                            let text = String::from_utf8_lossy(&bytes);
                            let paths = app::parse_uri_list(&text);
                            if let Some(p) = paths.into_iter().next() {
                                state.request_open_path(p);
                            }
                        }
                    }
                    offer.destroy();
                }
            }
            wl_data_device::Event::DataOffer { id } => {
                if let Some((old, _)) = state.pending_offer.take() {
                    old.destroy();
                }
                state.pending_offer = Some((id, Vec::new()));
            }
            wl_data_device::Event::Selection { id } => {
                if let Some((old, _, _)) = state.data_offer.take() {
                    old.destroy();
                }
                let own = id.is_some() && state.expect_own_offer;
                if id.is_some() {
                    // Only a real offer consumes the expectation:
                    // republishing (destroy old source, then set
                    // the new selection) produces an intermediate
                    // null Selection event that must not eat it --
                    // that was the "copy/paste works once" bug:
                    // the second copy's offer arrived with
                    // expect_own_offer already consumed (and
                    // own_clipboard cleared by the null event), so
                    // the cache shortcut stayed disabled forever.
                    state.expect_own_offer = false;
                }
                state.own_clipboard = own;
                state.data_offer = id.map(|offer| {
                    let mimes = match state.pending_offer.take() {
                        Some((pending, mimes)) if pending == offer => mimes,
                        Some((stale, _)) => {
                            stale.destroy();
                            Vec::new()
                        }
                        None => Vec::new(),
                    };
                    (offer, mimes, own)
                });
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_data_offer::WlDataOffer, ()> for App {
    fn event(
        state: &mut Self,
        offer: &wl_data_offer::WlDataOffer,
        event: wl_data_offer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_offer::Event::Offer { mime_type } = event {
            if let Some((pending, mimes)) = state.pending_offer.as_mut() {
                if pending == offer {
                    mimes.push(mime_type);
                    return;
                }
            }
            if let Some((stored, mimes, _)) = state.data_offer.as_mut() {
                if stored == offer {
                    mimes.push(mime_type);
                }
            }
        }
    }
}

impl Dispatch<wl_data_source::WlDataSource, ()> for App {
    fn event(
        state: &mut Self,
        source: &wl_data_source::WlDataSource,
        event: wl_data_source::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_source::Event::Send { mime_type, fd } => {
                // Slow readers must not freeze the loop: hand the fd
                // and a snapshot of the bytes to a writer thread.
                let file = File::from(fd);
                if mime_type.starts_with("image/") {
                    let bytes = state.clipboard_png.clone();
                    std::thread::spawn(move || {
                        let mut f = file;
                        let _ = f.write_all(&bytes);
                        let _ = f.flush();
                    });
                } else {
                    let text = state.clipboard_text.clone();
                    std::thread::spawn(move || {
                        let mut f = file;
                        let _ = f.write_all(text.as_bytes());
                        let _ = f.flush();
                    });
                }
            }
            wl_data_source::Event::Cancelled => {
                // A delayed Cancelled from an older replaced source must
                // not destroy the newly published clipboard source.
                let is_current = state.data_source.as_ref().is_some_and(|cur| cur == source);
                if is_current {
                    if let Some(old) = state.data_source.take() {
                        old.destroy();
                    }
                    state.own_clipboard = false;
                } else {
                    source.destroy();
                }
            }
            _ => {}
        }
    }
}

/// Dispatch pending Wayland events, waiting at most `timeout_ms`
/// (-1 = forever) for new ones.
fn dispatch_timed(
    queue: &mut wayland_client::EventQueue<App>,
    state: &mut App,
    timeout_ms: i32,
) -> Result<usize, String> {
    let n = queue.dispatch_pending(state).map_err(|e| e.to_string())?;
    if n > 0 {
        return Ok(n);
    }
    queue.flush().map_err(|e| e.to_string())?;
    if let Some(guard) = queue.prepare_read() {
        let fd = guard.connection_fd();
        let mut pfd = libc::pollfd {
            fd: fd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let r = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if r > 0 && (pfd.revents & (libc::POLLIN | libc::POLLERR | libc::POLLHUP)) != 0 {
            match guard.read() {
                Ok(_) => {}
                Err(e) => {
                    let s = format!("{e:?}");
                    if !s.contains("WouldBlock") {
                        return Err(s);
                    }
                }
            }
        }
    }
    queue.dispatch_pending(state).map_err(|e| e.to_string())
}

fn is_modifier_sym(sym: u32) -> bool {
    matches!(sym, 0xffe1..=0xffef | 0xfe03 | 0xff7f)
}

fn repeatable(sym: u32, ctrl: bool, utf8: &str) -> bool {
    use xkbcommon::xkb::keysyms::*;
    if ctrl {
        return false;
    }
    if !utf8.is_empty() {
        return true;
    }
    sym == KEY_BackSpace
        || sym == KEY_Delete
        || sym == KEY_Left
        || sym == KEY_Right
        || sym == KEY_Up
        || sym == KEY_Down
        || sym == KEY_Home
        || sym == KEY_End
        || sym == KEY_Page_Up
        || sym == KEY_Page_Down
        || sym == KEY_Return
        || sym == KEY_KP_Enter
        || sym == KEY_Tab
}

static QUIT_SIGNAL_ONCE: std::sync::Once = std::sync::Once::new();

fn main() {
    QUIT_SIGNAL_ONCE.call_once(|| unsafe {
        libc::signal(libc::SIGTERM, handle_quit_signal as *const () as usize);
        libc::signal(libc::SIGINT, handle_quit_signal as *const () as usize);
    });
    let mut initial: Option<PathBuf> = None;
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--version" | "-V" => {
                println!("Waypaint {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--help" | "-h" => {
                println!("Waypaint {}", env!("CARGO_PKG_VERSION"));
                println!("usage: waypaint [--version] [image]");
                return;
            }
            s if s.starts_with('-') => {
                eprintln!("waypaint: unknown option {s}");
            }
            _ => {
                let p = PathBuf::from(arg);
                if p.is_file() {
                    initial = Some(p);
                } else {
                    eprintln!("waypaint: not a file: {}", p.display());
                }
            }
        }
    }
    let conn = match Connection::connect_to_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("waypaint: cannot connect to Wayland: {e}");
            std::process::exit(1);
        }
    };
    let mut event_queue = conn.new_event_queue();
    let qh = event_queue.handle();
    let _registry = conn.display().get_registry(&qh, ());

    let mut app = App::new(initial);
    app.conn_stored = Some(conn.clone());
    app.qh_stored = Some(qh.clone());

    event_queue
        .roundtrip(&mut app)
        .expect("failed to initialize Wayland globals");
    app.maybe_init_xdg_surface(&qh);
    event_queue
        .roundtrip(&mut app)
        .expect("failed to initialize Wayland surface");
    app.maybe_init_xdg_surface(&qh);

    while app.running {
        if app.dirty || app.pending_redraw {
            app.redraw(&qh);
        }
        // If draw_frame requested a follow-up frame (widget state
        // changed after its section drew), don't block in poll(-1):
        // poll with timeout 0 processes queued input and returns.
        let timeout = if app.dirty { 0 } else { app.next_timeout_ms() };
        if let Err(e) = dispatch_timed(&mut event_queue, &mut app, timeout) {
            eprintln!("waypaint: Wayland error: {e}");
            break;
        }
        app.tick(&conn, &qh);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csd_edge_cursors_cover_edges_and_corners() {
        let (w, h) = (200.0, 100.0);
        assert_eq!(
            csd_edge_shape(2.0, 2.0, w, h, false),
            Some(CursorShape::NwseResize)
        );
        assert_eq!(
            csd_edge_shape(198.0, 2.0, w, h, false),
            Some(CursorShape::NeswResize)
        );
        assert_eq!(
            csd_edge_shape(2.0, 98.0, w, h, false),
            Some(CursorShape::NeswResize)
        );
        assert_eq!(
            csd_edge_shape(198.0, 98.0, w, h, false),
            Some(CursorShape::NwseResize),
            "bottom-right corner is a NWSE diagonal"
        );
        assert_eq!(
            csd_edge_shape(2.0, 50.0, w, h, false),
            Some(CursorShape::EwResize)
        );
        assert_eq!(
            csd_edge_shape(198.0, 50.0, w, h, false),
            Some(CursorShape::EwResize)
        );
        assert_eq!(
            csd_edge_shape(100.0, 2.0, w, h, false),
            Some(CursorShape::NsResize)
        );
        assert_eq!(
            csd_edge_shape(100.0, 98.0, w, h, false),
            Some(CursorShape::NsResize)
        );
        assert_eq!(csd_edge_shape(100.0, 50.0, w, h, false), None);
        assert_eq!(
            csd_edge_shape(2.0, 2.0, w, h, true),
            None,
            "no edges when maximized"
        );
    }

    #[test]
    fn resolve_cursor_uses_topmost_rect_and_edge_priority() {
        let rects = vec![
            (Rect::new(0.0, 0.0, 100.0, 100.0), CursorKind::Crosshair),
            (Rect::new(10.0, 10.0, 40.0, 40.0), CursorKind::Text),
            (Rect::new(20.0, 20.0, 40.0, 40.0), CursorKind::Pointer),
            (Rect::new(0.0, 0.0, 100.0, 100.0), CursorKind::Default),
            (Rect::new(15.0, 15.0, 20.0, 20.0), CursorKind::Text),
        ];
        // Later/last-pushed rect wins over earlier overlapping ones.
        assert_eq!(resolve_cursor(16.0, 16.0, &rects, None), CursorShape::Text);
        assert_eq!(resolve_cursor(30.0, 30.0, &rects, None), CursorShape::Text);
        assert_eq!(resolve_cursor(80.0, 80.0, &rects, None), CursorShape::Arrow);
        assert_eq!(resolve_cursor(5.0, 5.0, &[], None), CursorShape::Arrow);
        // CSD edge bands override widget cursors when active.
        assert_eq!(
            resolve_cursor(16.0, 16.0, &rects, Some(CursorShape::NwseResize)),
            CursorShape::NwseResize
        );
    }

    #[test]
    fn own_cache_usable_survives_republish() {
        // Regression ("copy/paste works once, then fails"): the
        // second copy destroys the old source, producing an
        // intermediate null Selection event that cleared the
        // own flag; the following own offer must still enable
        // the cache (offer is authoritative when present).
        assert!(own_cache_usable(false, Some(true), Some(true), true));
        assert!(own_cache_usable(true, Some(true), Some(true), true));
        assert!(own_cache_usable(true, None, None, true));
        assert!(!own_cache_usable(true, Some(false), Some(true), true));
        assert!(!own_cache_usable(false, None, Some(true), true));
        assert!(!own_cache_usable(true, Some(true), Some(true), false));
        // Own text offer advertising only text mimes must never use
        // the cached PNG even before clipboard_png is cleared.
        assert!(!own_cache_usable(true, Some(true), Some(false), true));
    }
}
