use geo::{
    Area, BoundingRect, Distance, Euclidean, MapCoords, Polygon, PreparedGeometry, Rect, Relate,
};
use serde::{Deserialize, Serialize};

use crate::geometry::{DEFAULT_NOZZLE_DIAMETER, Outline, Profile, XY, rotate, xy};

const EPSILON: f64 = 1e-7;
const QUARTER_TURNS: [f64; 4] = [0.0, 90.0, 180.0, 270.0];
const EIGHT_ROTATIONS: [f64; 8] = [0.0, 90.0, 180.0, 270.0, 45.0, 135.0, 225.0, 315.0];
pub const MAX_SPACING: f64 = 1e6;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Algorithm {
    #[default]
    BottomLeft,
    EdgeGuided,
}

impl Algorithm {
    pub fn label(self) -> &'static str {
        match self {
            Self::BottomLeft => "Bottom-left grid",
            Self::EdgeGuided => "Edge-guided",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::BottomLeft => {
                "Quarter-turn rotations and a millimetre grid. Keeps cutouts clear."
            }
            Self::EdgeGuided => "Tries 45° rotations and samples from sheet and profile edges.",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct NestSettings {
    pub algorithm: Algorithm,
    pub gap: f64,
    pub margin: f64,
}

impl Default for NestSettings {
    fn default() -> Self {
        Self {
            algorithm: Algorithm::BottomLeft,
            gap: DEFAULT_NOZZLE_DIAMETER,
            margin: DEFAULT_NOZZLE_DIAMETER / 2.0,
        }
    }
}

pub struct NestResult {
    pub profiles: Vec<Profile>,
    pub placed: usize,
}

struct Footprint {
    shape: Polygon,
    bounds: Rect,
}

impl Footprint {
    fn new(shape: Polygon) -> Self {
        let bounds = shape.bounding_rect().expect("nonempty outline");
        Self { shape, bounds }
    }
}

pub fn nest(sheet: &Outline, mut profiles: Vec<Profile>, settings: NestSettings) -> NestResult {
    let NestSettings {
        algorithm,
        gap,
        margin,
    } = settings;
    let rotations: &[f64] = match algorithm {
        Algorithm::BottomLeft => &QUARTER_TURNS,
        Algorithm::EdgeGuided => &EIGHT_ROTATIONS,
    };
    let mut order: Vec<_> = (0..profiles.len()).collect();
    order.sort_by(|&a, &b| {
        let area = |index: usize| profiles[index].outline.shape.unsigned_area();
        area(b).total_cmp(&area(a))
    });

    let mut placed = Vec::<Footprint>::new();
    let mut overflow = sheet.bounds.min().y;
    let rectangular = sheet.shape.exterior().0.len() == 5
        && sheet.shape.unsigned_area() == sheet.bounds.width() * sheet.bounds.height();
    let boundary = (!rectangular).then(|| PreparedGeometry::from(&sheet.shape));

    for index in order {
        let profile = &mut profiles[index];
        let mut best = None::<(XY, f64, Footprint)>;
        for &angle in rotations {
            let rotate_point = |point| rotate(point, angle);
            let shape = match algorithm {
                Algorithm::BottomLeft => Polygon::new(
                    profile.outline.shape.exterior().map_coords(rotate_point),
                    vec![],
                ),
                Algorithm::EdgeGuided => profile.outline.shape.map_coords(rotate_point),
            };
            let rotated = Footprint::new(shape);
            let (xs, ys) = candidate_axes(sheet, &placed, &rotated, settings);
            let corners = ys
                .into_iter()
                .flat_map(|y| xs.iter().map(move |&x| xy(x, y)));
            for corner in corners {
                if let Some((previous, _, _)) = &best {
                    if corner.y > previous.y + EPSILON {
                        break;
                    }
                    if (corner.y - previous.y).abs() <= EPSILON && corner.x >= previous.x - EPSILON
                    {
                        continue;
                    }
                }
                let offset = corner - rotated.bounds.min();
                let bounds = Rect::new(corner, rotated.bounds.max() + offset);
                let mut nearby = placed
                    .iter()
                    .filter(|other| !separated(bounds, other.bounds, gap));
                let shape = rotated.shape.map_coords(|point| point + offset);

                if let Some(boundary) = &boundary
                    && (!boundary.relate(&shape).is_covers()
                        || (margin > 0.0
                            && Euclidean.distance(sheet.shape.exterior(), shape.exterior())
                                + EPSILON
                                < margin))
                {
                    continue;
                }
                if nearby.any(|other| {
                    if gap > 0.0 {
                        Euclidean.distance(&shape, &other.shape) + EPSILON < gap
                    } else {
                        let relation = shape.relate(&other.shape);
                        !relation.is_disjoint() && !relation.is_touches()
                    }
                }) {
                    continue;
                }

                best = Some((corner, angle, Footprint { shape, bounds }));
                profile.position = offset;
                break;
            }
        }
        if let Some((_, angle, footprint)) = best {
            profile.angle = angle;
            placed.push(footprint);
        } else {
            // Park unfitted parts clear of the sheet and of one another.
            let offset = xy(sheet.bounds.max().x + gap.max(10.0), overflow);
            profile.angle = 0.0;
            profile.position = offset - profile.outline.bounds.min();
            overflow += profile.outline.bounds.height() + gap.max(5.0);
        }
    }

    NestResult {
        profiles,
        placed: placed.len(),
    }
}

fn separated(a: Rect, b: Rect, gap: f64) -> bool {
    a.max().x + gap <= b.min().x + EPSILON
        || b.max().x + gap <= a.min().x + EPSILON
        || a.max().y + gap <= b.min().y + EPSILON
        || b.max().y + gap <= a.min().y + EPSILON
}

fn candidate_axes(
    sheet: &Outline,
    placed: &[Footprint],
    part: &Footprint,
    settings: NestSettings,
) -> (Vec<f64>, Vec<f64>) {
    let NestSettings {
        algorithm,
        gap,
        margin,
    } = settings;
    let min = sheet.bounds.min() + xy(margin, margin);
    let dimensions = xy(part.bounds.width(), part.bounds.height());
    let max = sheet.bounds.max() - xy(margin, margin) - dimensions;
    if max.x + EPSILON < min.x || max.y + EPSILON < min.y {
        return (Vec::new(), Vec::new());
    }

    let mut xs = vec![min.x];
    let mut ys = vec![min.y];
    for other in placed {
        xs.push(other.bounds.max().x + gap);
        ys.push(other.bounds.max().y + gap);
    }
    match algorithm {
        Algorithm::BottomLeft => {
            let width = sheet.bounds.width() - 2.0 * margin;
            let size = max - min;
            // Keep the old 2–5 mm pitch on normal stock and bound the grid on very large sheets.
            let step = (width / 100.0)
                .clamp(2.0, 5.0)
                .max(size.x.max(size.y) / 240.0);
            xs.extend((1..=(size.x / step) as u32).map(|i| min.x + f64::from(i) * step));
            ys.extend((1..=(size.y / step) as u32).map(|i| min.y + f64::from(i) * step));
        }
        Algorithm::EdgeGuided => {
            xs.push(max.x);
            ys.push(max.y);
            for point in &sheet.shape.exterior().0 {
                xs.extend([point.x + margin, point.x - margin - dimensions.x]);
                ys.extend([point.y + margin, point.y - margin - dimensions.y]);
            }
            for other in placed {
                xs.extend([
                    other.bounds.min().x,
                    other.bounds.min().x - gap - dimensions.x,
                ]);
                ys.extend([
                    other.bounds.min().y,
                    other.bounds.min().y - gap - dimensions.y,
                ]);
                for hole in other.shape.interiors() {
                    if let Some(bounds) = hole.bounding_rect() {
                        xs.push(bounds.min().x + gap);
                        ys.push(bounds.min().y + gap);
                    }
                }
            }

            // Sample between edge-aligned placements for concave and sloped boundaries.
            for step in 1..24 {
                let fraction = f64::from(step) / 24.0;
                xs.push(min.x + (max.x - min.x) * fraction);
                ys.push(min.y + (max.y - min.y) * fraction);
            }
        }
    }
    for (axis, low, high) in [(&mut xs, min.x, max.x), (&mut ys, min.y, max.y)] {
        axis.retain(|&position| position >= low - EPSILON && position <= high + EPSILON);
        axis.sort_by(f64::total_cmp);
        axis.dedup_by(|a, b| (*a - *b).abs() < EPSILON);
    }
    (xs, ys)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::{ORIGIN, polygon, rectangle};

    fn footprint(profile: &Profile) -> Polygon {
        profile
            .outline
            .shape
            .map_coords(|point| profile.transform(point))
    }

    #[test]
    fn rotates_to_fit_with_margin_and_parks_excess_parts() {
        let sheet = Outline::new(rectangle(ORIGIN, xy(35.0, 75.0)));
        let bar = Profile::new("Bar", rectangle(ORIGIN, xy(60.0, 20.0)));
        let result = nest(&sheet, vec![bar.clone(), bar], NestSettings::default());
        assert_eq!(result.placed, 1);
        assert_eq!(result.profiles[0].angle, 90.0);
        let placed = footprint(&result.profiles[0]);
        assert!(sheet.shape.relate(&placed).is_covers());
        assert!(Euclidean.distance(sheet.shape.exterior(), placed.exterior()) >= 6.0 - EPSILON);
        assert!(result.profiles[1].bounds().min().x > sheet.bounds.max().x);
    }

    #[test]
    fn respects_a_concave_boundary_and_part_clearance() {
        let sheet = Outline::new(
            polygon(vec![
                ORIGIN,
                xy(80.0, 0.0),
                xy(80.0, 30.0),
                xy(30.0, 30.0),
                xy(30.0, 80.0),
                xy(0.0, 80.0),
            ])
            .unwrap(),
        );
        let bar = Profile::new("Bar", rectangle(ORIGIN, xy(45.0, 20.0)));
        let result = nest(
            &sheet,
            vec![bar.clone(), bar],
            NestSettings {
                gap: 3.0,
                margin: 2.0,
                ..Default::default()
            },
        );
        assert_eq!(result.placed, 2);
        let a = footprint(&result.profiles[0]);
        let b = footprint(&result.profiles[1]);
        assert!(sheet.shape.relate(&a).is_covers());
        assert!(sheet.shape.relate(&b).is_covers());
        assert!(Euclidean.distance(&a, &b) >= 3.0 - EPSILON);
    }

    #[test]
    fn bottom_left_grid_matches_the_python_layout_on_a_sloped_sheet() {
        let sheet = Outline::new(polygon(vec![ORIGIN, xy(90.0, 0.0), xy(45.0, 60.0)]).unwrap());
        let bar = Profile::new("Bar", rectangle(ORIGIN, xy(28.0, 16.0)));
        let result = nest(
            &sheet,
            vec![bar],
            NestSettings {
                margin: 0.0,
                ..Default::default()
            },
        );

        // geometry.nest in the former app placed this at bounds (12, 0, 40, 16).
        assert_eq!(result.placed, 1);
        assert_eq!(result.profiles[0].angle, 0.0);
        assert_eq!(
            result.profiles[0].bounds(),
            Rect::new(xy(12.0, 0.0), xy(40.0, 16.0))
        );
    }

    #[test]
    fn only_edge_guided_uses_diagonal_rotations_and_cutouts() {
        let sheet = Outline::new(rectangle(ORIGIN, xy(60.0, 60.0)));
        let bar = Profile::new("Bar", rectangle(ORIGIN, xy(73.0, 5.0)));
        let classic = NestSettings {
            gap: 1.0,
            margin: 0.0,
            ..Default::default()
        };
        let edge_guided = NestSettings {
            algorithm: Algorithm::EdgeGuided,
            ..classic
        };
        assert_eq!(nest(&sheet, vec![bar.clone()], classic).placed, 0);
        let diagonal = nest(&sheet, vec![bar], edge_guided);
        assert_eq!(diagonal.placed, 1);
        assert_eq!(diagonal.profiles[0].angle, 45.0);

        let hole = rectangle(xy(10.0, 10.0), xy(50.0, 50.0)).exterior().clone();
        let frame = Profile::new(
            "Frame",
            Polygon::new(sheet.shape.exterior().clone(), vec![hole]),
        );
        let insert = Profile::new("Insert", rectangle(ORIGIN, xy(20.0, 20.0)));
        assert_eq!(
            nest(&sheet, vec![frame.clone(), insert.clone()], classic).placed,
            1
        );
        let result = nest(&sheet, vec![frame, insert], edge_guided);
        assert_eq!(result.placed, 2);
        let frame = footprint(&result.profiles[0]);
        let insert = footprint(&result.profiles[1]);
        assert!(Euclidean.distance(&frame, &insert) >= edge_guided.gap - EPSILON);
    }
}
