use std::{
    collections::{BTreeMap, HashMap},
    io::Read,
};

use dxf::{Drawing, Point, Vector, entities::EntityType, enums::Units};
use geo::{Area, Intersects, Polygon, Relate, Validation};

use crate::geometry::{CurveEdge, Profile, ProfileContour, Segment, XY, polygon, xy};

const JOIN_TOLERANCE: f64 = 0.001;
const CURVE_TOLERANCE: f64 = 0.025;

pub fn dxf_profiles(name: &str, input: &mut impl Read) -> Result<Vec<Profile>, String> {
    let drawing = Drawing::load(input).map_err(|error| error.to_string())?;
    let scale = mm_per_unit(drawing.header.default_drawing_units);
    let point = |p: &Point| xy(p.x * scale, p.y * scale);
    let mut paths = Vec::new();

    for entity in drawing
        .entities()
        .filter(|entity| !entity.common.is_in_paper_space)
    {
        use EntityType::*;
        let mut curves = Vec::new();
        let points = match &entity.specific {
            Line(line) => {
                if ((line.p2.z - line.p1.z) * scale).abs() > JOIN_TOLERANCE {
                    return Err("LINE is tilted away from the XY plane".into());
                }
                vec![point(&line.p1), point(&line.p2)]
            }
            Arc(arc) => {
                let sign = normal_sign(&arc.normal)?;
                let radius = arc.radius * scale;
                let center = point(&arc.center);
                let sweep = (arc.end_angle - arc.start_angle).to_radians();
                let points = ellipse(
                    center,
                    xy(radius, 0.0),
                    xy(0.0, radius),
                    arc.start_angle.to_radians(),
                    sweep,
                )?;
                curves.push(CurveEdge {
                    start: points[0],
                    movement: Segment::Arc {
                        to: *points.last().unwrap(),
                        center,
                        sweep: ellipse_sweep(sweep).to_degrees(),
                    },
                });
                reflect(points, &mut curves, sign)
            }
            Circle(circle) => {
                let sign = normal_sign(&circle.normal)?;
                let radius = circle.radius * scale;
                let center = point(&circle.center);
                let center = xy(sign * center.x, center.y);
                let east = center + xy(radius, 0.0);
                let west = center - xy(radius, 0.0);
                for (start, to) in [(east, west), (west, east)] {
                    curves.push(CurveEdge {
                        start,
                        movement: Segment::Arc {
                            to,
                            center,
                            sweep: 180.0,
                        },
                    });
                }
                ellipse(
                    center,
                    xy(radius, 0.0),
                    xy(0.0, radius),
                    0.0,
                    std::f64::consts::TAU,
                )?
            }
            Ellipse(curve) => {
                let sign = normal_sign(&curve.normal)?;
                if curve.major_axis.z.abs() * scale > JOIN_TOLERANCE {
                    return Err("ELLIPSE is tilted away from the XY plane".into());
                }
                let major = xy(curve.major_axis.x * scale, curve.major_axis.y * scale);
                let ratio = curve.minor_axis_ratio * sign;
                ellipse(
                    point(&curve.center),
                    major,
                    xy(-major.y * ratio, major.x * ratio),
                    curve.start_parameter,
                    curve.end_parameter - curve.start_parameter,
                )?
            }
            LwPolyline(line) => {
                let sign = normal_sign(&line.extrusion_direction)?;
                let points = line
                    .vertices
                    .iter()
                    .map(|v| (xy(v.x * scale, v.y * scale), v.bulge));
                let points = polyline(points.collect(), line.is_closed(), &mut curves)?;
                reflect(points, &mut curves, sign)
            }
            Polyline(line) => {
                if line.flags & 126 != 0 {
                    return Err("Only planar, unfitted 2D POLYLINE entities are supported".into());
                }
                let sign = normal_sign(&line.normal)?;
                let points = line.vertices().map(|v| (point(&v.location), v.bulge));
                let points = polyline(points.collect(), line.is_closed(), &mut curves)?;
                reflect(points, &mut curves, sign)
            }
            Text(_)
            | MText(_)
            | ModelPoint(_)
            | RotatedDimension(_)
            | RadialDimension(_)
            | DiameterDimension(_)
            | AngularThreePointDimension(_)
            | OrdinateDimension(_) => continue,
            Insert(_) => return Err("Explode DXF block inserts before importing".into()),
            Spline(_) => return Err("Convert DXF splines to polylines before importing".into()),
            _ => return Err("The DXF contains an unsupported drawing entity".into()),
        };

        if points.iter().any(|point| {
            !point.x.is_finite()
                || !point.y.is_finite()
                || point.x.abs() > 1e9
                || point.y.abs() > 1e9
        }) {
            return Err("DXF coordinates must be finite and within ±1 billion mm".into());
        }
        let curves = (!matches!(&entity.specific, EntityType::Ellipse(_))).then_some(curves);
        paths.push(SampledPath::new(points, curves));
    }

    let contours = stitch(paths)?;
    let shapes = assemble(contours)?;
    let multiple = shapes.len() > 1;
    Ok(shapes
        .into_iter()
        .enumerate()
        .map(|(index, (shape, curves))| {
            let label = if multiple {
                format!("{name} · {}", index + 1)
            } else {
                name.to_owned()
            };
            Profile::new(&label, shape).with_curves(curves)
        })
        .collect())
}

