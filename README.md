# Waypaint

![Waypaint screenshot](screenshot.png)

Waypaint is a simple image editor for everyday drawing and photo
touch-ups: open a picture, draw on it, add text and shapes, stack up
layers, undo anything, and save your result.

## Getting started

Run `./setup.sh` once after downloading Waypaint. It installs the
`waypaint` command and a menu entry. Waypaint expects its shared
widget library beside it: clone
`https://github.com/azlan/waygui` into the same folder first (so
`waypaint` and `waygui` sit side by side). Then launch Waypaint from your
application menu, or from a terminal:

```sh
waypaint            # start with a blank canvas
waypaint photo.png  # open an image right away
```

You can also drag an image file onto the Waypaint window to open it.

## What you can do

- **Draw and paint** with the Brush, Pencil and Eraser. The status
  bar always shows a hint for the selected tool.
- **Add text**: choose the Text tool, click or drag on the canvas,
  and type. Press **Enter** for a new line, click away (or pick
  another tool) to finish, and **Esc** to cancel. Text uses the
  primary colour and the Font size shown in the toolbar.
- **Shapes and fills**: draw lines, rectangles and ellipses with
  outline only, filled, or both; click the Fill tool to flood-fill
  an area with the primary colour, or the Picker (Shift-click for
  the secondary colour) to sample any colour on the canvas.
- **Colours**: use the palette swatches, type a hex value or RGBA
  numbers, press **X** to swap primary/secondary, or open the
  colour wheel with the Pick button.
- **Layers**: add, duplicate, delete and merge layers down. Show or
  hide a layer with its Vis checkbox and fade it with the Opacity
  field. The Move Layer tool drags the active layer's pixels.
- **History**: every edit appears in the History panel. Click any
  entry to jump back or forward to that state.
- **Selection**: drag with the Select tool, then crop to it, clear
  it to transparency, or copy it. Pasting (Ctrl+V) drops a centred
  new layer; if the pasted image is bigger than the canvas, you'll
  be asked whether to enlarge the canvas to fit it exactly.
- **Image operations**: resize the canvas (your drawing is kept,
  never resampled), flip horizontally/vertically, or rotate 90°.
- **Files**: open and save PNG, JPEG, BMP and GIF images. Copy and
  paste images through the clipboard (Ctrl+C / Ctrl+V).

## Everyday shortcuts

| Key | Action |
|---|---|
| Ctrl+N / Ctrl+O | New image / Open |
| Ctrl+S / Ctrl+Shift+S | Save / Save As |
| Ctrl+Q | Quit |
| Ctrl+Z / Ctrl+Y | Undo / Redo |
| Ctrl+C / Ctrl+V | Copy / Paste image |
| Ctrl+A | Select whole canvas |
| Ctrl+Shift+X | Crop to selection |
| Del | Clear selection to transparency |
| [ and ] | Smaller / larger brush |
| X | Swap primary and secondary colours |
| Ctrl + wheel | Zoom (Ctrl+0 = 100%, Ctrl+Shift+F = fit) |
| Middle-drag or wheel | Pan around the canvas |
| M/V, B, P, E, G, I, L, R, U, Z, T | Select, Brush, Pencil, Eraser, Fill, Picker, Line, Rectangle, Ellipse, Zoom, Move Layer |

## Licence

MIT
