use std::collections::{BTreeMap, BTreeSet};

use geo::{
    BoundingRect, Buffer, Distance, Euclidean, Intersects, LineString, MapCoords, Orient, Polygon,
    Rect, Relate, Validation, orient::Direction, winding_order::Winding,
};
use serde::{Deserialize, Serialize};

pub use crate::geometry::Segment;
use crate::geometry::{
    CurveEdge, DEFAULT_NOZZLE_DIAMETER, Outline, Profile, ProfileContour, XY, left_of, xy,
};

mod curves;
mod leads;
mod neighbors;
mod routing;
mod sequence;

use leads::{Start, contour_starts};

pub const ARC_TOLERANCE: f64 = 0.01;
const KERF_BUFFER_FRAGMENT_LIMIT_MM: f64 = 0.0001;

fn default_lead_in_enabled() -> bool {
    true
}

fn default_lead_out_radius() -> f64 {
    1.5
}

fn default_lead_out_angle() -> f64 {
    90.0
}

fn default_xy_clearance() -> f64 {
    DEFAULT_NOZZLE_DIAMETER / 2.0
}

fn default_ignore_hole_slug_clearance() -> bool {
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
pub struct PlasmaSettings {
    pub kerf_width: f64,
    pub cut_speed: f64,
    #[serde(default = "default_lead_in_enabled")]
    pub lead_in_enabled: bool,
    #[serde(alias = "lead_in_speed")]
    pub lead_speed: f64,
    pub lead_in_radius: f64,
    pub lead_in_angle: f64,
    #[serde(default)]
    pub lead_out_enabled: bool,
    #[serde(default = "default_lead_out_radius")]
    pub lead_out_radius: f64,
    #[serde(default = "default_lead_out_angle")]
    pub lead_out_angle: f64,
    #[serde(default)]
    pub lead_out_early: f64,
    pub pierce_delay: f64,
    pub pierce_height: f64,
    pub touch_calibration: f64,
    pub cutting_height: f64,
    #[serde(default = "default_xy_clearance")]
    pub xy_clearance: f64,
    #[serde(default = "default_ignore_hole_slug_clearance")]
    pub ignore_hole_slug_clearance: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub travel_retract_height: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub high_retract_height: Option<f64>,
}

impl Default for PlasmaSettings {
    fn default() -> Self {
        Self {
            kerf_width: 1.4,
            cut_speed: 3000.0,
            lead_in_enabled: default_lead_in_enabled(),
            lead_speed: 2000.0,
            lead_in_radius: 1.5,
            lead_in_angle: 120.0,
            lead_out_enabled: false,
            lead_out_radius: default_lead_out_radius(),
            lead_out_angle: default_lead_out_angle(),
            lead_out_early: 0.0,
            pierce_delay: 0.4,
            pierce_height: 3.8,
            touch_calibration: -0.2,
            cutting_height: 1.5,
            xy_clearance: default_xy_clearance(),
            ignore_hole_slug_clearance: default_ignore_hole_slug_clearance(),
            travel_retract_height: None,
            high_retract_height: None,
        }
    }
}

impl PlasmaSettings {
    pub fn resolved_travel_retract(self) -> f64 {
        self.travel_retract_height.unwrap_or_else(|| {
            let default = 7.3_f64.max(self.pierce_height);
            if let Some(high) = self.high_retract_height
                && default >= high
            {
                // Older presets could set a high retract below the new default.
                self.pierce_height.midpoint(high).min(high.next_down())
            } else {
                default
            }
        })
    }

    pub fn resolved_high_retract(self) -> f64 {
        self.high_retract_height
            .unwrap_or_else(|| (self.resolved_travel_retract() + 5.0).clamp(25.0, 1000.0))
    }

    pub fn validate(self) -> Result<(), String> {
        for (value, range, label) in [
            (self.kerf_width, 0.0..=50.0, "Kerf width"),
            (self.cut_speed, 1.0..=100_000.0, "Cut speed"),
            (self.lead_speed, 1.0..=100_000.0, "Lead speed"),
            (self.lead_in_radius, 0.01..=1000.0, "Lead-in radius"),
            (self.lead_in_angle, 1.0..=359.0, "Lead-in angle"),
            (self.lead_out_radius, 0.01..=1000.0, "Lead-out radius"),
            (self.lead_out_angle, 1.0..=180.0, "Lead-out angle"),
            (self.lead_out_early, 0.0..=1000.0, "Early end"),
            (self.pierce_delay, 0.0..=60.0, "Pierce delay"),
            (self.pierce_height, 0.0..=100.0, "Pierce height"),
            (self.touch_calibration, -100.0..=100.0, "Touch calibration"),
            (self.cutting_height, 0.0..=100.0, "Cutting height"),
            (self.xy_clearance, 0.0..=100.0, "XY clearance"),
            (
                self.resolved_travel_retract(),
                0.0..=1000.0,
                "Travel retract",
            ),
            (self.resolved_high_retract(), 0.0..=1000.0, "High retract"),
        ] {
            if !range.contains(&value) {
                return Err(format!(
                    "{label} must be between {} and {}",
                    range.start(),
                    range.end()
                ));
            }
        }
        if (self.lead_in_enabled || self.lead_out_enabled) && self.lead_speed > self.cut_speed {
            return Err("Lead speed must be at or below cut speed".into());
        }
        if self.pierce_height < self.cutting_height {
            return Err("Pierce height must be at or above cutting height".into());
        }
        if self.resolved_travel_retract() < self.pierce_height {
            return Err("Travel retract must be at or above pierce height".into());
        }
        if self.resolved_high_retract() <= self.resolved_travel_retract() {
            return Err("High retract must be above travel retract".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Preset {
    pub name: String,
    pub settings: PlasmaSettings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContourKind {
    Hole,
    Outside,
}

/// A single probe, pierce and cut. The torch is turned off after the last segment.
#[derive(Debug)]
pub struct ContourCut {
    pub part_index: usize,
    pub kind: ContourKind,
    pub pierce: XY,
    pub lead_in: Option<Segment>,
    pub contour: Vec<Segment>,
    pub lead_out: Option<Segment>,
}

impl ContourCut {
    pub fn entry(&self) -> XY {
        self.lead_in.map_or(self.pierce, Segment::end)
    }

    pub fn exit(&self) -> XY {
        self.lead_out
            .or_else(|| self.contour.last().copied())
            .map_or(self.entry(), Segment::end)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TravelMode {
    Normal,
    HighRetract { height: f64 },
}

impl TravelMode {
    pub fn height(self, settings: PlasmaSettings) -> f64 {
        match self {
            Self::Normal => settings.resolved_travel_retract(),
            Self::HighRetract { height } => height,
        }
    }
}

#[derive(Debug, PartialEq)]
pub struct Traverse {
    /// Includes the previous cut's exit and the next pierce.
    pub points: Vec<XY>,
    pub mode: TravelMode,
}

pub(super) fn distance(a: XY, b: XY) -> f64 {
    let delta = a - b;
    delta.x.hypot(delta.y)
}

#[derive(Debug)]
pub struct Toolpath {
    pub settings: PlasmaSettings,
    pub cuts: Vec<ContourCut>,
    /// Traverse i connects cuts i and i + 1.
    pub traverses: Vec<Traverse>,
    pub travel_distance: f64,
    pub high_retract_count: usize,
}

struct Footprint {
    material: Polygon,
    bounds: Rect,
}

struct CutProfile {
    index: usize,
    footprint: Footprint,
    outside: bool,
    hole_count: usize,
    entries: BTreeMap<ProfileContour, XY>,
    curves: BTreeMap<ProfileContour, Vec<CurveEdge>>,
}

impl CutProfile {
    fn rings(&self) -> impl Iterator<Item = (ContourKind, &LineString)> {
        let material = &self.footprint.material;
        material.interiors()[..self.hole_count]
            .iter()
            .map(|ring| (ContourKind::Hole, ring))
            .chain(
                self.outside
                    .then_some((ContourKind::Outside, material.exterior())),
            )
    }

    fn all_enabled(&self) -> bool {
        self.outside && self.hole_count == self.footprint.material.interiors().len()
    }

    fn cut_edges(&self, key: ProfileContour, ring: &LineString) -> Vec<CurveEdge> {
        self.curves.get(&key).cloned().unwrap_or_else(|| {
            ring.lines()
                .map(|line| CurveEdge::line(line.start, line.end))
                .collect()
        })
    }

    fn chord_error(&self, key: ProfileContour) -> f64 {
        if self.curves.contains_key(&key) {
            curves::TOLERANCE
        } else {
            0.0
        }
    }
}

#[derive(Default)]
pub struct SpacingCheck {
    pub affected: BTreeSet<usize>,
    pub first_warning: Option<String>,
}

pub fn check_spacing(parts: &[Profile], settings: PlasmaSettings) -> SpacingCheck {
    let mut check = SpacingCheck::default();
    if parts.len() < 2 || settings.validate().is_err() {
        return check;
    }

    let mut footprints = Vec::<CutProfile>::new();
    for (index, part) in parts.iter().enumerate() {
        if !part.has_enabled_cuts() {
            continue;
        }
        let Ok(current) = footprint(index, part, settings.kerf_width / 2.0) else {
            continue;
        };
        for other in &footprints {
            if let Some(gap) = obstructed_gap(&current, other, settings.xy_clearance) {
                check.affected.extend([other.index, index]);
                check.first_warning.get_or_insert_with(|| {
                    spacing_message(parts, other.index, index, gap, settings.xy_clearance)
                });
            }
        }
        footprints.push(current);
    }
    check
}

fn footprint(index: usize, part: &Profile, offset: f64) -> Result<CutProfile, String> {
    let nominal = part.outline.shape.map_coords(|point| part.transform(point));
    let outside = part.cut_enabled(ProfileContour::Outside);
    let (holes, skipped): (Vec<_>, Vec<_>) = nominal
        .interiors()
        .iter()
        .enumerate()
        .partition(|(index, _)| part.cut_enabled(ProfileContour::Hole(*index)));
    let hole_count = holes.len();
    let holes: Vec<_> = holes.into_iter().map(|(_, ring)| ring.clone()).collect();
    let mut material = if outside {
        compensated(Polygon::new(nominal.exterior().clone(), holes), offset)?
    } else {
        let mut cut_holes = Vec::with_capacity(hole_count);
        for ring in holes {
            if offset == 0.0 {
                cut_holes.push(ring);
                continue;
            }
            let buffered = Polygon::new(ring, vec![]).buffer(-offset);
            let [hole] = buffered.0.as_slice() else {
                return Err("Kerf compensation closes or splits a hole".into());
            };
            cut_holes.push(hole.exterior().clone());
        }
        Polygon::new(nominal.exterior().clone(), cut_holes)
    };
    // Keep the nominal voids for material checks, after the compensated cut holes.
    if !outside || !skipped.is_empty() {
        for (_, ring) in skipped {
            material.interiors_push(ring.clone());
        }
        material = material.orient(Direction::Reversed);
    }
    let hole_index = |source: &LineString, cut: &Polygon| {
        let region = Polygon::new(source.clone(), vec![]);
        cut.interiors()[..hole_count]
            .iter()
            .position(|ring| region.relate(ring).is_covers())
    };
    let mut analytic = BTreeMap::new();
    let mut match_holes = BTreeMap::new();
    for (key, _) in part.outline.contours() {
        if !part.cut_enabled(key) || part.curves(key).is_none() {
            continue;
        }
        let target = match key {
            ProfileContour::Outside => ProfileContour::Outside,
            ProfileContour::Hole(index) => {
                let Some(cut_index) = hole_index(&nominal.interiors()[index], &material) else {
                    continue;
                };
                match_holes.insert(index, cut_index);
                ProfileContour::Hole(cut_index)
            }
        };
        let Some(mut edges) = curves::oriented(part, key) else {
            continue;
        };
        for edge in &mut edges {
            *edge = edge.map(|point| part.transform(point));
        }
        let Some(edges) = curves::compensated(&edges, offset) else {
            continue;
        };
        analytic.insert(target, edges);
    }
    for (key, _) in part.entries() {
        if let ProfileContour::Hole(index) = key
            && part.cut_enabled(key)
            && !match_holes.contains_key(&index)
            && let Some(cut_index) = hole_index(&nominal.interiors()[index], &material)
        {
            match_holes.insert(index, cut_index);
        }
    }
    if !analytic.is_empty() {
        let ring = |key, original: &LineString| {
            analytic
                .get(&key)
                .map_or_else(|| original.clone(), |edges| curves::line_string(edges))
        };
        let exact_outer = ring(ProfileContour::Outside, material.exterior());
        let exact_holes = material
            .interiors()
            .iter()
            .enumerate()
            .map(|(index, original)| ring(ProfileContour::Hole(index), original))
            .collect();
        let polygon = Polygon::new(exact_outer, exact_holes);
        if polygon.is_valid() {
            material = polygon;
        } else {
            analytic.clear();
        }
    }
    let bounds = material.bounding_rect().expect("nonempty cut footprint");
    let mut entries = BTreeMap::new();
    for (contour, entry) in part.entries() {
        if !part.cut_enabled(contour) {
            continue;
        }
        let ring = part.outline.contour(contour);
        let edge = ring.0[entry.edge + 1] - ring.0[entry.edge];
        let normal = xy(-edge.y, edge.x) / edge.x.hypot(edge.y);
        let waste_left = ring.is_ccw() == matches!(contour, ProfileContour::Hole(_));
        let signed_offset = if waste_left { offset } else { -offset };
        let compensated_contour = match contour {
            ProfileContour::Outside => ProfileContour::Outside,
            ProfileContour::Hole(index) => {
                // Buffering can reorder holes; keep the mapping from the original polygon.
                let index = match_holes
                    .get(&index)
                    .copied()
                    .ok_or("Could not match the selected hole entry after kerf compensation")?;
                ProfileContour::Hole(index)
            }
        };
        let sample = entry.point(ring);
        let target = if analytic.contains_key(&compensated_contour)
            && let Some(edges) = curves::oriented(part, contour)
            && let Some((index, fraction, _)) = curves::nearest(&edges, sample)
        {
            let edge = edges[index];
            part.transform(edge.point(fraction) + left_of(edge.tangent(fraction)) * offset)
        } else {
            part.transform(sample + normal * signed_offset)
        };
        entries.insert(compensated_contour, target);
    }
    Ok(CutProfile {
        index,
        footprint: Footprint { material, bounds },
        outside,
        hole_count,
        entries,
        curves: analytic,
    })
}

fn obstructed_gap(a: &CutProfile, b: &CutProfile, clearance: f64) -> Option<f64> {
    let arc_error = |part: &CutProfile| {
        if part.curves.is_empty() {
            0.0
        } else {
            curves::TOLERANCE
        }
    };
    let limit = clearance + arc_error(a) + arc_error(b) + routing::EPSILON;
    let margin = xy(limit, limit);
    let bounds = a.footprint.bounds;
    let nearby = Rect::new(bounds.min() - margin, bounds.max() + margin);
    if !nearby.intersects(&b.footprint.bounds) {
        return None;
    }
    let gap = if a.all_enabled() && b.all_enabled() {
        Euclidean.distance(&a.footprint.material, &b.footprint.material)
    } else {
        a.rings()
            .flat_map(|(_, ring)| {
                b.rings()
                    .map(move |(_, other)| Euclidean.distance(ring, other))
            })
            .fold(f64::INFINITY, f64::min)
    };
    (gap <= limit).then_some(gap)
}

fn spacing_message(parts: &[Profile], a: usize, b: usize, gap: f64, clearance: f64) -> String {
    let pair = format!(
        "Profiles {} ({}) and {} ({})",
        a + 1,
        parts[a].name,
        b + 1,
        parts[b].name,
    );
    if gap == 0.0 {
        format!("{pair} overlap or leave too little room for the kerf")
    } else {
        format!(
            "{pair} are too close · {gap:.2} mm between cuts, with {clearance:.2} mm XY clearance"
        )
    }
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
    let mut footprints: Vec<CutProfile> = Vec::with_capacity(parts.len());
    for (index, part) in parts.iter().enumerate() {
        if !part.has_enabled_cuts() {
            continue;
        }
        let current =
            footprint(index, part, offset).map_err(|error| format!("{} · {error}", part.name))?;
        let covered = if current.all_enabled() {
            sheet.shape.relate(&current.footprint.material).is_covers()
        } else {
            current
                .rings()
                .all(|(_, ring)| sheet.shape.relate(ring).is_covers())
        };
        if !covered
            || current
                .curves
                .values()
                .flatten()
                .any(|&edge| !curves::inside_sheet(edge, &sheet.shape))
        {
            return Err(format!(
                "{} · Place the profile and kerf offset inside the sheet",
                part.name
            ));
        }
        for other in &footprints {
            if let Some(gap) = obstructed_gap(&current, other, settings.xy_clearance) {
                return Err(spacing_message(
                    parts,
                    other.index,
                    index,
                    gap,
                    settings.xy_clearance,
                ));
            }
        }
        footprints.push(current);
    }
    if footprints.is_empty() {
        return Err("Enable at least one contour before calculating a toolpath".into());
    }

    sequence::plan(sheet, parts, &footprints, settings)
}

fn compensated(nominal: Polygon, offset: f64) -> Result<Polygon, String> {
    if offset == 0.0 {
        return Ok(nominal.orient(Direction::Reversed));
    }
    let material = single_exterior_offset(nominal.buffer(offset).0)?;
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

fn single_exterior_offset(mut components: Vec<Polygon>) -> Result<Polygon, String> {
    if components.len() > 1 {
        // An outward buffer of one connected profile can leave tiny, disconnected
        // polygons when nearly coincident offset edges are resolved.
        components.retain(|component| {
            component.bounding_rect().is_some_and(|bounds| {
                bounds.width().max(bounds.height()) > KERF_BUFFER_FRAGMENT_LIMIT_MM
            })
        });
    }
    if components.len() == 1 {
        Ok(components.pop().unwrap())
    } else {
        Err("Kerf compensation could not produce one profile".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        geometry::{EntryPoint, rectangle, rotate},
        import::dxf_profiles,
        nesting::{NestSettings, nest},
    };
    use geo::{Area, Point};

    fn sheet(size: f64) -> Outline {
        Outline::new(rectangle(xy(0.0, 0.0), xy(size, size)))
    }

    #[test]
    fn exterior_offset_ignores_only_disconnected_submicron_fragments() {
        let outline = rectangle(xy(10.0, 10.0), xy(30.0, 30.0));
        let fragment = rectangle(xy(40.0, 40.0), xy(40.00004, 40.000005));
        let thin_component = rectangle(xy(40.0, 40.0), xy(42.0, 40.000005));

        assert_eq!(
            single_exterior_offset(vec![fragment.clone(), outline.clone()]).unwrap(),
            outline
        );
        assert!(single_exterior_offset(vec![outline, thin_component]).is_err());
        assert_eq!(
            single_exterior_offset(vec![fragment.clone()]).unwrap(),
            fragment
        );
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
            let Some(Segment::Arc {
                to: entry,
                center,
                sweep,
            }) = cut.lead_in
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
            let first = CurveEdge {
                start: entry,
                movement: cut.contour[0],
            }
            .tangent(0.0);
            assert!((first.x * tangent.y - first.y * tangent.x).abs() < 1e-8);
            assert!(first.x * tangent.x + first.y * tangent.y > 0.0);
            assert_eq!(cut.contour.last().unwrap().end(), entry);
            let mut contour = vec![entry];
            for segment in &cut.contour {
                contour.extend(segment.points(*contour.last().unwrap(), ARC_TOLERANCE));
            }
            let outline = Polygon::new(LineString::new(contour), vec![]);
            assert_eq!(
                outline.signed_area().is_sign_positive(),
                cut.kind == ContourKind::Hole
            );
        }
    }

    #[test]
    fn lead_toggles_work_independently_and_normal_lead_out_starts_at_closure() {
        let stock = sheet(100.0);
        let part = Profile::new("Square", rectangle(xy(20.0, 20.0), xy(60.0, 60.0)));
        for (lead_in_enabled, lead_out_enabled) in
            [(false, false), (false, true), (true, false), (true, true)]
        {
            let settings = PlasmaSettings {
                lead_in_enabled,
                lead_out_enabled,
                // Early end is inactive unless both leads are on.
                lead_out_early: if lead_in_enabled { 0.0 } else { 0.5 },
                ..Default::default()
            };
            let faster_lead = PlasmaSettings {
                lead_speed: settings.cut_speed + 1.0,
                ..settings
            };
            assert_eq!(
                faster_lead.validate().is_err(),
                lead_in_enabled || lead_out_enabled
            );
            let path = plan(&stock, std::slice::from_ref(&part), settings).unwrap();
            let cut = &path.cuts[0];
            assert_eq!(cut.lead_in.is_some(), lead_in_enabled);
            assert_eq!(cut.lead_out.is_some(), lead_out_enabled);
            assert_eq!(cut.entry() == cut.pierce, !lead_in_enabled);
            assert_eq!(cut.contour.last().unwrap().end(), cut.entry());
            assert_eq!(cut.exit() != cut.entry(), lead_out_enabled);
        }
    }

    #[test]
    fn early_lead_out_crosses_lead_in_for_outside_and_round_hole() {
        let stock = sheet(140.0);
        let outer = rectangle(xy(15.0, 20.0), xy(70.0, 70.0));
        let hole = Polygon::new(
            LineString::new(
                (0..180)
                    .map(|i| xy(42.0, 45.0) + rotate(xy(10.0, 0.0), f64::from(i) * 2.0))
                    .collect(),
            ),
            vec![],
        );
        let part = Profile::new(
            "Frame",
            Polygon::new(outer.exterior().clone(), vec![hole.exterior().clone()]),
        );
        let next = Profile::new("Next", rectangle(xy(92.0, 20.0), xy(115.0, 65.0)));
        let settings = PlasmaSettings {
            lead_out_enabled: true,
            lead_out_early: 0.5,
            ..Default::default()
        };
        let parts = [part, next];
        let path = plan(&stock, &parts, settings).unwrap();
        assert_eq!(path.cuts.len(), 3);
        assert_eq!(path.cuts[0].kind, ContourKind::Hole);
        assert_eq!(path.traverses[0].mode, TravelMode::Normal);
        let sample = |from, movement: Segment| {
            LineString::new(
                std::iter::once(from)
                    .chain(movement.points(from, ARC_TOLERANCE))
                    .collect(),
            )
        };
        for cut in &path.cuts {
            let leave = cut.contour.last().unwrap().end();
            let lead_in = sample(cut.pierce, cut.lead_in.unwrap());
            let lead_out = sample(leave, cut.lead_out.unwrap());
            let footprint = footprint(
                cut.part_index,
                &parts[cut.part_index],
                settings.kerf_width / 2.0,
            )
            .unwrap();
            let (_, ring) = footprint
                .rings()
                .find(|(kind, _)| *kind == cut.kind)
                .unwrap();
            let perimeter: f64 = ring
                .lines()
                .map(|line| distance(line.start, line.end))
                .sum();
            let length: f64 = std::iter::once(cut.entry())
                .chain(cut.contour.iter().map(|movement| movement.end()))
                .collect::<Vec<_>>()
                .windows(2)
                .map(|pair| distance(pair[0], pair[1]))
                .sum();
            assert!((perimeter - length - settings.lead_out_early).abs() < 1e-7);
            assert!(lead_out.relate(&lead_in).is_crosses());
        }
        for (cuts, travel) in path.cuts.windows(2).zip(&path.traverses) {
            assert_eq!(travel.points.first(), Some(&cuts[0].exit()));
            assert_eq!(travel.points.last(), Some(&cuts[1].pierce));
        }
    }

    #[test]
    fn early_lead_out_rejects_an_arc_that_cannot_cross_the_lead_in() {
        let stock = sheet(100.0);
        let part = Profile::new("Square", rectangle(xy(20.0, 20.0), xy(60.0, 60.0)));
        let settings = PlasmaSettings {
            lead_out_enabled: true,
            lead_out_early: 0.5,
            lead_out_angle: 1.0,
            ..Default::default()
        };
        let error = plan(&stock, &[part], settings).unwrap_err();
        assert!(error.contains("No clear lead-out crossing"), "{error}");
    }

    #[test]
    fn embedded_profile_is_cut_before_its_host_hole() {
        let outer = rectangle(xy(10.0, 10.0), xy(70.0, 70.0));
        let hole = rectangle(xy(20.0, 20.0), xy(60.0, 60.0)).exterior().clone();
        let host = Profile::new("Host", Polygon::new(outer.exterior().clone(), vec![hole]));
        let island = Profile::new("Island", rectangle(xy(30.0, 30.0), xy(50.0, 50.0)));
        let path = plan(&sheet(80.0), &[host, island], PlasmaSettings::default()).unwrap();
        assert_eq!(
            path.cuts
                .iter()
                .map(|cut| cut.part_index)
                .collect::<Vec<_>>(),
            [1, 0, 0]
        );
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
    fn skips_disabled_cuts_before_compensation_and_keeps_original_part_indices() {
        let mut ignored = Profile::new("Ignored", rectangle(xy(-5.0, -5.0), xy(34.0, 35.0)));
        ignored.toggle_cut(ProfileContour::Outside);
        let outer = rectangle(xy(5.0, 5.0), xy(75.0, 75.0));
        let mut frame = Profile::new(
            "Frame",
            Polygon::new(
                outer.exterior().clone(),
                vec![
                    rectangle(xy(16.0, 16.0), xy(17.0, 17.0)).exterior().clone(),
                    rectangle(xy(40.0, 40.0), xy(60.0, 60.0)).exterior().clone(),
                ],
            ),
        );
        let stock = sheet(80.0);
        let settings = PlasmaSettings::default();
        assert!(plan(&stock, std::slice::from_ref(&frame), settings).is_err());
        frame.toggle_cut(ProfileContour::Hole(0));
        let mut parts = [ignored, frame];
        let path = plan(&stock, &parts, settings).unwrap();
        assert_eq!(
            path.cuts
                .iter()
                .map(|cut| (cut.part_index, cut.kind))
                .collect::<Vec<_>>(),
            [(1, ContourKind::Hole), (1, ContourKind::Outside)]
        );
        assert!(path.cuts[0].pierce.x > 40.0);

        parts[1].toggle_cut(ProfileContour::Outside);
        let path = plan(&sheet(70.0), &parts, settings).unwrap();
        assert_eq!(path.cuts.len(), 1);
        assert_eq!(
            (path.cuts[0].part_index, path.cuts[0].kind),
            (1, ContourKind::Hole)
        );
        assert!(path.traverses.is_empty());

        let next = Profile::new("Next", rectangle(xy(92.0, 15.0), xy(115.0, 40.0)));
        let other_parts = [parts[0].clone(), parts[1].clone(), next];
        let path = plan(&sheet(130.0), &other_parts, settings).unwrap();
        assert_eq!(
            path.cuts
                .iter()
                .map(|cut| (cut.part_index, cut.kind))
                .collect::<Vec<_>>(),
            [(1, ContourKind::Hole), (2, ContourKind::Outside)]
        );
        assert_eq!(path.traverses.len(), 1);

        parts[1].toggle_cut(ProfileContour::Hole(1));
        assert!(
            plan(&stock, &parts, settings)
                .unwrap_err()
                .contains("Enable at least one contour")
        );
    }

    #[test]
    fn insert_still_precedes_the_host_outside_when_its_hole_is_disabled() {
        let outer = rectangle(xy(10.0, 10.0), xy(85.0, 85.0));
        let hole = rectangle(xy(20.0, 20.0), xy(75.0, 75.0)).exterior().clone();
        let host = Profile::new("Host", Polygon::new(outer.exterior().clone(), vec![hole]));
        let island = Profile::new("Island", rectangle(xy(23.0, 23.0), xy(55.0, 55.0)));
        let mut parts = [host, island];
        let settings = PlasmaSettings::default();
        assert!(check_spacing(&parts, settings).first_warning.is_some());
        parts[0].toggle_cut(ProfileContour::Hole(0));
        assert!(check_spacing(&parts, settings).first_warning.is_none());
        let path = plan(&sheet(100.0), &parts, settings).unwrap();
        assert_eq!(
            path.cuts
                .iter()
                .map(|cut| (cut.part_index, cut.kind))
                .collect::<Vec<_>>(),
            [(1, ContourKind::Outside), (0, ContourKind::Outside)]
        );
    }

    #[test]
    fn starts_with_the_closest_part_even_when_it_is_between_two_neighbors() {
        let parts = [
            Profile::new("Right", rectangle(xy(75.0, 15.0), xy(95.0, 35.0))),
            Profile::new("Top", rectangle(xy(15.0, 75.0), xy(35.0, 95.0))),
            Profile::new("Closest", rectangle(xy(45.0, 45.0), xy(65.0, 65.0))),
        ];
        let path = plan(&sheet(110.0), &parts, PlasmaSettings::default()).unwrap();
        assert_eq!(path.cuts[0].part_index, 2);
        assert_eq!(path.high_retract_count, 0);
    }

    #[test]
    fn groups_parts_and_beats_area_sorted_travel_on_a_fixed_layout() {
        let stock = sheet(135.0);
        let frame = |name, min, max, hole_min, hole_max| {
            Profile::new(
                name,
                Polygon::new(
                    rectangle(min, max).exterior().clone(),
                    vec![rectangle(hole_min, hole_max).exterior().clone()],
                ),
            )
        };
        let parts = [
            frame(
                "Left",
                xy(8.0, 16.0),
                xy(38.0, 48.0),
                xy(16.0, 23.0),
                xy(29.0, 41.0),
            ),
            frame(
                "Middle",
                xy(52.0, 23.0),
                xy(79.0, 44.0),
                xy(59.0, 29.0),
                xy(69.0, 38.0),
            ),
            Profile::new("Right", rectangle(xy(95.0, 12.0), xy(124.0, 52.0))),
        ];
        let settings = PlasmaSettings::default();
        let path = plan(&stock, &parts, settings).unwrap();
        let repeat = plan(&stock, &parts, settings).unwrap();
        assert_eq!(path.traverses, repeat.traverses);
        assert_eq!(path.high_retract_count, 0);
        assert_eq!(path.traverses.len(), path.cuts.len() - 1);
        for owner in 0..parts.len() {
            let indices: Vec<_> = path
                .cuts
                .iter()
                .enumerate()
                .filter_map(|(i, cut)| (cut.part_index == owner).then_some(i))
                .collect();
            assert!(indices.windows(2).all(|p| p[0] + 1 == p[1]));
            assert_eq!(
                path.cuts[*indices.last().unwrap()].kind,
                ContourKind::Outside
            );
        }
        for (pair, traverse) in path.cuts.windows(2).zip(&path.traverses) {
            assert_eq!(traverse.points[0], pair[0].exit());
            assert_eq!(traverse.points.last(), Some(&pair[1].pierce));
        }
        let footprints: Vec<_> = parts
            .iter()
            .enumerate()
            .map(|(index, part)| footprint(index, part, settings.kerf_width / 2.0).unwrap())
            .collect();
        let mut baseline = Vec::new();
        let mut changed_start = false;
        for (owner, footprint) in footprints.iter().enumerate() {
            for (index, (kind, ring)) in footprint.rings().enumerate() {
                let area = Polygon::new(ring.clone(), vec![]).unsigned_area();
                let key = match kind {
                    ContourKind::Hole => ProfileContour::Hole(index),
                    ContourKind::Outside => ProfileContour::Outside,
                };
                let edges = footprint.cut_edges(key, ring);
                let starts = contour_starts(
                    ring,
                    &edges,
                    &stock.shape,
                    &footprints,
                    owner,
                    settings,
                    None,
                );
                let legacy = &starts[0];
                baseline.push((area, legacy.contour_end, legacy.pierce));
                changed_start |= path.cuts.iter().any(|cut| {
                    cut.part_index == owner
                        && cut.pierce != legacy.pierce
                        && starts.iter().any(|start| start.pierce == cut.pierce)
                });
            }
        }
        baseline.sort_by(|a, b| a.0.total_cmp(&b.0));
        let baseline_travel = baseline
            .windows(2)
            .map(|p| distance(p[0].1, p[1].2))
            .sum::<f64>();
        assert!(
            path.travel_distance < baseline_travel,
            "{} vs {baseline_travel}",
            path.travel_distance
        );
        assert!(changed_start);
    }

    #[test]
    fn can_travel_across_a_stock_notch_within_the_bounding_box() {
        let stock = Outline::new(
            crate::geometry::polygon(vec![
                xy(0.0, 0.0),
                xy(90.0, 0.0),
                xy(90.0, 80.0),
                xy(55.0, 80.0),
                xy(55.0, 22.0),
                xy(35.0, 22.0),
                xy(35.0, 80.0),
                xy(0.0, 80.0),
            ])
            .unwrap(),
        );
        let parts = [
            Profile::new("Left", rectangle(xy(10.0, 55.0), xy(26.0, 70.0))),
            Profile::new("Right", rectangle(xy(64.0, 55.0), xy(80.0, 70.0))),
        ];
        let path = plan(&stock, &parts, PlasmaSettings::default()).unwrap();
        let travel = &path.traverses[0];
        assert_eq!(travel.mode, TravelMode::Normal);
        assert!(
            travel
                .points
                .iter()
                .all(|&point| stock.bounds.intersects(&Point::from(point)))
        );
        assert!(
            !stock
                .shape
                .relate(&LineString::new(travel.points.clone()))
                .is_covers()
        );
    }

    #[test]
    fn high_retract_cannot_make_a_blocked_cut_valid() {
        let parts = [
            Profile::new("Left", rectangle(xy(8.0, 10.0), xy(28.0, 30.0))),
            Profile::new("Right", rectangle(xy(30.0, 10.0), xy(50.0, 30.0))),
        ];
        let defaults = PlasmaSettings::default();
        let check = check_spacing(&parts, defaults);
        assert_eq!(check.affected, BTreeSet::from([0, 1]));
        let warning = check.first_warning.unwrap();
        assert!(warning.contains("0.60 mm between cuts, with 6.00 mm XY clearance"));
        assert_eq!(plan(&sheet(70.0), &parts, defaults).unwrap_err(), warning);
        let settings = PlasmaSettings {
            xy_clearance: 0.0,
            ..defaults
        };
        assert!(check_spacing(&parts, settings).first_warning.is_none());
        assert!(plan(&sheet(70.0), &parts, settings).is_ok());
    }

    #[test]
    fn body3_plans_with_default_slug_handling_and_full_travel_clearance() {
        let dxf = include_bytes!("../example-dxf/example-2-01-Body3-f0.dxf");
        let mut parts = dxf_profiles("Body3", &mut dxf.as_slice()).unwrap();
        let [part] = parts.as_mut_slice() else {
            panic!("Body3 must import as one profile");
        };
        assert_eq!(part.outline.shape.interiors().len(), 2);
        part.position = part.position + xy(20.0, 20.0);
        let stock = sheet(100.0);
        let defaults = PlasmaSettings::default();
        assert!(defaults.ignore_hole_slug_clearance);
        assert_eq!(defaults.xy_clearance, 6.0);
        let parts = std::slice::from_ref(part);
        let strict = PlasmaSettings {
            ignore_hole_slug_clearance: false,
            ..defaults
        };
        let error = plan(&stock, parts, strict).unwrap_err();
        assert!(
            error.contains("clearance for the outside contour"),
            "{error}"
        );

        for lead_out_enabled in [false, true] {
            let settings = PlasmaSettings {
                lead_out_enabled,
                lead_out_early: 0.5,
                ..defaults
            };
            let path = plan(&stock, parts, settings).unwrap();
            assert_eq!(
                path.cuts.iter().map(|cut| cut.kind).collect::<Vec<_>>(),
                [ContourKind::Hole, ContourKind::Hole, ContourKind::Outside],
            );
            assert_eq!(path.settings.xy_clearance, defaults.xy_clearance);
            let mut radii: Vec<_> = path.cuts[..2]
                .iter()
                .map(|cut| {
                    let [Segment::Arc { center, sweep, .. }] = cut.contour.as_slice() else {
                        panic!("Each round hole should be a single circular move");
                    };
                    assert!(*sweep > 350.0 && *sweep <= 360.0 + 1e-8);
                    distance(cut.entry(), *center)
                })
                .collect();
            radii.sort_by(f64::total_cmp);
            assert!((radii[0] - 3.331128874).abs() < 1e-8);
            assert!((radii[1] - 3.601162634).abs() < 1e-8);
            let outer = &path.cuts[2];
            let mut from = outer.entry();
            let mut fillet = false;
            for segment in &outer.contour {
                if let Segment::Arc { center, sweep, .. } = segment {
                    fillet |= *sweep < 0.0 && (distance(from, *center) - 4.7).abs() < 1e-8;
                }
                from = segment.end();
            }
            assert!(fillet);

            let neighbor = Profile::new("Neighbor", rectangle(xy(68.0, 20.0), xy(88.0, 45.0)));
            let close_parts = [part.clone(), neighbor];
            assert!(
                check_spacing(&close_parts, settings)
                    .first_warning
                    .is_some()
            );
            assert!(
                plan(&stock, &close_parts, settings)
                    .unwrap_err()
                    .contains("are too close")
            );
        }
    }

    #[test]
    fn body3_manual_hole_entry_is_projected_onto_the_rotated_arc() {
        let dxf = include_bytes!("../example-dxf/example-2-01-Body3-f0.dxf");
        let mut part = dxf_profiles("Body3", &mut dxf.as_slice())
            .unwrap()
            .remove(0);
        part.position = xy(50.0, 50.0);
        part.angle = 33.0;
        let contour = ProfileContour::Hole(0);
        let entry = EntryPoint {
            edge: 2,
            fraction: 0.37,
        };
        let nominal_entry = entry.point(part.outline.contour(contour));
        let Segment::Arc { center, .. } = part.curves(contour).unwrap()[0].movement else {
            panic!("Body3 has a circular hole");
        };
        let settings = PlasmaSettings {
            lead_in_enabled: false,
            ..PlasmaSettings::default()
        };
        let nominal = nominal_entry - center;
        let offset = settings.kerf_width / 2.0;
        let radius = distance(part.curves(contour).unwrap()[0].start, center) - offset;
        let target = part.transform(center + nominal * (radius / distance(nominal_entry, center)));
        part.set_entry(contour, entry);
        let path = plan(&sheet(100.0), &[part], settings).unwrap();
        assert!(path.cuts.iter().any(|cut| {
            cut.kind == ContourKind::Hole
                && matches!(cut.contour.as_slice(), [Segment::Arc { .. }])
                && distance(cut.entry(), target) < 1e-8
        }));
    }

    #[test]
    fn cutting_close_to_a_slug_still_requires_a_clear_travel_move() {
        let outer = rectangle(xy(20.0, 20.0), xy(65.0, 45.0));
        let hole = rectangle(xy(45.0, 35.0), xy(55.0, 41.0));
        let mut part = Profile::new(
            "Plate",
            Polygon::new(outer.exterior().clone(), vec![hole.exterior().clone()]),
        );
        let contour = ProfileContour::Outside;
        let entry = xy(50.0, 45.0);
        let local = part.local_point(entry);
        let (edge, top) = part
            .outline
            .contour(contour)
            .lines()
            .enumerate()
            .find(|(_, edge)| edge.start.y == local.y && edge.end.y == local.y)
            .unwrap();
        part.set_entry(
            contour,
            EntryPoint {
                edge,
                fraction: (local.x - top.start.x) / (top.end.x - top.start.x),
            },
        );
        let settings = PlasmaSettings {
            kerf_width: 0.0,
            lead_in_enabled: false,
            ignore_hole_slug_clearance: true,
            ..PlasmaSettings::default()
        };
        let stock = sheet(100.0);
        let parts = std::slice::from_ref(&part);
        let path = plan(&stock, parts, settings).unwrap();
        assert_eq!(path.cuts[1].entry(), entry);
        assert_eq!(
            path.traverses[0].mode,
            TravelMode::HighRetract {
                height: settings.resolved_high_retract(),
            }
        );
        let no_clearance = PlasmaSettings {
            xy_clearance: 0.0,
            ..settings
        };
        let path = plan(&stock, parts, no_clearance).unwrap();
        assert_eq!(path.traverses[0].mode, TravelMode::Normal);
    }

    #[test]
    fn keeps_a_required_high_retract_in_the_complete_plan() {
        let stock = Outline::new(rectangle(xy(0.0, 0.0), xy(55.0, 30.0)));
        let parts = [
            Profile::new("Left", rectangle(xy(7.0, 0.75), xy(27.0, 29.25))),
            Profile::new("Right", rectangle(xy(28.5, 0.75), xy(48.5, 29.25))),
        ];
        let settings = PlasmaSettings {
            kerf_width: 0.0,
            xy_clearance: 1.0,
            high_retract_height: Some(33.0),
            ..Default::default()
        };
        let path = plan(&stock, &parts, settings).unwrap();
        assert_eq!(path.high_retract_count, 1);
        assert_eq!(
            path.traverses[0].mode,
            TravelMode::HighRetract { height: 33.0 }
        );
    }

    #[test]
    fn manual_entries_follow_rotation_kerf_and_enabled_contours() {
        let outer = rectangle(xy(20.0, 20.0), xy(120.0, 90.0));
        let holes = [
            rectangle(xy(35.0, 40.0), xy(55.0, 65.0)),
            rectangle(xy(80.0, 40.0), xy(100.0, 65.0)),
        ];
        let mut part = Profile::new(
            "Frame",
            Polygon::new(
                outer.exterior().clone(),
                holes.iter().map(|hole| hole.exterior().clone()).collect(),
            ),
        );
        let outside = ProfileContour::Outside;
        let hole = ProfileContour::Hole(1);
        let choose_right = |contour| {
            let ring = part.outline.contour(contour);
            let right = ring.bounding_rect().unwrap().max().x;
            EntryPoint {
                edge: ring
                    .lines()
                    .position(|edge| edge.start.x == right && edge.end.x == right)
                    .unwrap(),
                fraction: 0.39,
            }
        };
        let outside_entry = choose_right(outside);
        let hole_entry = choose_right(hole);
        part.set_entry(outside, outside_entry);
        part.set_entry(hole, hole_entry);
        part.toggle_cut(ProfileContour::Hole(0));
        part.position = xy(150.0, 100.0);
        part.angle = 90.0;
        let stock = Outline::new(rectangle(xy(0.0, 0.0), xy(300.0, 200.0)));
        let settings = PlasmaSettings::default();
        let offset = settings.kerf_width / 2.0;
        let path = plan(&stock, std::slice::from_ref(&part), settings).unwrap();
        assert_eq!(path.cuts.len(), 2);
        for (cut, contour, entry, offset_x) in [
            (&path.cuts[0], hole, hole_entry, -offset),
            (&path.cuts[1], outside, outside_entry, offset),
        ] {
            let target =
                part.transform(entry.point(part.outline.contour(contour)) + xy(offset_x, 0.0));
            assert!(
                distance(cut.entry(), target) < 1e-5,
                "{cut:?} versus {target:?}"
            );
            assert_ne!(cut.pierce, cut.entry());
        }

        let oversized = PlasmaSettings {
            lead_in_radius: 80.0,
            ..settings
        };
        let error = plan(&stock, &[part], oversized).unwrap_err();
        assert!(error.contains("The selected entry does not fit"), "{error}");
    }

    #[test]
    fn five_nested_sample_parts_face_the_next_part_with_lead_out() {
        let mut dxf = include_bytes!("../example-dxf/example-1-01-Body1-f4.dxf").as_slice();
        let part = dxf_profiles("Sample", &mut dxf).unwrap().remove(0);
        let study = crate::study::Study::new(1, "Sample".into());
        let layout = nest(
            &study.sheet,
            vec![part; 5],
            NestSettings {
                gap: 11.5,
                margin: 5.0,
                ..Default::default()
            },
        );
        assert_eq!(layout.placed, 5);
        let settings = PlasmaSettings {
            lead_out_enabled: true,
            ..study.plasma
        };
        let path = plan(&study.sheet, &layout.profiles, settings).unwrap();

        assert_eq!(path.high_retract_count, 0);
        for index in [8, 11] {
            let cut = &path.cuts[index];
            let next = &path.cuts[index + 1];
            let source = layout.profiles[cut.part_index].bounds();
            let target = layout.profiles[next.part_index].bounds();
            assert_eq!(cut.kind, ContourKind::Outside);
            assert!(target.min().x > source.max().x);
            assert!(
                cut.entry().x >= source.max().x,
                "Cut {} enters at {:?} on {source:?}",
                index + 1,
                cut.entry()
            );
            assert_eq!(path.traverses[index].mode, TravelMode::Normal);
            assert_eq!(path.traverses[index].points, [cut.exit(), next.pierce]);
        }
    }

    #[test]
    fn plans_six_nested_sample_parts() {
        let mut dxf = include_bytes!("../example-dxf/example-1-01-Body1-f4.dxf").as_slice();
        let part = dxf_profiles("Sample", &mut dxf).unwrap().remove(0);
        let stock = Outline::new(rectangle(xy(0.0, 0.0), xy(300.0, 200.0)));
        let layout = nest(&stock, vec![part; 6], NestSettings::default());
        assert_eq!(layout.placed, 6);
        let settings = PlasmaSettings::default();
        let path = plan(&stock, &layout.profiles, settings).unwrap();
        let footprints: Vec<_> = layout
            .profiles
            .iter()
            .map(|part| {
                let material = compensated(
                    part.outline.shape.map_coords(|point| part.transform(point)),
                    settings.kerf_width / 2.0,
                )
                .unwrap();
                Footprint {
                    bounds: material.bounding_rect().unwrap(),
                    material,
                }
            })
            .collect();
        let graph = neighbors::Graph::new(&footprints);
        // Nesting numbers the bottom row first. In the example's top-first
        // numbering, bottom-row indices 0 and 2 are parts 3 and 5.
        assert_eq!(
            footprints
                .iter()
                .filter(|part| part.bounds.center().y < 50.0)
                .count(),
            4
        );
        assert!(!graph.linked(0, 2));
        let order: Vec<_> = path
            .cuts
            .iter()
            .filter(|cut| cut.kind == ContourKind::Outside)
            .map(|cut| cut.part_index)
            .collect();
        assert_eq!(order.len(), 6);
        assert_eq!(path.high_retract_count, 0);
        assert!(
            order.windows(2).all(|pair| graph.linked(pair[0], pair[1])),
            "{order:?}"
        );
    }

    #[test]
    fn outside_cut_starts_on_the_side_facing_the_next_part() {
        let stock = Outline::new(rectangle(xy(0.0, 0.0), xy(120.0, 60.0)));
        let parts: Vec<_> = [10.0, 45.0, 80.0]
            .into_iter()
            .map(|x| Profile::new("Rectangle", rectangle(xy(x, 15.0), xy(x + 25.0, 45.0))))
            .collect();
        let path = plan(&stock, &parts, PlasmaSettings::default()).unwrap();
        assert_eq!(path.high_retract_count, 0);
        let middle = &path.cuts[1];
        let next = &path.cuts[2];
        assert_eq!(middle.part_index, 1);
        let towards = (parts[next.part_index].position.x - parts[1].position.x).signum();
        let entry = middle.entry();
        assert!(
            (entry.x - parts[1].position.x) * towards > 12.0,
            "{entry:?}"
        );
        assert_eq!(middle.contour.last().unwrap().end(), entry);
    }

    #[test]
    fn hole_chain_finishes_at_the_outside_pierce_facing_the_next_part() {
        let stock = Outline::new(rectangle(xy(0.0, 0.0), xy(160.0, 80.0)));
        let outer = rectangle(xy(10.0, 20.0), xy(110.0, 62.0));
        let holes = [24.0, 48.0, 76.0].map(|x| {
            rectangle(xy(x, 32.0), xy(x + 12.0, 48.0))
                .exterior()
                .clone()
        });
        let parts = [
            Profile::new(
                "Three holes",
                Polygon::new(outer.exterior().clone(), holes.into()),
            ),
            Profile::new("Next", rectangle(xy(122.0, 20.0), xy(146.0, 62.0))),
        ];
        let path = plan(&stock, &parts, PlasmaSettings::default()).unwrap();
        assert_eq!(path.high_retract_count, 0);
        for (index, right_edge) in [36.0, 60.0, 88.0].into_iter().enumerate() {
            let cut = &path.cuts[index];
            assert_eq!(cut.part_index, 0);
            assert_eq!(cut.kind, ContourKind::Hole);
            let exit = cut.entry();
            assert!((exit.x - (right_edge - 0.7)).abs() < 1e-4, "{exit:?}");
            assert_eq!(path.traverses[index].points.first(), Some(&exit));
            assert_eq!(
                path.traverses[index].points.last(),
                Some(&path.cuts[index + 1].pierce)
            );
        }
        let outside = &path.cuts[3];
        assert_eq!(outside.part_index, 0);
        assert_eq!(outside.kind, ContourKind::Outside);
        assert!(outside.entry().x > 110.0);
    }

    #[test]
    fn plans_four_by_two_sample_grid() {
        let mut dxf = include_bytes!("../example-dxf/example-1-01-Body1-f4.dxf").as_slice();
        let part = dxf_profiles("Sample", &mut dxf).unwrap().remove(0);
        let bounds = part.outline.bounds;
        let size = xy(bounds.width(), bounds.height());
        let defaults = PlasmaSettings::default();
        let tight_layout = PlasmaSettings {
            xy_clearance: 1.0,
            ..defaults
        };
        for (gap, settings) in [(3.0, tight_layout), (6.0, tight_layout), (12.0, defaults)] {
            let pitch = size + xy(gap, gap);
            let parts: Vec<_> = (0..8)
                .map(|index| {
                    let mut part = part.clone();
                    part.position = xy(
                        5.0 + pitch.x * (index % 4) as f64,
                        5.0 + pitch.y * (index / 4) as f64,
                    ) + size / 2.0;
                    part
                })
                .collect();
            let stock = Outline::new(rectangle(
                xy(0.0, 0.0),
                xy(10.0 + 3.0 * pitch.x, 10.0 + pitch.y) + size,
            ));
            let start = std::time::Instant::now();
            let path = plan(&stock, &parts, settings).unwrap();
            eprintln!(
                "4 × 2 DXF with {gap} mm gaps: {:.3?}, {:.2} mm XY travel",
                start.elapsed(),
                path.travel_distance
            );
            let repeat = plan(&stock, &parts, settings).unwrap();
            assert_eq!(path.cuts.len(), 24);
            assert_eq!(path.traverses, repeat.traverses);
            assert_eq!(path.high_retract_count, 0);
            assert_eq!(path.travel_distance, repeat.travel_distance);
            let mut completed = [false; 8];
            let (groups, _) = path.cuts.as_chunks::<3>();
            let (repeated_groups, _) = repeat.cuts.as_chunks::<3>();
            for (group, repeated) in groups.iter().zip(repeated_groups) {
                let part = group[0].part_index;
                assert!(!completed[part]);
                completed[part] = true;
                for (index, (cut, repeated)) in group.iter().zip(repeated).enumerate() {
                    assert_eq!(cut.part_index, part);
                    assert_eq!(cut.part_index, repeated.part_index);
                    assert_eq!(cut.pierce, repeated.pierce);
                    assert_eq!(cut.entry(), repeated.entry());
                    assert_eq!(
                        cut.kind,
                        if index < 2 {
                            ContourKind::Hole
                        } else {
                            ContourKind::Outside
                        }
                    );
                }
            }
        }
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
