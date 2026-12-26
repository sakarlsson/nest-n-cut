use std::{ops::RangeInclusive, path::PathBuf};

use eframe::egui::{self, Color32, DragValue, Rect, RichText, Ui};

use crate::{
    app::Icon,
    cut_data::Material,
    settings,
    study::{PlasmaPreset, Study},
    task_panel::{self, TaskAction, task_field, task_inputs, task_study_name},
    toolpath::{ContourKind, PlasmaSettings, Preset},
    viewport::{CUT, HIGH_RETRACT, LEAD_IN, LEAD_OUT, MUTED, SPACING_WARNING, TRAVEL, Tool},
};

mod help;
use help::Setting;

#[derive(Default)]
pub struct ToolpathPanel {
    pub open: bool,
    presets: Vec<Preset>,
    preset_path: Option<PathBuf>,
    catalog_error: Option<String>,
    save_name: Option<String>,
    tab: SettingsTab,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum SettingsTab {
    #[default]
    Cut,
    Leads,
    Piercing,
    Travel,
}

impl ToolpathPanel {
    pub fn new() -> Self {
        let Some(path) = settings::preset_path() else {
            return Self {
                catalog_error: Some("Could not locate a settings directory".into()),
                ..Self::default()
            };
        };
        match settings::load_presets(&path) {
            Ok(presets) => Self {
                presets,
                preset_path: Some(path),
                ..Self::default()
            },
            Err(error) => Self {
                catalog_error: Some(format!("Could not load the preset catalog · {error}")),
                ..Self::default()
            },
        }
    }

    pub fn show(&mut self, ctx: &egui::Context, canvas: Rect, study: &mut Study) {
        if !self.open {
            return;
        }
        let action = task_panel::show(
            ctx,
            canvas,
            "toolpath-task",
            "Toolpath Planner",
            Icon::Toolpath,
            task_panel::DEFAULT_WIDTH,
            |ui| {
                self.contents(ui, study);

                let busy = study.planning_toolpath();
                let disabled_help = if study.parts.is_empty() {
                    Some("Import profiles before calculating a toolpath".into())
                } else if !study.parts.iter().any(|part| part.has_enabled_cuts()) {
                    Some("Enable at least one contour before calculating a toolpath".into())
                } else if study.selecting_plasma_thickness() {
                    Some("Select a thickness for the chosen material".into())
                } else {
                    study
                        .plasma
                        .validate()
                        .err()
                        .or_else(|| study.spacing_warning().map(str::to_owned))
                };
                TaskAction {
                    label: "Calculate toolpath",
                    enabled: !busy && study.nesting.is_none() && disabled_help.is_none(),
                    disabled_help,
                    busy: busy.then_some("Calculating toolpath…"),
                }
            },
        );
        self.open &= !action.closed;
        if !self.open && study.view.tool == Tool::CutContours {
            study.view.set_tool(Tool::Select);
        }
        if action.submitted {
            study.start_toolpath(ctx);
        }
    }

