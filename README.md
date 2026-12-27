# Nest & Cut

Warning: This is early stuff.

Nest & Cut is desktop app for arranging DXF profiles
on plasma cutting stock.

It integrates with SolidCraft, using a plugin, to easily send profiles
over to nest-n-cut.  Just select faces and invoke the plugin and the
faces show up in the current study.

![Nest & Cut showing four nested profiles, their cut order, and the Toolpath Planner](assets/nest-n-cut-screenshot.png)

![SolidCraft with a part face selected and the plugin dialog open](assets/solidcraft-screenshot.png)

This application is just roughed out at the moment, but I have already
used it to cut a number of parts - and for me this is clearly better
than the workflow in Fusion360 with its CAM (for plasma cutting that
is).

## Build

You have to build it from source yourself - no binaries or releases
yet.  But just use an AI agent - it should be easy.

## Comparison to fusion360 

I have used Fusion360 and its CAM with a Mach3 plasma.  But as I try
to move to SolidCraft I had to do something about CAM for plasma.

Now with SolidCraft and Nest-N-Cut I think I have found a much better
workflow than in Fusion - at least for the stuff I do. For example, in
Fusion I first have to arrange all profiles I want to cut on a plane, 
and then go through an inflexible CAM setup. 

With Nest-N-Cut I can freely model my project, in 3D, in SolidCraft,
and just select the faces in the model, run the plugin, and they all
show up flat (!) on the cut plane in nest-n-cut directly - so much
faster.

## Mach 3 g-code

