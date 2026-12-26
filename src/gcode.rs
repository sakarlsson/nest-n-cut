use std::fmt::Write;

use serde::{Deserialize, Serialize};

use crate::{
    geometry::{Profile, XY, cross, dot},
    toolpath::{ContourKind, Segment, Toolpath},
};

const CONSTANT_VELOCITY: &str = "G64 (Constant velocity)\n";
const EXACT_STOP: &str = "G61 (Exact stop at sharp corners)\n";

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
    pub exact_stop_at_corners: bool,
    pub exact_stop_min_angle: f64,
}

impl Default for Mach3Settings {
    fn default() -> Self {
        Self {
            probe_limit: -100.0,
            probe_feed: 400.0,
            dwell_unit: None,
            exact_stop_at_corners: false,
            exact_stop_min_angle: 89.0,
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
    motions: Vec<(usize, Motion)>,
}

#[derive(Clone, Copy)]
pub(crate) struct Motion {
    pub from: XY,
    pub segment: Segment,
    pub start_height: f64,
    pub end_height: f64,
}

impl Program {
    pub fn motion_at(&self, cursor: usize) -> Option<Motion> {
        // The post generates ASCII, including its comments, so cursor and byte indices agree.
        let line = self
            .code
            .get(..cursor)?
            .rfind('\n')
            .map_or(0, |end| end + 1);
        let index = self
            .motions
            .binary_search_by_key(&line, |&(start, _)| start)
            .ok()?;
        Some(self.motions[index].1)
    }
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
    if machine.exact_stop_at_corners && !(0.0..=180.0).contains(&machine.exact_stop_min_angle) {
        return Err("Set a minimum turn angle between 0 and 180 degrees".into());
    }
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
        height: travel_height,
        motions: Vec::new(),
    };
    writeln!(writer.code, "(Nest and Cut - {})", comment(study_name)).unwrap();
    writeln!(
        writer.code,
        "(Mach3 plasma - G54 XY sheet origin - dwell in {})",
        dwell.label()
    )
    .unwrap();
    writer.code.push_str(concat!(
        "G21 (Millimetres)\n",
        "G90 (Absolute position coordinates)\n",
        "G17 (XY plane for arcs)\n",
        "G15 (Cancel polar coordinates)\n",
        "G91.1 (Incremental I and J arc centres)\n",
        "G94 (Feed in millimetres per minute)\n",
        "G40 (Cancel cutter radius compensation)\n",
        "G49 (Cancel tool length compensation)\n",
        "G50 (Reset axis scaling)\n",
        "G69 (Cancel coordinate rotation)\n",
        "G80 (Cancel motion mode and canned cycles)\n",
        "G54 (Select the sheet work offset)\n",
        "M5 (Torch off)\n",
    ));
    writer.code.push_str(CONSTANT_VELOCITY);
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
            let height = travel.mode.height(settings);
            writer.vertical(height, format_args!("G0 Z{}", number(height)));
            for &point in &travel.points[1..] {
                writer.rapid(point);
            }
        }

