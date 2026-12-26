use std::path::PathBuf;

use eframe::egui::{self, ComboBox, DragValue, Rect, RichText, ScrollArea, TextEdit, Ui};

use crate::{
    app::Icon,
    gcode::{self, DwellUnit, Mach3Settings, Motion, Program, ProgramEnd},
    geometry::XY,
    settings,
    study::Study,
    task_panel::{self, TaskAction, task_field, task_inputs, task_section, task_study_name},
    viewport::{ACCENT, CUT, MUTED},
};

mod save_dialog;

use save_dialog::{Outcome, SaveDialog};

#[derive(Default)]
pub struct GcodePanel {
    pub open: bool,
    machine: Mach3Settings,
    settings_path: Option<PathBuf>,
    settings_error: Option<String>,
    preview: Option<Preview>,
    save_dialog: Option<SaveDialog>,
    export_folder_path: Option<PathBuf>,
    last_export_folder: Option<PathBuf>,
}

#[derive(Clone, Copy, PartialEq)]
struct PreviewKey {
    study: u64,
    toolpath: u64,
    origin: XY,
    machine: Mach3Settings,
    end: ProgramEnd,
}

struct Preview {
    key: PreviewKey,
    study_name: String,
    program: Result<Program, String>,
    cursor: Option<usize>,
}

impl GcodePanel {
    pub fn new() -> Self {
        let settings_path = settings::mach3_path();
        let export_folder_path = settings::gcode_folder_path();
        let last_export_folder = export_folder_path
            .as_deref()
            .and_then(|path| settings::load_folder(path).ok().flatten());
        let mut panel = Self {
            settings_path,
            export_folder_path,
            last_export_folder,
            ..Self::default()
        };
        if let Some(path) = panel.settings_path.as_deref() {
            match settings::load_mach3(path) {
                Ok(machine) => panel.machine = machine,
                Err(error) => {
                    panel.settings_error = Some(format!("Could not load Mach3 setup · {error}"))
                }
            }
        }
        panel
    }

    pub fn show(&mut self, ctx: &egui::Context, canvas: Rect, study: &mut Study) {
        if !self.open {
            return;
        }
        let action = task_panel::show(
            ctx,
            canvas,
            "gcode-task",
            "G-code",
            Icon::Gcode,
            440.0,
            |ui| self.contents(ui, study),
        );
        self.open &= !action.closed;
        if action.submitted && !self.saving() {
            match self.preview.as_ref().map(|preview| &preview.program) {
                Some(Ok(program)) => {
                    self.save_dialog = Some(SaveDialog::new(
                        study.id,
                        &study.name,
                        program.code.clone(),
                        self.last_export_folder.as_deref(),
                    ));
                }
                None => study.start_toolpath(ctx),
                Some(Err(_)) => {}
            }
        }
    }

    pub fn saving(&self) -> bool {
        self.save_dialog.is_some()
    }

    pub fn highlighted_motion(&self, study: u64) -> Option<Motion> {
        let preview = self
            .preview
            .as_ref()
            .filter(|preview| self.open && preview.key.study == study)?;
        preview.program.as_ref().ok()?.motion_at(preview.cursor?)
    }

    pub fn show_save_dialog(&mut self, ctx: &egui::Context) -> Option<(u64, String)> {
        let dialog = self.save_dialog.as_mut()?;
        let study = dialog.study;
        match dialog.show(ctx) {
            Outcome::Open => None,
            Outcome::Cancelled => {
                self.save_dialog = None;
                None
            }
            Outcome::Saved(path) => {
                self.save_dialog = None;
                let mut status = format!("Saved G-code · {}", path.display());
                if let Some(folder) = path.parent() {
                    self.last_export_folder = Some(folder.to_path_buf());
                    if let Some(preference) = &self.export_folder_path
                        && let Err(error) = settings::save_folder(preference, folder)
                    {
                        status.push_str(&format!(" · Could not remember folder · {error}"));
                    }
                }
                Some((study, status))
            }
        }
    }

