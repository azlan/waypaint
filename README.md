# Waypaint

A very minimal [Paint.NET](https://paint.net)-style raster image
editor for Wayland, written in Rust with raw Wayland protocol +
Cairo painting (no toolkit), modelled on the sibling projects
**waypad** (text editor) and **hhd** (hex editor). It is *not*
affiliated with Paint.NET; it just borrows the workflow: menu bar
+ toolbar, Tools window, central canvas, Colors/Layers/History
windows, status bar.

## Features (minimal by design)

- Tools: Select, Brush, Pencil, Eraser, Fill, Picker, Line,
  Rectangle, Ellipse, Zoom. Brush size field, shape fill modes
  (Outline / Filled / Outline + Fill), primary/secondary colours
  (`X` swaps, hex + RGBA fields, HSV picker dialog (Pick button),
  32-colour palette; right-click a
  palette cell for the secondary colour).
- **Crop to Selection** (`Image > Crop to Selection` or
  `Ctrl+Shift+X`): shrinks the canvas to the selection rect.
  `Del` clears the selection to transparency.
- **Paste (Photoshop-style)**: `Ctrl+V` pastes a trimmed, centred
  new layer with full alpha; an oversized paste prompts to
  expand the canvas or paste clipped (overflow stays on the
  layer). `Ctrl+C` copies the selection or the image.
- Layers: add/duplicate/delete/merge-down, visibility, opacity.
- History window: every edit is listed; click an entry to step
  there, or `Ctrl+Z` / `Ctrl+Y`.
- File formats via the `image` crate: PNG, JPEG, BMP, GIF
  (open/save, clipboard image/png for copy/paste, drag & drop a
  file to open it).
- Canvas ops: Resize Canvas (no resampling), Flip H/V, Rotate 90°,
  Zoom (fit/100%/in/out, `Ctrl`+wheel, middle-drag pan).

## Layout

```
Cargo.toml                  workspace (waygui, waypaint-core, waypaint)
crates/waygui/              SHARED immediate-mode widget toolkit (Cairo)
crates/waypaint-core/       backend: Raster/Layer/Document, crop,
                            paste-expand, flood fill, shapes, history,
                            PNG/JPEG/BMP/GIF IO. No GUI deps.
crates/waypaint/            frontend: main.rs Wayland plumbing,
                            app.rs tools/canvas/panels/dialogs
packaging/waypaint.desktop  desktop entry
```

### Shared GUI crate (`waygui`)

`crates/waygui` is the widget toolkit originally written for
hhd-wayland and evolved in waypad (buttons, text fields, combos,
check boxes, menu bar with submenus + keyboard nav, dialogs,
splitters, scroll regions; Breeze palettes; modal press gating;
scaled-font cache). All three programs now depend on this one
crate by path (`../../../waypaint/crates/waygui`) instead of
vendored `ui.rs` copies:

- waypaint: workspace member `waygui`.
- waypad: `crates/waypad/Cargo.toml` gained the path dependency;
  `crates/waypad/src/ui.rs` is now a re-export shim.
- hhd: `crates/hhd-wayland/Cargo.toml` gained the path dependency;
  `crates/hhd-wayland/src/ui.rs` is now a re-export shim (hhd gets
  the waypad superset; it never sets `modal`, so behaviour is
  unchanged).

Caveat: the path dependency means waypad/hhd checkouts must sit
next to a waypaint checkout (same parent directory) to build.

## Build / test / run

```sh
cargo build --release -p waypaint   # needs wayland-client, cairo,
                                    # xkbcommon, freetype at runtime
cargo test  -p waypaint-core -p waygui -p waypaint
cargo run   -p waypaint -- photo.png
# Randomized GUI soak (inside the Fedora VM, headless sway):
#   scp target/release/waypaint scripts/gui-soak.py fedora-vm:~/tmp/wp-test/
#   ssh fedora-vm "WP_BIN=~/tmp/wp-test/waypaint python3 ~/tmp/wp-test/gui-soak.py 250"
```

System deps (Fedora): `wayland-devel cairo-devel libxkbcommon-devel
freetype-devel pkgconf-pkg-config gcc`.

## Keys

`Ctrl+N/O/S/Shift+S/Q` new/open/save/save-as/quit,
`Ctrl+Z/Y` undo/redo, `Ctrl+C/V` copy/paste image,
`Ctrl+Shift+X` crop to selection, `Ctrl+A` select all,
`Ctrl+ + - 0 Shift+F` zoom, `Esc` clear selection,
`[`/`]` brush size, `X` swap colours,
`M B P E G I L R U Z` tools (Select, Brush, Pencil, Eraser, Fill,
Picker, Line, Rectangle, Ellipse, Zoom), middle-drag pan.

## Licence

MIT.