fn mm_per_unit(units: Units) -> f64 {
    match units {
        Units::Unitless | Units::Millimeters => 1.0,
        Units::Inches => 25.4,
        Units::Feet => 304.8,
        Units::Miles => 1_609_344.0,
        Units::Centimeters => 10.0,
        Units::Meters => 1_000.0,
        Units::Kilometers => 1e6,
        Units::Microinches => 0.000_025_4,
        Units::Mils => 0.0254,
        Units::Yards => 914.4,
        Units::Angstroms => 1e-7,
        Units::Nanometers => 1e-6,
        Units::Microns => 1e-3,
        Units::Decimeters => 100.0,
        Units::Decameters => 1e4,
        Units::Hectometers => 1e5,
        Units::Gigameters => 1e12,
        Units::AstronomicalUnits => 149_597_870_700_000.0,
        Units::LightYears => 9.460_730_472_580_8e18,
        Units::Parsecs => 3.085_677_581_491_367e19,
        Units::USSurveyFeet => 1_200_000.0 / 3937.0,
        Units::USSurveyInch => 100_000.0 / 3937.0,
        Units::USSurveyYard => 3_600_000.0 / 3937.0,
        Units::USSurveyMile => 6_336_000_000.0 / 3937.0,
    }
}

fn normal_sign(normal: &Vector) -> Result<f64, String> {
    if normal.x.abs() < 1e-8 && normal.y.abs() < 1e-8 && normal.z.is_finite() && normal.z != 0.0 {
        Ok(normal.z.signum())
    } else {
        Err("Only profiles parallel to the DXF XY plane are supported".into())
    }
}

fn reflect(points: Vec<XY>, curves: &mut [CurveEdge], sign: f64) -> Vec<XY> {
    let reflect = |p: XY| xy(sign * p.x, p.y);
    if sign < 0.0 {
        for curve in curves {
            *curve = curve.map(reflect);
            if let Segment::Arc { sweep, .. } = &mut curve.movement {
                *sweep = -*sweep;
            }
        }
    }
    points.into_iter().map(reflect).collect()
}

fn ellipse_sweep(sweep: f64) -> f64 {
    let tau = std::f64::consts::TAU;
    if (sweep.abs() - tau).abs() < 1e-9 {
        tau
    } else {
        sweep.rem_euclid(tau)
    }
}