    fn contents(&mut self, ui: &mut Ui, study: &mut Study) {
        let original = study.plasma;
        ui.horizontal(|ui| {
            let selecting = study.view.tool == Tool::CutContours;
            if ui
                .add_enabled(
                    !study.parts.is_empty() && study.nesting.is_none(),
                    egui::Button::selectable(selecting, "Toggle cuts"),
                )
                .on_hover_text("Click a hole or an outside edge to toggle its cut. Disabled contours are red. Press Esc to return to Select.")
                .clicked()
            {
                if selecting {
                    study.view.set_tool(Tool::Select);
                    study.status = "Select profiles".into();
                } else {
                    study.view.set_tool(Tool::CutContours);
                    study.status = "Click a hole or outside edge to toggle its cut".into();
                }
            }
            task_study_name(ui, &study.name);
        });
        task_inputs(ui, |ui| {
            self.chart_controls(ui, study);
            self.preset_controls(ui, study);
        });
        if study.plasma != original {
            study.invalidate_toolpath();
        }
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 3.0 * ui.spacing().item_spacing.x) / 4.0;
            for (tab, label) in [
                (SettingsTab::Cut, "Cut"),
                (SettingsTab::Leads, "Leads"),
                (SettingsTab::Piercing, "Piercing"),
                (SettingsTab::Travel, "Travel"),
            ] {
                if ui
                    .add_sized(
                        [width, 26.0],
                        egui::Button::selectable(self.tab == tab, label),
                    )
                    .clicked()
                {
                    self.tab = tab;
                }
            }
        });
        let edited = task_settings(ui, self.tab, &mut study.plasma);
        if edited {
            study.plasma_preset = PlasmaPreset::Custom;
            study.invalidate_toolpath();
        }
        if let Err(error) = study.plasma.validate() {
            ui.label(RichText::new(error).size(12.0).color(Color32::LIGHT_RED));
        }
        study.refresh_spacing(ui.ctx());
        self.feedback(ui, study);
    }

    fn chart_controls(&self, ui: &mut Ui, study: &mut Study) {
        let (material, selected) = match study.plasma_preset {
            PlasmaPreset::Chart(preset) => (Some(preset.material), Some(preset)),
            PlasmaPreset::SelectingThickness(material) => (Some(material), None),
            _ => (None, None),
        };
        let mut chosen_material = material;
        let mut chosen = selected;
        task_field(ui, "Material", Some(&help::cut_chart), |ui, width| {
            egui::ComboBox::from_id_salt("plasma-material")
                .width(width)
                .selected_text(material.map_or("Select material", Material::label))
                .show_ui(ui, |ui| {
                    for option in Material::ALL {
                        let current = material == Some(option);
                        if ui.selectable_label(current, option.label()).clicked() && !current {
                            chosen_material = Some(option);
                            chosen = selected.and_then(|preset| option.preset(preset.thickness_mm));
                        }
                    }
                })
                .response
        });
        task_field(ui, "Thickness", None, |ui, width| {
            ui.add_enabled_ui(chosen_material.is_some(), |ui| {
                egui::ComboBox::from_id_salt("plasma-thickness")
                    .width(width)
                    .selected_text(chosen.map_or_else(
                        || "Select thickness".into(),
                        |preset| format!("{} mm", preset.thickness_mm),
                    ))
                    .show_ui(ui, |ui| {
                        if let Some(material) = chosen_material {
                            for preset in material.presets() {
                                if ui
                                    .selectable_label(
                                        chosen.is_some_and(|current| std::ptr::eq(preset, current)),
                                        format!(
                                            "{} mm · {}",
                                            preset.thickness_mm, preset.consumables
                                        ),
                                    )
                                    .clicked()
                                {
                                    chosen = Some(preset);
                                }
                            }
                        }
                    })
                    .response
            })
            .inner
        });
        if let Some(preset) = chosen {
            if selected.is_none_or(|current| !std::ptr::eq(current, preset)) {
                study.plasma = preset.settings(study.plasma);
                study.plasma_preset = PlasmaPreset::Chart(preset);
            }
            ui.label(
                RichText::new(format!(
                    "{} A · Air · {}",
                    preset.current_a, preset.consumables
                ))
                .size(12.0)
                .color(MUTED),
            );
        } else if let Some(material) = chosen_material
            && !matches!(study.plasma_preset, PlasmaPreset::SelectingThickness(current) if current == material)
        {
            study.plasma_preset = PlasmaPreset::SelectingThickness(material);
            study.invalidate_toolpath();
        }
    }

    fn preset_controls(&mut self, ui: &mut Ui, study: &mut Study) {
        if !self.presets.is_empty() {
            let selected = match &study.plasma_preset {
                PlasmaPreset::Saved(name) => Some(name.as_str()),
                _ => None,
            };
            let mut chosen = None;
            task_field(ui, "Saved preset", Some(&help::preset), |ui, width| {
                egui::ComboBox::from_id_salt("plasma-preset")
                    .width(width)
                    .selected_text(selected.unwrap_or("Choose saved preset"))
                    .show_ui(ui, |ui| {
                        for preset in &self.presets {
                            if ui
                                .selectable_label(selected == Some(&preset.name), &preset.name)
                                .clicked()
                            {
                                chosen = Some(preset);
                            }
                        }
                    })
                    .response
            });
            if let Some(preset) = chosen {
                study.plasma_preset = PlasmaPreset::Saved(preset.name.clone());
                study.plasma = preset.settings;
            }
        }
        let validation = study.plasma.validate();
        if self.save_name.is_none() {
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add_enabled(
                            self.preset_path.is_some()
                                && validation.is_ok()
                                && !study.selecting_plasma_thickness(),
                            egui::Button::new("Save as preset"),
                        )
                        .on_hover_text("Save the settings from all four tabs under a new name so you can reuse them in another study.")
                        .clicked()
                    {
                        self.save_name = Some(String::new());
                    }
                });
            });
        }
        if let Some(name) = &mut self.save_name {
            let mut save = false;
            let mut cancel = false;
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(name)
                        .hint_text("Preset name")
                        .desired_width((ui.available_width() - 112.0).max(80.0)),
                );
                save = ui
                    .add_enabled(
                        !name.trim().is_empty()
                            && validation.is_ok()
                            && !study.selecting_plasma_thickness(),
                        egui::Button::new("Save"),
                    )
                    .clicked();
                cancel = ui.button("Cancel").clicked();
            });
            if save {
                let name = name.trim().to_owned();
                match self.save_preset(&name, study.plasma) {
                    Ok(()) => {
                        study.plasma_preset = PlasmaPreset::Saved(name);
                        self.save_name = None;
                        self.catalog_error = None;
                    }
                    Err(error) => self.catalog_error = Some(error),
                }
            } else if cancel {
                self.save_name = None;
                self.catalog_error = None;
            }
        }
    }

    fn feedback(&self, ui: &mut Ui, study: &Study) {
        if let Some(warning) = study.spacing_warning() {
            ui.colored_label(SPACING_WARNING, warning);
        }
        if let Some(error) = &study.toolpath_error {
            ui.colored_label(Color32::LIGHT_RED, error);
        }
        if let Some(error) = &self.catalog_error {
            ui.colored_label(Color32::LIGHT_RED, error);
        }
        if let Some(path) = &study.toolpath {
            let holes = path
                .cuts
                .iter()
                .filter(|cut| cut.kind == ContourKind::Hole)
                .count();
            let parts = 1 + path
                .cuts
                .windows(2)
                .filter(|pair| pair[0].part_index != pair[1].part_index)
                .count();
            ui.label(
                RichText::new(format!(
                    "{parts} parts · {} cuts · {holes} holes",
                    path.cuts.len()
                ))
                .color(MUTED),
            );
            ui.label(format!(
                "{:.1} mm XY travel · {} high retracts",
                path.travel_distance, path.high_retract_count
            ));
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(CUT, "● Cut");
                ui.colored_label(
                    LEAD_IN,
                    if path.settings.lead_in_enabled {
                        "● Pierce / lead-in"
                    } else {
                        "● Pierce"
                    },
                );
                if path.settings.lead_out_enabled {
                    ui.colored_label(LEAD_OUT, "● Lead-out");
                }
                ui.colored_label(TRAVEL, "┄ Travel");
                if path.high_retract_count > 0 {
                    ui.colored_label(HIGH_RETRACT, "┄ High retract");
                }
            });
        }
    }

    fn save_preset(&mut self, name: &str, values: PlasmaSettings) -> Result<(), String> {
        if self
            .presets
            .iter()
            .any(|preset| preset.name.eq_ignore_ascii_case(name))
        {
            return Err("A preset with that name already exists".into());
        }
        let path = self
            .preset_path
            .as_deref()
            .ok_or("Preset catalog is unavailable")?;
        self.presets.push(Preset {
            name: name.into(),
            settings: values,
        });
        if let Err(error) = settings::save_presets(path, &self.presets) {
            self.presets.pop();
            return Err(format!("Could not save preset · {error}"));
        }
        Ok(())
    }
}