    fn contents(&mut self, ui: &mut Ui, study: &mut Study) -> TaskAction {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Mach3 plasma · .tap").strong());
            task_study_name(ui, &study.name);
        });
        let previous = self.machine;
        task_inputs(ui, |ui| {
            task_section(ui, "Machine setup");
            task_field(
                ui,
                "Probe limit",
                Some(&|ui| {
                    ui.label("Lowest Z for probing in the current work coordinates. Enter a negative limit within your machine's Z travel.");
                }),
                |ui, width| {
                    ui.add_sized(
                        [width, ui.spacing().interact_size.y],
                        DragValue::new(&mut self.machine.probe_limit)
                            .range(-1000.0..=0.0)
                            .speed(0.1)
                            .suffix(" mm"),
                    )
                },
            );
            task_field(ui, "Probe feed", None, |ui, width| {
                ui.add_sized(
                    [width, ui.spacing().interact_size.y],
                    DragValue::new(&mut self.machine.probe_feed)
                        .range(0.0..=100_000.0)
                        .suffix(" mm/min"),
                )
            });
            task_field(
                ui,
                "Dwell unit",
                Some(&|ui| {
                    ui.label("Match the G04 dwell setting in Mach3.");
                }),
                |ui, width| {
                    ComboBox::from_id_salt("mach3-dwell-unit")
                        .width(width)
                        .selected_text(
                            self.machine
                                .dwell_unit
                                .map_or("Select unit", DwellUnit::label),
                        )
                        .show_ui(ui, |ui| {
                            for unit in [DwellUnit::Seconds, DwellUnit::Milliseconds] {
                                ui.selectable_value(
                                    &mut self.machine.dwell_unit,
                                    Some(unit),
                                    unit.label(),
                                );
                            }
                        })
                        .response
                },
            );
            ui.checkbox(
                &mut self.machine.exact_stop_at_corners,
                "Exact stop at sharp corners",
            )
            .on_hover_ui(corner_angle_help);
            if self.machine.exact_stop_at_corners {
                task_field(
                    ui,
                    "Min. turn angle",
                    Some(&corner_angle_help),
                    |ui, width| {
                        ui.add_sized(
                            [width, ui.spacing().interact_size.y],
                            DragValue::new(&mut self.machine.exact_stop_min_angle)
                                .range(0.0..=180.0)
                                .speed(0.5)
                                .suffix("°"),
                        )
                    },
                );
            }
            task_section(ui, "End of program");
            ui.checkbox(&mut study.program_end.retract, "Final retract")
                .on_hover_text(
                    "Move straight up to the specified height after the last torch-off.",
                );
            if study.program_end.retract {
                task_field(
                    ui,
                    "Final height",
                    Some(&|ui| {
                        ui.label("Z height above the last probed sheet surface. Set a height within your machine's Z travel.");
                    }),
                    |ui, width| {
                        ui.add_sized(
                            [width, ui.spacing().interact_size.y],
                            DragValue::new(&mut study.program_end.height)
                                .range(0.0..=1000.0)
                                .speed(0.5)
                                .suffix(" mm"),
                        )
                    },
                );
            }
        });
        if self.machine != previous {
            self.settings_error = self
                .settings_path
                .as_deref()
                .and_then(|path| settings::save_mach3(path, &self.machine).err())
                .map(|error| format!("Could not save Mach3 setup · {error}"));
        }
        if let Some(message) = &self.settings_error {
            ui.colored_label(egui::Color32::LIGHT_RED, message);
        }

        let busy = study.planning_toolpath();
        let moving = study.view.moving_parts() || study.nesting.is_some();
        let path = study.toolpath.as_ref().filter(|path| {
            !moving && !busy && !study.selecting_plasma_thickness() && path.settings == study.plasma
        });
        if let Some(path) = path {
            let key = PreviewKey {
                study: study.id,
                toolpath: study.toolpath_revision,
                origin: study.sheet_origin(),
                machine: self.machine,
                end: study.program_end,
            };
            if self
                .preview
                .as_ref()
                .is_none_or(|preview| preview.key != key || preview.study_name != study.name)
            {
                self.preview = Some(Preview {
                    key,
                    study_name: study.name.clone(),
                    program: gcode::mach3(
                        &study.name,
                        &study.parts,
                        path,
                        key.origin,
                        self.machine,
                        study.program_end,
                    ),
                    cursor: None,
                });
            }
            let preview = self.preview.as_mut().unwrap();
            let program = &preview.program;
            match program {
                Ok(program) => {
                    task_section(ui, "Program preview");
                    program_preview(ui, study.id, &program.code, &mut preview.cursor);
                }
                Err(message) => {
                    ui.colored_label(egui::Color32::LIGHT_RED, message);
                }
            }
            return TaskAction {
                label: "Save .tap",
                enabled: program.is_ok(),
                disabled_help: program.as_ref().err().cloned(),
                busy: None,
            };
        }

        self.preview = None;
        let disabled_help = if moving {
            Some("Finish placing profiles before calculating a toolpath".into())
        } else if !study.parts.iter().any(|part| part.has_enabled_cuts()) {
            Some("Add a profile with an enabled cut".into())
        } else if study.selecting_plasma_thickness() {
            Some("Select a material thickness in the Toolpath Planner".into())
        } else {
            study
                .plasma
                .validate()
                .err()
                .or_else(|| study.spacing_warning().map(str::to_owned))
        };
        if let Some(message) = study.toolpath_error.as_ref().or(disabled_help.as_ref()) {
            ui.colored_label(egui::Color32::LIGHT_RED, message);
        } else if !busy {
            ui.label(
                RichText::new("Calculate the current study's toolpath to preview G-code.")
                    .color(MUTED),
            );
        }
        TaskAction {
            label: "Calculate toolpath",
            enabled: !busy && disabled_help.is_none(),
            disabled_help,
            busy: busy.then_some("Calculating toolpath…"),
        }
    }
}

