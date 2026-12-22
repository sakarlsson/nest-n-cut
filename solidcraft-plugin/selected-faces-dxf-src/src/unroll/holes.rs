use std::{collections::BTreeMap, f64::consts::TAU};

use serde_json::Value;

use super::{LENGTH_TOLERANCE, edge_faces, near, norm, point, polylines, station};

// The analytic development preserves lengths on the surface. The curved
// cutouts are written as polylines with this chord target in the flat pattern.
const CHORD: f64 = 0.005;
const MAX_DEPTH: usize = 10;
const BAD_WALL: &str = "unroll with holes needs a full cylindrical wall with circular ends and closed cutouts from cylindrical bores";
const BAD_BORE: &str = "could not verify a closed cylindrical bore against the selected wall";

type Vec3 = [f64; 3];
type Flat = [f64; 2];

struct Cylinder {
    origin: Vec3,
    axis: Vec3,
    radius: f64,
}

impl Cylinder {
    fn read(value: &Value, error: &'static str) -> Result<Self, &'static str> {
        let origin = point(&value["origin"]).ok_or(error)?;
        let axis = unit(point(&value["axis"]).ok_or(error)?).ok_or(error)?;
        let radius = value["radius"]
            .as_f64()
            .filter(|r| *r > LENGTH_TOLERANCE)
            .ok_or(error)?;
        Ok(Self {
            origin,
            axis,
            radius,
        })
    }

    fn station(&self, p: Vec3) -> (f64, Vec3) {
        station(p, self.origin, self.axis)
    }
}

struct BoreEdge {
    start: Vec3,
    mid: Vec3,
    end: Vec3,
    length: f64,
}

pub(crate) fn profile(face: &Value, edges: &Value, faces: &Value) -> Result<String, &'static str> {
    let wall = Cylinder::read(&face["cylinder"], BAD_WALL)?;
    let name = face["name"].as_str().ok_or(BAD_WALL)?;
    let seam_count = face["seam_edges"]
        .as_u64()
        .filter(|count| *count > 0)
        .ok_or(BAD_WALL)?;
    let mut seams: Vec<(Vec3, f64, f64)> = Vec::new();
    let mut rim_heights = Vec::new();
    let mut bores = BTreeMap::<(&str, bool), (Cylinder, Vec<BoreEdge>)>::new();
    let circumference = TAU * wall.radius;
    for edge in edges["edges"].as_array().ok_or(BAD_WALL)? {
        let Some(edge_name) = edge["name"].as_str() else {
            continue;
        };
        let mut incident = edge_faces(edge_name);
        let first = incident.next().ok_or(BAD_WALL)?;
        let second = incident.next();
        if first != name && second != Some(name) {
            continue;
        }
        let start = point(&edge["start"]).ok_or(BAD_WALL)?;
        let end = point(&edge["end"]).ok_or(BAD_WALL)?;
        let mid = point(&edge["mid"]).ok_or(BAD_WALL)?;
        let length = edge["length"].as_f64().ok_or(BAD_WALL)?;
        let (height, radial) = wall.station(start);
        let (end_height, end_radial) = wall.station(end);
        let (mid_height, mid_radial) = wall.station(mid);
        if [radial, mid_radial, end_radial]
            .iter()
            .any(|r| !near(norm(*r), wall.radius))
        {
            return Err(BAD_WALL);
        }
        let closed = norm(sub(start, end)) <= LENGTH_TOLERANCE;
        if closed && near(length, circumference) && near(height, mid_height) {
            rim_heights.push(height);
        } else if second.is_none() && near(length, (height - end_height).abs()) {
            seams.push((radial, height.min(end_height), height.max(end_height)));
        } else {
            let neighbour = if first == name {
                second.ok_or(BAD_WALL)?
            } else {
                first
            };
            let bore_face = faces["faces"]
                .as_array()
                .ok_or(BAD_WALL)?
                .iter()
                .find(|f| f["name"].as_str() == Some(neighbour))
                .ok_or(BAD_BORE)?;
            let bore = Cylinder::read(&bore_face["cylinder"], BAD_BORE)?;
            let branch = dot(mid_radial, bore.axis);
            if branch.abs() <= LENGTH_TOLERANCE {
                return Err(BAD_BORE);
            }
            bores
                .entry((neighbour, branch > 0.0))
                .or_insert_with(|| (bore, Vec::new()))
                .1
                .push(BoreEdge {
                    start,
                    mid,
                    end,
                    length,
                });
        }
    }
    rim_heights.sort_by(f64::total_cmp);
    let &[low, high] = rim_heights.as_slice() else {
        return Err(BAD_WALL);
    };
    let &(radial, _, _) = seams.first().ok_or(BAD_WALL)?;
    seams.sort_by(|a, b| a.1.total_cmp(&b.1));
    if seams.len() as u64 != seam_count
        || !near(seams[0].1, low)
        || !near(seams[seams.len() - 1].2, high)
        || high - low <= LENGTH_TOLERANCE
        || seams
            .iter()
            .any(|&(r, _, _)| norm(sub(r, radial)) > LENGTH_TOLERANCE)
        || seams.windows(2).any(|s| s[0].2 > s[1].1 + LENGTH_TOLERANCE)
        || bores.is_empty()
    {
        return Err(BAD_WALL);
    }
    let across = unit(radial).ok_or(BAD_WALL)?;
    let around = cross(wall.axis, across);
    let flatten = |p| {
        let (height, radial) = wall.station(p);
        [
            dot(radial, around).atan2(dot(radial, across)) * wall.radius,
            height - low,
        ]
    };
    let mut holes = Vec::with_capacity(bores.len());
    let mut edge_total = 0.0;
    for (bore, fragments) in bores.values() {
        let curve = BoreCurve::new(&wall, bore, fragments[0].start)?;
        let endpoints: Vec<_> = fragments
            .iter()
            .flat_map(|edge| [edge.start, edge.end])
            .collect();
        if endpoints.iter().any(|&p| {
            endpoints
                .iter()
                .filter(|&&other| norm(sub(p, other)) <= 0.001)
                .count()
                != 2
        }) {
            return Err(BAD_BORE);
        }
        for edge in fragments {
            for point in [edge.start, edge.mid, edge.end] {
                curve.check_point(point)?;
            }
        }
        let length = fragments.iter().map(|edge| edge.length).sum();
        let positions = flatten_curve(&curve, &flatten, circumference, length)?;
        if positions
            .iter()
            .any(|p| p[1] <= CHORD || p[1] >= high - low - CHORD)
        {
            return Err(BAD_BORE);
        }
        edge_total += length;
        holes.push(positions);
    }
    let area =
        circumference * (high - low) - holes.iter().map(|hole| polygon_area(hole)).sum::<f64>();
    let kernel_area = face["area"].as_f64().ok_or(BAD_WALL)?;
    if (kernel_area - area).abs() > edge_total * CHORD + kernel_area.abs() * 1e-6 {
        return Err("unrolled cutout area did not match the selected cylindrical face");
    }
    let seam = choose_seam(&holes, circumference)?;
    let mut cutouts = Vec::with_capacity(holes.len());
    for hole in holes {
        let offset = (hole[0][0] - seam).div_euclid(circumference) * circumference + seam;
        let mut vertices = Vec::with_capacity(hole.len());
        for [x, y] in hole {
            let x = x - offset;
            if x <= CHORD || x >= circumference - CHORD {
                return Err("no straight seam clears every hole on this cylinder");
            }
            vertices.push((x, y, 0.0));
        }
        cutouts.push(vertices);
    }
    Ok(polylines(
        &[
            (0.0, 0.0, 0.0),
            (circumference, 0.0, 0.0),
            (circumference, high - low, 0.0),
            (0.0, high - low, 0.0),
        ],
        &cutouts,
    ))
}

