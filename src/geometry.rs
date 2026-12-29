use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use geo::{
    Area, BoundingRect, Coord, Intersects, LineString, MapCoords, Point, Polygon, Rect, Triangle,
    TriangulateEarcut, Validation,
    coordinate_position::{CoordPos, coord_pos_relative_to_ring},
};

mod curves;
pub use curves::{CurveEdge, Segment, cross, dot, left_of, norm};

pub type XY = Coord<f64>;
pub const ORIGIN: XY = XY { x: 0.0, y: 0.0 };
pub const DEFAULT_NOZZLE_DIAMETER: f64 = 12.0;

pub fn xy(x: f64, y: f64) -> XY {
    XY { x, y }
}

pub fn rectangle(a: XY, b: XY) -> Polygon {
    let bounds = Rect::new(a, b);
    bounds.to_polygon()
}

pub fn polygon(points: Vec<XY>) -> Result<Polygon, String> {
    let shape = Polygon::new(LineString::new(points), vec![]);
    shape
        .check_validation()
        .map_err(|error| error.to_string())?;
    if shape.unsigned_area() <= f64::EPSILON {
        return Err("A boundary must enclose a positive area".into());
    }
    Ok(shape)
}

#[derive(Clone, Debug)]
pub struct Outline {
    pub shape: Polygon,
    pub bounds: Rect,
    pub triangles: Vec<Triangle>,
}

impl Outline {
    pub fn new(shape: Polygon) -> Self {
        Self {
            bounds: shape.bounding_rect().expect("nonempty outline"),
            triangles: shape.earcut_triangles(),
            shape,
        }
    }

    pub fn contours(&self) -> impl Iterator<Item = (ProfileContour, &LineString)> {
        std::iter::once((ProfileContour::Outside, self.shape.exterior())).chain(
            self.shape
                .interiors()
                .iter()
                .enumerate()
                .map(|(index, ring)| (ProfileContour::Hole(index), ring)),
        )
    }

    pub fn contour(&self, contour: ProfileContour) -> &LineString {
        match contour {
            ProfileContour::Outside => self.shape.exterior(),
            ProfileContour::Hole(index) => &self.shape.interiors()[index],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ProfileContour {
    Outside,
    Hole(usize),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EntryPoint {
    pub edge: usize,
    pub fraction: f64,
}

impl EntryPoint {
    pub fn point(self, ring: &LineString) -> XY {
        let start = ring.0[self.edge];
        start + (ring.0[self.edge + 1] - start) * self.fraction
    }
}

#[derive(Clone, Debug)]
pub struct Profile {
    pub name: Arc<str>,
    pub outline: Arc<Outline>,
    pub position: XY,
    pub angle: f64,
    curves: Arc<BTreeMap<ProfileContour, Vec<CurveEdge>>>,
    disabled_cuts: BTreeSet<ProfileContour>,
    entries: BTreeMap<ProfileContour, EntryPoint>,
}

impl Profile {
    pub fn new(name: &str, shape: Polygon) -> Self {
        let center = shape.bounding_rect().expect("nonempty profile").center();
        Self {
            name: Arc::from(name),
            outline: Arc::new(Outline::new(shape.map_coords(|point| point - center))),
            position: center,
            angle: 0.0,
            curves: Arc::default(),
            disabled_cuts: BTreeSet::new(),
            entries: BTreeMap::new(),
        }
    }

    pub fn transform(&self, point: XY) -> XY {
        rotate(point, self.angle) + self.position
    }

    pub fn flip_left_right(&mut self) {
        // Reflect locally and negate the angle to mirror across sheet Y through the pivot.
        // Keep contour and edge order so cut settings and entry points retain their indices.
        let shape = self.outline.shape.map_coords(|point| xy(-point.x, point.y));
        self.outline = Arc::new(Outline::new(shape));
        for curve in Arc::make_mut(&mut self.curves).values_mut().flatten() {
            *curve = curve.flip_x();
        }
        self.angle = -self.angle;
    }

    pub fn with_curves(mut self, contours: BTreeMap<ProfileContour, Vec<CurveEdge>>) -> Self {
        self.curves = Arc::new(
            contours
                .into_iter()
                .map(|(key, edges)| {
                    (
                        key,
                        edges
                            .into_iter()
                            .map(|edge| edge.map(|point| point - self.position))
                            .collect(),
                    )
                })
                .collect(),
        );
        self
    }

    pub fn curves(&self, contour: ProfileContour) -> Option<&[CurveEdge]> {
        self.curves.get(&contour).map(Vec::as_slice)
    }

    pub fn local_point(&self, point: XY) -> XY {
        rotate(point - self.position, -self.angle)
    }

    pub fn entries(&self) -> impl Iterator<Item = (ProfileContour, EntryPoint)> + '_ {
        self.entries
            .iter()
            .map(|(&contour, &entry)| (contour, entry))
    }

    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    pub fn set_entry(&mut self, contour: ProfileContour, entry: EntryPoint) -> bool {
        self.entries.insert(contour, entry) != Some(entry)
    }

    pub fn clear_entry(&mut self, contour: ProfileContour) -> bool {
        self.entries.remove(&contour).is_some()
    }

    pub fn clear_entries(&mut self) {
        self.entries.clear();
    }

    pub fn hit(&self, point: XY) -> bool {
        let local = self.local_point(point);
        self.outline.shape.intersects(&Point::from(local))
    }

    pub fn hole_at(&self, point: XY) -> Option<usize> {
        let local = self.local_point(point);
        self.outline
            .shape
            .interiors()
            .iter()
            .position(|ring| coord_pos_relative_to_ring(local, ring) != CoordPos::Outside)
    }

    pub fn cut_enabled(&self, contour: ProfileContour) -> bool {
        !self.disabled_cuts.contains(&contour)
    }

    pub fn has_enabled_cuts(&self) -> bool {
        self.disabled_cuts.len() < 1 + self.outline.shape.interiors().len()
    }

    pub fn toggle_cut(&mut self, contour: ProfileContour) -> bool {
        if self.disabled_cuts.remove(&contour) {
            true
        } else {
            self.disabled_cuts.insert(contour);
            false
        }
    }

    pub fn bounds(&self) -> Rect {
        let bounds = self.outline.bounds;
        let points = corners(bounds).map(|point| self.transform(point));
        bounds_of(&points)
    }
}

pub fn rotate(point: XY, angle: f64) -> XY {
    let (sin, cos) = angle.to_radians().sin_cos();
    xy(cos * point.x - sin * point.y, sin * point.x + cos * point.y)
}

pub fn corners(bounds: Rect) -> [XY; 4] {
    let min = bounds.min();
    let max = bounds.max();
    [min, xy(max.x, min.y), max, xy(min.x, max.y)]
}

pub fn bounds_of(points: &[XY]) -> Rect {
    let mut min = points[0];
    let mut max = min;
    for point in points {
        min = xy(min.x.min(point.x), min.y.min(point.y));
        max = xy(max.x.max(point.x), max.y.max(point.y));
    }
    Rect::new(min, max)
}

pub fn union(a: Rect, b: Rect) -> Rect {
    bounds_of(&[a.min(), a.max(), b.min(), b.max()])
}