fn task_settings(ui: &mut Ui, tab: SettingsTab, settings: &mut PlasmaSettings) -> bool {
    let mut edited = false;
    task_inputs(ui, |ui| match tab {
        SettingsTab::Cut => {
            edited |= field(
                ui,
                Setting::KerfWidth,
                &mut settings.kerf_width,
                0.0..=50.0,
                " mm",
                2,
            );
            edited |= field(
                ui,
                Setting::CutSpeed,
                &mut settings.cut_speed,
                1.0..=100_000.0,
                " mm/min",
                0,
            );
            edited |= field(
                ui,
                Setting::CuttingHeight,
                &mut settings.cutting_height,
                0.0..=100.0,
                " mm",
                2,
            );
        }
        SettingsTab::Leads => {
            ui.horizontal(|ui| {
                edited |= ui.checkbox(&mut settings.lead_in_enabled, "Lead-in")
                    .on_hover_text("Pierce in the waste and arc onto the contour. Turn off to pierce directly on the contour.")
                    .changed();
                edited |= ui.checkbox(&mut settings.lead_out_enabled, "Lead-out").changed();
            });
            if settings.lead_in_enabled && settings.lead_out_enabled {
                edited |= field(
                    ui,
                    Setting::LeadOutEarly,
                    &mut settings.lead_out_early,
                    0.0..=1000.0,
                    " mm",
                    2,
                );
            }
            if settings.lead_in_enabled || settings.lead_out_enabled {
                edited |= field(
                    ui,
                    Setting::LeadSpeed,
                    &mut settings.lead_speed,
                    1.0..=100_000.0,
                    " mm/min",
                    0,
                );
            }
            if settings.lead_in_enabled {
                edited |= field(
                    ui,
                    Setting::LeadInRadius,
                    &mut settings.lead_in_radius,
                    0.01..=1000.0,
                    " mm",
                    2,
                );
                edited |= field(
                    ui,
                    Setting::LeadInAngle,
                    &mut settings.lead_in_angle,
                    1.0..=359.0,
                    "°",
                    1,
                );
            }
            if settings.lead_out_enabled {
                edited |= field(
                    ui,
                    Setting::LeadOutRadius,
                    &mut settings.lead_out_radius,
                    0.01..=1000.0,
                    " mm",
                    2,
                );
                edited |= field(
                    ui,
                    Setting::LeadOutAngle,
                    &mut settings.lead_out_angle,
                    1.0..=180.0,
                    "°",
                    1,
                );
            }
        }
        SettingsTab::Piercing => {
            edited |= field(
                ui,
                Setting::PierceDelay,
                &mut settings.pierce_delay,
                0.0..=60.0,
                " s",
                2,
            );
            edited |= field(
                ui,
                Setting::PierceHeight,
                &mut settings.pierce_height,
                0.0..=100.0,
                " mm",
                2,
            );
            edited |= field(
                ui,
                Setting::TouchCalibration,
                &mut settings.touch_calibration,
                -100.0..=100.0,
                " mm",
                2,
            );
        }
        SettingsTab::Travel => {
            edited |= field(
                ui,
                Setting::XyClearance,
                &mut settings.xy_clearance,
                0.0..=100.0,
                " mm",
                2,
            );
            let help = Setting::IgnoreHoleSlugClearance.help();
            edited |= ui
                .checkbox(&mut settings.ignore_hole_slug_clearance, help.label)
                .on_hover_ui(|ui| help.show(ui))
                .changed();
            let mut travel_retract = settings.resolved_travel_retract();
            if field(
                ui,
                Setting::TravelRetract,
                &mut travel_retract,
                0.0..=1000.0,
                " mm",
                2,
            ) {
                settings.travel_retract_height = Some(travel_retract);
                edited = true;
            }
            let mut high_retract = settings.resolved_high_retract();
            if field(
                ui,
                Setting::HighRetract,
                &mut high_retract,
                0.0..=1000.0,
                " mm",
                2,
            ) {
                settings.high_retract_height = Some(high_retract);
                edited = true;
            }
        }
    });
    edited
}