fn ellipse(center: XY, major: XY, minor: XY, start: f64, sweep: f64) -> Result<Vec<XY>, String> {
    let sweep = ellipse_sweep(sweep);
    let radius = major.x.hypot(major.y).max(minor.x.hypot(minor.y));
    sample(radius, sweep, |fraction| {
        let (sin, cos) = (start + fraction * sweep).sin_cos();
        center + xy(major.x * cos + minor.x * sin, major.y * cos + minor.y * sin)
    })
}

fn sample(radius: f64, sweep: f64, point: impl Fn(f64) -> XY) -> Result<Vec<XY>, String> {
    if !radius.is_finite() || radius <= 0.0 || !sweep.is_finite() || sweep == 0.0 {
        return Err("DXF contains a degenerate arc or ellipse".into());
    }
    let step =
        (2.0 * (1.0 - CURVE_TOLERANCE / radius).clamp(-1.0, 1.0).acos()).min(15_f64.to_radians());
    let count = (sweep.abs() / step).ceil();
    if count > 4096.0 {
        return Err("A DXF curve is too large to tessellate at 0.025 mm tolerance".into());
    }
    let count = count.max(1.0) as u32;
    Ok((0..=count)
        .map(|i| point(f64::from(i) / f64::from(count)))
        .collect())
}

fn polyline(
    points: Vec<(XY, f64)>,
    closed: bool,
    curves: &mut Vec<CurveEdge>,
) -> Result<Vec<XY>, String> {
    if points.len() < 2 {
        return Err("DXF contains a polyline with fewer than two vertices".into());
    }
    let mut path = vec![points[0].0];
    for index in 0..(points.len() - usize::from(!closed)) {
        let (start, bulge) = points[index];
        let end = points[(index + 1) % points.len()].0;
        if bulge.abs() > 1e-10 {
            let chord = end - start;
            let factor = (1.0 / bulge - bulge) / 4.0;
            let center = start
                + xy(
                    chord.x / 2.0 - chord.y * factor,
                    chord.y / 2.0 + chord.x * factor,
                );
            let arm = start - center;
            let initial = arm.y.atan2(arm.x);
            let sweep = 4.0 * bulge.atan();
            let radius = arm.x.hypot(arm.y);
            curves.push(CurveEdge {
                start,
                movement: Segment::Arc {
                    to: end,
                    center,
                    sweep: sweep.to_degrees(),
                },
            });
            let mut arc = sample(radius, sweep, |t| {
                let (sin, cos) = (initial + sweep * t).sin_cos();
                center + xy(radius * cos, radius * sin)
            })?;
            arc.pop();
            path.extend(arc.into_iter().skip(1));
        } else {
            curves.push(CurveEdge::line(start, end));
        }
        path.push(end);
    }
    Ok(path)
}

fn close(a: XY, b: XY) -> bool {
    (a.x - b.x).hypot(a.y - b.y) <= JOIN_TOLERANCE
}

fn bin(p: XY) -> (i64, i64) {
    (
        (p.x / JOIN_TOLERANCE).floor() as i64,
        (p.y / JOIN_TOLERANCE).floor() as i64,
    )
}

#[derive(Default)]
struct SampledPath {
    points: Vec<XY>,
    curves: Option<Vec<CurveEdge>>,
}

impl SampledPath {
    fn new(points: Vec<XY>, mut curves: Option<Vec<CurveEdge>>) -> Self {
        if let Some(curves) = &mut curves
            && curves.is_empty()
        {
            curves.extend(points.windows(2).map(|p| CurveEdge::line(p[0], p[1])));
        }
        Self { points, curves }
    }

    fn closed(mut self) -> Result<ImportedRing, String> {
        self.points.pop();
        Ok(ImportedRing {
            shape: polygon(self.points)?,
            curves: self.curves.unwrap_or_default(),
        })
    }
}

struct ImportedRing {
    shape: Polygon,
    curves: Vec<CurveEdge>,
}

