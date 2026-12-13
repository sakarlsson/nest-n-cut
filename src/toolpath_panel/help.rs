use eframe::egui::{
    Align2, Color32, FontId, Label, Painter, Pos2, Rect, Sense, Shape, Stroke, Ui, Vec2, vec2,
};

use crate::viewport::{ACCENT, CUT, HIGH_RETRACT, LEAD_IN, TRAVEL};

#[derive(Clone, Copy)]
pub(super) enum Setting {
    KerfWidth,
    CutSpeed,
    CuttingHeight,
    LeadSpeed,
    LeadInRadius,
    LeadInAngle,
    LeadOutRadius,
    LeadOutAngle,
    LeadOutEarly,
    PierceDelay,
    PierceHeight,
    TouchCalibration,
    XyClearance,
    IgnoreHoleSlugClearance,
    TravelRetract,
    HighRetract,
}

pub(super) struct Help {
    pub label: &'static str,
    description: &'static str,
    diagram: Option<Diagram>,
}

#[derive(Clone, Copy)]
enum Diagram {
    Kerf,
    LeadIn(Setting),
    TorchHeight { pierce: bool },
    Clearance,
    HoleSlugClearance,
    Retract { high: bool },
}

impl Setting {
    pub(super) fn help(self) -> Help {
        let (label, description, diagram) = match self {
            Self::KerfWidth => (
                "Kerf width",
                "Total width of material the torch removes. The planner offsets the torch centerline by half that width into the waste, outward on an outside contour and inward on a hole.",
                Some(Diagram::Kerf),
            ),
            Self::CutSpeed => (
                "Cut speed",
                "Feed rate in mm/min along the contour. The lead-in and lead-out use their shared Lead speed.",
                None,
            ),
            Self::CuttingHeight => (
                "Cutting height",
                "Height of the torch above the sheet during the lead-in and contour cut. After piercing, the torch descends to this height before moving in XY.",
                Some(Diagram::TorchHeight { pierce: false }),
            ),
            Self::LeadSpeed => (
                "Lead speed",
                "Feed rate in mm/min for both the lead-in and lead-out arcs. Use a value at or below cut speed.",
                Some(Diagram::LeadIn(self)),
            ),
            Self::LeadInRadius => (
                "Lead-in radius",
                "Distance from the arc center to the lead-in. The arc starts in the waste and joins the contour tangentially. A larger radius generally needs more room in the waste.",
                Some(Diagram::LeadIn(self)),
            ),
            Self::LeadInAngle => (
                "Lead-in angle",
                "Angle swept along the lead-in arc from the pierce point to the contour. Increasing it makes the arc longer and changes where the pierce lands in the waste.",
                Some(Diagram::LeadIn(self)),
            ),
            Self::LeadOutRadius => (
                "Lead-out radius",
                "Radius of the arc that leaves the contour tangentially and curves into the waste.",
                None,
            ),
            Self::LeadOutAngle => (
                "Lead-out angle",
                "Angle swept into the waste. With Early end, this is the maximum sweep. The torch continues up to 0.25 mm past the crossing.",
                None,
            ),
            Self::LeadOutEarly => (
                "Early end",
                "Distance before the lead-in join where the contour cut ends and the lead-out begins. Use 0 mm to complete the contour first. With both leads enabled, a positive value requires the lead-out arc to cross the lead-in in the waste.",
                None,
            ),
            Self::PierceDelay => (
                "Pierce delay",
                "Time in seconds between turning on the torch and starting the descent to cutting height. The torch stays over the pierce point during the delay so the arc can penetrate the sheet.",
                None,
            ),
            Self::PierceHeight => (
                "Pierce height",
                "Height above the sheet where the torch fires. The torch waits here for the pierce delay, then descends to cutting height to begin the lead-in.",
                Some(Diagram::TorchHeight { pierce: true }),
            ),
            Self::TouchCalibration => (
                "Touch calibration",
                "Z coordinate assigned when the touch-off probe triggers. This calibrates the sheet reference for later height moves. For example, −0.20 mm assigns Z−0.20 at the trigger point.",
                None,
            ),
            Self::XyClearance => (
                "XY clearance",
                "Sideways gap around released pieces during travel and later cuts. A larger gap can force a longer detour or a high retract. The hole-slug checkbox relaxes this gap during cuts only.",
                Some(Diagram::Clearance),
            ),
            Self::IgnoreHoleSlugClearance => (
                "Ignore hole slug clearance during cuts",
                "Lets contour cuts and their leads pass closer to released hole slugs. Travel between cuts still uses the full XY clearance. The planner still checks the slug itself during cuts. A tipped or shifted slug can collide with the torch.",
                Some(Diagram::HoleSlugClearance),
            ),
            Self::TravelRetract => (
                "Travel retract",
                "Height above the sheet for ordinary travel between cuts. After torch-off, the torch lifts from cutting height, follows the XY route, then descends at the next pierce point.",
                Some(Diagram::Retract { high: false }),
            ),
            Self::HighRetract => (
                "High retract",
                "Height above the sheet for travel when the planner cannot find an XY route around released pieces. The torch lifts to this height and crosses directly to the next pierce point.",
                Some(Diagram::Retract { high: true }),
            ),
        };
        Help {
            label,
            description,
            diagram,
        }
    }
}