fn field(
    ui: &mut Ui,
    setting: Setting,
    value: &mut f64,
    range: RangeInclusive<f64>,
    unit: &str,
    decimals: usize,
) -> bool {
    let help = setting.help();
    task_field(ui, help.label, Some(&|ui| help.show(ui)), |ui, width| {
        ui.add_sized(
            [width, ui.spacing().interact_size.y],
            DragValue::new(value)
                .range(range)
                .fixed_decimals(decimals)
                .speed(10_f64.powi(-(decimals as i32)))
                .suffix(unit),
        )
    })
    .changed()
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Pos2, Shape, vec2};

    #[test]
    fn illustrated_help_opens_from_the_setting_label_and_value() {
        let text_position = |output: &egui::FullOutput, text: &str| {
            output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    Shape::Text(shape) if shape.galley.text() == text => {
                        let center = shape.pos + shape.galley.size() / 2.0;
                        clipped.clip_rect.contains(center).then_some(center)
                    }
                    _ => None,
                })
        };

        for (tab, fields, illustration) in [
            (
                SettingsTab::Cut,
                ["Kerf width", "1.40 mm"].as_slice(),
                "Torch centerline",
            ),
            (
                SettingsTab::Travel,
                ["Ignore hole slug clearance during cuts"].as_slice(),
                "Clearance kept",
            ),
        ] {
            let ctx = egui::Context::default();
            ctx.style_mut(|style| {
                style.interaction.tooltip_delay = 0.0;
                style.interaction.show_tooltips_only_when_still = false;
            });
            let mut study = Study::new(1, "Study".into());
            let mut panel = ToolpathPanel {
                open: true,
                tab,
                ..Default::default()
            };
            let canvas = Rect::from_min_size(Pos2::ZERO, vec2(880.0, 560.0));
            let mut frame = |pointer: Option<Pos2>| {
                ctx.run(
                    egui::RawInput {
                        screen_rect: Some(canvas),
                        events: pointer.into_iter().map(egui::Event::PointerMoved).collect(),
                        ..Default::default()
                    },
                    |ctx| panel.show(ctx, canvas, &mut study),
                )
            };
            frame(None);
            let panel = frame(None);
            for field in fields {
                let position = text_position(&panel, field).unwrap();
                frame(Some(position));
                let hovered = frame(None);
                assert!(text_position(&hovered, illustration).is_some(), "{field}");
                frame(Some(Pos2::ZERO));
            }
        }
    }
}