fn stitch(mut paths: Vec<SampledPath>) -> Result<Vec<ImportedRing>, String> {
    let mut rings = Vec::new();
    let mut ends = HashMap::<_, Vec<(usize, bool)>>::new();
    for (index, path) in paths.iter_mut().enumerate() {
        path.points.dedup_by(|a, b| close(*a, *b));
        if path.points.len() < 2 {
            return Err("DXF contains a zero-length contour segment".into());
        }
        let first = path.points[0];
        let last = *path.points.last().unwrap();
        if close(first, last) {
            rings.push(std::mem::take(path).closed()?);
        } else {
            ends.entry(bin(first)).or_default().push((index, false));
            ends.entry(bin(last)).or_default().push((index, true));
        }
    }

    for index in 0..paths.len() {
        if paths[index].points.is_empty() {
            continue;
        }
        let mut path = std::mem::take(&mut paths[index]);
        let first = path.points[0];
        loop {
            let last = *path.points.last().unwrap();
            if close(first, last) {
                rings.push(path.closed()?);
                break;
            }
            let (x, y) = bin(last);
            let mut matches = (-1..=1)
                .flat_map(|dx| (-1..=1).map(move |dy| (x + dx, y + dy)))
                .filter_map(|key| ends.get(&key))
                .flatten()
                .copied()
                .filter(|&(next, reverse)| {
                    let matched = if reverse {
                        paths[next].points.last()
                    } else {
                        paths[next].points.first()
                    };
                    matched.is_some_and(|point| close(*point, last))
                });
            let Some((next, reverse)) = matches.next() else {
                return Err(
                    "DXF contains an open contour. Join its endpoints before importing".into(),
                );
            };
            if matches.next().is_some() {
                return Err("DXF contains a branching or duplicated contour".into());
            }
            let mut next = std::mem::take(&mut paths[next]);
            if reverse {
                next.points.reverse();
                if let Some(curves) = &mut next.curves {
                    curves.reverse();
                    for curve in curves {
                        *curve = curve.reversed();
                    }
                }
            }
            path.points.extend(next.points.into_iter().skip(1));
            match (&mut path.curves, next.curves) {
                (Some(curves), Some(mut next)) => curves.append(&mut next),
                _ => path.curves = None,
            }
        }
    }
    if rings.is_empty() {
        return Err("DXF contains no closed XY profiles".into());
    }
    Ok(rings)
}

type ProfileCurves = BTreeMap<ProfileContour, Vec<CurveEdge>>;

fn assemble(mut rings: Vec<ImportedRing>) -> Result<Vec<(Polygon, ProfileCurves)>, String> {
    rings.sort_by(|a, b| b.shape.unsigned_area().total_cmp(&a.shape.unsigned_area()));
    let mut parents: Vec<Option<usize>> = vec![None; rings.len()];
    let mut depths = vec![0; rings.len()];
    for inner in 0..rings.len() {
        for outer in 0..inner {
            if rings[outer]
                .shape
                .exterior()
                .intersects(rings[inner].shape.exterior())
            {
                return Err("DXF contours cross or touch one another".into());
            }
            if rings[outer].shape.relate(&rings[inner].shape).is_contains() {
                parents[inner] = Some(outer);
                depths[inner] = depths[outer] + 1;
            }
        }
    }
    let mut profiles = Vec::new();
    for (index, ring) in rings
        .iter()
        .enumerate()
        .filter(|(index, _)| depths[*index] % 2 == 0)
    {
        let mut curves = ProfileCurves::new();
        let mut keep_curve = |key, ring: &ImportedRing| {
            if !ring.curves.is_empty() {
                curves.insert(key, ring.curves.clone());
            }
        };
        keep_curve(ProfileContour::Outside, ring);
        let holes = rings
            .iter()
            .enumerate()
            .filter(|(child, _)| parents[*child] == Some(index))
            .enumerate()
            .map(|(hole_index, (_, hole))| {
                keep_curve(ProfileContour::Hole(hole_index), hole);
                hole.shape.exterior().clone()
            })
            .collect();
        let shape = Polygon::new(ring.shape.exterior().clone(), holes);
        shape
            .check_validation()
            .map_err(|error| error.to_string())?;
        profiles.push((shape, curves));
    }
    Ok(profiles)
}

