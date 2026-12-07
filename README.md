# Nest & Cut

Nest & Cut is a Rust and egui desktop app for arranging DXF profiles on plasma cutting stock.

## Run on Fedora

With Rust and Cargo available on your PATH, run the app from a graphical session.

```sh
cargo run --locked
```

Open the supplied sample at startup with:

```sh
cargo run --locked -- example-dxf/example-1-01-Body1-f4.dxf
```

### GNOME launcher

From the repository root, build the app and install its launcher and icon for your account.

```sh
cargo build --locked
app_id=io.github.sakarlsson.NestAndCut
data_dir="${XDG_DATA_HOME:-$HOME/.local/share}"
install -Dm644 "assets/$app_id.png" "$data_dir/icons/hicolor/256x256/apps/$app_id.png"
install -d "$data_dir/applications"
desktop-file-install --dir="$data_dir/applications" \
  --set-key=Exec --set-value="\"$PWD/target/debug/nest-n-cut\"" "assets/$app_id.desktop"
```

Open **Nest & Cut** from Activities. Repeat the launcher installation if you move the checkout.

## Arrange profiles

- Use **Import DXF** or drop files into the app. Each new study starts with a 300 × 200 mm sheet.
- Use **Rectangle** and drag to draw a new boundary. For irregular stock, choose **Polygon**, click each vertex, then press Enter or click the first vertex. Backspace removes the last vertex and Esc cancels drawing. Sheet vertices snap to whole millimetres.
- Click **Auto nest** to open the task panel. It starts on the right of the canvas. Drag its title bar to move it. Choose an algorithm, set **Part gap** and **Edge margin**, then click **Run nesting** to arrange the active study.
- **Bottom-left grid** uses the former Python app's quarter-turn search. It tries a millimetre grid and the edges of placed profiles, and keeps cutouts clear. **Edge-guided** also tries 45° angles and profiles can fit in cutouts. Both place larger profiles first and park unfitted profiles to the right of the sheet.
- Nesting settings are shared across studies and saved to `$XDG_CONFIG_HOME/nest-n-cut/nesting.json` or `~/.config/nest-n-cut/nesting.json`.
- Click or Shift-click profiles to select them, then drag the selection. **Rotate 90°** rotates about the selection's center. Select a single part to enter its center coordinates and angle in the study browser.
- **Cut**, **Copy**, and **Paste** work across study tabs. Keyboard paste centers the selection at the cursor when it is on the canvas. Toolbar paste centers it in the current view.
- Scroll to zoom, middle-drag to pan, and Ctrl+left-drag or right-drag to orbit. **Top** restores the plan view and **Fit** frames the sheet and profiles.

The importer reads closed planar outlines made from lines, arcs, circles, ellipses, or 2D polylines, including bulge arcs. The workspace uses millimetres and treats unitless DXFs as millimetres. Convert splines to polylines and explode block inserts before import.

After placing or nesting profiles, open **Toolpath** in the ribbon, choose a plasma preset, and click **Calculate toolpath**. Settings are grouped under **Cut**, **Lead-in**, **Piercing**, and **Travel**. The planner finishes each part’s holes and outside contour as a group. It routes ordinary travel around already cut parts and hole slugs using **XY clearance** and lifts to **Travel retract**. Orbit view shows the lift, travel, and descent. Moves that need **High retract** are shown in pink. **Save as preset** adds the current settings to the shared catalog. Study settings and previews are held in memory. G-code export is deferred.

## SolidCraft import endpoint

While Nest & Cut is running, a local client can send `POST /api/studies/import` to `127.0.0.1:8766` with `Content-Type: application/json`. Use `--port PORT` to select another port.

Send an optional study `name` and a `files` array with 1–64 entries. Each entry has a display `name` and its UTF-8 DXF text in `dxf`. The app accepts up to 8 MiB per request. A successful response is HTTP 202 with the number of parsed `profiles`. The app opens the entire batch in a new tab. If any file fails to parse, the response is HTTP 422 with an `error` message and the batch is discarded.

This sends the supplied sample through the same endpoint a SolidCraft integration can call:

```sh
python3 -c 'import json, pathlib; p = pathlib.Path("example-dxf/example-1-01-Body1-f4.dxf"); print(json.dumps({"name": "SolidCraft import", "files": [{"name": p.stem, "dxf": p.read_text()}]}))' |
  curl --silent --show-error --fail-with-body \
    -H 'Content-Type: application/json' --data-binary @- \
    http://127.0.0.1:8766/api/studies/import
```

### File handoff for a SolidCraft plugin

SolidCraft's WebAssembly plugins can write to approved folders. They run without network access. [SolidCraft plugin guide](https://docs.solidcraft.io/dev/plugins.html)

To use that file interface, start Nest & Cut with `cargo run --locked -- --inbox /path/to/approved/folder`. Have the plugin write the same JSON batch described above to a unique filename ending in `.nest.json` in that folder. Each accepted batch opens a new tab. Nest & Cut retains the request and creates a sibling `.nest.json.result` file with the profile count or import error. Use a new filename for each export or retry.
