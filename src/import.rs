use std::{collections::HashMap, io::Read};

use dxf::{Drawing, Point, Vector, entities::EntityType, enums::Units};
use geo::{Area, Intersects, Polygon, Relate, Validation};

use crate::geometry::{Profile, XY, polygon, xy};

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
        let path = match &entity.specific {
            Line(line) => {
                if ((line.p2.z - line.p1.z) * scale).abs() > JOIN_TOLERANCE {
                    return Err("LINE is tilted away from the XY plane".into());
                }
                vec![point(&line.p1), point(&line.p2)]
            }
            Arc(arc) => {
                let sign = normal_sign(&arc.normal)?;
                let radius = arc.radius * scale;
                ellipse(
                    point(&arc.center),
                    xy(radius, 0.0),
                    xy(0.0, radius),
                    arc.start_angle.to_radians(),
                    (arc.end_angle - arc.start_angle).to_radians(),
                )?
                .into_iter()
                .map(|p| xy(sign * p.x, p.y))
                .collect()
            }
            Circle(circle) => {
                let sign = normal_sign(&circle.normal)?;
                let radius = circle.radius * scale;
                let center = point(&circle.center);
                ellipse(
                    xy(sign * center.x, center.y),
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
                polyline(points.collect(), line.is_closed())?
                    .into_iter()
                    .map(|p| xy(sign * p.x, p.y))
                    .collect()
            }
            Polyline(line) => {
                if line.flags & 126 != 0 {
                    return Err("Only planar, unfitted 2D POLYLINE entities are supported".into());
                }
                let sign = normal_sign(&line.normal)?;
                let points = line.vertices().map(|v| (point(&v.location), v.bulge));
                polyline(points.collect(), line.is_closed())?
                    .into_iter()
                    .map(|p| xy(sign * p.x, p.y))
                    .collect()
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

        if path.iter().any(|point| {
            !point.x.is_finite()
                || !point.y.is_finite()
                || point.x.abs() > 1e9
                || point.y.abs() > 1e9
        }) {
            return Err("DXF coordinates must be finite and within ±1 billion mm".into());
        }
        paths.push(path);
    }

    let contours = stitch(paths)?;
    let shapes = assemble(contours)?;
    let multiple = shapes.len() > 1;
    Ok(shapes
        .into_iter()
        .enumerate()
        .map(|(index, shape)| {
            let label = if multiple {
                format!("{name} · {}", index + 1)
            } else {
                name.to_owned()
            };
            Profile::new(&label, shape)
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

fn ellipse(center: XY, major: XY, minor: XY, start: f64, sweep: f64) -> Result<Vec<XY>, String> {
    let tau = std::f64::consts::TAU;
    let sweep = if (sweep.abs() - tau).abs() < 1e-9 {
        tau
    } else {
        sweep.rem_euclid(tau)
    };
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

fn polyline(points: Vec<(XY, f64)>, closed: bool) -> Result<Vec<XY>, String> {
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
            let mut arc = sample(radius, sweep, |t| {
                let (sin, cos) = (initial + sweep * t).sin_cos();
                center + xy(radius * cos, radius * sin)
            })?;
            arc.pop();
            path.extend(arc.into_iter().skip(1));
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

fn stitch(mut paths: Vec<Vec<XY>>) -> Result<Vec<Polygon>, String> {
    let mut rings = Vec::new();
    let mut ends = HashMap::<_, Vec<(usize, bool)>>::new();
    for (index, path) in paths.iter_mut().enumerate() {
        path.dedup_by(|a, b| close(*a, *b));
        if path.len() < 2 {
            return Err("DXF contains a zero-length contour segment".into());
        }
        let first = path[0];
        let last = path[path.len() - 1];
        if close(first, last) {
            path.pop();
            rings.push(polygon(std::mem::take(path))?);
        } else {
            ends.entry(bin(first)).or_default().push((index, false));
            ends.entry(bin(last)).or_default().push((index, true));
        }
    }

    for index in 0..paths.len() {
        if paths[index].is_empty() {
            continue;
        }
        let mut path = std::mem::take(&mut paths[index]);
        let first = path[0];
        loop {
            let last = path[path.len() - 1];
            if close(first, last) {
                path.pop();
                rings.push(polygon(path)?);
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
                        paths[next].last()
                    } else {
                        paths[next].first()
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
                next.reverse();
            }
            path.extend(next.into_iter().skip(1));
        }
    }
    if rings.is_empty() {
        return Err("DXF contains no closed XY profiles".into());
    }
    Ok(rings)
}

fn assemble(mut rings: Vec<Polygon>) -> Result<Vec<Polygon>, String> {
    rings.sort_by(|a, b| b.unsigned_area().total_cmp(&a.unsigned_area()));
    let mut parents: Vec<Option<usize>> = vec![None; rings.len()];
    let mut depths = vec![0; rings.len()];
    for inner in 0..rings.len() {
        for outer in 0..inner {
            if rings[outer].exterior().intersects(rings[inner].exterior()) {
                return Err("DXF contours cross or touch one another".into());
            }
            if rings[outer].relate(&rings[inner]).is_contains() {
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
        let holes = rings
            .iter()
            .enumerate()
            .filter(|(child, _)| parents[*child] == Some(index))
            .map(|(_, hole)| hole.exterior().clone())
            .collect();
        let shape = Polygon::new(ring.exterior().clone(), holes);
        shape
            .check_validation()
            .map_err(|error| error.to_string())?;
        profiles.push(shape);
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
        let profiles = assemble(stitch(segments).unwrap()).unwrap();
        assert_eq!(profiles.len(), 2);
        assert_eq!(profiles[0].interiors().len(), 1);
        assert!(!profiles[0].contains(&geo::Point::new(5.0, 5.0)));
        assert!(profiles[1].contains(&geo::Point::new(5.0, 5.0)));
    }
}
