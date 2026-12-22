use std::path::PathBuf;

use eframe::egui::{self, ComboBox, DragValue, Rect, RichText, ScrollArea, TextEdit, Ui};

use crate::{
    app::Icon,
    gcode::{self, DwellUnit, Mach3Settings, Program, ProgramEnd},
    geometry::XY,
    settings,
    study::Study,
    task_panel::{self, TaskAction, task_field, task_inputs, task_section, task_study_name},
    viewport::MUTED,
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
        let action = task_panel::show(ctx, canvas, "gcode-task", "G-code", Icon::Gcode, |ui| {
            self.contents(ui, study)
        });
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
                });
            }
            let program = &self.preview.as_ref().unwrap().program;
            match program {
                Ok(program) => {
                    task_section(ui, "Program preview");
                    ui.label(format!(
                        "{} pierces · {} high retracts",
                        path.cuts.len(),
                        path.high_retract_count
                    ));
                    let min = program.bounds.min();
                    let max = program.bounds.max();
                    ui.label(
                        RichText::new(format!(
                            "X {:.2} to {:.2} · Y {:.2} to {:.2} mm",
                            min.x, max.x, min.y, max.y
                        ))
                        .color(MUTED),
                    );
                    let mut code = program.code.as_str();
                    ScrollArea::both()
                        .id_salt(("mach3-preview", study.id))
                        .max_height(155.0)
                        .show(ui, |ui| {
                            ui.add(TextEdit::multiline(&mut code).code_editor().desired_rows(8));
                        });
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        geometry::{Profile, rectangle, xy},
        toolpath,
    };
    use std::fs;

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

        let preview = panel.preview.as_ref().unwrap();
        let before = preview.program.as_ref().unwrap().bounds;
        let revision = preview.key.toolpath;
        study.set_sheet_origin(Some(xy(70.0, 15.0)));
        let (action, _) = draw(&mut panel, &mut study, vec![]);
        assert!(action.enabled);
        let preview = panel.preview.as_ref().unwrap();
        assert_eq!(preview.key.origin, xy(70.0, 15.0));
        assert_eq!(preview.key.toolpath, revision);
        let after = preview.program.as_ref().unwrap().bounds;
        for (before, after) in [(before.min(), after.min()), (before.max(), after.max())] {
            assert!((before.x - after.x - 65.0).abs() < 1e-9);
            assert!((before.y - after.y - 10.0).abs() < 1e-9);
        }

        study.invalidate_toolpath();
        let (action, _) = draw(&mut panel, &mut study, vec![]);
        assert_eq!(action.label, "Calculate toolpath");
        assert!(panel.preview.is_none());
    }
}
