use super::*;
use crate::{
    geometry::{ORIGIN, Outline, cross, dot, norm, rectangle, xy},
    import::dxf_profiles,
    toolpath::{PlasmaSettings, plan},
};
use geo::{Distance, Euclidean, LineString, Point};

const FUSION: &str = include_str!("../../example-g-code/test-part-f360.tap");
const NEST_TEST_PART: &str = include_str!("../../example-g-code/test-part-nest-n-cut.tap");
const NEST_MULTI_PART: &str = include_str!("../../example-g-code/multi-part-nest-n-cut.tap");

struct Arc {
    center: XY,
    radius: f64,
    sweep: f64,
}

struct CutMove {
    end: XY,
    arc: Option<Arc>,
}

// These fixtures use absolute XY and incremental I/J. Read modal X and Y
// so Fusion's single-axis blocks are checked as well as our full XY blocks.
fn cutting_moves(code: &str, radius_tolerance: f64) -> Vec<Vec<CutMove>> {
    let mut groups = Vec::new();
    let mut active = None;
    let mut position = ORIGIN;
    for (index, line) in code.lines().enumerate() {
        let mut words = line.split_whitespace();
        match words.next() {
            Some("M3") => {
                assert!(active.replace(Vec::new()).is_none());
            }
            Some("M5") => {
                if let Some(cut) = active.take() {
                    assert!(!cut.is_empty());
                    groups.push(cut);
                }
            }
            Some(mode @ ("G0" | "G1" | "G2" | "G3")) => {
                let mut end = position;
                let mut offset = ORIGIN;
                for word in words {
                    let (axis, number) = word.split_at(1);
                    match axis {
                        "X" => end.x = number.parse().unwrap(),
                        "Y" => end.y = number.parse().unwrap(),
                        "I" => offset.x = number.parse().unwrap(),
                        "J" => offset.y = number.parse().unwrap(),
                        _ => (),
                    }
                }
                let arc = if mode == "G2" || mode == "G3" {
                    let center = position + offset;
                    let a = position - center;
                    let b = end - center;
                    let radius = norm(a);
                    assert!(
                        radius > 0.0 && (radius - norm(b)).abs() <= radius_tolerance,
                        "Arc radius mismatch on line {} · {line}",
                        index + 1
                    );
                    let direction = if mode == "G3" { 1.0 } else { -1.0 };
                    let sweep = if end == position {
                        360.0
                    } else {
                        (direction * cross(a, b).atan2(dot(a, b)).to_degrees()).rem_euclid(360.0)
                    };
                    Some(Arc {
                        center,
                        radius,
                        sweep: direction * sweep,
                    })
                } else {
                    None
                };
                if let Some(cut) = &mut active
                    && (end != position || arc.is_some())
                {
                    cut.push(CutMove { end, arc });
                }
                position = end;
            }
            _ => (),
        }
    }
    assert!(active.is_none(), "Unterminated cut");
    groups
}

fn contour(cut: &[CutMove]) -> &[CutMove] {
    let lead = cut
        .iter()
        .position(|movement| movement.arc.is_some())
        .unwrap();
    let entry = &cut[lead];
    let arc = entry.arc.as_ref().unwrap();
    assert!((arc.radius - 1.5).abs() < 0.002);
    assert!((arc.sweep - 120.0).abs() < 0.1);
    let moves = &cut[lead + 1..];
    assert!(norm(moves.last().unwrap().end - entry.end) < 0.002);
    moves
}

fn check_test_part(cuts: &[Vec<CutMove>]) -> &[CutMove] {
    let [hole, outside] = cuts else {
        panic!("Expected a hole cut followed by the outside cut");
    };
    let hole = contour(hole);
    let center = hole[0].arc.as_ref().unwrap().center;
    let sweep: f64 = hole
        .iter()
        .map(|movement| {
            let arc = movement.arc.as_ref().expect("The hole is circular");
            assert!((arc.radius - 6.8).abs() < 0.002);
            assert!(norm(arc.center - center) < 0.002);
            arc.sweep
        })
        .sum();
    assert!((sweep - 360.0).abs() < 0.1);

    let outside = contour(outside);
    assert!(outside.iter().any(|movement| movement.arc.is_none()));
    assert!(major_arc_radius(outside) > 30.0);
    outside
}

fn major_arc_radius(outside: &[CutMove]) -> f64 {
    outside
        .iter()
        .filter_map(|movement| movement.arc.as_ref())
        .map(|arc| arc.radius)
        .max_by(f64::total_cmp)
        .unwrap()
}

fn centered_outline(moves: &[CutMove], hole: &[CutMove]) -> LineString {
    let origin = contour(hole)[0].arc.as_ref().unwrap().center;
    let mut points = vec![moves.last().unwrap().end - origin];
    for movement in moves {
        let to = movement.end - origin;
        let segment = movement
            .arc
            .as_ref()
            .map_or(Segment::Line { to }, |arc| Segment::Arc {
                to,
                center: arc.center - origin,
                sweep: arc.sweep,
            });
        points.extend(segment.points(*points.last().unwrap(), 0.005));
    }
    LineString::new(points)
}

