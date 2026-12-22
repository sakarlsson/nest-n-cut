# Mach3 reference files

- [test-part-f360.tap](test-part-f360.tap) is the original Fusion 360 export for a part with a round hole, two straight edges, a circular arc, and a spline.
- [test-part-nest-n-cut.tap](test-part-nest-n-cut.tap) is the corresponding Nest & Cut capture from `Study 2.tap`. Its source is the [SolidCraft DXF](../example-dxf/test-part-solidcraft.dxf). The Fusion and SolidCraft shapes differ slightly.
- [multi-part-nest-n-cut.tap](multi-part-nest-n-cut.tap) is the original `Study 1.tap` capture used to check the reported Mach3 arc error.
- [huvdetalj-4.tap](huvdetalj-4.tap) is the Fusion sample used to establish the default probe limit and feed.

The two Nest & Cut captures predate the change to defer motion mode to Mach3, so they contain `G61`. The tests regenerate the SolidCraft part and compare cutting behavior, arc radii, and contour complexity. The regenerated outside cut must stay within 0.05 mm of the historical Nest & Cut path after alignment on the hole. Entry placement and the number of blocks can vary. The Fusion part is the reference for cutting tactics and block count. The historical captures are test inputs.