#[cfg(test)]
mod tests {
    use super::*;
    use geo::Contains;

    #[test]
    fn solidcraft_sample_keeps_rounded_edges_and_two_cutouts() {
        let bytes = include_bytes!("../example-dxf/example-1-01-Body1-f4.dxf");
        let profiles = dxf_profiles("Sample", &mut bytes.as_slice()).unwrap();
        assert_eq!(profiles.len(), 1);
        let part = &profiles[0];
        let shape = &part.outline.shape;
        assert_eq!(shape.interiors().len(), 2);
        assert!(shape.exterior().0.len() > 7);
        assert_eq!(part.outline.bounds.width(), 65.0);
        assert_eq!(part.outline.bounds.height(), 46.0);
        assert!(!part.hit(xy(0.0, 0.0)));
        assert!(part.hit(xy(20.0, 0.0)));
        assert!(!part.hit(xy(40.0, 0.0)));
    }

    #[test]
    fn preserves_separate_dxf_arc_and_circle_entities() {
        let dxf = b"0\nSECTION\n2\nENTITIES\n0\nARC\n10\n0\n20\n0\n40\n20\n50\n0\n51\n180\n0\nLINE\n10\n20\n20\n0\n11\n-20\n21\n0\n0\nCIRCLE\n10\n0\n20\n8\n40\n4\n0\nENDSEC\n0\nEOF\n";
        let profiles = dxf_profiles("D", &mut dxf.as_slice()).unwrap();
        let [part] = profiles.as_slice() else {
            panic!("A single D-shaped profile was expected");
        };
        let outside = part.curves(ProfileContour::Outside).unwrap();
        assert_eq!(outside.len(), 2);
        assert!(matches!(
            outside[0].movement,
            Segment::Arc { sweep: 180.0, .. }
        ));
        assert!(matches!(outside[1].movement, Segment::Line { .. }));
        assert_eq!(outside[0].start, outside[1].end());
        let hole = part.curves(ProfileContour::Hole(0)).unwrap();
        assert_eq!(hole.len(), 2);
        assert!(
            hole.iter()
                .all(|edge| matches!(edge.movement, Segment::Arc { sweep: 180.0, .. }))
        );
    }

    #[test]
    fn joins_unordered_segments_and_keeps_islands_as_parts() {
        let segments = vec![
            vec![xy(0.0, 0.0), xy(10.0, 0.0)],
            vec![xy(0.0, 10.0), xy(10.0, 10.0)],
            vec![xy(10.0, 10.0), xy(10.0, 0.0004)],
            vec![xy(0.0, 0.0), xy(0.0, 10.0)],
            vec![
                xy(2.0, 2.0),
                xy(8.0, 2.0),
                xy(8.0, 8.0),
                xy(2.0, 8.0),
                xy(2.0, 2.0),
            ],
            vec![
                xy(4.0, 4.0),
                xy(6.0, 4.0),
                xy(6.0, 6.0),
                xy(4.0, 6.0),
                xy(4.0, 4.0),
            ],
        ];
        let paths = segments
            .into_iter()
            .map(|points| SampledPath::new(points, Some(Vec::new())))
            .collect();
        let profiles = assemble(stitch(paths).unwrap()).unwrap();
        assert_eq!(profiles.len(), 2);
        assert_eq!(profiles[0].0.interiors().len(), 1);
        assert!(!profiles[0].0.contains(&geo::Point::new(5.0, 5.0)));
        assert!(profiles[1].0.contains(&geo::Point::new(5.0, 5.0)));
    }
}