fn corner_angle_help(ui: &mut Ui) {
    use egui::{Align2, FontId, Sense, Shape, Stroke, vec2};

    ui.set_width(260.0);
    ui.label("Use G61 when the direction changes by at least this angle between two straight cuts. Lower the angle to stop at shallower turns. At 0°, every turn qualifies.");
    let (area, painter) = ui.allocate_painter(vec2(254.0, 100.0), Sense::hover());
    let at = |x, y| area.rect.min + vec2(x, y);
    let corner = at(105.0, 72.0);
    let cut = Stroke::new(2.0_f32, CUT);
    painter.extend(Shape::dashed_line(
        &[corner, at(234.0, 72.0)],
        Stroke::new(1.0_f32, MUTED),
        5.0,
        4.0,
    ));
    painter.arrow(at(17.0, 72.0), vec2(88.0, 0.0), cut);
    painter.arrow(corner, vec2(57.0, -57.0), cut);
    let turn_arc = (0..=12)
        .map(|step| {
            let angle = std::f32::consts::FRAC_PI_4 * step as f32 / 12.0;
            corner + 38.0 * vec2(angle.cos(), -angle.sin())
        })
        .collect();
    painter.add(Shape::line(turn_arc, Stroke::new(1.5_f32, ACCENT)));
    let label = |pos, text, color| {
        painter.text(
            pos,
            Align2::LEFT_CENTER,
            text,
            FontId::proportional(11.0),
            color,
        );
    };
    label(at(18.0, 90.0), "Incoming G1", CUT);
    label(at(170.0, 19.0), "Outgoing G1", CUT);
    label(at(150.0, 55.0), "45° turn", ACCENT);
    label(at(169.0, 90.0), "Straight ahead", MUTED);
}