        writer.vertical(
            settings.touch_calibration,
            format_args!(
                "G31 Z{} F{}",
                number(machine.probe_limit),
                number(machine.probe_feed)
            ),
        );
        // Mach3 reports the trip point separately from the settled Z position.
        // Move straight to the pierce height relative to that trip, then set work Z.
        writer.vertical(
            settings.pierce_height,
            format_args!("G0 Z[#2002+{}]", number(pierce_lift)),
        );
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
        writer.vertical(
            settings.cutting_height,
            format_args!(
                "G1 Z{} F{}",
                number(settings.cutting_height),
                number(settings.lead_speed.min(settings.cut_speed))
            ),
        );
        if let Some(lead) = cut.lead_in {
            writer.cut(lead, settings.lead_speed);
        }
        let mut exact_stop = false;
        for (index, &segment) in cut.contour.iter().enumerate() {
            let stop_at_end = machine.exact_stop_at_corners
                && cut.contour.get(index + 1).is_some_and(|&next| {
                    sharp_line_corner(writer.point, segment, next, machine.exact_stop_min_angle)
                });
            if exact_stop != stop_at_end {
                writer.code.push_str(if stop_at_end {
                    EXACT_STOP
                } else {
                    CONSTANT_VELOCITY
                });
                exact_stop = stop_at_end;
            }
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
    writer.code.push('\n');
    writer.vertical(end_height, format_args!("G0 Z{}", number(end_height)));
    writer.code.push_str("M30\n");
    Ok(Program {
        code: writer.code,
        motions: writer.motions,
    })
}

fn sharp_line_corner(from: XY, incoming: Segment, outgoing: Segment, min_angle: f64) -> bool {
    let (Segment::Line { to: corner }, Segment::Line { to }) = (incoming, outgoing) else {
        return false;
    };
    if from == corner || corner == to {
        return false;
    }
    let incoming = corner - from;
    let outgoing = to - corner;
    let turn = cross(incoming, outgoing)
        .abs()
        .atan2(dot(incoming, outgoing))
        .to_degrees();
    turn > 1e-9 && turn >= min_angle
}

struct Writer {
    code: String,
    origin: XY,
    point: XY,
    height: f64,
    motions: Vec<(usize, Motion)>,
}

impl Writer {
    fn record(&mut self, segment: Segment, end_height: f64) {
        self.motions.push((
            self.code.len(),
            Motion {
                from: self.point,
                segment,
                start_height: self.height,
                end_height,
            },
        ));
    }

    fn vertical(&mut self, height: f64, command: std::fmt::Arguments<'_>) {
        self.record(Segment::Line { to: self.point }, height);
        writeln!(self.code, "{command}").unwrap();
        self.height = height;
    }

    fn rapid(&mut self, to: XY) {
        let work = to - self.origin;
        self.record(Segment::Line { to }, self.height);
        writeln!(self.code, "G0 X{} Y{}", number(work.x), number(work.y)).unwrap();
        self.point = to;
    }

