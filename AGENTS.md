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

## Load-bearing behaviours

- **Paste expands the canvas** (`Document::paste` →
  `expand_to_fit`): the frontend pastes centred; if the image
  sticks out on any side the canvas grows that way (existing
  pixels shift, new area is transparent in every layer) and the
  paste lands as a new layer. Never clipped.
- **Crop to Selection** (`Ctrl+Shift+X`, Image/Edit menus):
  `Document::crop` clamps the selection to the canvas and shrinks
  every layer to it.
- History: snapshot stack capped at 64; `history_entries()` gives
  the History-window list (entry 0 = New/Open, then each label);
  clicking an entry `goto_history`s to it. Undo/redo restore
  size+layers+active (path/dirty are frontend-side: dirty set on
  restore, cleared on save).
- Clipboard: core `wl_data_device` offers we own carry either
  image/png (Copy) or text (text-field cut/copy queues
  `clipboard_out`). Image paste prefers image/png, then
  jpeg/bmp/webp/gif; reads block briefly in the event handler
  (bounded poll loop like waypad's text receive). Pastes keep
  full physical resolution (a Spectacle screenshot at 200% is
  2x logical pixels — resampling it into the document blurs
  text); a paste that expands the canvas switches the view to
  device-pixel zoom (1 image px = 1 device px, nearest) so
  screenshots render pixel-perfect.
- Perf (4K canvases): cairo surfaces are cached (composite at
  full res, layers as 44x27 thumbnails). Strokes/shapes/clear
  mark only the changed region (`mark_region_dirty`); the next
  frame rewrites just that region of the active thumbnail +
  composite instead of reconverting every layer (268ms -> ~6ms
  per motion frame at 3840x2160; bench: `bench_4k_stroke`
  ignored test). Full rebuilds happen only on structural
  changes (open/undo/crop/resize/layers) via `mark_canvas_dirty`.
- File dialogs: `rfd` (xdg portal on Wayland) for Open/Save-As.
  In-place Ctrl+S when a path is known.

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