#[test]
fn fresh_test_part_matches_the_reference_cutting_tactics() {
    let fusion = cutting_moves(FUSION, 0.002);
    let fusion_outline = check_test_part(&fusion);
    let historical = cutting_moves(NEST_TEST_PART, 0.0001);
    let historical_outline = check_test_part(&historical);

    let dxf = include_bytes!("../../example-dxf/test-part-solidcraft.dxf");
    let mut parts = dxf_profiles("SolidCraft test part", &mut dxf.as_slice()).unwrap();
    parts[0].position = xy(15.0, 15.0) - parts[0].outline.bounds.min();
    let sheet = Outline::new(rectangle(ORIGIN, xy(300.0, 200.0)));
    let settings = PlasmaSettings {
        cut_speed: 3960.0,
        pierce_delay: 0.2,
        ..PlasmaSettings::default()
    };
    let path = plan(&sheet, &parts, settings).unwrap();
    let machine = Mach3Settings {
        dwell_unit: Some(DwellUnit::Seconds),
        ..Default::default()
    };
    let output = mach3(
        "Test part",
        &parts,
        &path,
        sheet.bounds.min(),
        machine,
        ProgramEnd::default(),
    )
    .unwrap()
    .code;
    let regenerated = cutting_moves(&output, 0.0001);
    let regenerated_outline = check_test_part(&regenerated);
    assert!(
        (major_arc_radius(regenerated_outline) - major_arc_radius(historical_outline)).abs()
            < 0.025
    );
    assert!(
        regenerated_outline.len() <= fusion_outline.len(),
        "The export fragments the outside contour more than the Fusion reference"
    );
    let saved = centered_outline(historical_outline, &historical[0]);
    let fresh = centered_outline(regenerated_outline, &regenerated[0]);
    for (from, to) in [(&saved, &fresh), (&fresh, &saved)] {
        let error = from
            .0
            .iter()
            .map(|&point| Euclidean.distance(&Point::from(point), to))
            .fold(0.0, f64::max);
        assert!(
            error < 0.05,
            "Outside profile moved by {error:.3} mm after alignment"
        );
    }

    let cycle = "G31 Z-100 F400\nG0 Z[#2002+4]\nG92 Z3.8\nM3\nG4 P0.2\nG1 Z1.5 F2000";
    for code in [NEST_TEST_PART, &output] {
        assert_eq!(code.matches(cycle).count(), 2);
        assert_eq!(code.matches("\nG0 Z7.3\n").count(), 3);
        assert!(code.ends_with("M5\n\nG0 Z7.3\nM30\n"));
    }
    assert_eq!(output.matches(CONSTANT_VELOCITY).count(), 1);
    assert!(!output.lines().any(|line| line.starts_with("G61")));
}

#[test]
fn saved_multi_part_program_keeps_valid_arcs() {
    let cuts = cutting_moves(NEST_MULTI_PART, 0.0001);
    assert_eq!(cuts.len(), 6);
    assert_eq!(
        cuts.iter()
            .flatten()
            .filter(|movement| movement.arc.is_some())
            .count(),
        34
    );
}

#[test]
fn square_band_exports_four_clockwise_kerf_arcs() {
    // The band has a square 140 × 25.5 mm outside, a round hole, and a slot.
    let dxf = concat!(
        "0\nSECTION\n2\nENTITIES\n",
        "0\nLWPOLYLINE\n90\n4\n70\n1\n",
        "10\n0\n20\n25.5\n10\n0\n20\n0\n10\n140\n20\n0\n10\n140\n20\n25.5\n",
        "0\nCIRCLE\n10\n70\n20\n12.75\n40\n5\n",
        "0\nLWPOLYLINE\n90\n4\n70\n1\n",
        "10\n86\n20\n19.25\n10\n125.5\n20\n19.25\n42\n-1\n",
        "10\n125.5\n20\n6.25\n10\n86\n20\n6.25\n42\n-1\n",
        "0\nENDSEC\n0\nEOF\n",
    );
    let mut parts = dxf_profiles("Band", &mut dxf.as_bytes()).unwrap();
    parts[0].angle = 90.0;
    parts[0].position = xy(20.25, 77.5);
    let sheet = Outline::new(rectangle(ORIGIN, xy(300.0, 200.0)));
    let machine = Mach3Settings {
        dwell_unit: Some(DwellUnit::Seconds),
        ..Default::default()
    };
    let corners = [xy(7.5, 7.5), xy(33.0, 7.5), xy(7.5, 147.5), xy(33.0, 147.5)];

    for (kerf_width, cut_speed, lead_speed) in [(0.6, 5620.0, 2000.0), (1.5, 1200.0, 960.0)] {
        let settings = PlasmaSettings {
            kerf_width,
            cut_speed,
            lead_speed,
            lead_out_enabled: true,
            lead_out_early: 2.0,
            ..PlasmaSettings::default()
        };
        let path = plan(&sheet, &parts, settings).unwrap();
        let code = mach3(
            "Band",
            &parts,
            &path,
            ORIGIN,
            machine,
            ProgramEnd::default(),
        )
        .unwrap()
        .code;
        let cuts = cutting_moves(&code, 0.0001);
        let [_, _, outside] = cuts.as_slice() else {
            panic!("Expected two holes and the outside cut");
        };
        let clockwise: Vec<_> = outside
            .iter()
            .filter_map(|movement| movement.arc.as_ref())
            .filter(|arc| arc.sweep < 0.0)
            .collect();
        assert_eq!(clockwise.len(), 4);
        for corner in corners {
            let arc = clockwise
                .iter()
                .find(|arc| norm(arc.center - corner) < 0.0001)
                .expect("Expected a native arc centered at each model corner");
            assert!((arc.radius - kerf_width / 2.0).abs() < 0.0001);
            assert!((arc.sweep + 90.0).abs() < 0.01);
        }
        assert_eq!(
            outside
                .iter()
                .filter(|movement| movement.arc.is_none())
                .count(),
            5
        );
        assert!(code.lines().any(|line| {
            line.starts_with("G2 ") && line.ends_with(&format!(" F{}", number(cut_speed)))
        }));
    }
}
