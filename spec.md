I want to create an application for nesting dxf files and output
g-code for cutting in a plasma.

The application should be written in rust and use the egui ui framwork.

I want to the look and feel to resemble solidcraft.

The application should have tabs for each nesting study.

I should be able to imprt dxf files, but we should also have an api
endpoint so a solidcraft plugin can inject profiles into a new tab.

Each tab should have a canvas whwre we can draw an area within which
profiles should be nested.

We will operate mostly in 2D but for cut visualization we should be
able to orbit around the 2D plane to see the toolpath.

We need a nesting algorithm for automatic placement.

But we should also be able to click and drag, and rotate, the profiles
manually.

We should also be able to select, cut and paste profiles, within a tab
and between tabs.

We can wait with toolpath generation and output until we have the
nesting function in place.

We have an example dxf in example-dxf/ you and I can create more for
testing if needed.

In general I don't want any warning modals, when closing tabs or similar.

We develop on fedora and I can install all tooling we need.

We start with an empty repo here.
