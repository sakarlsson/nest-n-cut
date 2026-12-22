use geo::{Intersects, LineString, Point, Polygon, winding_order::Winding};

use crate::geometry::{CurveEdge, Profile, ProfileContour, Segment, XY, cross, dot, left_of, norm};

pub(super) const TOLERANCE: f64 = 0.0025;
const JOIN_EPSILON: f64 = 1e-6;

/// Return the nominal analytic contour oriented with the waste on its left.
pub(super) fn oriented(part: &Profile, key: ProfileContour) -> Option<Vec<CurveEdge>> {
    let source = part.curves(key)?;
    let forward = part.outline.contour(key).is_ccw() == matches!(key, ProfileContour::Hole(_));
    let edges: Vec<_> = if forward {
        source.to_vec()
    } else {
        source.iter().rev().map(|edge| edge.reversed()).collect()
    };
    Some(edges)
}

pub(super) fn compensated(edges: &[CurveEdge], kerf: f64) -> Option<Vec<CurveEdge>> {
    if edges.is_empty()
        || edges
            .iter()
            .zip(edges.iter().cycle().skip(1))
            .any(|(a, b)| a.length() <= JOIN_EPSILON || norm(a.end() - b.start) > JOIN_EPSILON)
    {
        return None;
    }
    if kerf == 0.0 {
        return Some(edges.to_vec());
    }
    let mut shifted = Vec::with_capacity(edges.len());
    for &edge in edges {
        let shifted_edge = match edge.movement {
            Segment::Line { to } => {
                let shift = left_of(edge.tangent(0.0)) * kerf;
                CurveEdge::line(edge.start + shift, to + shift)
            }
            Segment::Arc { to, center, sweep } => {
                let radius = norm(edge.start - center);
                let new_radius = radius - kerf * sweep.signum();
                if new_radius <= JOIN_EPSILON {
                    return None;
                }
                let scale = new_radius / radius;
                CurveEdge {
                    start: center + (edge.start - center) * scale,
                    movement: Segment::Arc {
                        to: center + (to - center) * scale,
                        center,
                        sweep,
                    },
                }
            }
        };
        shifted.push(shifted_edge);
    }

    let mut joins = vec![None; edges.len()];
    for (index, edge) in edges.iter().enumerate() {
        let next = (index + 1) % edges.len();
        let a = shifted[index].end();
        let b = shifted[next].start;
        if norm(a - b) <= JOIN_EPSILON {
            continue;
        }
        let incoming = edge.tangent(1.0);
        let outgoing = edges[next].tangent(0.0);
        let turn = cross(incoming, outgoing)
            .atan2(dot(incoming, outgoing))
            .to_degrees();
        if turn < 0.0 {
            joins[index] = Some(CurveEdge {
                start: a,
                movement: Segment::Arc {
                    to: b,
                    center: edge.end(),
                    sweep: turn,
                },
            });
        } else if matches!(edge.movement, Segment::Line { .. })
            && matches!(edges[next].movement, Segment::Line { .. })
            && cross(incoming, outgoing).abs() > JOIN_EPSILON
        {
            let at = a + incoming * (cross(b - a, outgoing) / cross(incoming, outgoing));
            shifted[index].movement = Segment::Line { to: at };
            shifted[next].start = at;
        } else {
            // An inward corner involving an arc needs intersection trimming.
            return None;
        }
    }

    if shifted.iter().zip(edges).any(|(edge, original)| {
        matches!(edge.movement, Segment::Line { .. })
            && dot(edge.end() - edge.start, original.tangent(0.0)) <= JOIN_EPSILON
    }) {
        return None;
    }
    Some(
        shifted
            .into_iter()
            .zip(joins)
            .flat_map(|(edge, join)| [Some(edge), join].into_iter().flatten())
            .collect(),
    )
}

pub(super) fn line_string(edges: &[CurveEdge]) -> LineString {
    let start = edges[0].start;
    let mut points = vec![start];
    for edge in edges {
        points.extend(edge.movement.points(edge.start, TOLERANCE));
    }
    *points.last_mut().unwrap() = start;
    LineString::new(points)
}

pub(super) fn nearest(edges: &[CurveEdge], point: XY) -> Option<(usize, f64, f64)> {
    edges
        .iter()
        .enumerate()
        .filter(|(_, edge)| edge.length() > JOIN_EPSILON)
        .map(|(index, edge)| {
            let fraction = edge.closest_fraction(point);
            (index, fraction, norm(edge.point(fraction) - point))
        })
        .min_by(|a, b| a.2.total_cmp(&b.2))
}

pub(super) fn joined(movements: impl Iterator<Item = Segment>) -> Vec<Segment> {
    let mut result = Vec::new();
    for movement in movements {
        if let (
            Some(Segment::Arc {
                to: end,
                center,
                sweep,
            }),
            Segment::Arc {
                to,
                center: next_center,
                sweep: next_sweep,
            },
        ) = (result.last_mut(), movement)
            && norm(*center - next_center) <= JOIN_EPSILON
            && sweep.signum() == next_sweep.signum()
            && (*sweep + next_sweep).abs() <= 360.0 + JOIN_EPSILON
        {
            *end = to;
            *sweep += next_sweep;
        } else {
            result.push(movement);
        }
    }
    result
}

pub(super) fn inside_sheet(edge: CurveEdge, sheet: &Polygon) -> bool {
    let Segment::Arc { center, .. } = edge.movement else {
        return true;
    };
    // Sampled rings check the straight chords. Check each interval of the true
    // arc between intersections with the sheet, including shallow protrusions.
    let radius = norm(edge.start - center);
    let mut breaks = vec![0.0, 1.0];
    for boundary in std::iter::once(sheet.exterior()).chain(sheet.interiors()) {
        for line in boundary.lines() {
            let delta = line.end - line.start;
            let length = norm(delta);
            if length <= JOIN_EPSILON {
                continue;
            }
            let direction = delta / length;
            let along = dot(center - line.start, direction);
            let perpendicular = cross(center - line.start, direction).abs();
            if perpendicular > radius {
                continue;
            }
            let half_chord = ((radius - perpendicular) * (radius + perpendicular)).sqrt();
            for hit in [along - half_chord, along + half_chord] {
                if (0.0..=length).contains(&hit) {
                    let point = line.start + direction * hit;
                    let fraction = edge.closest_fraction(point);
                    if norm(point - edge.point(fraction)) <= JOIN_EPSILON {
                        breaks.push(fraction);
                    }
                }
            }
        }
    }
    breaks.sort_by(f64::total_cmp);
    breaks
        .windows(2)
        .all(|pair| sheet.intersects(&Point::from(edge.point(pair[0].midpoint(pair[1])))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::{polygon, rectangle, xy};

    #[test]
    fn checks_arc_between_chord_endpoints_at_the_stock_edge() {
        let arc = CurveEdge {
            start: xy(1.0, 0.0),
            movement: Segment::Arc {
                to: xy(0.0, 1.0),
                center: xy(0.0, 0.0),
                sweep: 90.0,
            },
        };
        assert!(inside_sheet(arc, &rectangle(xy(-1.0, -1.0), xy(1.0, 1.0))));

        let limit = 2.0_f64.sqrt() - 0.0001;
        let stock = polygon(vec![
            xy(-1.0, -1.0),
            xy(limit + 1.0, -1.0),
            xy(-1.0, limit + 1.0),
        ])
        .unwrap();
        assert!(stock.intersects(&Point::from(arc.start)));
        assert!(stock.intersects(&Point::from(arc.end())));
        assert!(!inside_sheet(arc, &stock));
    }
}