fn program_preview(ui: &mut Ui, study: u64, mut code: &str, cursor: &mut Option<usize>) {
    ScrollArea::both()
        .id_salt(("mach3-preview", study))
        .max_height(310.0)
        .animated(false)
        .show(ui, |ui| {
            let mut layout = |ui: &Ui, buffer: &dyn egui::TextBuffer, _width: f32| {
                let job = egui::text::LayoutJob::simple(
                    buffer.as_str().into(),
                    egui::TextStyle::Monospace.resolve(ui.style()),
                    ui.visuals().text_color(),
                    f32::INFINITY,
                );
                ui.fonts_mut(|fonts| fonts.layout_job(job))
            };
            let output = TextEdit::multiline(&mut code)
                .code_editor()
                .desired_rows(8)
                .layouter(&mut layout)
                .show(ui);
            let previous = *cursor;
            if let Some(range) = output.cursor_range {
                *cursor = Some(range.primary.index);
            }
            if let Some(index) = *cursor {
                let row_rect = |index| {
                    output
                        .galley
                        .pos_from_cursor(egui::text::CCursor::new(index))
                };
                let row = row_rect(index);
                let center = output.response.clicked()
                    || previous.is_none_or(|old| row_rect(old).min.y != row.min.y);
                let row = row.translate(output.galley_pos.to_vec2());
                if center {
                    let target = Rect::from_x_y_ranges(ui.clip_rect().x_range(), row.y_range());
                    ui.scroll_to_rect(target, Some(egui::Align::Center));
                }
                let clip = output.text_clip_rect;
                let band = Rect::from_x_y_ranges(clip.x_range(), row.y_range());
                ui.painter().with_clip_rect(clip).rect_filled(
                    band,
                    0.0,
                    egui::Color32::from_rgba_unmultiplied(89, 187, 241, 40),
                );
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        geometry::{Profile, rectangle, xy},
        toolpath,
    };
    use std::fs;

    #[test]
    fn clicking_a_program_row_and_using_arrows_follows_commands() {
        let ctx = egui::Context::default();
        let code = format!(
            "G1 X12 Y20 F1200\nG2 X12 Y25 I0 J2.5 F1200\nM5\n{}",
            "G1 X9 Y2 F1200\n".repeat(50)
        );
        let mut cursor = None;
        let frame = |cursor: &mut Option<usize>, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(240.0, 360.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .show(ctx, |ui| program_preview(ui, 1, &code, cursor));
                },
            )
        };
        let output = frame(&mut cursor, vec![]);
        assert!(cursor.is_none());
        let pos = output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) if text.galley.text() == code => Some(
                    text.pos
                        + text
                            .galley
                            .pos_from_cursor(egui::text::CCursor::new(4))
                            .center()
                            .to_vec2(),
                ),
                _ => None,
            })
            .unwrap();
        frame(&mut cursor, vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            frame(
                &mut cursor,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
        let row = |cursor: Option<usize>| {
            code[..cursor.unwrap()]
                .bytes()
                .filter(|&b| b == b'\n')
                .count()
        };
        assert_eq!(row(cursor), 0);
        for (key, expected) in [
            (egui::Key::ArrowDown, 1),
            (egui::Key::ArrowDown, 2),
            (egui::Key::ArrowUp, 1),
        ]
        .into_iter()
        .chain((2..=24).map(|row| (egui::Key::ArrowDown, row)))
        {
            frame(
                &mut cursor,
                vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
            assert_eq!(row(cursor), expected);
        }
        let scrolled = frame(&mut cursor, vec![]);
        let (row_y, center_y) = scrolled
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) if text.galley.text() == code => {
                    let row = text
                        .galley
                        .pos_from_cursor(egui::text::CCursor::new(cursor.unwrap()));
                    Some((text.pos.y + row.center().y, clipped.clip_rect.center().y))
                }
                _ => None,
            })
            .unwrap();
        assert!(
            (row_y - center_y).abs() < 4.0,
            "row {row_y}, center {center_y}"
        );
    }

    #[test]
    fn save_modal_selects_a_folder_and_uses_the_highest_existing_version() {
        let ctx = egui::Context::default();
        let directory = tempfile::tempdir().unwrap();
        let folder = directory.path().join("Programs");
        fs::create_dir(&folder).unwrap();
        let preference = directory.path().join("gcode-export-folder.json");
        let mut study = Study::new(1, "Study A".into());
        study.append(vec![Profile::new(
            "Plate",
            rectangle(xy(25.0, 25.0), xy(65.0, 65.0)),
        )]);
        study.toolpath = Some(toolpath::plan(&study.sheet, &study.parts, study.plasma).unwrap());
        let mut panel = GcodePanel {
            open: true,
            machine: Mach3Settings {
                dwell_unit: Some(DwellUnit::Seconds),
                ..Mach3Settings::default()
            },
            export_folder_path: Some(preference.clone()),
            last_export_folder: Some(directory.path().to_path_buf()),
            ..GcodePanel::default()
        };
        let canvas = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1250.0, 820.0));
        let frame = |panel: &mut GcodePanel, study: &mut Study, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(canvas),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    panel.show(ctx, canvas, study);
                    if let Some((id, status)) = panel.show_save_dialog(ctx) {
                        assert_eq!(id, study.id);
                        study.status = status;
                    }
                },
            )
        };
        let click_label = |panel: &mut GcodePanel, study: &mut Study, label| {
            let pos = frame(panel, study, vec![])
                .shapes
                .iter()
                .rev()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => {
                        let pos = text.pos + text.galley.size() / 2.0;
                        clipped.clip_rect.contains(pos).then_some(pos)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("Missing UI label {label:?}"));
            frame(panel, study, vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                frame(
                    panel,
                    study,
                    vec![egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    }],
                );
            }
        };

        frame(&mut panel, &mut study, vec![]);
        click_label(&mut panel, &mut study, "Save .tap");
        assert!(panel.saving());
        click_label(&mut panel, &mut study, "Programs/");
        click_label(&mut panel, &mut study, "Save .tap");
        assert!(!panel.saving());
        let first = folder.join("study-a-1.tap");
        let code = fs::read_to_string(&first).unwrap();
        assert!(code.starts_with("(Nest and Cut - Study A)\n"));
        assert_eq!(
            settings::load_folder(&preference).unwrap(),
            Some(folder.clone())
        );

        fs::write(folder.join("study-a-7.tap"), "Existing program").unwrap();
        fs::write(folder.join("study-ab-99.tap"), "Other study").unwrap();
        click_label(&mut panel, &mut study, "Save .tap");
        assert!(panel.saving());
        // A program saved after the modal opened must also count toward the next version.
        fs::write(folder.join("study-a-9.tap"), "Concurrent program").unwrap();
        click_label(&mut panel, &mut study, "Save .tap");
        assert!(!panel.saving());
        assert_eq!(
            fs::read_to_string(folder.join("study-a-10.tap")).unwrap(),
            code
        );
        assert_eq!(fs::read_to_string(&first).unwrap(), code);
        assert_eq!(
            fs::read_to_string(folder.join("study-a-9.tap")).unwrap(),
            "Concurrent program"
        );
    }

    #[test]
    fn final_retract_checkbox_updates_preview_and_stale_toolpaths_hide_export() {
        let ctx = egui::Context::default();
        let mut study = Study::new(1, "Plate".into());
        study.set_sheet(rectangle(xy(5.0, 5.0), xy(300.0, 200.0)));
        study.append(vec![Profile::new(
            "Plate",
            rectangle(xy(25.0, 25.0), xy(65.0, 65.0)),
        )]);
        study.toolpath = Some(toolpath::plan(&study.sheet, &study.parts, study.plasma).unwrap());
        let mut panel = GcodePanel {
            machine: Mach3Settings {
                probe_limit: -6.0,
                probe_feed: 300.0,
                dwell_unit: Some(DwellUnit::Seconds),
                ..Mach3Settings::default()
            },
            ..GcodePanel::default()
        };
        let draw = |panel: &mut GcodePanel, study: &mut Study, events| {
            let mut action = None;
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(306.0, 700.0),
                    )),
                    events,
                    ..egui::RawInput::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        action = Some(panel.contents(ui, study));
                    });
                },
            );
            (action.unwrap(), output)
        };
        let (action, output) = draw(&mut panel, &mut study, vec![]);
        assert!(action.enabled);
        assert_eq!(action.label, "Save .tap");
        assert!(!study.program_end.retract);
        assert_eq!(panel.preview.as_ref().unwrap().key.origin, xy(5.0, 5.0));

        let pos = output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) if text.galley.text() == "Final retract" => {
                    Some(text.pos + text.galley.size() / 2.0)
                }
                _ => None,
            })
            .unwrap();
        draw(&mut panel, &mut study, vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            draw(
                &mut panel,
                &mut study,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
        assert!(study.program_end.retract);
        assert!(
            panel
                .preview
                .as_ref()
                .unwrap()
                .program
                .as_ref()
                .unwrap()
                .code
                .ends_with("G0 Z200\nM30\n")
        );

        let first_rapid = |preview: &Preview| {
            let code = &preview.program.as_ref().unwrap().code;
            let mut words = code
                .lines()
                .find(|line| line.starts_with("G0 X"))
                .unwrap()
                .split_whitespace()
                .skip(1);
            let mut coord = || words.next().unwrap()[1..].parse::<f64>().unwrap();
            xy(coord(), coord())
        };
        let preview = panel.preview.as_ref().unwrap();
        let before = first_rapid(preview);
        let revision = preview.key.toolpath;
        study.set_sheet_origin(Some(xy(70.0, 15.0)));
        let (action, _) = draw(&mut panel, &mut study, vec![]);
        assert!(action.enabled);
        let preview = panel.preview.as_ref().unwrap();
        assert_eq!(preview.key.origin, xy(70.0, 15.0));
        assert_eq!(preview.key.toolpath, revision);
        let after = first_rapid(preview);
        assert!((before.x - after.x - 65.0).abs() < 1e-9);
        assert!((before.y - after.y - 10.0).abs() < 1e-9);

        study.invalidate_toolpath();
        let (action, _) = draw(&mut panel, &mut study, vec![]);
        assert_eq!(action.label, "Calculate toolpath");
        assert!(panel.preview.is_none());
    }
}
