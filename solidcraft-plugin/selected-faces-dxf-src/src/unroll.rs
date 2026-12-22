mod holes;

pub(super) use holes::profile as perforated_profile;

use std::f64::consts::TAU;

use serde_json::Value;

// Model coordinates and these tolerances are in millimetres.
const LENGTH_TOLERANCE: f64 = 1e-5;
const ANGLE_TOLERANCE: f64 = 1e-8;

pub(super) fn profile(face: &Value, edges: &Value) -> Result<String, &'static str> {
    let unsupported = "exact unroll needs one boundary with circular ends and straight sides; holes and other trims are unsupported";
    let name = face["name"].as_str().ok_or(unsupported)?;
    let seam = match face["seam_edges"].as_u64() {
        Some(1) => true,
        Some(0) => false,
        _ => return Err(unsupported),
    };
    let topology = face["edge_curves"].as_array().ok_or(unsupported)?;
    let sides = if seam { 1 } else { 2 };
    let mut line_count = 0;
    let mut round_count = 0;
    for curve in topology {
        let count = curve["count"].as_u64().ok_or(unsupported)?;
        match curve["curve"].as_str() {
            Some("line") => line_count += count,
            Some("circle") => round_count += count,
            _ => return Err(unsupported),
        }
    }
    if face["loops"].as_u64() != Some(1)
        || face["edges"].as_u64() != Some(line_count + round_count)
        || line_count != sides
        || !(1..=2).contains(&round_count)
    {
        return Err(unsupported);
    }

    let (origin, axis, cylinder_radius, half_angle) =
        if let Some(radius) = face["cylinder"]["radius"].as_f64() {
            (
                &face["cylinder"]["origin"],
                &face["cylinder"]["axis"],
                Some(radius),
                0.0,
            )
        } else {
            let angle = face["cone"]["half_angle_deg"]
                .as_f64()
                .ok_or(unsupported)?
                .to_radians();
            if !(ANGLE_TOLERANCE..TAU / 4.0).contains(&angle) {
                return Err(unsupported);
            }
            (&face["cone"]["apex"], &face["cone"]["axis"], None, angle)
        };
    let origin = point(origin).ok_or(unsupported)?;
    let axis = point(axis).ok_or(unsupported)?;
    let axis_length = norm(axis);
    if axis_length <= ANGLE_TOLERANCE {
        return Err(unsupported);
    }
    let axis = axis.map(|component| component / axis_length);
    let radius_at = |height: f64| cylinder_radius.unwrap_or(height * half_angle.tan());

    let mut rims = Vec::new();
    let mut generators = Vec::new();
    for edge in edges["edges"].as_array().ok_or(unsupported)? {
        if !edge["name"]
            .as_str()
            .is_some_and(|edge_name| edge_faces(edge_name).any(|part| part == name))
        {
            continue;
        }
        let length = edge["length"]
            .as_f64()
            .filter(|length| *length > 0.0)
            .ok_or(unsupported)?;
        let stations = [&edge["start"], &edge["mid"], &edge["end"]]
            .map(|value| point(value).map(|p| station(p, origin, axis)));
        let [Some(start), Some(mid), Some(end)] = stations else {
            return Err(unsupported);
        };
        if [start, mid, end]
            .iter()
            .any(|&(height, radial)| !near(norm(radial), radius_at(height)))
        {
            return Err(unsupported);
        }
        if near(start.0, end.0) && near(start.0, mid.0) {
            let radius = radius_at(start.0);
            if radius <= LENGTH_TOLERANCE {
                return Err(unsupported);
            }
            rims.push((start.0, length / radius));
        } else {
            let slant = (start.0 - end.0).abs() / half_angle.cos();
            if !near(slant, length)
                || !near(
                    slant,
                    (start.0 - mid.0).abs() / half_angle.cos()
                        + (end.0 - mid.0).abs() / half_angle.cos(),
                )
            {
                return Err(unsupported);
            }
            generators.push([start.0.min(end.0), start.0.max(end.0)]);
        }
    }
    if rims.len() as u64 != round_count || generators.len() as u64 != sides {
        return Err(unsupported);
    }
    let [low, high] = generators[0];
    if generators
        .iter()
        .any(|&[a, b]| !near(a, low) || !near(b, high))
    {
        return Err(unsupported);
    }
    let near_low = rims
        .iter()
        .filter(|&&(height, _)| near(height, low))
        .count();
    let near_high = rims
        .iter()
        .filter(|&&(height, _)| near(height, high))
        .count();
    let has_tip = cylinder_radius.is_none() && near(low, 0.0);
    if near_high != 1 || near_low != usize::from(!has_tip) || high - low <= LENGTH_TOLERANCE {
        return Err(unsupported);
    }
    // The area independently checks the sweep, including which arc a trim encloses.
    let slant = (high - low) / half_angle.cos();
    let area = face["area"].as_f64().ok_or(unsupported)?;
    let sweep = if seam {
        TAU
    } else {
        2.0 * area / (slant * (radius_at(low) + radius_at(high)))
    };
    let expected_area = 0.5 * sweep * slant * (radius_at(low) + radius_at(high));
    if !(ANGLE_TOLERANCE..=TAU).contains(&sweep)
        || (area - expected_area).abs() > 1e-6 * expected_area.max(1.0)
        || rims
            .iter()
            .any(|&(_, rim_sweep)| (rim_sweep - sweep).abs() > 1e-6)
    {
        return Err(unsupported);
    }
    if let Some(radius) = cylinder_radius {
        Ok(polyline(&[
            (0.0, 0.0, 0.0),
            (radius * sweep, 0.0, 0.0),
            (radius * sweep, slant, 0.0),
            (0.0, slant, 0.0),
        ]))
    } else {
        Ok(sector(
            if has_tip { 0.0 } else { low / half_angle.cos() },
            high / half_angle.cos(),
            sweep * half_angle.sin(),
        ))
    }
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() <= LENGTH_TOLERANCE.max(a.abs().max(b.abs()) * 1e-9)
}