impl Help {
    pub(super) fn show(&self, ui: &mut Ui) {
        paragraph(ui, self.description);
        if let Some(diagram) = self.diagram {
            ui.separator();
            diagram.show(ui);
        }
    }
}

pub(super) fn preset(ui: &mut Ui) {
    paragraph(
        ui,
        "Apply a saved set of values to all four tabs in this study. Editing a setting changes the study’s copy. Use Save as preset to reuse those changes in another study.",
    );
}

pub(super) fn cut_chart(ui: &mut Ui) {
    paragraph(
        ui,
        "Choose a material and thickness to apply the pierce-start settings from Hypertherm’s Powermax45 Duramax guide (810050). The thickness menu shows the consumables for each preset.",
    );
}

fn paragraph(ui: &mut Ui, text: &str) {
    ui.set_width(260.0);
    ui.add(Label::new(text).wrap());
}

impl Diagram {
    fn show(self, ui: &mut Ui) {
        let ink = ui.visuals().text_color();
        let (area, painter) = ui.allocate_painter(vec2(248.0, 112.0), Sense::hover());
        let sketch = Sketch {
            painter,
            origin: area.rect.min,
            ink,
        };
        match self {
            Self::Kerf => sketch.kerf(),
            Self::LeadIn(setting) => sketch.lead_in(setting),
            Self::TorchHeight { pierce } => sketch.torch_heights(pierce),
            Self::Clearance => sketch.clearance(),
            Self::HoleSlugClearance => sketch.hole_slug_clearance(),
            Self::Retract { high } => sketch.retract(high),
        }
    }
}

struct Sketch {
    painter: Painter,
    origin: Pos2,
    ink: Color32,
}

impl Sketch {
    fn kerf(&self) {
        self.fill([16.0, 28.0], [232.0, 67.0], self.ink.gamma_multiply(0.13));
        self.fill([94.0, 28.0], [132.0, 67.0], LEAD_IN.gamma_multiply(0.27));
        self.line(&[[94.0, 28.0], [94.0, 67.0]], CUT);
        self.dashed(&[[113.0, 17.0], [113.0, 71.0]], LEAD_IN);
        self.line(&[[113.0, 17.0], [128.0, 17.0]], LEAD_IN);
        self.label([176.0, 12.0], "Torch centerline", LEAD_IN);
        self.label([53.0, 48.0], "Kept part", self.ink);
        self.label([178.0, 48.0], "Waste side", self.ink);
        self.measure([94.0, 80.0], [132.0, 80.0], LEAD_IN);
        self.label([113.0, 97.0], "Kerf width", LEAD_IN);
    }

    fn lead_in(&self, setting: Setting) {
        let center = vec2(118.0, 52.0);
        let radius = 37.0;
        let arc = |radius| {
            (0..=24).map(move |step| {
                let degrees = 210.0_f32 - 120.0 * step as f32 / 24.0;
                let position = center + radius * Vec2::angled(degrees.to_radians());
                self.origin + position
            })
        };
        let pierce = self.origin + center + radius * Vec2::angled(210.0_f32.to_radians());
        self.painter.add(Shape::line(
            arc(radius).collect(),
            Stroke::new(2.0_f32, LEAD_IN),
        ));
        self.painter.circle_filled(pierce, 3.0, LEAD_IN);
        self.label([55.0, 24.0], "Pierce", LEAD_IN);
        self.line(&[[118.0, 89.0], [230.0, 89.0]], CUT);
        self.label([185.0, 78.0], "Cut contour", CUT);

        match setting {
            Setting::LeadInRadius => {
                let edge = center + radius * Vec2::angled(155.0_f32.to_radians());
                self.measure([center.x, center.y], [edge.x, edge.y], ACCENT);
                self.label([142.0, 51.0], "Radius", ACCENT);
            }
            Setting::LeadInAngle => {
                let start = pierce - self.origin;
                self.dashed(&[[start.x, start.y], [118.0, 52.0], [118.0, 89.0]], ACCENT);
                self.painter.add(Shape::line(
                    arc(17.0).collect(),
                    Stroke::new(1.5_f32, ACCENT),
                ));
                self.label([158.0, 51.0], "Sweep angle", ACCENT);
            }
            _ => self.label([43.0, 59.0], "Lead-in arc", LEAD_IN),
        }
    }

    fn torch_heights(&self, pierce: bool) {
        self.sheet();
        let muted = self.ink.gamma_multiply(0.68);
        for (x, y, label, color) in [
            (
                55.0,
                40.0,
                "Pierce height",
                if pierce { LEAD_IN } else { muted },
            ),
            (
                175.0,
                67.0,
                "Cutting height",
                if pierce { muted } else { CUT },
            ),
        ] {
            self.line(
                &[
                    [x - 8.0, y - 16.0],
                    [x + 8.0, y - 16.0],
                    [x + 8.0, y - 8.0],
                    [x, y],
                    [x - 8.0, y - 8.0],
                    [x - 8.0, y - 16.0],
                ],
                color,
            );
            self.measure([x + 23.0, y], [x + 23.0, 92.0], color);
            self.label([x + 8.0, y - 24.0], label, color);
        }
    }

