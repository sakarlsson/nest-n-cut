use std::fmt::Write;

use geo::Rect;
use serde::{Deserialize, Serialize};

use crate::{
    geometry::{Profile, XY, xy},
    toolpath::{ContourKind, Segment, Toolpath},
};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub enum DwellUnit {
    Seconds,
    Milliseconds,
}

impl DwellUnit {
    pub fn label(self) -> &'static str {
        match self {
            Self::Seconds => "Seconds",
            Self::Milliseconds => "Milliseconds",
        }
    }

    fn duration(self, seconds: f64) -> f64 {
        match self {
            Self::Seconds => seconds,
            Self::Milliseconds => seconds * 1000.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct Mach3Settings {
    pub probe_limit: f64,
    pub probe_feed: f64,
    pub dwell_unit: Option<DwellUnit>,
}

impl Default for Mach3Settings {
    fn default() -> Self {
        Self {
            probe_limit: -100.0,
            probe_feed: 400.0,
            dwell_unit: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct ProgramEnd {
    pub retract: bool,
    pub height: f64,
}

impl Default for ProgramEnd {
    fn default() -> Self {
        Self {
            retract: false,
            height: 200.0,
        }
    }
}

pub struct Program {
    pub code: String,
    pub bounds: Rect,
}

pub fn mach3(
    study_name: &str,
    profiles: &[Profile],
    path: &Toolpath,
    origin: XY,
    machine: Mach3Settings,
    end: ProgramEnd,
) -> Result<Program, String> {
    let settings = path.settings;
    settings.validate()?;
    let Some(first) = path.cuts.first() else {
        return Err("Calculate a toolpath with at least one cut".into());
    };
    if !(-1000.0..=0.0).contains(&machine.probe_limit)
        || machine.probe_limit >= settings.touch_calibration.min(0.0)
    {
        return Err("Set a negative probe limit below the touch-off Z setting".into());
    }
    if !(0.01..=100_000.0).contains(&machine.probe_feed) {
        return Err("Set the machine's probe feed".into());
    }
    let dwell = machine
        .dwell_unit
        .ok_or("Select the dwell unit configured in Mach3")?;
    let pierce_lift = settings.pierce_height - settings.touch_calibration;
    if pierce_lift <= 0.0 {
        return Err("Pierce height must be above the touch-off Z setting".into());
    }
    let travel_height = settings.resolved_travel_retract();
    if end.retract && !(travel_height..=1000.0).contains(&end.height) {
        return Err(format!(
            "Final retract must be at least {travel_height:.2} mm and at most 1000 mm"
        ));
    }
    if path.traverses.len() != path.cuts.len() - 1
        || path
            .traverses
            .iter()
            .zip(path.cuts.windows(2))
            .any(|(travel, cuts)| {
                travel.points.first() != Some(&cuts[0].exit())
                    || travel.points.last() != Some(&cuts[1].pierce)
            })
    {
        return Err(
            "The toolpath has incomplete travel moves. Recalculate it before exporting".into(),
        );
    }

    let mut writer = Writer {
        code: String::new(),
        origin,
        point: first.pierce,
        bounds: Rect::new(first.pierce - origin, first.pierce - origin),
    };
    writeln!(writer.code, "(Nest and Cut - {})", comment(study_name)).unwrap();
    writeln!(
        writer.code,
        "(Mach3 plasma - G54 XY sheet origin - dwell in {})",
        dwell.label()
    )
    .unwrap();
    writer
        .code
        .push_str("G21\nG90\nG17\nG15\nG91.1\nG94\nG40\nG49\nG50\nG69\nG80\nG54\nM5\n");
    writeln!(writer.code, "G0 Z{}", number(travel_height)).unwrap();
    writer.rapid(first.pierce);

    for (index, cut) in path.cuts.iter().enumerate() {
        let profile = profiles
            .get(cut.part_index)
            .ok_or("The toolpath refers to a missing profile")?;
        let kind = match cut.kind {
            ContourKind::Hole => "hole",
            ContourKind::Outside => "outside",
        };
        writeln!(
            writer.code,
            "\n(Cut {} - {} - {kind})",
            index + 1,
            comment(&profile.name)
        )
        .unwrap();

        if index > 0 {
            let travel = &path.traverses[index - 1];
            writeln!(writer.code, "G0 Z{}", number(travel.mode.height(settings))).unwrap();
            for &point in &travel.points[1..] {
                writer.rapid(point);
            }
        }

        writeln!(
            writer.code,
            "G31 Z{} F{}",
            number(machine.probe_limit),
            number(machine.probe_feed)
        )
        .unwrap();
        // Mach3 reports the trip point separately from the settled Z position.
        // Move straight to the pierce height relative to that trip, then set work Z.
        writeln!(writer.code, "G0 Z[#2002+{}]", number(pierce_lift)).unwrap();
        writeln!(writer.code, "G92 Z{}", number(settings.pierce_height)).unwrap();
        writer.code.push_str("M3\n");
        if settings.pierce_delay > 0.0 {
            writeln!(
                writer.code,
                "G4 P{}",
                number(dwell.duration(settings.pierce_delay))
            )
            .unwrap();
        }
        writeln!(
            writer.code,
            "G1 Z{} F{}",
            number(settings.cutting_height),
            number(settings.lead_speed.min(settings.cut_speed))
        )
        .unwrap();
        if let Some(lead) = cut.lead_in {
            writer.cut(lead, settings.lead_speed);
        }
        for &segment in &cut.contour {
            writer.cut(segment, settings.cut_speed);
        }
        if let Some(lead) = cut.lead_out {
            writer.cut(lead, settings.lead_speed);
        }
        writer.code.push_str("M5\n");
    }

    let end_height = if end.retract {
        end.height
    } else {
        travel_height
    };
    writeln!(writer.code, "\nG0 Z{}\nM30", number(end_height)).unwrap();
    Ok(Program {
        code: writer.code,
        bounds: writer.bounds,
    })
}

struct Writer {
    code: String,
    origin: XY,
    point: XY,
    bounds: Rect,
}

impl Writer {
    fn rapid(&mut self, to: XY) {
        let work = to - self.origin;
        writeln!(self.code, "G0 X{} Y{}", number(work.x), number(work.y)).unwrap();
        self.point = to;
        self.include(to);
    }

    fn cut(&mut self, segment: Segment, feed: f64) {
        let to = segment.end();
        let work = to - self.origin;
        match segment {
            Segment::Line { .. } => {
                writeln!(
                    self.code,
                    "G1 X{} Y{} F{}",
                    number(work.x),
                    number(work.y),
                    number(feed)
                )
                .unwrap();
            }
            Segment::Arc { center, sweep, .. } => {
                let offset = center - self.point;
                let arm = self.point - center;
                let radius = arm.x.hypot(arm.y);
                let start_angle = arm.y.atan2(arm.x).to_degrees();
                for (angle, direction) in [
                    (0.0, xy(1.0, 0.0)),
                    (90.0, xy(0.0, 1.0)),
                    (180.0, xy(-1.0, 0.0)),
                    (270.0, xy(0.0, -1.0)),
                ] {
                    if ((angle - start_angle) * sweep.signum()).rem_euclid(360.0) <= sweep.abs() {
                        self.include(center + direction * radius);
                    }
                }
                let command = if sweep > 0.0 { "G3" } else { "G2" };
                let x = number(work.x);
                let y = number(work.y);
                let from = self.point - self.origin;
                // A tiny arc that rounds to its start would be read as a full circle.
                if sweep.abs() >= 180.0 || x != number(from.x) || y != number(from.y) {
                    writeln!(
                        self.code,
                        "{command} X{x} Y{y} I{} J{} F{}",
                        number(offset.x),
                        number(offset.y),
                        number(feed)
                    )
                    .unwrap();
                }
            }
        }
        self.point = to;
        self.include(to);
    }

    fn include(&mut self, point: XY) {
        let point = point - self.origin;
        let min = self.bounds.min();
        let max = self.bounds.max();
        self.bounds = Rect::new(
            xy(min.x.min(point.x), min.y.min(point.y)),
            xy(max.x.max(point.x), max.y.max(point.y)),
        );
    }
}

fn number(value: f64) -> String {
    let value = format!("{value:.5}");
    match value.trim_end_matches('0').trim_end_matches('.') {
        "-0" => "0".into(),
        trimmed => trimmed.into(),
    }
}

fn comment(text: &str) -> String {
    text.chars()
        .take(100)
        .map(|character| match character {
            '(' => '[',
            ')' => ']',
            ' '..='~' => character,
            _ => ' ',
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        geometry::{ORIGIN, Outline, rectangle},
        import::dxf_profiles,
        toolpath::{PlasmaSettings, TravelMode, plan},
    };

    fn setup(unit: DwellUnit) -> Mach3Settings {
        Mach3Settings {
            dwell_unit: Some(unit),
            ..Mach3Settings::default()
        }
    }

    #[test]
    fn probe_defaults_match_the_fusion_mach3_sample() {
        let sample = include_str!("../example-g-code/huvdetalj-4.tap");
        let probe_moves: Vec<_> = sample
            .lines()
            .filter_map(|line| line.strip_prefix("G31 Z"))
            .map(|words| {
                let (limit, feed) = words.split_once(" F").unwrap();
                (limit.parse::<f64>().unwrap(), feed.parse::<f64>().unwrap())
            })
            .collect();
        let settings = Mach3Settings::default();
        assert_eq!(
            probe_moves,
            [(settings.probe_limit, settings.probe_feed); 3]
        );
    }

    #[test]
    fn body3_exports_direct_probe_to_pierce_and_optional_final_retract() {
        let dxf = include_bytes!("../example-dxf/example-2-01-Body3-f0.dxf");
        let mut parts = dxf_profiles("Body3 (face 0)", &mut dxf.as_slice()).unwrap();
        parts[0].position = parts[0].position + xy(15.0, 15.0);
        let sheet = Outline::new(rectangle(xy(0.0, 0.0), xy(100.0, 100.0)));
        let settings = PlasmaSettings {
            lead_out_enabled: true,
            lead_out_early: 0.5,
            ..PlasmaSettings::default()
        };
        let path = plan(&sheet, &parts, settings).unwrap();
        let default_end = ProgramEnd::default();
        let code = mach3(
            "Body3",
            &parts,
            &path,
            sheet.bounds.min(),
            setup(DwellUnit::Seconds),
            default_end,
        )
        .unwrap()
        .code;
        assert!(!code.lines().any(|line| matches!(line, "G61" | "G64")));
        let direct = "G31 Z-100 F400\nG0 Z[#2002+4]\nG92 Z3.8\nM3\nG4 P0.4\nG1 Z1.5 F2000";
        assert_eq!(code.matches(direct).count(), 3);
        assert_eq!(code.matches("\nG3 X").count(), 8);
        assert_eq!(code.matches("\nG2 X").count(), 4);
        assert_eq!(code.matches("\nG1 X").count(), 5);
        let mut from = xy(0.0, 0.0);
        for line in code.lines().filter(|line| matches!(line.split_once(' '), Some(("G0" | "G1" | "G2" | "G3", words)) if words.starts_with('X'))) {
            let word = |axis| line.split_whitespace().find_map(|word| word.strip_prefix(axis))
                .unwrap().parse::<f64>().unwrap();
            let end = xy(word('X'), word('Y'));
            if line.starts_with("G2 ") || line.starts_with("G3 ") {
                let center = from + xy(word('I'), word('J'));
                let radius = crate::geometry::norm(from - center);
                assert!((radius - crate::geometry::norm(end - center)).abs() < 0.0001, "{line}");
            }
            from = end;
        }
        assert!(code.contains("(Cut 1 - Body3 [face 0] - hole)"));
        assert!(code.contains("(Cut 2 - Body3 [face 0] - hole)"));
        assert!(code.contains("(Cut 3 - Body3 [face 0] - outside)"));
        assert!(code.ends_with("M5\n\nG0 Z7.3\nM30\n"));

        let origin = xy(51.0, 15.0);
        let shifted = mach3(
            "Body3",
            &parts,
            &path,
            origin,
            setup(DwellUnit::Seconds),
            default_end,
        )
        .unwrap();
        assert_eq!(code.lines().count(), shifted.code.lines().count());
        for (original, shifted) in code.lines().zip(shifted.code.lines()) {
            for (original, shifted) in original.split_whitespace().zip(shifted.split_whitespace()) {
                let offset = match original.as_bytes()[0] {
                    b'X' if original[1..].parse::<f64>().is_ok() => origin.x,
                    b'Y' if original[1..].parse::<f64>().is_ok() => origin.y,
                    _ => {
                        assert_eq!(original, shifted);
                        continue;
                    }
                };
                assert_eq!(original.as_bytes()[0], shifted.as_bytes()[0]);
                let coordinate = |word: &str| word[1..].parse::<f64>().unwrap();
                assert!((coordinate(original) - coordinate(shifted) - offset).abs() < 1e-8);
            }
        }

        let final_retract = ProgramEnd {
            retract: true,
            ..default_end
        };
        let custom = Mach3Settings {
            probe_limit: -6.0,
            probe_feed: 300.0,
            ..setup(DwellUnit::Milliseconds)
        };
        let code = mach3("Body3", &parts, &path, ORIGIN, custom, final_retract)
            .unwrap()
            .code;
        assert_eq!(code.matches("\nG31 Z-6 F300\n").count(), 3);
        assert_eq!(code.matches("\nG4 P400\n").count(), 3);
        assert_eq!(code.matches("\nG0 Z200\n").count(), 1);
        assert!(code.ends_with("M5\n\nG0 Z200\nM30\n"));
        let short = ProgramEnd {
            height: 2.0,
            ..final_retract
        };
        assert!(
            mach3(
                "Body3",
                &parts,
                &path,
                ORIGIN,
                setup(DwellUnit::Seconds),
                short
            )
            .is_err()
        );
        assert!(
            mach3(
                "Body3",
                &parts,
                &path,
                ORIGIN,
                Mach3Settings::default(),
                default_end
            )
            .is_err()
        );
    }

    #[test]
    fn mach3_keeps_each_travel_waypoint_and_retract_height() {
        let parts = [
            Profile::new("Left", rectangle(xy(7.0, 0.75), xy(27.0, 29.25))),
            Profile::new("Right", rectangle(xy(28.5, 0.75), xy(48.5, 29.25))),
        ];
        let settings = PlasmaSettings {
            kerf_width: 0.0,
            xy_clearance: 1.0,
            high_retract_height: Some(33.0),
            ..PlasmaSettings::default()
        };
        let profile_stock = Outline::new(rectangle(xy(0.0, 0.0), xy(55.0, 30.0)));
        let path = plan(&profile_stock, &parts, settings).unwrap();
        assert_eq!(
            path.traverses[0].mode,
            TravelMode::HighRetract { height: 33.0 }
        );
        let export = |path: &Toolpath| {
            mach3(
                "Two parts",
                &parts,
                path,
                profile_stock.bounds.min(),
                setup(DwellUnit::Seconds),
                ProgramEnd::default(),
            )
            .unwrap()
            .code
        };
        let rapid_xy = |point: XY| format!("G0 X{} Y{}", number(point.x), number(point.y));
        let code = export(&path);
        let expected = rapid_xy(path.cuts[1].pierce);
        assert!(code.contains(&format!("\nG0 Z33\n{expected}\nG31 ")));

        let mut path = path;
        let waypoints = [xy(10.0, 0.0), xy(40.0, 0.0)];
        path.traverses[0].mode = TravelMode::Normal;
        path.traverses[0].points.splice(1..1, waypoints);
        let code = export(&path);
        let [first, second] = waypoints.map(rapid_xy);
        assert!(code.contains(&format!("\nG0 Z7.3\n{first}\n{second}\n{expected}\nG31 ")));
    }
}

#[cfg(test)]
mod reference_tests;
