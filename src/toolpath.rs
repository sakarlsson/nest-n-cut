use geo::{
    Area, BoundingRect, Buffer, Intersects, Line, LineString, MapCoords, Orient, Point, Polygon,
    Rect, Relate, Validation, orient::Direction,
};
use serde::{Deserialize, Serialize};

use crate::geometry::{Outline, Profile, XY, rotate, xy};

pub const DEFAULT_PRESET: &str = "3 mm Mild Steel";
pub const ARC_TOLERANCE: f64 = 0.01;

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
pub struct PlasmaSettings {
    pub kerf_width: f64,
    pub cut_speed: f64,
    pub lead_in_speed: f64,
    pub lead_in_radius: f64,
    pub lead_in_angle: f64,
    pub pierce_delay: f64,
    pub pierce_height: f64,
    pub touch_calibration: f64,
    pub cutting_height: f64,
}

impl Default for PlasmaSettings {
    fn default() -> Self {
        Self {
            kerf_width: 1.4,
            cut_speed: 3000.0,
            lead_in_speed: 2000.0,
            lead_in_radius: 1.5,
            lead_in_angle: 120.0,
            pierce_delay: 0.4,
            pierce_height: 3.8,
            touch_calibration: -0.2,
            cutting_height: 1.5,
        }
    }
}