    fn cut(&mut self, segment: Segment, feed: f64) {
        let to = segment.end();
        let work = to - self.origin;
        match segment {
            Segment::Line { .. } => {
                self.record(segment, self.height);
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
                let command = if sweep > 0.0 { "G3" } else { "G2" };
                let x = number(work.x);
                let y = number(work.y);
                let from = self.point - self.origin;
                // A tiny arc that rounds to its start would be read as a full circle.
                if sweep.abs() >= 180.0 || x != number(from.x) || y != number(from.y) {
                    self.record(segment, self.height);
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
        geometry::{ORIGIN, Outline, rectangle, xy},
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
    fn exact_stop_brackets_both_notch_arrivals_and_restores_cv_before_departure() {
        let parts = [Profile::new(
            "Notch",
            rectangle(xy(10.0, 10.0), xy(50.0, 50.0)),
        )];
        let sheet = Outline::new(rectangle(ORIGIN, xy(100.0, 100.0)));
        let mut path = plan(&sheet, &parts, PlasmaSettings::default()).unwrap();
        let cut = &mut path.cuts[0];
        cut.pierce = xy(18.7, 40.0);
        cut.lead_in = None;
        cut.lead_out = None;
        cut.contour = vec![
            Segment::Line { to: xy(18.7, 25.7) },
            Segment::Line { to: xy(21.3, 25.7) },
            Segment::Line { to: xy(21.3, 40.0) },
            Segment::Arc {
                to: xy(22.0, 40.7),
                center: xy(22.0, 40.0),
                sweep: -90.0,
            },
            Segment::Line { to: xy(40.0, 40.7) },
        ];
        let machine = setup(DwellUnit::Seconds);
        let export = |machine| {
            mach3(
                "Notch",
                &parts,
                &path,
                ORIGIN,
                machine,
                ProgramEnd::default(),
            )
            .unwrap()
        };
        let normal = export(machine);
        let corners = export(Mach3Settings {
            exact_stop_at_corners: true,
            ..machine
        });
        let wider_threshold = export(Mach3Settings {
            exact_stop_at_corners: true,
            exact_stop_min_angle: 91.0,
            ..machine
        });
        assert_eq!(wider_threshold.code, normal.code);
        let feed = number(path.settings.cut_speed);
        assert!(corners.code.contains(&format!(
            "\n{EXACT_STOP}G1 X18.7 Y25.7 F{feed}\nG1 X21.3 Y25.7 F{feed}\n{CONSTANT_VELOCITY}G1 X21.3 Y40 F{feed}\nG2 X22 Y40.7 "
        )));
        assert_eq!(corners.code.matches(EXACT_STOP).count(), 1);
        assert_eq!(corners.code.matches(CONSTANT_VELOCITY).count(), 2);
        let (before_return, after_return) = corners.code.rsplit_once(CONSTANT_VELOCITY).unwrap();
        assert_eq!(
            before_return.replace(EXACT_STOP, "") + after_return,
            normal.code
        );
        assert!(
            corners
                .motion_at(corners.code.find("G61").unwrap())
                .is_none()
        );
        let arrival = corners
            .motion_at(corners.code.find("G1 X18.7").unwrap())
            .unwrap();
        assert_eq!(arrival.segment.end(), xy(18.7, 25.7));
    }

    #[test]
    fn lowering_the_threshold_includes_shallow_turns_and_skips_straight_moves() {
        let corner = xy(1.0, 0.0);
        let incoming = Segment::Line { to: corner };
        for side in [-1.0, 1.0] {
            let shallow = Segment::Line {
                to: xy(2.0, 0.25 * side),
            };
            assert!(!sharp_line_corner(ORIGIN, incoming, shallow, 89.0));
            assert!(sharp_line_corner(ORIGIN, incoming, shallow, 10.0));
        }
        let straight = Segment::Line { to: xy(2.0, 0.0) };
        assert!(!sharp_line_corner(ORIGIN, incoming, straight, 0.0));
        assert!(!sharp_line_corner(ORIGIN, incoming, incoming, 0.0));
    }

    #[test]
    fn preview_commands_map_to_sheet_geometry_with_a_custom_origin() {
        let parts = [Profile::new(
            "Square",
            rectangle(xy(20.0, 20.0), xy(70.0, 70.0)),
        )];
        let sheet = Outline::new(rectangle(ORIGIN, xy(100.0, 100.0)));
        let path = plan(&sheet, &parts, PlasmaSettings::default()).unwrap();
        let origin = xy(100.0, 10.0);
        let program = mach3(
            "Square",
            &parts,
            &path,
            origin,
            setup(DwellUnit::Seconds),
            ProgramEnd::default(),
        )
        .unwrap();
        let cut = &path.cuts[0];
        let motion = |command: &str| {
            let start = program.code.find(command).unwrap() + 1;
            program.motion_at(start + command.len() - 1)
        };
        let rapid = motion("\nG0 X").unwrap();
        assert_eq!(rapid.from, cut.pierce);
        assert_eq!(rapid.segment.end(), cut.pierce);
        let probe = motion("\nG31 Z").unwrap();
        assert_eq!(probe.segment.end(), cut.pierce);
        assert_eq!(probe.end_height, path.settings.touch_calibration);
        let arc = motion("\nG3 X").unwrap();
        assert_eq!(arc.from, cut.pierce);
        assert!(matches!(arc.segment, Segment::Arc { .. }));
        let line = motion("\nG1 X").unwrap();
        assert_eq!(line.from, arc.segment.end());
        assert_eq!(line.segment.end(), cut.contour[0].end());
        assert_eq!(line.end_height, path.settings.cutting_height);
        assert!(motion("\nM3").is_none());
        assert!(motion("\n(Cut ").is_none());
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
        assert!(code.contains(&format!("M5 (Torch off)\n{CONSTANT_VELOCITY}G0 Z7.3\n")));
        assert_eq!(code.matches(CONSTANT_VELOCITY).count(), 1);
        assert!(!code.lines().any(|line| line.starts_with("G61")));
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