    fn clearance(&self) {
        self.fill([80.0, 52.0], [170.0, 91.0], self.ink.gamma_multiply(0.18));
        self.dashed(
            &[
                [64.0, 33.0],
                [186.0, 33.0],
                [186.0, 106.0],
                [64.0, 106.0],
                [64.0, 33.0],
            ],
            self.ink.gamma_multiply(0.60),
        );
        self.line(
            &[[16.0, 68.0], [55.0, 26.0], [196.0, 26.0], [231.0, 68.0]],
            TRAVEL,
        );
        self.measure([99.0, 33.0], [99.0, 52.0], ACCENT);
        self.label([144.0, 42.0], "XY clearance", ACCENT);
        self.label([125.0, 72.0], "Loose piece", self.ink);
        self.label([124.0, 14.0], "Travel route", TRAVEL);
    }

    fn hole_slug_clearance(&self) {
        let muted = self.ink.gamma_multiply(0.65);
        self.line(&[[124.0, 18.0], [124.0, 94.0]], muted.gamma_multiply(0.5));
        self.label([62.0, 10.0], "Outside cut", CUT);
        self.label([186.0, 10.0], "Travel route", TRAVEL);
        for (x, caption) in [(62.0, "Clearance skipped"), (186.0, "Clearance kept")] {
            let center = self.point([x, 57.0]);
            self.painter
                .circle_filled(center, 20.0, self.ink.gamma_multiply(0.18));
            self.painter
                .circle_stroke(center, 20.0, Stroke::new(1.0_f32, muted));
            self.label([x, 57.0], "Slug", self.ink);
            self.label([x, 101.0], caption, self.ink);
        }
        self.line(&[[17.0, 29.0], [107.0, 29.0]], CUT);
        let buffer: Vec<_> = (0..=48)
            .map(|i| {
                let angle = std::f32::consts::TAU * i as f32 / 48.0;
                let point = vec2(186.0, 57.0) + Vec2::angled(angle) * 32.0;
                [point.x, point.y]
            })
            .collect();
        self.dashed(&buffer, ACCENT);
        self.line(
            &[[139.0, 43.0], [155.0, 21.0], [217.0, 21.0], [233.0, 43.0]],
            TRAVEL,
        );
    }

    fn retract(&self, high: bool) {
        self.sheet();
        let path = |height, color, label| {
            self.dashed(
                &[[32.0, 83.0], [32.0, height], [216.0, height], [216.0, 68.0]],
                color,
            );
            self.label([124.0, height - 10.0], label, color);
        };
        let muted = self.ink.gamma_multiply(0.63);
        if high {
            path(53.0, muted, "Travel retract");
            path(25.0, HIGH_RETRACT, "High retract");
        } else {
            path(25.0, muted, "High retract");
            path(53.0, TRAVEL, "Travel retract");
        }
        self.painter
            .circle_filled(self.point([32.0, 83.0]), 3.0, CUT);
        self.painter
            .circle_filled(self.point([216.0, 68.0]), 3.0, LEAD_IN);
        self.label([72.0, 83.0], "Cut end", CUT);
        self.label([172.0, 78.0], "Next pierce", LEAD_IN);
    }

    fn sheet(&self) {
        self.fill([14.0, 92.0], [234.0, 109.0], self.ink.gamma_multiply(0.13));
        self.line(&[[14.0, 92.0], [234.0, 92.0]], self.ink);
        self.label([124.0, 101.0], "Sheet surface", self.ink);
    }

    fn point(&self, [x, y]: [f32; 2]) -> Pos2 {
        self.origin + vec2(x, y)
    }

    fn fill(&self, min: [f32; 2], max: [f32; 2], color: Color32) {
        self.painter.rect_filled(
            Rect::from_min_max(self.point(min), self.point(max)),
            0.0,
            color,
        );
    }

    fn line(&self, points: &[[f32; 2]], color: Color32) {
        self.painter.add(Shape::line(
            points.iter().map(|&point| self.point(point)).collect(),
            Stroke::new(1.4_f32, color),
        ));
    }

    fn dashed(&self, points: &[[f32; 2]], color: Color32) {
        let points: Vec<_> = points.iter().map(|&point| self.point(point)).collect();
        self.painter.extend(Shape::dashed_line(
            &points,
            Stroke::new(1.3_f32, color),
            4.0,
            3.0,
        ));
    }

    fn label(&self, point: [f32; 2], text: &str, color: Color32) {
        self.painter.text(
            self.point(point),
            Align2::CENTER_CENTER,
            text,
            FontId::proportional(11.0),
            color,
        );
    }

    fn measure(&self, start: [f32; 2], end: [f32; 2], color: Color32) {
        let start = self.point(start);
        let end = self.point(end);
        let delta = (end - start) / 2.0;
        let mid = start + delta;
        let stroke = Stroke::new(1.2_f32, color);
        self.painter.arrow(mid, -delta, stroke);
        self.painter.arrow(mid, delta, stroke);
    }
}