struct BoreCurve<'a> {
    wall: &'a Cylinder,
    bore: &'a Cylinder,
    x: Vec3,
    y: Vec3,
    across: Vec3,
    branch: f64,
}

impl<'a> BoreCurve<'a> {
    fn new(wall: &'a Cylinder, bore: &'a Cylinder, start: Vec3) -> Result<Self, &'static str> {
        let (_, radial) = bore.station(start);
        let (_, wall_radial) = wall.station(start);
        let x = unit(radial).ok_or(BAD_BORE)?;
        let across = sub(bore.axis, scale(wall.axis, dot(wall.axis, bore.axis)));
        let branch = dot(wall_radial, across);
        if branch.abs() <= LENGTH_TOLERANCE || !near(norm(radial), bore.radius) {
            return Err(BAD_BORE);
        }
        Ok(Self {
            wall,
            bore,
            x,
            y: cross(bore.axis, x),
            across,
            branch: branch.signum(),
        })
    }

    fn check_point(&self, point: Vec3) -> Result<(), &'static str> {
        let (_, radial) = self.bore.station(point);
        let angle = dot(radial, self.y).atan2(dot(radial, self.x));
        if norm(sub(self.at(angle)?, point)) > 0.001 {
            return Err(BAD_BORE);
        }
        Ok(())
    }

    fn at(&self, angle: f64) -> Result<Vec3, &'static str> {
        let (sin, cos) = angle.sin_cos();
        let p = add(
            self.bore.origin,
            scale(
                add(scale(self.x, cos), scale(self.y, sin)),
                self.bore.radius,
            ),
        );
        let (_, radial) = self.wall.station(p);
        let a = dot(self.across, self.across);
        let b = dot(radial, self.across);
        let c = dot(radial, radial) - self.wall.radius * self.wall.radius;
        let discriminant = b * b - a * c;
        if discriminant <= LENGTH_TOLERANCE * LENGTH_TOLERANCE {
            return Err(BAD_BORE);
        }
        Ok(add(
            p,
            scale(self.bore.axis, (-b + self.branch * discriminant.sqrt()) / a),
        ))
    }
}

