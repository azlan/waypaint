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
../waygui               SHARED widget toolkit repo (sibling checkout
                        at ~/programming/waygui, github azlan/waygui;
                        extracted from crates/waygui with history by
                        subdirectory filter). Used by waypaint, waypad
                        and hhd-wayland via path deps (../waygui) —
                        waypad/hhd src/ui.rs are re-export shims. The
                        sibling checkouts (waypaint/waypad/hhd/waygui
                        side by side) are required to build any of them.
crates/waypaint-core/   BACKEND, GUI-free: Raster (RGBA8 straight
                        alpha), Layer, Document (canvas size +
                        layer stack + snapshot history), ops:
                        crop, resize_canvas, paste (expands canvas
                        to fit, new layer), flip/rotate, composite,
                        flood_fill (returns changed IRect), stamp/line/rect/
                        ellipse shapes,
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
scaled-CTM stroke, which distorted thickness). Shape fills AND
outlines composite source-over in core (`fill_area`/`blend_px`) so
semi-transparent fills match the Cairo `OVER` preview. Brush dabs
are symmetric: odd sizes centre on pixel `(cx, cy)`, even sizes
between pixels. Move Layer pushes history and builds drag surfaces
*only* when the offset actually changes (press/no-op click never
clears redo or dirties the doc; `drag_*` caches cleared on tool
switch/doc reset).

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
  (row-sliced, premultiplied straight into the cairo surface, using
  core `blend_row_lut` + `alpha_lut`, not a separate frontend blend)
  plus the active thumbnail. Release profile uses `opt-level = 3`
  (not `"s"`, which halved pixel-loop throughput). Source-over
  blending uses integer math + a 64-bit reciprocal table and a fast
  integer lerp path onto opaque pixels (`blend_lerp_opaque`);
  translucent 4K paste_over over white dropped ~137ms -> ~22ms.
  Canvas `paint_surface_clipped` clips to the image's on-screen
  rect. Color picker caches its 184x184 hue ring once and the HSV
  triangle per hue (no ~1,200 path fills per hover frame).
  Strokes ~1.5ms motion at 4K; 64px brush ~1.8ms; full 1080p frame
  ~1.7ms. The canvas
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
  session). Flood fill is scanline/span based (~25ms at 4K) and
  returns its changed `IRect` (empty = unchanged); Fill skips
  no-op `seed == color` before pushing history and marks only the
  filled bounds. Layer visibility/opacity dirty only the active
  layer's `canvas_rect()`, not the whole canvas. `merge_down` bakes
  the lower layer's opacity into merged pixels (`below.opacity`
  becomes 1.0) and blends in place when top fits inside below.
  Selection copy composites only the selected rect
  (`Document::composite_region`). Per-frame UI allocations are cut
  (cached menus/title/status/option/id tables; history labels are
  borrowed `&str` accessors). Benches: `bench_4k_stroke`,
  `bench_4k_move`, `bench_4k_ui_and_ops` (ignored tests).
- Text tool: Paint.NET-style inline editing. Click/drag on the
  canvas places a `TextEdit { start, cur, text }`; typing inserts
  (Enter = newline, Backspace deletes, Esc cancels), previewed live
  in the primary colour at the toolbar Font size (6..256, default
  24; toolbar shows Font instead of Brush while Text is active).
  Clicking the canvas again, switching tools, most actions, opening
  a modal dialog (cancel), or Ctrl+S commits first; Ctrl+C/V copy/
  paste the edit buffer. Commit renders glyphs via Cairo to a
  coverage mask (`render_text_raster`), pushes one "Text" history
  step, `ensure_active_bounds`, then core `paste_over`. Cursor over
  canvas is I-beam (`CursorKind::Text`). No font-family choice yet
  (system Sans); `T` shortcut remains Move Layer.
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
  leaks through), menus/combos push Default panels after the canvas
  (`draw_menu_items` also pushes a late Default panel rect).
  Canvas tools: Crosshair for paint/select/picker/
  shapes, Move for Move Layer, ZoomIn/ZoomOut for Zoom (Alt =
  ZoomOut), Grabbing during pan/Move-Layer drags; color-picker
  wheel/triangle is Crosshair. Cursor is refreshed after redraw too
  (layout changes under a stationary pointer). `text_rects`/
  `click_rects` stay populated for sibling apps' older cursor code.
- Menus: `draw_frame` registers `block_open_menu` and dismisses an
  open menu on any press outside the menu bar/dropdown *before*
  titlebar/panels/canvas draw, claiming the press so the dismissal
  doesn't activate whatever is underneath (Waypad parity; item
  clicks inside the dropdown still run and close the menu). Combos:
  `draw_frame` calls `waygui::Ui::block_open_combo` before canvas
  input (and after dialog draw) to pre-register the dropdown block
  rect, swallow outside presses to dismiss the list, and close on
  Escape; opening a menu closes combos and vice versa; dialog
  rising-edge closes background combos. Modal dialogs close on
  Escape regardless of field focus and clear `ui.focus` on close.
  `waygui::UiState::on_press` clears `focus` (text fields re-claim
  it on their own press) so dialog buttons/tool rows/canvas clicks
  never leave dangling text focus that swallows shortcuts.
  `waygui` caches text `measure` widths and font extents (bounded
  8k strings, invalidated on font override tag change).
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
- Input batching / Wayland loop: `canvas_pointer` starts drags at
  `ui.st.press` coords (not latest pointer), runs drag continuation
  on release even when `left_down` is already false, and handles
  Press+Release in one frame so batched events never drop clicks or
  final stroke/shape segments. Undo/Redo are guarded while
  `self.drag` is active (`commit_shape` and drag release call
  `mark_dirty` so toolbar Undo/History refresh on a follow-up frame).
  `wl_buffer::Release` never redraws re-entrantly; it only marks
  dirty when `pending_redraw || dirty`, `redraw` clears `dirty` when
  deferring on busy buffers, and the main loop polls with timeout 0
  while dirty and flushes `conn` after `surface.commit()`.
  Clipboard: publishing text clears `clipboard_png` (and image copy
  clears `clipboard_text`); `own_cache_usable` also checks offer
  image MIMEs; `Cancelled` only destroys `data_source` if it
  matches the event's source. Clipboard receive reads until pipe
  EOF or overall deadline and discards incomplete transfers (no
  50ms idle abort). File drops go through `request_open_path`
  (dirty-confirm prompt, ignored while a modal dialog is open).
  Image decode enforces 16384x16384 strict limits; `save_raster`
  writes a sibling temp file and renames atomically.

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