It does generate g-code for Mach3, which is the plasma controller I
have (will switch to LinuxCNC at some point, but it's what I got now).

When you generate G-code, you can step through it in the ui 
and the steps will light up in the canvas.  Check with your
plasma system if the G-code makes sense. 

## Nesting

It has two simple nesting algorithms, but I think it will often do the
job for the typical hobby project, where you have just a handful of
profiles to cut at a time.

You can nest manually as well - which is way easier than in Fusion.

## Tool paths

I think fusion often makes a bad job creating tool paths - 
here Nest-N-Cut is already superior:

* Nest-N-Cut will try to cut parts and holes in an order that avoids
  travel over loose parts (as they can flip and cause collisions).

* If order is not enough, it will travel around parts.

* If that is not enough it will go to a high retract - as a last resort. 

You can manually set entry points if you wish. 

You can disable (Toggle cuts) any contour you don't want to 
cut. 

I have added an "early lead out" feature, so the end of a cut will
lead out early, and the kerf cross will happen a bit away from the
contour. I hope this can help mitigate the start/stop notch - it
remains to evaluate this.


## What is not done.

* More g-code generators - PRs are welcome if you want to extend it. 
* More real life testing.
* More advanced nesting.
* Better manual nesting - where you can rotate parts in not just 90 deg. 
* and a bunch more...


# Here follows the AI generated part of the README:

## Runs on Fedora

With Rust and Cargo available on your PATH, run the app from a graphical session.

```sh
cargo run --locked
```

Open the supplied sample at startup with:

```sh
cargo run --locked -- example-dxf/example-1-01-Body1-f4.dxf
```

### Install for your account

From the repository root, build the release version and refresh the
installed app, launcher, and icon for your account.

```sh
make build
```

Open **Nest & Cut** from GNOME Activities. The executable installs to `~/.local/bin`. The launcher and icon install under `$XDG_DATA_HOME` or `~/.local/share`. Each `make build` refreshes the installed copy. Plain `make` and `make install` do the same. To compile without installing, run `cargo build --locked --release`.

### SpaceMouse 

With Nest & Cut focused, slide the cap left, right, forward, or back
to pan the view. Lift it to zoom in and press it down to zoom
out. Twist the cap to turn the sheet and tilt it forward, back, or
sideways to change the viewing angle. **Top** restores the plan view.

If the desktop account cannot open the controller, install the
device-specific udev rule from the repository root:

```sh
sudo install -m 0644 assets/60-nest-n-cut-spacemouse.rules /etc/udev/rules.d/
sudo udevadm control --reload-rules
```

Reconnect the controller to apply the rule.

## Arrange profiles

- Use **Import DXF** or drop files into the app. New studies are named `study-a`, `study-b`, and so on. They start with the last edited sheet and its origin. The initial sheet is 300 × 200 mm.
- Use **Rectangle** and drag to draw a sheet, or click the first corner and move the pointer. Type an exact width or height in millimetres and press Tab to switch fields. Each entered dimension stays fixed while a blank field follows the pointer. Click to finish. For irregular stock, choose **Polygon**, click each vertex, then press Enter or click the first vertex. Backspace removes the last polygon vertex and Esc cancels drawing. Corners placed with the pointer snap to whole millimetres.
- Click **Auto nest** to open the task panel. It starts on the right of the canvas. Drag its title bar to move it. Choose an algorithm, set **Part gap** and **Edge margin**, then click **Run nesting** to arrange the active study.
- **Bottom-left grid** uses the former Python app's quarter-turn search. It tries a millimetre grid and the edges of placed profiles, and keeps cutouts clear. **Edge-guided** also tries 45° angles and profiles can fit in cutouts. Both place larger profiles first and park unfitted profiles to the right of the sheet.
- Nesting settings are shared across studies and saved to `$XDG_CONFIG_HOME/nest-n-cut/nesting.json` or `~/.config/nest-n-cut/nesting.json`.
- Click or Shift-click profiles to select them, then drag the selection. **Rotate 90°** rotates about the selection's center. Select a single part to enter its center coordinates and angle in the study browser.
- **Cut**, **Copy**, and **Paste** work across study tabs. Keyboard paste centers the selection at the cursor when it is on the canvas. Toolbar paste centers it in the current view.
- Scroll to zoom, middle-drag to pan, and Ctrl+left-drag or right-drag to orbit. **Top** restores the plan view and **Fit** frames the sheet and profiles.

The importer reads closed planar outlines made from lines, arcs, circles, ellipses, or 2D polylines, including bulge arcs. The workspace uses millimetres and treats unitless DXFs as millimetres. Convert splines to polylines and explode block inserts before import. Nesting uses sampled outlines. Circular holes and fillets stay circular in the toolpath and G-code when their kerf offsets can be represented as valid lines and arcs. Ellipses and contours that need a polygon offset use straight segments.

After placing or nesting profiles, open **Toolpath** in the ribbon, choose a **Material** and **Thickness**, and click **Calculate toolpath**. The bundled Hypertherm Powermax45 Duramax charts supply best-quality metric settings for pierce starts. The panel shows the current and consumables for the selected row. Settings are grouped under **Cut**, **Leads**, **Piercing**, and **Travel**. The planner finishes each part’s holes and outside contour as a group. It routes ordinary travel around already cut parts and hole slugs using **XY clearance** and lifts to **Travel retract**. Orbit view shows the lift, travel, and descent. Moves that need **High retract** are shown in pink. **Save as preset** adds the current settings to the shared catalog.

The latest Toolpath settings, G-code final retract settings, and sheet boundary and origin become defaults for the next new study, including the first study after restarting. Studies already open keep their own copies of these defaults. Mach3 machine setup is shared across studies and saved separately.

Enable **Lead-in** and **Lead-out** independently on the **Leads** tab. Both arcs use **Lead speed**. With the lead-in off, the torch pierces on the contour. A lead-out is shown in purple and arcs into the waste. With both leads on, set **Early end** above zero to leave the contour that many millimetres before the lead-in join. The planner requires the lead-out to cross the lead-in in the waste and continues up to 0.25 mm past the crossing, within the configured lead-out angle. At 0 mm, the lead-out begins after the full contour.

On the **Travel** tab, **Ignore hole slug clearance during cuts** removes the clearance margin around released slugs for contour cuts and their leads. The planner still checks for contact with the slug, uses full XY clearance for travel, and applies the configured clearance to released parts. This option starts checked.

Choose **Toggle cuts** in the **Cutting** toolbar and click a hole or an outside edge to include or exclude the whole contour. Excluded contours are red. Press **Esc** to return to profile selection.

Open **Entry points** in the ribbon and click an outside edge, hole, or slot to set where the torch joins that contour. A second click on the same contour moves its point. Use **Remove point** and click an edge to clear just that contour, or **Clear selected** to clear all points on the selected profiles. Points stay visible and follow profiles when moved, rotated, nested, or copied. The Toolpath Planner applies kerf compensation to these points and chooses its own entries for the other contours. If the selected point leaves too little room for the leads, move or remove it and recalculate.

## Export Mach3 G-code

The canvas marks the sheet origin as **XY 0,0**. It starts at the lower-left corner of the sheet’s bounding box. Click **Origin** in the **Sheet** group, then click the canvas to place it on the nearest millimetre. Right-click while the tool is active to restore the default. G-code coordinates use this point as G54 XY zero, with positive X to the right and positive Y up in plan view.

Open **G-code** in the ribbon to review the active study’s calculated toolpath as a Mach3 plasma program. **Probe limit** defaults to **Z−100 mm** and **Probe feed** to **400 mm/min**, matching the [Fusion sample](example-g-code/huvdetalj-4.tap). Set **Dwell unit** to match Mach3’s G04 setting. The program begins with a Z-only move to **Travel retract**. Check the starting work coordinates and machine Z limits before running the program.

The program keeps the planned cut order, leads, travel waypoints, and high retracts. Click a line in **Program preview** and press **↑** or **↓** to step through the G-code. The canvas highlights the selected motion. After each probe the program uses the measured contact Z and the toolpath’s **Touch calibration** to move directly to **Pierce height**. Turn on **Final retract** to lift straight up after the last torch-off. Its default height is **200 mm** above the last probed sheet surface. With the box unchecked, the program finishes at **Travel retract**.

Every Mach3 export starts in constant velocity mode with `G64`. The setup commands have inline comments. Enable **Exact stop at sharp corners** to use `G61` on straight contour moves ending at a turn of at least **Min. turn angle**, then return to `G64`. The angle defaults to 89°. A lower value includes shallower turns.

Click **Save .tap** to open the system Save dialog. Nest & Cut remembers the last export folder and suggests the next version there, such as `study-a-2.tap`. You can edit the filename and choose a different folder. Recalculate after changing the study or toolpath settings. Check the program in the controller simulator before cutting. [Mach3 programming reference](https://www.machsupport.com/ftp/Docs/Mach3Mill_1.84.pdf)

## Send faces from SolidCraft

Open Nest & Cut and select the study that should receive the parts. In SolidCraft, select one or more faces and choose **File → Send Faces to Nest & Cut**. The command also appears in the **Plugins** group on the **Model** ribbon. Confirm the face selection and run it. Each send adds profiles to the study active when Nest & Cut receives them, so you can keep adding faces to the same tab.

Flat faces are sent directly. Cylindrical and conical faces with circular ends and straight sides unroll at the selected surface’s radius. Full cylindrical walls can also preserve closed holes made by cylindrical bores. The plugin uses the existing seam when it clears the holes and otherwise looks for a straight seam that does. Hole curves are exported as DXF polylines with a 0.005 mm chord target. The unroll adds no material or seam allowance.

To install the SolidCraft plugin, build its ZIP with `bash solidcraft-plugin/build.sh`, then install `target/solidcraft-plugin/selected-faces-dxf.zip` from SolidCraft’s Plugins settings. When SolidCraft asks for the inbox folder, select `$XDG_DATA_HOME/nest-n-cut/inbox` or `~/.local/share/nest-n-cut/inbox` if `XDG_DATA_HOME` is unset. Nest & Cut creates the folder at launch. If you start Nest & Cut with `--inbox DIRECTORY`, grant the plugin that folder instead. See the [SolidCraft plugin guide](https://docs.solidcraft.io/dev/plugins.html) for installation details.

## Import endpoint

While Nest & Cut is running, a local client can send `POST /api/studies/import` to `127.0.0.1:8766` with `Content-Type: application/json`. Use `--port PORT` to select another port.

Send an optional study `name` and a `files` array with 1–64 entries. Each entry has a display `name` and its UTF-8 DXF text in `dxf`. The app accepts up to 8 MiB per request. A successful response is HTTP 202 with the number of parsed `profiles`. The default `target` is `"new_study"`. Use `"target": "active_study"` to append to the active study. If any file fails to parse, the response is HTTP 422 with an `error` message and the batch is discarded.

This sends the supplied sample through the same endpoint a SolidCraft integration can call:

```sh
python3 -c 'import json, pathlib; p = pathlib.Path("example-dxf/example-1-01-Body1-f4.dxf"); print(json.dumps({"name": "SolidCraft import", "files": [{"name": p.stem, "dxf": p.read_text()}]}))' |
  curl --silent --show-error --fail-with-body \
    -H 'Content-Type: application/json' --data-binary @- \
    http://127.0.0.1:8766/api/studies/import
```

### File inbox

The inbox accepts the same JSON batches under unique filenames ending in `.nest.json`. The SolidCraft plugin writes one batch per send with `"target": "active_study"`. Nest & Cut retains each request and writes a sibling `.nest.json.result` with the profile count or import error. Use a new filename for each batch or retry.

## License

Nest & Cut and its original SolidCraft plugin code are available under the [MIT License](LICENSE). Third-party materials and dependencies are subject to their own terms.