fn flatten_curve(
    curve: &BoreCurve<'_>,
    flatten: &impl Fn(Vec3) -> Flat,
    period: f64,
    expected_length: f64,
) -> Result<Vec<Flat>, &'static str> {
    let mut points = Vec::new();
    let mut previous = curve.at(0.0)?;
    let mut flat = flatten(previous);
    points.push(flat);
    let mut length = 0.0;
    // Seed with angular intervals before checking their chord error.
    for i in 0..16 {
        let a = i as f64 * TAU / 16.0;
        let b = (i + 1) as f64 * TAU / 16.0;
        let next = curve.at(b)?;
        let end = lift(flatten(next), flat[0], period);
        let mut stack = vec![(a, b, previous, next, flat, end, 0)];
        while let Some((a, b, p, q, start, end, depth)) = stack.pop() {
            let m = (a + b) * 0.5;
            let midpoint = curve.at(m)?;
            let flat_midpoint = lift(flatten(midpoint), (start[0] + end[0]) * 0.5, period);
            let error = distance_to_segment(flat_midpoint, start, end);
            if error <= CHORD && (end[0] - start[0]).abs() < period / 8.0 {
                points.push(end);
                length += norm(sub(midpoint, p)) + norm(sub(q, midpoint));
            } else if depth < MAX_DEPTH {
                stack.push((m, b, midpoint, q, flat_midpoint, end, depth + 1));
                stack.push((a, m, p, midpoint, start, flat_midpoint, depth + 1));
            } else {
                return Err("could not resolve a hole contour to the DXF chord tolerance");
            }
        }
        previous = next;
        flat = end;
    }
    let start = points[0];
    if (flat[0] - start[0]).hypot(flat[1] - start[1]) > LENGTH_TOLERANCE
        || (length - expected_length).abs() > (expected_length * 0.002).max(CHORD)
    {
        return Err(BAD_BORE);
    }
    points.pop();
    Ok(points)
}

fn lift([x, y]: Flat, reference: f64, period: f64) -> Flat {
    [x + ((reference - x) / period).round() * period, y]
}

fn distance_to_segment(p: Flat, a: Flat, b: Flat) -> f64 {
    let delta = [b[0] - a[0], b[1] - a[1]];
    let offset = [p[0] - a[0], p[1] - a[1]];
    let squared = delta[0] * delta[0] + delta[1] * delta[1];
    let t = if squared > 0.0 {
        ((offset[0] * delta[0] + offset[1] * delta[1]) / squared).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (offset[0] - t * delta[0]).hypot(offset[1] - t * delta[1])
}

fn polygon_area(points: &[Flat]) -> f64 {
    let origin = points[0];
    points[1..]
        .windows(2)
        .map(|p| {
            (p[0][0] - origin[0]) * (p[1][1] - origin[1])
                - (p[0][1] - origin[1]) * (p[1][0] - origin[0])
        })
        .sum::<f64>()
        .abs()
        * 0.5
}

fn choose_seam(holes: &[Vec<Flat>], period: f64) -> Result<f64, &'static str> {
    let ranges: Vec<_> = holes
        .iter()
        .map(|hole| {
            hole.iter()
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), point| {
                    (low.min(point[0]), high.max(point[0]))
                })
        })
        .collect();
    let clear = |seam: f64| {
        ranges
            .iter()
            .all(|&(low, high)| (seam - low + CHORD).rem_euclid(period) > high - low + 2.0 * CHORD)
    };
    if clear(0.0) {
        return Ok(0.0);
    }
    let mut limits: Vec<_> = ranges
        .iter()
        .flat_map(|&(low, high)| [low.rem_euclid(period), high.rem_euclid(period)])
        .collect();
    limits.sort_by(f64::total_cmp);
    limits.push(limits[0] + period);
    limits
        .windows(2)
        .filter_map(|gap| {
            let seam = (gap[0] + gap[1]) * 0.5;
            clear(seam).then_some((gap[1] - gap[0], seam.rem_euclid(period)))
        })
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, seam)| seam)
        .ok_or("no straight seam clears every hole on this cylinder")
}

fn add(a: Vec3, b: Vec3) -> Vec3 {
    std::array::from_fn(|i| a[i] + b[i])
}
fn sub(a: Vec3, b: Vec3) -> Vec3 {
    std::array::from_fn(|i| a[i] - b[i])
}
fn scale(v: Vec3, factor: f64) -> Vec3 {
    v.map(|c| c * factor)
}
fn dot(a: Vec3, b: Vec3) -> f64 {
    a.into_iter().zip(b).map(|(a, b)| a * b).sum()
}
fn cross(a: Vec3, b: Vec3) -> Vec3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn unit(v: Vec3) -> Option<Vec3> {
    let len = norm(v);
    (len > LENGTH_TOLERANCE).then(|| scale(v, len.recip()))
}