fn point(value: &Value) -> Option<[f64; 3]> {
    Some([value[0].as_f64()?, value[1].as_f64()?, value[2].as_f64()?])
}

fn norm(v: [f64; 3]) -> f64 {
    v[0].hypot(v[1]).hypot(v[2])
}

fn station(point: [f64; 3], origin: [f64; 3], axis: [f64; 3]) -> (f64, [f64; 3]) {
    let delta: [f64; 3] = std::array::from_fn(|i| point[i] - origin[i]);
    let height = delta
        .into_iter()
        .zip(axis)
        .map(|(component, axis)| component * axis)
        .sum::<f64>();
    (height, std::array::from_fn(|i| delta[i] - height * axis[i]))
}

fn sector(inner: f64, outer: f64, sweep: f64) -> String {
    let (sin, cos) = sweep.sin_cos();
    let bulge = (sweep / 4.0).tan();
    let mut vertices = vec![(outer, 0.0, bulge), (outer * cos, outer * sin, 0.0)];
    if inner == 0.0 {
        vertices.push((0.0, 0.0, 0.0));
    } else {
        vertices.extend([(inner * cos, inner * sin, -bulge), (inner, 0.0, 0.0)]);
    }
    polyline(&vertices)
}

fn edge_faces(name: &str) -> impl Iterator<Item = &str> {
    name.rsplit_once('~')
        .map_or(name, |(base, _)| base)
        .split('|')
}

fn polyline(vertices: &[(f64, f64, f64)]) -> String {
    polylines(vertices, &[])
}

fn polylines(outline: &[(f64, f64, f64)], cutouts: &[Vec<(f64, f64, f64)>]) -> String {
    let mut dxf = String::from(
        "0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nAC1015\n9\n$INSUNITS\n70\n4\n0\nENDSEC\n0\nSECTION\n2\nENTITIES\n",
    );
    for vertices in cutouts {
        write_polyline(&mut dxf, "CUT", vertices);
    }
    write_polyline(&mut dxf, "OUTLINE", outline);
    dxf.push_str("0\nENDSEC\n0\nEOF\n");
    dxf
}

fn write_polyline(dxf: &mut String, layer: &str, vertices: &[(f64, f64, f64)]) {
    dxf.push_str(&format!(
        "0\nLWPOLYLINE\n100\nAcDbEntity\n8\n{layer}\n100\nAcDbPolyline\n90\n{}\n70\n1\n",
        vertices.len()
    ));
    for &(x, y, bulge) in vertices {
        dxf.push_str(&format!("10\n{x:.12}\n20\n{y:.12}\n42\n{bulge:.15}\n"));
    }
}
