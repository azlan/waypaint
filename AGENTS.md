# AGENTS.md — Waypaint (minimal Paint.NET-style editor for Wayland)

Knowledge for coding agents. Keep in sync when architecture changes.

## What this is

A very minimal clone of the Paint.NET workflow (menu bar, toolbar,
Tools/Colors/Layers/History windows around a central canvas) for
Wayland, in Rust with raw Wayland protocol + Cairo SHM painting —
no toolkit (no GTK/Qt/egui), same approach as sibling projects
`../waypad` and `../hhd`. Not affiliated with Paint.NET.

## Workspace layout (strict backend/frontend split)

```
crates/waygui/          SHARED widget toolkit (lib.rs = the ui.rs
                        originally from hhd, evolved in waypad).
                        Used by waypaint (workspace member), waypad
                        and hhd-wayland via path deps
                        (../../../waypaint/crates/waygui) — their
                        src/ui.rs files are re-export shims.
crates/waypaint-core/   BACKEND, GUI-free: Raster (RGBA8 straight
                        alpha), Layer, Document (canvas size +
                        layer stack + snapshot history), ops:
                        crop, resize_canvas, paste (expands canvas
                        to fit, new layer), flip/rotate, composite,
                        flood_fill, stamp/line/rect/ellipse shapes,
                        image IO (png/jpeg/bmp/gif via `image`).
crates/waypaint/        FRONTEND: main.rs Wayland plumbing
                        (xdg-shell, SHM double buffer, seat,
                        wl_data_device clipboard incl. image/png,
                        file drop, cursor shapes, CSD fallback);
                        app.rs model+tools+panels+dialogs.
```

Rules: core stays GUI-free and testable headless; the frontend
never re-implements pixel semantics (crop/paste/history live in
core). `Document::push_history(label)` *before* mutating; brush
strokes push once at press and draw through `stroke_line` until
release. Shapes/select preview in the frontend, commit at release.
Shape previews mirror the committed raster geometry/colours:
`IRect::span` pixel bounds, `brush_size` inside outline band
(even-odd ring / outer-fill-then-inner-fill), exact primary/secondary
colours; ellipse paths are cubic Beziers in user space (no
scaled-CTM stroke, which distorted thickness).

## Load-bearing behaviours

- **Paste (Photoshop-style)** (`trim_transparent` +
  `placed_paste_rect` + `paste_at`): trimmed to content, centred
  new layer with an offset (may overflow, pixels retained).
  `trim_transparent` drops alpha-0 borders AND dark low-alpha
  shadow margins (Spectacle/KWin window screenshots), while
  keeping coloured semi-transparent content and interior alpha.
  Oversized pastes prompt Expand / Paste Anyway / Cancel
  (`Dialog::ExpandPaste`); Expand fits the canvas *exactly* to
  the pasted image bounds (never the union with the old canvas;
  old layers are shifted by `expand_to_fit` and overflow pixels
  retained on layers). Layers carry `ox/oy` offsets and are not
  necessarily canvas-sized; painting converts canvas<->local
  coords and grows bounds on demand (`ensure_active_bounds`),
  and Move Layer drags the offset (no raster resampling).