impl PlasmaSettings {
    pub fn validate(self) -> Result<(), String> {
        for (value, range, label) in [
            (self.kerf_width, 0.0..=50.0, "Kerf width"),
            (self.cut_speed, 1.0..=100_000.0, "Cut speed"),
            (self.lead_in_speed, 1.0..=100_000.0, "Lead-in speed"),
            (self.lead_in_radius, 0.01..=1000.0, "Lead-in radius"),
            (self.lead_in_angle, 1.0..=359.0, "Lead-in angle"),
            (self.pierce_delay, 0.0..=60.0, "Pierce delay"),
            (self.pierce_height, 0.0..=100.0, "Pierce height"),
            (self.touch_calibration, -100.0..=100.0, "Touch calibration"),
            (self.cutting_height, 0.0..=100.0, "Cutting height"),
        ] {
            if !range.contains(&value) {
                return Err(format!(
                    "{label} must be between {} and {}",
                    range.start(),
                    range.end()
                ));
            }
        }
        if self.lead_in_speed > self.cut_speed {
            return Err("Lead-in speed must be at or below cut speed".into());
        }
        if self.pierce_height < self.cutting_height {
            return Err("Pierce height must be at or above cutting height".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Preset {
    pub name: String,
    pub settings: PlasmaSettings,
}

/// Motion in sheet coordinates. Arc sweeps are signed degrees, positive counterclockwise.
#[derive(Clone, Copy, Debug)]
pub enum Segment {
    Line { to: XY },
    Arc { to: XY, center: XY, sweep: f64 },
}

impl Segment {
    pub fn end(self) -> XY {
        match self {
            Self::Line { to } | Self::Arc { to, .. } => to,
        }
    }

    /// Sample endpoints after the start using a maximum chord error in millimetres.
    pub fn points(self, from: XY, tolerance: f64) -> impl Iterator<Item = XY> {
        let (center, sweep, steps) = match self {
            Self::Line { .. } => (from, 0.0, 1),
            Self::Arc { center, sweep, .. } => {
                let delta = from - center;
                let radius = delta.x.hypot(delta.y);
                let max_angle = (4.0 * (tolerance / (2.0 * radius)).sqrt().min(1.0).asin())
                    .to_degrees()
                    .min(12.0);
                (center, sweep, (sweep.abs() / max_angle).ceil() as usize)
            }
        };
        (1..=steps).map(move |step| {
            if step == steps {
                self.end()
            } else {
                center + rotate(from - center, sweep * step as f64 / steps as f64)
            }
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContourKind {
    Hole,
    Outside,
}

/// A single probe, pierce and closed cut. The torch is turned off at closure.
/// The machine chooses how to probe and retract between successive cuts.
#[derive(Debug)]
pub struct ContourCut {
    pub kind: ContourKind,
    pub pierce: XY,
    pub lead_in: Segment,
    pub contour: Vec<Segment>,
}

#[derive(Debug)]
pub struct Toolpath {
    pub settings: PlasmaSettings,
    pub cuts: Vec<ContourCut>,
}

struct Footprint {
    material: Polygon,
    bounds: Rect,
}

pub fn plan(
    sheet: &Outline,
    parts: &[Profile],
    settings: PlasmaSettings,
) -> Result<Toolpath, String> {
    settings.validate()?;
    if parts.is_empty() {
        return Err("Add profiles before calculating a toolpath".into());
    }
    let offset = settings.kerf_width / 2.0;
    let mut footprints: Vec<Footprint> = Vec::with_capacity(parts.len());
    for (index, part) in parts.iter().enumerate() {
        let nominal = part.outline.shape.map_coords(|point| part.transform(point));
        let material =
            compensated(nominal, offset).map_err(|error| format!("{} · {error}", part.name))?;
        if !sheet.shape.relate(&material).is_covers() {
            return Err(format!(
                "{} · Place the profile and kerf offset inside the sheet",
                part.name
            ));
        }
        let bounds = material.bounding_rect().expect("nonempty cut footprint");
        for (other_index, other) in footprints.iter().enumerate() {
            if bounds.intersects(&other.bounds) && material.intersects(&other.material) {
                return Err(format!(
                    "Profiles {} ({}) and {} ({}) overlap or leave too little room for the kerf",
                    other_index + 1,
                    parts[other_index].name,
                    index + 1,
                    part.name,
                ));
            }
        }
        footprints.push(Footprint { material, bounds });
    }

    let mut cuts = Vec::new();
    for (index, footprint) in footprints.iter().enumerate() {
        let material = &footprint.material;
        let rings = std::iter::once((ContourKind::Outside, material.exterior())).chain(
            material
                .interiors()
                .iter()
                .map(|ring| (ContourKind::Hole, ring)),
        );
        for (kind, ring) in rings {
            let cut = plan_contour(
                kind,
                ring,
                &sheet.shape,
                &footprints,
                index,
                settings,
            )
            .ok_or_else(|| {
                let label = match kind {
                    ContourKind::Hole => "a hole",
                    ContourKind::Outside => "the outside contour",
                };
                format!("{} · No room for the lead-in on {label}. Try a smaller radius or angle, or adjust the layout.", parts[index].name)
            })?;
            cuts.push((Polygon::new(ring.clone(), vec![]).unsigned_area(), cut));
        }
    }
    // Every enclosing loop has a greater area than the loops it encloses,
    // including profiles nested in the holes of other profiles.
    cuts.sort_by(|(a, _), (b, _)| a.total_cmp(b));
    Ok(Toolpath {
        settings,
        cuts: cuts.into_iter().map(|(_, cut)| cut).collect(),
    })
}

fn compensated(nominal: Polygon, offset: f64) -> Result<Polygon, String> {
    if offset == 0.0 {
        return Ok(nominal.orient(Direction::Reversed));
    }
    let mut buffered = nominal.buffer(offset).0;
    let [material] = buffered.as_mut_slice() else {
        return Err("Kerf compensation could not produce one profile".into());
    };
    let before = nominal.interiors();
    let after = material.interiors();
    if before.len() != after.len()
        || before.iter().any(|hole| {
            let region = Polygon::new(hole.clone(), vec![]);
            after
                .iter()
                .filter(|ring| region.relate(*ring).is_covers())
                .count()
                != 1
        })
    {
        return Err("Kerf compensation closes or splits a hole".into());
    }
    material
        .check_validation()
        .map_err(|error| format!("Invalid kerf offset · {error}"))?;
    Ok(material.orient(Direction::Reversed))
}

fn plan_contour(
    kind: ContourKind,
    ring: &LineString,
    sheet: &Polygon,
    footprints: &[Footprint],
    owner: usize,
    settings: PlasmaSettings,
) -> Option<ContourCut> {
    let material = &footprints[owner].material;
    let other_rings: Vec<_> = std::iter::once(material.exterior())
        .chain(material.interiors())
        .filter(|candidate| !std::ptr::eq(*candidate, ring))
        .collect();
    let edges: Vec<Line> = ring.lines().collect();
    let mut candidates: Vec<_> = edges
        .iter()
        .enumerate()
        .filter_map(|(index, edge)| {
            let delta = edge.end - edge.start;
            let length = delta.x.hypot(delta.y);
            (length > 1e-8).then_some((index, length))
        })
        .collect();
    candidates.sort_by(|(_, a), (_, b)| b.total_cmp(a));

    for (index, length) in candidates {
        let edge = edges[index];
        let tangent = (edge.end - edge.start) / length;
        let left = xy(-tangent.y, tangent.x);
        for fraction in [0.5, 0.25, 0.75] {
            let entry = edge.start + (edge.end - edge.start) * fraction;
            let center = entry + left * settings.lead_in_radius;
            let pierce = center + rotate(entry - center, -settings.lead_in_angle);
            let lead_in = Segment::Arc {
                to: entry,
                center,
                sweep: settings.lead_in_angle,
            };
            if material.intersects(&Point::from(pierce)) {
                continue;
            }
            let arc = LineString::new(
                std::iter::once(pierce)
                    .chain(lead_in.points(pierce, ARC_TOLERANCE))
                    .collect(),
            );
            let arc_bounds = arc.bounding_rect().expect("nonempty lead-in");
            // The chosen edge is tangent to the lead-in at its endpoint. The remaining
            // edges must stay clear, including the other rings of the same part.
            if edges
                .iter()
                .enumerate()
                .any(|(i, edge)| i != index && arc.intersects(edge))
                || other_rings.iter().any(|ring| arc.intersects(*ring))
                || footprints.iter().enumerate().any(|(i, other)| {
                    i != owner
                        && arc_bounds.intersects(&other.bounds)
                        && arc.intersects(&other.material)
                })
                || !sheet.relate(&arc).is_covers()
            {
                continue;
            }

            let contour = (0..edges.len())
                .map(|step| Segment::Line {
                    to: edges[(index + step) % edges.len()].end,
                })
                .chain(std::iter::once(Segment::Line { to: entry }))
                .collect();
            return Some(ContourCut {
                kind,
                pierce,
                lead_in,
                contour,
            });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        geometry::rectangle,
        import::dxf_profiles,
        nesting::{NestSettings, nest},
    };

    fn sheet(size: f64) -> Outline {
        Outline::new(rectangle(xy(0.0, 0.0), xy(size, size)))
    }

    #[test]
    fn sample_dxf_generates_closed_cuts_with_tangent_arc_entries() {
        let bytes = include_bytes!("../example-dxf/example-1-01-Body1-f4.dxf");
        let parts = dxf_profiles("Sample", &mut bytes.as_slice()).unwrap();
        let stock = sheet(100.0);
        let layout = nest(&stock, parts, NestSettings::default());
        let settings = PlasmaSettings::default();
        let path = plan(&stock, &layout.profiles, settings).unwrap();
        assert_eq!(
            path.cuts.iter().map(|cut| cut.kind).collect::<Vec<_>>(),
            [ContourKind::Hole, ContourKind::Hole, ContourKind::Outside],
        );
        for cut in &path.cuts {
            let Segment::Arc {
                to: entry,
                center,
                sweep,
            } = cut.lead_in
            else {
                panic!("Expected an arc lead-in");
            };
            assert_eq!(sweep, settings.lead_in_angle);
            assert!(
                ((cut.pierce - center).x.hypot((cut.pierce - center).y) - settings.lead_in_radius)
                    .abs()
                    < 1e-8
            );
            let tangent = rotate(entry - center, 90.0);
            let first = cut.contour[0].end() - entry;
            assert!((first.x * tangent.y - first.y * tangent.x).abs() < 1e-8);
            assert!(first.x * tangent.x + first.y * tangent.y > 0.0);
            assert_eq!(cut.contour.last().unwrap().end(), entry);
            let outline = Polygon::new(
                LineString::new(
                    std::iter::once(entry)
                        .chain(cut.contour.iter().map(|segment| segment.end()))
                        .collect(),
                ),
                vec![],
            );
            assert_eq!(
                outline.signed_area().is_sign_positive(),
                cut.kind == ContourKind::Hole
            );
        }
    }

    #[test]
    fn embedded_profile_is_cut_before_its_host_hole() {
        let outer = rectangle(xy(10.0, 10.0), xy(70.0, 70.0));
        let hole = rectangle(xy(20.0, 20.0), xy(60.0, 60.0)).exterior().clone();
        let host = Profile::new("Host", Polygon::new(outer.exterior().clone(), vec![hole]));
        let island = Profile::new("Island", rectangle(xy(30.0, 30.0), xy(50.0, 50.0)));
        let path = plan(&sheet(80.0), &[host, island], PlasmaSettings::default()).unwrap();
        assert_eq!(
            path.cuts.iter().map(|cut| cut.kind).collect::<Vec<_>>(),
            [
                ContourKind::Outside,
                ContourKind::Hole,
                ContourKind::Outside
            ],
        );
    }

    #[test]
    fn reports_collapsed_holes_and_lead_ins_that_leave_the_sheet() {
        let outer = rectangle(xy(10.0, 10.0), xy(30.0, 30.0));
        let hole = rectangle(xy(15.0, 15.0), xy(16.0, 16.0)).exterior().clone();
        let part = Profile::new("Part", Polygon::new(outer.exterior().clone(), vec![hole]));
        let error = plan(&sheet(40.0), &[part], PlasmaSettings::default()).unwrap_err();
        assert!(error.contains("closes or splits a hole"));

        let tight = Profile::new("Tight", rectangle(xy(1.0, 1.0), xy(29.0, 29.0)));
        let error = plan(&sheet(30.0), &[tight], PlasmaSettings::default()).unwrap_err();
        assert!(error.contains("No room for the lead-in"));
    }
}