- Perf (4K canvases): cairo surfaces are cached (composite at
  full res, layers as 44x27 thumbnails). `draw_canvas` processes
  pointer input *before* `ensure_surfaces`, so a stroke/clear/
  visibility frame paints its result immediately and drags do a
  single repaint per event. Strokes/shapes/clear/fill/visibility
  mark only the changed region (`mark_region_dirty`); the
  region compositor rewrites those rows of the composite directly
  (row-sliced, premultiplied straight into the cairo surface) plus
  the active thumbnail (~3ms motion frames at 4K now; 64px brush
  ~2.4ms; full 1080p frame ~2ms, 4K ~12-14ms). The canvas
  checkerboard is a cached 20x20 tiled cairo pattern, not per-cell
  rectangles. Full rebuilds only on structural changes (open/
  undo/crop/resize/layers) via `mark_canvas_dirty`. Move Layer
  drags paint cached below+active surfaces directly (offset
  commits on release; opacity-scaled preview). Widgets that fire
  during a frame set `UiState::changed` on a one-follow-up
  repaint. History snapshots are byte-capped (256MB extra retained
  pixels) in core and use copy-on-write pixel buffers (`Pixels` =
  `Arc<Vec<u8>>`): snapshots share unchanged layers with the live
  doc and each other, bytes are copied lazily only when a shared
  layer is mutated (one edited layer per stroke, not every layer);
  accounting counts unique history-only buffers. Once trimmed the
  history base is labelled as such. Visibility and focused opacity
  edits are undoable (opacity coalesced to one step per editing
  session). Flood fill is scanline/span based (4K fill ~31ms).
  Selection copy composites only the selected rect
  (`Document::composite_region`). Per-frame UI allocations are cut
  (cached menus/title/status/option/id tables; history labels are
  borrowed `&str` accessors). Benches: `bench_4k_stroke`,
  `bench_4k_move`, `bench_4k_ui_and_ops` (ignored tests).
- File dialogs: `rfd` (xdg portal on Wayland) for Open/Save-As.
  In-place Ctrl+S when a path is known.
- Cursors: `waygui::UiState::cursor_rects` collects `(Rect, CursorKind)`
  in draw order; waypaint's `resolve_cursor` picks the last (topmost)
  matching rect, with CSD resize bands (8px, dialog-suppressed)
  taking priority; bottom-right corner is NWSE. Text fields/combos'
  text side register Text; buttons, checkboxes, combos, menu titles,
  enabled menu items, tools/layers/history rows, palette/swatches
  and titlebar buttons register Default (standard arrow, like
  Qt/Breeze; hand `Pointer` is only for `Ui::link` hyperlinks);
  splitter handles register resize cursors; dialogs
  push Default over the whole window (so the canvas crosshair never
  leaks through), menus/combos push Default panels + Pointer items
  after the canvas. Canvas tools: Crosshair for paint/select/picker/
  shapes, Move for Move Layer, ZoomIn/ZoomOut for Zoom (Alt =
  ZoomOut), Grabbing during pan/Move-Layer drags; color-picker
  wheel/triangle is Crosshair. Cursor is refreshed after redraw too
  (layout changes under a stationary pointer). `text_rects`/
  `click_rects` stay populated for sibling apps' older cursor code.
- Menus: `draw_frame` registers `block_open_menu` and dismisses an
  open menu on any press outside the menu bar/dropdown *before*
  titlebar/panels/canvas draw, claiming the press so the dismissal
  doesn't activate whatever is underneath (Waypad parity; item
  clicks inside the dropdown still run and close the menu).
- New Image dialog: when the clipboard holds an image, Width/Height
  default to its shadow-trimmed visible size (so a following paste
  fits with no overflow prompt); a Preset dropdown offers standard
  sizes plus a "Clipboard (W × H)" entry to switch back. Dialog
  combo selections are applied after restoring the dialog (the
  dialog is taken out of `self.dialog` during the draw). Creating
  a new image and launching with the empty startup canvas show it
  at device-pixel 100% centred (no fit-zoom); only launching with
  an image file fits to the window on first layout. When the window
  viewport changes (maximize/restore/resize), the canvas recentres at
  the current zoom instead of staying anchored to the old offset.

## Build / test / run

```sh
cargo test -p waypaint-core -p waygui -p waypaint
cargo build --release -p waypaint
cargo run -p waypaint -- image.png    # needs a Wayland session
```

GUI testing: use the Fedora VM headless-sway setup (vm-gui-testing
skill) — never inject pointer/keyboard devices on the host
session (a uinput device is system-wide and moves the user's real
cursor). Keyboard-only checks under host headless sway don't
reach the app (no seat keyboard device there); pointer drags must
be driven inside the VM. Assert on saved PNG bytes/dimensions,
screenshots are evidence only.

## Conventions

Rust 2021, `cargo fmt` style, `unsafe` only at the Wayland/FFI
boundary, comments explain *why*. Version in workspace
`Cargo.toml`; `panic = "abort"` in release (the app never catches
panics).
