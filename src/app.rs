use std::{
    fs::File,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver},
};

use eframe::egui::{
    self, Align, Align2, Button, Color32, CornerRadius, DragValue, Frame, Id, Key,
    KeyboardShortcut, Layout, Margin, Modifiers, Pos2, Rect, RichText, ScrollArea, Sense, Shape,
    Stroke, Ui, Vec2, vec2,
};

use crate::{
    api::{self, ImportStudy, ImportTarget},
    gcode_panel::GcodePanel,
    geometry::{Profile, XY},
    import::dxf_profiles,
    inbox,
    nesting::{Algorithm, MAX_SPACING, NestSettings},
    settings,
    study::{Study, StudyDefaults, paste_parts},
    task_panel::{self, TaskAction, task_field, task_inputs, task_section, task_study_name},
    toolpath_panel::ToolpathPanel,
    viewport::{self, ACCENT, MUTED, Tool},
};

const CHROME: Color32 = Color32::from_rgb(25, 32, 43);
const PANEL: Color32 = Color32::from_rgb(33, 43, 57);
const BORDER: Color32 = Color32::from_rgb(54, 68, 87);
const CLIPBOARD_LABEL: &str = "Nest & Cut profile selection";
const LABEL: Color32 = Color32::from_rgb(224, 233, 243);
const NEW_STUDY: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::N);
const IMPORT_DXF: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::O);

pub struct App {
    studies: Vec<Study>,
    active: usize,
    next_id: u64,
    clipboard: Vec<Profile>,
    arrivals: Receiver<ImportStudy>,
    api_address: Result<String, String>,
    nest_panel_open: bool,
    entry_panel_open: bool,
    nest_settings: NestSettings,
    settings_path: Option<PathBuf>,
    settings_error: Option<String>,
    import_folder_path: Option<PathBuf>,
    last_import_folder: Option<PathBuf>,
    study_defaults: StudyDefaults,
    study_defaults_path: Option<PathBuf>,
    study_defaults_error: Option<String>,
    toolpath_panel: ToolpathPanel,
    gcode_panel: GcodePanel,
    #[cfg(target_os = "linux")]
    spacemouse: Option<crate::spacemouse::SpaceMouse>,
}

impl App {
    pub fn new(
        ctx: &egui::Context,
        port: u16,
        paths: Vec<PathBuf>,
        inbox: Option<PathBuf>,
    ) -> Self {
        style(ctx);
        let (sender, arrivals) = mpsc::sync_channel(16);
        let api_address = api::start(port, sender.clone(), ctx.clone());
        let settings_path = settings::path();
        let (nest_settings, settings_error) = match settings_path.as_deref().map(settings::load) {
            Some(Ok(settings)) => (settings, None),
            Some(Err(error)) => (
                NestSettings::default(),
                Some(format!("Could not load settings · {error}")),
            ),
            None => (
                NestSettings::default(),
                Some("Could not locate a settings directory".into()),
            ),
        };
        let import_folder_path = settings::import_folder_path();
        let last_import_folder = import_folder_path
            .as_deref()
            .and_then(|path| settings::load_folder(path).ok().flatten());
        let study_defaults_path = settings::study_defaults_path();
        let (study_defaults, study_defaults_error) = match study_defaults_path
            .as_deref()
            .map(settings::load_study_defaults)
        {
            Some(Ok(defaults)) => (defaults, None),
            Some(Err(error)) => (
                StudyDefaults::default(),
                Some(format!("Could not load study defaults · {error}")),
            ),
            None => (
                StudyDefaults::default(),
                Some("Could not locate a settings directory for study defaults".into()),
            ),
        };
        let first = study_defaults.new_study(1, default_study_name(1));
        let mut app = Self {
            studies: vec![first],
            active: 0,
            next_id: 2,
            clipboard: Vec::new(),
            arrivals,
            api_address,
            nest_panel_open: false,
            entry_panel_open: false,
            nest_settings,
            settings_path,
            settings_error,
            import_folder_path,
            last_import_folder,
            study_defaults,
            study_defaults_path,
            study_defaults_error,
            toolpath_panel: ToolpathPanel::new(),
            gcode_panel: GcodePanel::new(),
            #[cfg(target_os = "linux")]
            spacemouse: crate::spacemouse::SpaceMouse::start(ctx.clone()),
        };
        app.import_files(paths);
        if let Some(directory) = inbox.or_else(inbox::default_directory)
            && let Err(error) = inbox::watch(directory.clone(), sender, ctx.clone())
        {
            app.studies[0].status =
                format!("Could not open inbox {} · {error}", directory.display());
        }
        app
    }

    fn new_study(&mut self, name: Option<String>) -> &mut Study {
        let id = self.next_id;
        self.next_id += 1;
        self.studies.push(
            self.study_defaults
                .new_study(id, name.unwrap_or_else(|| default_study_name(id))),
        );
        self.active = self.studies.len() - 1;
        &mut self.studies[self.active]
    }

    fn import_files(&mut self, paths: Vec<PathBuf>) {
        let study = &mut self.studies[self.active];
        let mut imported = Vec::new();
        let mut errors = Vec::new();
        for path in paths {
            let name = display_name(&path);
            match File::open(&path)
                .map_err(|error| error.to_string())
                .and_then(|mut source| dxf_profiles(&name, &mut source))
            {
                Ok(parts) => imported.extend(parts),
                Err(message) => errors.push(format!("{name} · {message}")),
            }
        }
        let count = imported.len();
        study.import(imported);
        if !errors.is_empty() {
            study.status = if count == 0 {
                errors.join(" | ")
            } else {
                format!("{} · {}", study.status, errors.join(" | "))
            };
        }
    }

    fn tabs(&mut self, ui: &mut Ui) {
        let mut close = None;
        let mut new = false;
        ui.horizontal(|ui| {
            let (_, brand) = ui.allocate_space(vec2(25.0, 27.0));
            logo(ui, brand.center());
            ui.label(RichText::new("Nest & Cut").strong().size(16.0));
            ui.add_space(12.0);
            ui.separator();
            new = ui
                .add_sized([27.0, 26.0], Button::new(RichText::new("+").size(17.0)))
                .on_hover_text("New study · Ctrl+N")
                .clicked();
            ScrollArea::horizontal()
                .id_salt("study-tabs")
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for (index, study) in self.studies.iter().enumerate() {
                            let selected = self.active == index;
                            let frame = Frame::new()
                                .fill(if selected { PANEL } else { CHROME })
                                .corner_radius(5)
                                .inner_margin(Margin::symmetric(4, 2));
                            frame.show(ui, |ui| {
                                if ui
                                    .add(
                                        Button::new(
                                            RichText::new(&study.name).color(if selected {
                                                LABEL
                                            } else {
                                                MUTED
                                            }),
                                        )
                                        .frame(false)
                                        .truncate(),
                                    )
                                    .on_hover_text(&study.name)
                                    .clicked()
                                {
                                    self.active = index;
                                }
                                if ui
                                    .add(Button::new(RichText::new("×").color(MUTED)).frame(false))
                                    .on_hover_text("Close study")
                                    .clicked()
                                {
                                    close = Some(index);
                                }
                            });
                        }
                    });
                });
        });
        if let Some(index) = close {
            self.studies.remove(index);
            if self.studies.is_empty() {
                self.new_study(None);
            } else if index < self.active || self.active == self.studies.len() {
                self.active -= 1;
            }
        }
        if new {
            self.new_study(None);
        }
    }

    fn ribbon(&mut self, ui: &mut Ui) {
        let study = &mut self.studies[self.active];
        let editable = study.nesting.is_none();
        let has_selection = editable && !study.selected.is_empty();
        let mut edit = None;
        let mut import = false;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ribbon_group(ui, "Profiles", 127.0, |ui| {
                import = command(
                    ui,
                    Icon::Import,
                    "Import DXF",
                    "Open one or more DXF files · Ctrl+O",
                    editable,
                    false,
                );
                if command(
                    ui,
                    Icon::Select,
                    "Select",
                    "Click to select. Shift-click to add to the selection",
                    editable,
                    study.view.tool == Tool::Select,
                ) {
                    study.view.set_tool(Tool::Select);
                }
            });
            ribbon_separator(ui);
            ribbon_group(ui, "Sheet", 205.0, |ui| {
                if command(
                    ui,
                    Icon::Rectangle,
                    "Rectangle",
                    "Drag or click to draw a sheet. Type dimensions in mm and switch with Tab.",
                    editable,
                    study.view.tool == Tool::Rectangle,
                ) {
                    study.view.set_tool(Tool::Rectangle);
                    study.status = "Drag or click the first corner to draw a sheet".into();
                }
                if command(
                    ui,
                    Icon::Polygon,
                    "Polygon",
                    "Click vertices to draw an irregular sheet boundary",
                    editable,
                    study.view.tool == Tool::Polygon,
                ) {
                    study.view.set_tool(Tool::Polygon);
                    study.status =
                        "Click vertices. Click the first vertex or press Enter to finish".into();
                }
                if command(
                    ui,
                    Icon::Origin,
                    "Origin",
                    "Click to place G-code XY zero. Right-click the canvas to reset it.",
                    editable,
                    study.view.tool == Tool::Origin,
                ) {
                    study.view.set_tool(Tool::Origin);
                    study.status =
                        "Click to set the sheet origin · Right-click to reset · Esc to cancel"
                            .into();
                }
            });
            ribbon_separator(ui);
            ribbon_group(ui, "Arrange", 362.0, |ui| {
                if command(
                    ui,
                    Icon::Rotate,
                    "Rotate 90°",
                    "Rotate the selection counterclockwise · R",
                    has_selection,
                    false,
                ) {
                    edit = Some(Edit::Rotate);
                }
                if command(
                    ui,
                    Icon::Flip,
                    "Flip",
                    "Flip each selected profile left to right about its center · F",
                    has_selection,
                    false,
                ) {
                    edit = Some(Edit::Flip);
                }
                if command(
                    ui,
                    Icon::Cut,
                    "Cut",
                    "Cut selected profiles · Ctrl+X",
                    has_selection,
                    false,
                ) {
                    edit = Some(Edit::Cut);
                }
                if command(
                    ui,
                    Icon::Copy,
                    "Copy",
                    "Copy selected profiles · Ctrl+C",
                    has_selection,
                    false,
                ) {
                    edit = Some(Edit::Copy);
                }
                if command(
                    ui,
                    Icon::Paste,
                    "Paste",
                    "Paste into this study · Ctrl+V",
                    editable && !self.clipboard.is_empty(),
                    false,
                ) {
                    edit = Some(Edit::Paste);
                }
                if command(
                    ui,
                    Icon::Nest,
                    "Auto nest",
                    "Open nesting settings and run automatic placement",
                    true,
                    self.nest_panel_open,
                ) {
                    self.nest_panel_open = !self.nest_panel_open;
                    if self.nest_panel_open {
                        self.toolpath_panel.open = false;
                        self.entry_panel_open = false;
                        self.gcode_panel.open = false;
                    }
                }
            });
            ribbon_separator(ui);
            ribbon_group(ui, "Cutting", 281.0, |ui| {
                if command(
                    ui,
                    Icon::EntryPoint,
                    "Entry points",
                    "Choose where the torch enters each contour",
                    editable,
                    self.entry_panel_open,
                ) {
                    self.entry_panel_open = !self.entry_panel_open;
                    if self.entry_panel_open {
                        self.nest_panel_open = false;
                        self.toolpath_panel.open = false;
                        self.gcode_panel.open = false;
                        study.view.set_tool(Tool::EntryPoints { remove: false });
                    }
                }
                let toggling_cuts = study.view.tool == Tool::CutContours;
                if command(
                    ui,
                    Icon::ToggleCuts,
                    "Toggle cuts",
                    "Click a hole or outside edge to toggle its cut. Excluded contours are red. Esc returns to Select.",
                    editable && !study.parts.is_empty(),
                    toggling_cuts,
                ) {
                    if toggling_cuts {
                        study.view.set_tool(Tool::Select);
                        study.status = "Select profiles".into();
                    } else {
                        self.entry_panel_open = false;
                        study.view.set_tool(Tool::CutContours);
                        study.status = "Click a hole or outside edge to toggle its cut".into();
                    }
                }
                if command(
                    ui,
                    Icon::Toolpath,
                    "Toolpath",
                    "Open Toolpath Planner",
                    true,
                    self.toolpath_panel.open,
                ) {
                    self.toolpath_panel.open = !self.toolpath_panel.open;
                    if self.toolpath_panel.open {
                        self.nest_panel_open = false;
                        self.entry_panel_open = false;
                        self.gcode_panel.open = false;
                    }
                }
                if command(
                    ui,
                    Icon::Gcode,
                    "G-code",
                    "Review and save the active study's Mach3 program",
                    true,
                    self.gcode_panel.open,
                ) {
                    self.gcode_panel.open = !self.gcode_panel.open;
                    if self.gcode_panel.open {
                        self.nest_panel_open = false;
                        self.entry_panel_open = false;
                        self.toolpath_panel.open = false;
                    }
                }
            });
            ribbon_separator(ui);
            ribbon_group(ui, "View", 157.0, |ui| {
                if command(
                    ui,
                    Icon::Top,
                    "Top",
                    "Reset to the plan view",
                    true,
                    !study.view.orbit,
                ) {
                    study.view.set_orbit(false);
                }
                if command(
                    ui,
                    Icon::Orbit,
                    "Orbit",
                    "Tilt the view. Ctrl+left-drag to orbit",
                    true,
                    study.view.orbit,
                ) {
                    study.view.set_orbit(true);
                }
                if command(
                    ui,
                    Icon::Fit,
                    "Fit",
                    "Frame the sheet and profiles",
                    true,
                    false,
                ) {
                    study.view.request_fit();
                }
            });
        });
        if !self.entry_panel_open && study.view.tool.is_entry_points() {
            study.view.set_tool(Tool::Select);
        }
        if import {
            self.pick_files();
        }
        if let Some(edit) = edit {
            self.edit(ui.ctx(), edit, None);
        }
    }

    fn pick_files(&mut self) {
        let mut dialog = rfd::FileDialog::new().add_filter("DXF drawing", &["dxf"]);
        if let Some(directory) = self
            .last_import_folder
            .as_deref()
            .filter(|directory| directory.is_absolute() && directory.is_dir())
        {
            dialog = dialog.set_directory(directory);
        }
        if let Some(paths) = dialog.pick_files() {
            self.import_picked_files(paths);
        }
    }

    fn import_picked_files(&mut self, paths: Vec<PathBuf>) {
        let directory = paths
            .first()
            .and_then(|path| path.parent())
            .filter(|directory| directory.is_absolute());
        let save_result = directory.and_then(|directory| {
            self.last_import_folder = Some(directory.to_owned());
            self.import_folder_path
                .as_deref()
                .map(|path| settings::save_folder(path, directory))
        });
        self.import_files(paths);
        if let Some(Err(error)) = save_result {
            let status = &mut self.studies[self.active].status;
            *status = format!("{status} · Could not save the import folder · {error}");
        }
    }

    fn edit(&mut self, ctx: &egui::Context, edit: Edit, cursor: Option<XY>) {
        let study = &mut self.studies[self.active];
        if study.nesting.is_some() {
            return;
        }
        match edit {
            Edit::Copy | Edit::Cut if !study.selected.is_empty() => {
                ctx.copy_text(CLIPBOARD_LABEL.into());
                if matches!(edit, Edit::Cut) {
                    self.clipboard = study.take_selected();
                    study.status = format!(
                        "Cut {} · Switch studies or paste here",
                        self.clipboard.len()
                    );
                } else {
                    self.clipboard = study
                        .selected
                        .iter()
                        .map(|&index| study.parts[index].clone())
                        .collect();
                    study.status = format!(
                        "Copied {} {}",
                        self.clipboard.len(),
                        if self.clipboard.len() == 1 {
                            "profile"
                        } else {
                            "profiles"
                        }
                    );
                }
            }
            Edit::Paste => paste_parts(study, &self.clipboard, cursor.unwrap_or(study.view.target)),
            Edit::Delete if !study.selected.is_empty() => {
                let count = study.take_selected().len();
                study.status = format!(
                    "Removed {count} {}",
                    if count == 1 { "profile" } else { "profiles" }
                );
            }
            Edit::Rotate => study.rotate_selected(90.0),
            Edit::Flip => study.flip_selected(),
            Edit::SelectAll => study.selected = (0..study.parts.len()).collect(),
            _ => (),
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context, pointer: Option<XY>) {
        if !workspace_shortcuts_active(ctx) {
            return;
        }
        if ctx.input_mut(|input| input.consume_shortcut(&NEW_STUDY)) {
            self.new_study(None);
        } else if self.studies[self.active].nesting.is_none()
            && ctx.input_mut(|input| input.consume_shortcut(&IMPORT_DXF))
        {
            self.pick_files();
        } else {
            let study = &self.studies[self.active];
            let edit = ctx.input_mut(|input| {
                Edit::SHORTCUTS.iter().find_map(|&(edit, shortcut, _)| {
                    if !edit.shortcut_available(study, !self.clipboard.is_empty()) {
                        return None;
                    }
                    let native = input.events.iter().any(|event| match (edit, event) {
                        (Edit::Cut, egui::Event::Cut) | (Edit::Copy, egui::Event::Copy) => true,
                        (Edit::Paste, egui::Event::Paste(text)) => text == CLIPBOARD_LABEL,
                        _ => false,
                    });
                    let held_flip = matches!(edit, Edit::Flip)
                        && !input.events.iter().any(|event| {
                            matches!(
                                event,
                                egui::Event::Key {
                                    key: Key::F,
                                    pressed: true,
                                    repeat: false,
                                    ..
                                }
                            )
                        });
                    (native || (!held_flip && input.consume_shortcut(&shortcut))).then_some(edit)
                })
            });
            if let Some(edit) = edit {
                self.edit(ctx, edit, pointer);
            }
        }
    }

    fn shortcut_hints(&self, ctx: &egui::Context) -> Vec<String> {
        if ctx.memory(|memory| memory.top_modal_layer().is_some()) {
            return vec![];
        }
        let study = &self.studies[self.active];
        let keyboard = workspace_shortcuts_active(ctx);
        let mut hints = vec![];
        if self.gcode_panel.preview_has_focus(ctx, study.id) {
            hints.push("↑ / ↓   Step through G-code".into());
        }
        if study.nesting.is_none() {
            hints.extend(
                study
                    .view
                    .shortcut_hints(
                        !study.parts.is_empty(),
                        !study.selected.is_empty(),
                        keyboard,
                    )
                    .map(str::to_owned),
            );
        }
        if keyboard {
            hints.extend(
                Edit::SHORTCUTS
                    .iter()
                    .filter(|(edit, _, _)| {
                        edit.shortcut_available(study, !self.clipboard.is_empty())
                    })
                    .map(|(_, shortcut, label)| {
                        format!("{}   {label}", ctx.format_shortcut(shortcut))
                    }),
            );
            if study.nesting.is_none() {
                hints.push(format!("{}   Import DXF", ctx.format_shortcut(&IMPORT_DXF)));
            }
            hints.push(format!("{}   New study", ctx.format_shortcut(&NEW_STUDY)));
        }
        hints.push("Middle-drag   Pan".into());
        hints.push("Scroll   Zoom".into());
        hints
    }

    fn nesting_panel(&mut self, ctx: &egui::Context, canvas: Rect) {
        if !self.nest_panel_open {
            return;
        }
        let previous = self.nest_settings;
        let study = &mut self.studies[self.active];
        let action = task_panel::show(
            ctx,
            canvas,
            "nesting-task",
            "Auto nest",
            Icon::Nest,
            task_panel::DEFAULT_WIDTH,
            |ui| {
                nesting_task_contents(
                    ui,
                    study,
                    &mut self.nest_settings,
                    self.settings_error.as_deref(),
                )
            },
        );
        self.nest_panel_open &= !action.closed;
        if self.nest_settings != previous
            && let Some(path) = &self.settings_path
        {
            self.settings_error = settings::save(path, &self.nest_settings)
                .err()
                .map(|error| format!("Could not save settings · {error}"));
        }
        if action.submitted {
            study.view.set_tool(Tool::Select);
            study.start_nest(ctx, self.nest_settings);
        }
    }

    fn entry_panel(&mut self, ctx: &egui::Context, canvas: Rect) {
        if !self.entry_panel_open {
            return;
        }
        let study = &mut self.studies[self.active];
        let count: usize = study
            .selected
            .iter()
            .map(|&index| study.parts[index].entry_count())
            .sum();
        let editable = study.nesting.is_none() && !study.parts.is_empty();
        let action = task_panel::show(
            ctx,
            canvas,
            "entry-task",
            "Cut Entry Points",
            Icon::EntryPoint,
            task_panel::DEFAULT_WIDTH,
            |ui| {
                task_study_name(ui, &study.name);
                ui.label(if study.parts.is_empty() {
                "Import a profile to set its entry points."
            } else {
                "Click an outside or inside edge. Setting a point replaces the point on that contour."
            });
                ui.add_enabled_ui(editable, |ui| {
                    ui.horizontal(|ui| {
                        for (remove, label) in [(false, "Set point"), (true, "Remove point")] {
                            let tool = Tool::EntryPoints { remove };
                            if ui
                                .selectable_label(study.view.tool == tool, label)
                                .clicked()
                            {
                                study.view.set_tool(tool);
                            }
                        }
                    })
                });
                TaskAction {
                    label: "Clear selected",
                    enabled: editable && count > 0,
                    disabled_help: (count == 0)
                        .then(|| "Select a profile with entry points".into()),
                    busy: None,
                }
            },
        );
        if action.submitted {
            for &index in &study.selected {
                study.parts[index].clear_entries();
            }
            study.invalidate_toolpath();
            study.status = "Cleared entry points on selected profiles".into();
        }
        if action.closed {
            self.entry_panel_open = false;
            if study.view.tool.is_entry_points() {
                study.view.set_tool(Tool::Select);
            }
        }
    }

    fn import_arrivals(&mut self) {
        while let Ok(batch) = self.arrivals.try_recv() {
            let study = match batch.target {
                ImportTarget::NewStudy => self.new_study(batch.name),
                ImportTarget::ActiveStudy => &mut self.studies[self.active],
            };
            study.import(batch.profiles);
        }
    }

    fn show(&mut self, ctx: &egui::Context) {
        for study in &mut self.studies {
            study.poll_nest();
            study.poll_toolpath();
        }
        self.import_arrivals();

        let paths: Vec<_> = ctx.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .filter_map(|file| file.path.clone())
                .collect()
        });
        if !paths.is_empty() {
            if self.studies[self.active].nesting.is_some() {
                self.new_study(None);
            }
            self.import_files(paths);
        }

        egui::TopBottomPanel::top("tabs")
            .frame(chrome(Margin::symmetric(10, 5)))
            .show(ctx, |ui| self.tabs(ui));
        egui::TopBottomPanel::top("ribbon")
            .frame(
                Frame::new()
                    .fill(PANEL)
                    .stroke(Stroke::new(1.0_f32, BORDER))
                    .inner_margin(Margin::symmetric(10, 6)),
            )
            .show(ctx, |ui| {
                ScrollArea::horizontal()
                    .id_salt("ribbon-commands")
                    .auto_shrink([false, true])
                    .show(ui, |ui| self.ribbon(ui));
            });

        #[cfg(target_os = "linux")]
        let view_motion = self
            .spacemouse
            .as_ref()
            .map(|device| device.take_motion())
            .filter(|_| ctx.input(|input| input.focused))
            .unwrap_or_default();
        #[cfg(not(target_os = "linux"))]
        let view_motion = viewport::ViewMotion::default();

        egui::TopBottomPanel::bottom("status")
            .exact_height(28.0)
            .frame(chrome(Margin::symmetric(12, 4)))
            .show(ctx, |ui| {
                let study = &self.studies[self.active];
                ui.horizontal(|ui| {
                    if study.nesting.is_some() || study.planning_toolpath() {
                        ui.spinner();
                    }
                    let warning = study.spacing_warning();
                    let message = self
                        .study_defaults_error
                        .as_deref()
                        .or(warning)
                        .unwrap_or(&study.status);
                    let mut status = RichText::new(message).size(12.0);
                    if self.study_defaults_error.is_some() {
                        status = status.color(Color32::LIGHT_RED);
                    } else if warning.is_some() {
                        status = status.color(viewport::SPACING_WARNING);
                    }
                    ui.add(egui::Label::new(status).truncate())
                        .on_hover_text(message);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        match &self.api_address {
                            Ok(address) => ui.label(
                                RichText::new(format!("Local API  ·  {address}"))
                                    .size(11.0)
                                    .color(MUTED),
                            ),
                            Err(error) => ui
                                .label(
                                    RichText::new("Local API unavailable")
                                        .size(11.0)
                                        .color(Color32::LIGHT_RED),
                                )
                                .on_hover_text(error),
                        };
                    });
                });
            });

        let shortcut_hints = self.shortcut_hints(ctx);
        egui::SidePanel::left("study-browser")
            .default_width(243.0)
            .width_range(213.0..=340.0)
            .frame(
                Frame::new()
                    .fill(PANEL)
                    .inner_margin(Margin::symmetric(13, 14)),
            )
            .show(ctx, |ui| {
                sidebar(ui, &mut self.studies[self.active], &shortcut_hints)
            });

        let defaults_before_edit = self.studies[self.active].settings_before_edit();
        let canvas = egui::CentralPanel::default()
            .frame(Frame::NONE)
            .show(ctx, |ui| {
                let study = &mut self.studies[self.active];
                let pointer = ui
                    .push_id(study.id, |ui| viewport::show(ui, study, view_motion))
                    .inner;
                (pointer, ui.painter().clone())
            });
        let (pointer, canvas_painter) = canvas.inner;
        let canvas = canvas.response.rect;

        self.nesting_panel(ctx, canvas);
        self.entry_panel(ctx, canvas);
        self.toolpath_panel
            .show(ctx, canvas, &mut self.studies[self.active]);
        self.gcode_panel
            .show(ctx, canvas, &mut self.studies[self.active]);
        let study = &self.studies[self.active];
        if let Some(motion) = self.gcode_panel.highlighted_motion(study.id) {
            viewport::paint_program_motion(&canvas_painter, &study.view, canvas, motion);
        }
        if self
            .study_defaults
            .update(defaults_before_edit, &self.studies[self.active])
            && let Some(path) = self.study_defaults_path.as_deref()
        {
            self.study_defaults_error = settings::save_study_defaults(path, &self.study_defaults)
                .err()
                .map(|error| format!("Could not save study defaults · {error}"));
            if self.study_defaults_error.is_some() {
                ctx.request_repaint();
            }
        }
        self.shortcuts(ctx, pointer);
        if shortcut_hints != self.shortcut_hints(ctx) {
            ctx.request_repaint();
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.show(ctx);
    }
}

fn nesting_task_contents(
    ui: &mut Ui,
    study: &Study,
    settings: &mut NestSettings,
    settings_error: Option<&str>,
) -> TaskAction {
    task_study_name(ui, &study.name);
    task_inputs(ui, |ui| {
        task_field(ui, "Algorithm", None, |ui, width| {
            egui::ComboBox::from_id_salt("nesting-algorithm")
                .width(width)
                .selected_text(settings.algorithm.label())
                .show_ui(ui, |ui| {
                    for algorithm in [Algorithm::BottomLeft, Algorithm::EdgeGuided] {
                        ui.selectable_value(&mut settings.algorithm, algorithm, algorithm.label())
                            .on_hover_text(algorithm.description());
                    }
                })
                .response
        })
        .on_hover_text(settings.algorithm.description());
        task_section(ui, "Spacing");
        for (label, distance) in [
            ("Part gap", &mut settings.gap),
            ("Edge margin", &mut settings.margin),
        ] {
            task_field(ui, label, None, |ui, width| {
                ui.add_sized(
                    [width, ui.spacing().interact_size.y],
                    DragValue::new(distance)
                        .range(0.0..=MAX_SPACING)
                        .fixed_decimals(2)
                        .speed(0.25)
                        .suffix(" mm"),
                )
            });
        }
    });
    if let Some(message) = settings_error {
        ui.label(RichText::new(message).size(12.0).color(Color32::LIGHT_RED));
    }

    TaskAction {
        label: "Run nesting",
        enabled: !study.parts.is_empty() && study.nesting.is_none(),
        disabled_help: study
            .parts
            .is_empty()
            .then(|| "Import profiles before running nesting".into()),
        busy: study.nesting.is_some().then_some("Nesting profiles…"),
    }
}

fn default_study_name(mut id: u64) -> String {
    let mut letters = Vec::new();
    while id > 0 {
        id -= 1;
        letters.push(char::from(b'a' + (id % 26) as u8));
        id /= 26;
    }
    let suffix: String = letters.into_iter().rev().collect();
    format!("study-{suffix}")
}

fn display_name(path: &Path) -> String {
    path.file_stem()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

fn sidebar(ui: &mut Ui, study: &mut Study, shortcuts: &[String]) {
    ui.set_min_width(184.0);
    if !shortcuts.is_empty() {
        let font = egui::FontId::proportional(11.0);
        let row_height = ui.fonts_mut(|fonts| fonts.row_height(&font)) + 2.0;
        let height = (row_height * shortcuts.len() as f32 + 5.0).min(ui.available_height() * 0.4);
        egui::TopBottomPanel::bottom("available-shortcuts")
            .frame(Frame::NONE)
            .exact_height(height)
            .show_inside(ui, |ui| {
                ui.add_space(4.0);
                ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        for hint in shortcuts.iter().rev() {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(hint).font(font.clone()).color(MUTED),
                                )
                                .truncate(),
                            );
                        }
                    });
            });
    }
    let editable = study.nesting.is_none();
    ui.label(RichText::new("Study browser").size(16.0).strong());
    ui.add_space(5.0);
    ui.add(
        egui::TextEdit::singleline(&mut study.name)
            .id(Id::new(("study-name", study.id)))
            .desired_width(f32::INFINITY)
            .hint_text("Study name"),
    );
    ui.add_space(16.0);
    section_heading(ui, "Sheet");
    let bounds = study.sheet.bounds;
    ui.label(
        RichText::new(format!("{:.1} × {:.1} mm", bounds.width(), bounds.height()))
            .monospace()
            .color(LABEL),
    );
    ui.add_space(10.0);
    ui.separator();
    ui.add_space(8.0);

    ui.horizontal(|ui| {
        section_heading(ui, "Profiles");
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(
                RichText::new(study.parts.len().to_string())
                    .monospace()
                    .color(MUTED),
            );
        });
    });
    ui.add_space(4.0);
    if study.parts.is_empty() {
        ui.label(RichText::new("Import a DXF to add profiles.").color(MUTED));
    }
    let selection_height = match study.selected.len() {
        0 => 0.0,
        1 => 120.0,
        _ => 44.0,
    };
    ScrollArea::vertical()
        .id_salt(("profile-list", study.id))
        .max_height((ui.available_height() - selection_height).max(0.0))
        .show(ui, |ui| {
            for index in 0..study.parts.len() {
                let part = &study.parts[index];
                let label = format!("◇  {}", part.name);
                let row = ui.add_enabled(
                    editable,
                    Button::selectable(study.selected.contains(&index), label)
                        .min_size(vec2(ui.available_width(), 26.0))
                        .truncate(),
                );
                let row = row.on_hover_text(part.name.as_ref());
                if row.clicked() {
                    let extend = ui.input(|input| input.modifiers.shift);
                    study.select(Some(index), extend, false);
                    ui.ctx().request_repaint();
                }
            }
        });
    if !study.selected.is_empty() {
        ui.add_space(10.0);
        ui.separator();
        ui.add_space(8.0);
        section_heading(ui, &format!("{} selected", study.selected.len()));
        if study.selected.len() == 1 {
            let index = *study.selected.first().expect("single selected item");
            ui.add_enabled_ui(editable, |ui| {
                let part = &mut study.parts[index];
                let changed = value(ui, "Center X", &mut part.position.x, -1e9..=1e9, " mm")
                    | value(ui, "Center Y", &mut part.position.y, -1e9..=1e9, " mm")
                    | value(ui, "Angle", &mut part.angle, -360.0..=360.0, "°");
                if changed {
                    study.invalidate_toolpath();
                    study.status = "Updated profile transform".into();
                }
            });
        }
    }
}

fn section_heading(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(13.0).strong().color(LABEL));
}

fn value(
    ui: &mut Ui,
    label: &str,
    number: &mut f64,
    range: std::ops::RangeInclusive<f64>,
    suffix: &str,
) -> bool {
    ui.horizontal(|ui| {
        let label = ui.label(RichText::new(label).color(MUTED));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add(
                DragValue::new(number)
                    .range(range)
                    .fixed_decimals(2)
                    .speed(0.25)
                    .suffix(suffix),
            )
            .labelled_by(label.id)
            .changed()
        })
        .inner
    })
    .inner
}

#[derive(Clone, Copy)]
enum Edit {
    Cut,
    Copy,
    Paste,
    Delete,
    Rotate,
    Flip,
    SelectAll,
}

impl Edit {
    const SHORTCUTS: [(Self, KeyboardShortcut, &'static str); 7] = [
        (
            Self::Flip,
            KeyboardShortcut::new(Modifiers::NONE, Key::F),
            "Flip left to right",
        ),
        (
            Self::Rotate,
            KeyboardShortcut::new(Modifiers::NONE, Key::R),
            "Rotate 90°",
        ),
        (
            Self::Delete,
            KeyboardShortcut::new(Modifiers::NONE, Key::Delete),
            "Remove selection",
        ),
        (
            Self::Cut,
            KeyboardShortcut::new(Modifiers::COMMAND, Key::X),
            "Cut selection",
        ),
        (
            Self::Copy,
            KeyboardShortcut::new(Modifiers::COMMAND, Key::C),
            "Copy selection",
        ),
        (
            Self::Paste,
            KeyboardShortcut::new(Modifiers::COMMAND, Key::V),
            "Paste profiles",
        ),
        (
            Self::SelectAll,
            KeyboardShortcut::new(Modifiers::COMMAND, Key::A),
            "Select all profiles",
        ),
    ];

    fn shortcut_available(self, study: &Study, has_clipboard: bool) -> bool {
        let tool = study.view.tool;
        study.nesting.is_none()
            && (tool == Tool::Select
                || (tool.is_entry_points() && matches!(self, Self::Copy | Self::Paste)))
            && match self {
                Self::Paste => has_clipboard,
                Self::SelectAll => !study.parts.is_empty(),
                _ => !study.selected.is_empty(),
            }
    }
}

fn workspace_shortcuts_active(ctx: &egui::Context) -> bool {
    !ctx.wants_keyboard_input() && ctx.memory(|memory| memory.top_modal_layer().is_none())
}

fn chrome(margin: Margin) -> Frame {
    Frame::new().fill(CHROME).inner_margin(margin)
}

fn ribbon_separator(ui: &mut Ui) {
    let (area, _) = ui.allocate_exact_size(vec2(8.0, 54.0), Sense::hover());
    ui.painter().vline(
        area.center().x,
        area.y_range(),
        Stroke::new(1.0_f32, BORDER),
    );
}

fn ribbon_group(ui: &mut Ui, title: &str, width: f32, commands: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(vec2(width, 54.0), Layout::top_down(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.y = 1.0;
        ui.horizontal_top(commands);
        ui.label(RichText::new(title).size(10.0).color(MUTED));
    });
}

fn command(
    ui: &mut Ui,
    icon: Icon,
    label: &str,
    tooltip: &str,
    enabled: bool,
    selected: bool,
) -> bool {
    let width = if label.len() > 7 { 74.0 } else { 51.0 };
    let (rect, response) = ui.allocate_exact_size(
        vec2(width, 44.0),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let painter = ui.painter();
    if selected || (enabled && response.hovered()) {
        painter.rect_filled(
            rect.shrink(1.0),
            5.0,
            if selected {
                Color32::from_rgb(39, 68, 94)
            } else {
                BORDER
            },
        );
    }
    let ink = if enabled {
        ACCENT
    } else {
        Color32::from_rgb(87, 105, 127)
    };
    icon.paint(painter, rect.center_top() + vec2(0.0, 15.0), ink);
    painter.text(
        rect.center_bottom() - vec2(0.0, 5.0),
        Align2::CENTER_BOTTOM,
        label,
        egui::FontId::proportional(11.0),
        if enabled {
            LABEL
        } else {
            MUTED.gamma_multiply(0.65)
        },
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    response.on_hover_text(tooltip).clicked()
}

fn logo(ui: &Ui, center: Pos2) {
    let painter = ui.painter();
    let bounds = Rect::from_center_size(center, Vec2::splat(22.0));
    painter.rect_filled(bounds, 5.0, Color32::from_rgb(42, 82, 112));
    let path = [
        (-6.0, 5.0),
        (-6.0, -3.0),
        (-2.0, -6.0),
        (1.0, -6.0),
        (6.0, -2.0),
        (6.0, 5.0),
    ]
    .map(|(x, y)| center + vec2(x, y));
    painter.add(Shape::closed_line(
        path.to_vec(),
        Stroke::new(1.3_f32, ACCENT),
    ));
    painter.circle_filled(center + vec2(1.0, 0.0), 2.0, ACCENT);
}

#[derive(Clone, Copy)]
pub(crate) enum Icon {
    Import,
    Select,
    Rectangle,
    Polygon,
    Origin,
    Nest,
    EntryPoint,
    ToggleCuts,
    Toolpath,
    Gcode,
    Rotate,
    Flip,
    Cut,
    Copy,
    Paste,
    Top,
    Orbit,
    Fit,
}

impl Icon {
    pub(crate) fn paint(self, painter: &egui::Painter, center: Pos2, color: Color32) {
        let stroke = Stroke::new(1.55_f32, color);
        let at = |x, y| center + vec2(x, y);
        let line = |points: &[(f32, f32)]| {
            painter.add(Shape::line(
                points.iter().map(|&(x, y)| at(x, y)).collect(),
                stroke,
            ));
        };
        let box_at = |x, y, w, h| {
            painter.rect_stroke(
                Rect::from_min_size(at(x, y), vec2(w, h)),
                1.0,
                stroke,
                egui::StrokeKind::Middle,
            );
        };
        let circle = |x, y, radius| {
            painter.circle_stroke(at(x, y), radius, stroke);
        };

        match self {
            Self::Import => {
                line(&[(-8.0, 1.0), (-8.0, 7.0), (8.0, 7.0), (8.0, 1.0)]);
                line(&[(0.0, -8.0), (0.0, 3.0)]);
                line(&[(-3.0, 0.0), (0.0, 3.0), (3.0, 0.0)]);
            }
            Self::Select => line(&[
                (-5.0, 8.0),
                (-5.0, -8.0),
                (7.0, 2.0),
                (1.0, 3.0),
                (-1.0, 8.0),
                (-5.0, 8.0),
            ]),
            Self::Rectangle => box_at(-8.0, -6.0, 16.0, 12.0),
            Self::Polygon => line(&[
                (-8.0, 7.0),
                (-8.0, -2.0),
                (-2.0, -8.0),
                (7.0, -5.0),
                (8.0, 7.0),
                (-8.0, 7.0),
            ]),
            Self::Origin => {
                circle(0.0, 0.0, 5.0);
                line(&[(-8.0, 0.0), (8.0, 0.0)]);
                line(&[(0.0, -8.0), (0.0, 8.0)]);
            }
            Self::Nest => {
                box_at(-8.0, -8.0, 16.0, 16.0);
                box_at(-4.5, 0.0, 3.0, 4.5);
                box_at(1.5, -4.5, 3.0, 9.0);
            }
            Self::EntryPoint => {
                line(&[(-8.0, 6.0), (0.0, 6.0), (7.0, -1.0), (7.0, -7.0)]);
                circle(0.0, 6.0, 3.0);
                line(&[(-5.0, -5.0), (-1.0, 2.0)]);
            }
            Self::ToggleCuts => {
                box_at(-8.0, -6.0, 16.0, 12.0);
                circle(0.0, 0.0, 3.0);
                line(&[(-5.0, 5.0), (5.0, -5.0)]);
            }
            Self::Toolpath => {
                circle(-6.0, 5.0, 1.5);
                line(&[
                    (-3.0, 5.0),
                    (3.0, 5.0),
                    (7.0, 1.0),
                    (7.0, -4.0),
                    (3.0, -7.0),
                    (-6.0, -7.0),
                ]);
                line(&[(-2.0, -10.0), (-6.0, -7.0), (-2.0, -4.0)]);
            }
            Self::Gcode => {
                line(&[(-3.0, -6.0), (-8.0, 0.0), (-3.0, 6.0)]);
                line(&[(3.0, -6.0), (8.0, 0.0), (3.0, 6.0)]);
                line(&[(2.0, -8.0), (-2.0, 8.0)]);
            }
            Self::Rotate => {
                line(&[
                    (6.0, -4.0),
                    (2.0, -7.0),
                    (-3.0, -7.0),
                    (-7.0, -3.0),
                    (-7.0, 2.0),
                    (-4.0, 6.0),
                    (1.0, 7.0),
                    (6.0, 4.0),
                ]);
                line(&[(1.0, -4.0), (6.0, -4.0), (6.0, -9.0)]);
            }
            Self::Flip => {
                line(&[(0.0, -9.0), (0.0, 9.0)]);
                line(&[(-3.5, -6.0), (-9.0, 5.0), (-3.5, 5.0), (-3.5, -6.0)]);
                line(&[(3.5, -6.0), (9.0, 5.0), (3.5, 5.0), (3.5, -6.0)]);
            }
            Self::Cut => {
                circle(-5.0, 5.0, 2.5);
                circle(5.0, 5.0, 2.5);
                line(&[(-3.0, 3.0), (7.0, -7.0)]);
                line(&[(3.0, 3.0), (-7.0, -7.0)]);
            }
            Self::Copy => {
                line(&[
                    (-6.0, 3.0),
                    (-8.0, 3.0),
                    (-8.0, -8.0),
                    (3.0, -8.0),
                    (3.0, -6.0),
                ]);
                box_at(-4.0, -4.0, 11.0, 12.0);
            }
            Self::Paste => {
                box_at(-6.0, -6.0, 12.0, 14.0);
                box_at(-3.0, -8.0, 6.0, 4.0);
                line(&[(-3.0, 1.0), (3.0, 1.0)]);
                line(&[(-3.0, 4.0), (2.0, 4.0)]);
            }
            Self::Top => {
                box_at(-7.0, -7.0, 14.0, 14.0);
                circle(0.0, 0.0, 2.8);
            }
            Self::Orbit => {
                circle(0.0, 0.0, 6.5);
                line(&[
                    (-9.0, 2.0),
                    (-7.0, 5.0),
                    (-2.0, 5.0),
                    (3.0, 2.0),
                    (8.0, -2.0),
                    (9.0, -5.0),
                ]);
            }
            Self::Fit => {
                for (x, y) in [(-1.0, -1.0), (-1.0, 1.0), (1.0, -1.0), (1.0, 1.0)] {
                    line(&[(x * 3.0, y * 8.0), (x * 8.0, y * 8.0), (x * 8.0, y * 3.0)]);
                }
                box_at(-3.0, -3.0, 6.0, 6.0);
            }
        }
    }
}

fn style(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = PANEL;
    visuals.window_fill = PANEL;
    visuals.extreme_bg_color = CHROME;
    visuals.override_text_color = Some(LABEL);
    visuals.selection.bg_fill = Color32::from_rgb(42, 78, 107);
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    for widget in [
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.noninteractive,
    ] {
        widget.bg_stroke = Stroke::new(1.0_f32, BORDER);
        widget.corner_radius = CornerRadius::same(4);
    }
    visuals.widgets.inactive.bg_fill = CHROME;
    visuals.widgets.inactive.weak_bg_fill = CHROME;
    visuals.widgets.hovered.bg_fill = BORDER;
    visuals.widgets.hovered.weak_bg_fill = BORDER;
    visuals.widgets.active.bg_fill = Color32::from_rgb(43, 76, 103);
    visuals.widgets.active.weak_bg_fill = visuals.widgets.active.bg_fill;
    ctx.set_visuals(visuals);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::{EntryPoint, ORIGIN, ProfileContour, rectangle, xy};

    fn test_app() -> App {
        let (_sender, arrivals) = mpsc::sync_channel(1);
        App {
            studies: vec![Study::new(1, "Source".into())],
            active: 0,
            next_id: 2,
            clipboard: Vec::new(),
            arrivals,
            api_address: Ok(String::new()),
            nest_panel_open: false,
            entry_panel_open: false,
            nest_settings: NestSettings::default(),
            settings_path: None,
            settings_error: None,
            import_folder_path: None,
            last_import_folder: None,
            study_defaults: StudyDefaults::default(),
            study_defaults_path: None,
            study_defaults_error: None,
            toolpath_panel: ToolpathPanel::default(),
            gcode_panel: GcodePanel::default(),
            #[cfg(target_os = "linux")]
            spacemouse: None,
        }
    }

    #[test]
    fn unnamed_studies_count_through_lowercase_letter_suffixes() {
        let mut app = test_app();
        assert_eq!(default_study_name(1), "study-a");
        assert_eq!(app.new_study(None).name, "study-b");
        assert_eq!(default_study_name(26), "study-z");
        assert_eq!(default_study_name(27), "study-aa");
        assert_eq!(default_study_name(52), "study-az");
        assert_eq!(default_study_name(53), "study-ba");
    }

    #[test]
    fn edits_in_the_workspace_are_saved_for_the_next_study() {
        let ctx = egui::Context::default();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("study-defaults.json");
        let mut app = test_app();
        app.study_defaults_path = Some(path.clone());
        let frame = |app: &mut App, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1250.0, 820.0))),
                    events,
                    ..Default::default()
                },
                |ctx| app.show(ctx),
            )
        };
        let click = |app: &mut App, pos| {
            frame(app, vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                frame(
                    app,
                    vec![egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    }],
                );
            }
        };
        let click_label = |app: &mut App, label| {
            let pos = frame(app, vec![])
                .shapes
                .iter()
                .rev()
                .find_map(|clipped| match &clipped.shape {
                    Shape::Text(text) if text.galley.text() == label => {
                        let pos = text.pos + text.galley.size() / 2.0;
                        clipped.clip_rect.contains(pos).then_some(pos)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("Missing UI label {label:?}"));
            click(app, pos);
        };

        frame(&mut app, vec![]);
        click_label(&mut app, "Origin");
        click(&mut app, Pos2::new(500.0, 400.0));
        let origin = app.studies[0].sheet_origin();
        assert_ne!(origin, ORIGIN);
        click_label(&mut app, "Toolpath");
        click_label(&mut app, "Leads");
        click_label(&mut app, "Lead-in");
        assert!(!app.studies[0].plasma.lead_in_enabled);
        click_label(&mut app, "G-code");
        click_label(&mut app, "Final retract");
        assert!(app.studies[0].program_end.retract);

        let reloaded = settings::load_study_defaults(&path).unwrap();
        let startup = reloaded.new_study(1, "Study 1".into());
        let next = app.new_study(None);
        for study in [&startup, next] {
            assert_eq!(study.sheet_origin(), origin);
            assert!(study.program_end.retract);
            assert!(!study.plasma.lead_in_enabled);
        }
    }

    #[test]
    fn incoming_face_batches_accumulate_in_the_active_study() {
        let mut app = test_app();
        let (sender, arrivals) = mpsc::sync_channel(4);
        app.arrivals = arrivals;
        app.new_study(Some("Active nest".into()));

        let dxf = include_str!("../example-dxf/example-1-01-Body1-f4.dxf");
        let file = serde_json::json!({"name": "SolidCraft face", "dxf": dxf});
        for expected in [2, 3] {
            let files = vec![&file; if expected == 2 { 2 } else { 1 }];
            let batch = serde_json::json!({"target": "active_study", "files": files});
            sender
                .send(api::decode_batch(batch.to_string().as_bytes()).unwrap())
                .unwrap();
            app.import_arrivals();
            assert_eq!(app.studies.len(), 2);
            assert_eq!(app.active, 1);
            assert_eq!(app.studies[1].name, "Active nest");
            assert_eq!(app.studies[1].parts.len(), expected);
            assert!(app.studies[0].parts.is_empty());
        }

        let batch = serde_json::json!({"name": "Separate import", "files": [file]});
        sender
            .send(api::decode_batch(batch.to_string().as_bytes()).unwrap())
            .unwrap();
        app.import_arrivals();
        assert_eq!(app.studies.len(), 3);
        assert_eq!(app.studies[1].parts.len(), 3);
        assert_eq!(app.studies[2].name, "Separate import");
        assert_eq!(app.studies[2].parts.len(), 1);
    }

    #[test]
    fn face_batch_waits_for_the_current_nest_result() {
        let mut app = test_app();
        let (sender, arrivals) = mpsc::sync_channel(1);
        app.arrivals = arrivals;
        let (nest_result, running_nest) = mpsc::channel();
        let dxf = include_str!("../example-dxf/example-1-01-Body1-f4.dxf");
        let batch = serde_json::json!({
            "target": "active_study", "files": [{"name": "Added face", "dxf": dxf}]
        });
        let batch = api::decode_batch(batch.to_string().as_bytes()).unwrap();
        app.studies[0].import(batch.profiles.clone());
        app.studies[0].nesting = Some(running_nest);
        sender.send(batch).unwrap();
        app.import_arrivals();
        assert_eq!(app.studies[0].parts.len(), 1);

        let study = &mut app.studies[0];
        let mut placed = study.parts[0].clone();
        placed.position = xy(50.0, 60.0);
        nest_result
            .send(crate::nesting::NestResult {
                placed: 1,
                profiles: vec![placed],
            })
            .unwrap();
        study.poll_nest();
        assert_eq!(study.parts.len(), 2);
        assert_eq!(study.parts[0].position, xy(50.0, 60.0));
    }

    #[test]
    fn dxf_picker_remembers_the_selected_folder_across_loads() {
        let temp = tempfile::tempdir().unwrap();
        let preference = temp.path().join("config/dxf-import-folder.json");
        let first = temp.path().join("Drawings å");
        let second = temp.path().join("More drawings");
        let drawing = include_bytes!("../example-dxf/example-1-01-Body1-f4.dxf");
        for folder in [&first, &second] {
            std::fs::create_dir(folder).unwrap();
            std::fs::write(folder.join("part.dxf"), drawing).unwrap();
        }

        let mut app = test_app();
        app.import_folder_path = Some(preference.clone());
        assert_eq!(settings::load_folder(&preference).unwrap(), None);

        app.import_picked_files(vec![first.join("part.dxf")]);
        assert_eq!(app.studies[0].parts.len(), 1);
        assert_eq!(app.last_import_folder.as_deref(), Some(first.as_path()));
        assert_eq!(
            settings::load_folder(&preference).unwrap(),
            Some(first.clone())
        );

        app.import_files(vec![second.join("part.dxf")]);
        assert_eq!(settings::load_folder(&preference).unwrap(), Some(first));

        app.import_picked_files(vec![second.join("part.dxf")]);
        assert_eq!(settings::load_folder(&preference).unwrap(), Some(second));
    }

    #[test]
    fn flip_mirrors_a_rotated_profile_and_appears_in_the_active_shortcuts() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        let drawing = include_bytes!("../example-dxf/example-2-01-Body3-f0.dxf");
        let mut part = dxf_profiles("Body3", &mut drawing.as_slice())
            .unwrap()
            .remove(0);
        part.position = xy(100.0, 100.0);
        part.angle = 33.0;
        let hole = ProfileContour::Hole(0);
        let disabled = ProfileContour::Hole(1);
        let entry = EntryPoint {
            edge: 2,
            fraction: 0.37,
        };
        assert!(part.set_entry(hole, entry));
        part.toggle_cut(disabled);
        let original = part.clone();
        app.studies[0].append(vec![part]);
        app.studies[0].selected.clear();

        let frame = |app: &mut App, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1080.0, 650.0))),
                    events,
                    ..Default::default()
                },
                |ctx| app.show(ctx),
            )
        };
        let label = |output: &egui::FullOutput, name: &str| {
            output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    Shape::Text(text) if text.galley.text() == name => {
                        let pos = text.pos + text.galley.size() / 2.0;
                        clipped.clip_rect.contains(pos).then_some(pos)
                    }
                    _ => None,
                })
        };
        let click = |app: &mut App, pos| {
            frame(app, vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                frame(
                    app,
                    vec![egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    }],
                );
            }
        };
        let f_key = |pressed| egui::Event::Key {
            key: Key::F,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let flip_hint = "F   Flip left to right";
        let output = frame(&mut app, vec![]);
        assert!(label(&output, flip_hint).is_none());
        click(&mut app, label(&output, "◇  Body3").unwrap());
        let output = frame(&mut app, vec![]);
        let flip_position = label(&output, flip_hint).unwrap();
        let rotate_position = label(&output, "R   Rotate 90°").unwrap();
        assert!(flip_position.x < 243.0 && flip_position.y > rotate_position.y);

        frame(&mut app, vec![f_key(true)]);
        frame(&mut app, vec![f_key(true)]);
        frame(&mut app, vec![f_key(false)]);
        let study = &app.studies[0];
        let flipped = &study.parts[0];
        assert_eq!(flipped.position, original.position);
        assert_eq!(flipped.angle, -original.angle);
        assert!(!flipped.cut_enabled(disabled));
        assert_eq!(flipped.entries().collect::<Vec<_>>(), vec![(hole, entry)]);
        let reflect = |point: XY| xy(2.0 * original.position.x - point.x, point.y);
        let original_entry = original.transform(entry.point(original.outline.contour(hole)));
        let flipped_entry = flipped.transform(entry.point(flipped.outline.contour(hole)));
        assert!(crate::geometry::norm(flipped_entry - reflect(original_entry)) < 1e-8);
        let original_arc = original.curves(hole).unwrap()[0];
        let flipped_arc = flipped.curves(hole).unwrap()[0];
        assert!(
            crate::geometry::norm(
                flipped.transform(flipped_arc.point(0.37))
                    - reflect(original.transform(original_arc.point(0.37))),
            ) < 1e-8
        );
        crate::toolpath::plan(&study.sheet, &study.parts, study.plasma).unwrap();

        let output = frame(&mut app, vec![]);
        click(&mut app, label(&output, "Flip").unwrap());
        assert_eq!(app.studies[0].parts[0].angle, original.angle);
        assert_eq!(
            app.studies[0].parts[0].outline.shape,
            original.outline.shape
        );
        let name_field = Id::new(("study-name", app.studies[0].id));
        ctx.memory_mut(|memory| memory.request_focus(name_field));
        let output = frame(&mut app, vec![f_key(true)]);
        assert!(label(&output, flip_hint).is_none());
        assert_eq!(app.studies[0].parts[0].angle, original.angle);
        frame(&mut app, vec![f_key(false)]);
        ctx.memory_mut(|memory| memory.surrender_focus(name_field));
        app.studies[0].view.set_tool(Tool::Polygon);
        let output = frame(&mut app, vec![]);
        assert!(label(&output, flip_hint).is_none());
        assert!(label(&output, "Esc   Cancel sheet drawing").is_some());
        assert!(label(&output, "Enter   Finish polygon").is_none());
    }

    #[test]
    fn keyboard_cut_and_paste_move_profiles_between_study_tabs() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        let mut a = Profile::new("A", rectangle(ORIGIN, xy(20.0, 10.0)));
        let mut b = a.clone();
        a.angle = 90.0;
        b.position.x += 40.0;
        app.studies[0].append(vec![a, b]);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::Cut],
                ..Default::default()
            },
            |ctx| {
                app.shortcuts(ctx, None);
            },
        );
        assert!(app.studies[0].parts.is_empty());
        assert!(app.studies[0].selected.is_empty());

        app.new_study(Some("Destination".into()));
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::Paste(CLIPBOARD_LABEL.into())],
                ..Default::default()
            },
            |ctx| {
                app.shortcuts(ctx, Some(xy(60.0, 50.0)));
            },
        );
        let destination = &app.studies[1];
        assert_eq!(destination.selected.len(), 2);
        assert_eq!(destination.parts[0].angle, 90.0);
        let delta = destination.parts[1].position - destination.parts[0].position;
        assert_eq!(delta, xy(40.0, 0.0));
    }

    #[test]
    fn entry_panel_opens_and_the_clipboard_copies_points_independently() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        let mut part = Profile::new("Part", rectangle(xy(10.0, 10.0), xy(30.0, 20.0)));
        let contour = ProfileContour::Outside;
        let entry = EntryPoint {
            edge: 1,
            fraction: 0.3,
        };
        part.set_entry(contour, entry);
        app.studies[0].append(vec![part]);

        let frame = |app: &mut App, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(880.0, 560.0))),
                    events,
                    ..Default::default()
                },
                |ctx| app.show(ctx),
            )
        };
        let click_label = |app: &mut App, label: &str| {
            let pos = frame(app, vec![])
                .shapes
                .iter()
                .rev()
                .find_map(|clipped| {
                    if let Shape::Text(text) = &clipped.shape
                        && text.galley.text() == label
                    {
                        let center = text.pos + text.galley.size() / 2.0;
                        return clipped.clip_rect.contains(center).then_some(center);
                    }
                    None
                })
                .unwrap_or_else(|| panic!("Missing UI label {label:?}"));
            frame(app, vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                frame(
                    app,
                    vec![egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    }],
                );
            }
        };

        frame(&mut app, vec![]);
        click_label(&mut app, "Entry points");
        assert!(app.entry_panel_open);
        assert!(app.studies[0].view.tool.is_entry_points());
        frame(&mut app, vec![egui::Event::Copy]);
        app.new_study(Some("Destination".into()));
        frame(&mut app, vec![egui::Event::Paste(CLIPBOARD_LABEL.into())]);
        let pasted = &app.studies[1].parts[0];
        assert_eq!(pasted.entries().next(), Some((contour, entry)));
        assert_ne!(pasted.position, app.studies[0].parts[0].position);
        click_label(&mut app, "Clear selected");
        assert_eq!(app.studies[1].parts[0].entry_count(), 0);
        assert_eq!(
            app.studies[0].parts[0].entries().next(),
            Some((contour, entry))
        );
        click_label(&mut app, "Close");
        assert!(!app.entry_panel_open);
    }

    #[test]
    fn nesting_task_moves_and_runs_with_settings_shared_between_tabs() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        let directory = tempfile::tempdir().unwrap();
        let preferences = directory.path().join("nesting.json");
        app.settings_path = Some(preferences.clone());
        let part = Profile::new("Part", rectangle(ORIGIN, xy(30.0, 20.0)));
        app.studies[0].import(vec![part.clone()]);

        let frame = |app: &mut App, events| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1250.0, 820.0))),
                events,
                ..Default::default()
            };
            ctx.run(input, |ctx| app.show(ctx))
        };
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let click = |app: &mut App, pos| {
            frame(app, vec![egui::Event::PointerMoved(pos)]);
            frame(app, vec![press(pos, true)]);
            frame(app, vec![press(pos, false)]);
            frame(app, vec![])
        };
        let visible_label = |output: &egui::FullOutput, label: &str| {
            output
                .shapes
                .iter()
                .rev()
                .find_map(|clipped| match &clipped.shape {
                    Shape::Text(text) if text.galley.text() == label => {
                        let center = text.pos + text.galley.size() / 2.0;
                        clipped.clip_rect.contains(center).then_some(center)
                    }
                    _ => None,
                })
        };
        let text_position = |output: &egui::FullOutput, label: &str| {
            visible_label(output, label).unwrap_or_else(|| panic!("Missing UI label {label:?}"))
        };

        frame(&mut app, vec![]);
        let start = frame(&mut app, vec![]);
        let opened = click(&mut app, text_position(&start, "Auto nest"));
        assert!(app.nest_panel_open);
        assert!(app.studies[0].nesting.is_none());
        let title = text_position(&opened, "Auto nest");
        assert!(title.x > 900.0);
        let left = title - vec2(480.0, 0.0);
        frame(&mut app, vec![egui::Event::PointerMoved(title)]);
        frame(&mut app, vec![press(title, true)]);
        frame(&mut app, vec![egui::Event::PointerMoved(left)]);
        frame(&mut app, vec![press(left, false)]);
        let moved = frame(&mut app, vec![]);
        assert!(text_position(&moved, "Auto nest").x < title.x - 400.0);

        let menu = click(&mut app, text_position(&moved, "Bottom-left grid"));
        click(&mut app, text_position(&menu, "Edge-guided"));
        assert_eq!(
            settings::load(&preferences).unwrap().algorithm,
            Algorithm::EdgeGuided
        );

        let study = app.new_study(Some("Second study".into()));
        study.import(vec![part]);
        let second = frame(&mut app, vec![]);
        assert!(text_position(&second, "Edge-guided").x < 900.0);
        click(&mut app, text_position(&second, "Run nesting"));
        assert!(app.studies[0].nesting.is_none());
        assert!(
            app.studies[1].nesting.is_some() || app.studies[1].status.starts_with("Nested all")
        );

        let running = frame(&mut app, vec![]);
        let closed = click(&mut app, text_position(&running, "Close"));
        assert!(!app.nest_panel_open);
        let reopened = click(&mut app, text_position(&closed, "Auto nest"));
        assert!(app.nest_panel_open);
        let reopened_title = text_position(&reopened, "Auto nest");
        assert!(reopened_title.x < title.x - 400.0);

        let bottom = Pos2::new(reopened_title.x, 805.0);
        frame(&mut app, vec![egui::Event::PointerMoved(reopened_title)]);
        frame(&mut app, vec![press(reopened_title, true)]);
        frame(&mut app, vec![egui::Event::PointerMoved(bottom)]);
        frame(&mut app, vec![press(bottom, false)]);
        let lowered = frame(&mut app, vec![]);
        assert!(text_position(&lowered, "Auto nest").y > reopened_title.y + 200.0);
        assert!(visible_label(&lowered, "Edge margin").is_none());
        let footer = text_position(&lowered, "Run nesting");
        let field = text_position(&lowered, "Edge-guided");
        frame(&mut app, vec![egui::Event::PointerMoved(field)]);
        frame(
            &mut app,
            vec![egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, -180.0),
                modifiers: egui::Modifiers::NONE,
            }],
        );
        for _ in 0..12 {
            frame(&mut app, vec![]);
        }
        let scrolled = frame(&mut app, vec![]);
        assert!(visible_label(&scrolled, "Edge margin").is_some());
        assert_eq!(text_position(&scrolled, "Run nesting"), footer);
        click(&mut app, text_position(&scrolled, "×"));
        assert!(!app.nest_panel_open);
    }

    #[test]
    fn toolpath_ribbon_calculates_and_paints_the_active_study() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        let study = &mut app.studies[0];
        study.sheet = crate::geometry::Outline::new(rectangle(xy(0.0, 0.0), xy(55.0, 30.0)));
        study.plasma.kerf_width = 0.0;
        study.plasma.xy_clearance = 1.0;
        study.append(vec![
            Profile::new("Left", rectangle(xy(7.0, 0.75), xy(27.0, 29.25))),
            Profile::new("Right", rectangle(xy(28.5, 0.75), xy(48.5, 29.25))),
        ]);
        let frame = |app: &mut App, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(960.0, 560.0))),
                    events,
                    ..Default::default()
                },
                |ctx| app.show(ctx),
            )
        };
        let visible_label = |output: &egui::FullOutput, label: &str| {
            output
                .shapes
                .iter()
                .rev()
                .find_map(|clipped| match &clipped.shape {
                    Shape::Text(text) if text.galley.text() == label => {
                        let pos = text.pos + text.galley.size() / 2.0;
                        clipped.clip_rect.contains(pos).then_some(pos)
                    }
                    _ => None,
                })
        };
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let click_label = |app: &mut App, label: &str| {
            let pos = visible_label(&frame(app, vec![]), label)
                .unwrap_or_else(|| panic!("Missing UI label {label:?}"));
            frame(app, vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                frame(app, vec![press(pos, pressed)]);
            }
        };

        frame(&mut app, vec![]);
        click_label(&mut app, "Toggle cuts");
        assert!(!app.toolpath_panel.open);
        assert!(app.studies[0].view.tool == Tool::CutContours);
        click_label(&mut app, "Toggle cuts");
        assert!(app.studies[0].view.tool == Tool::Select);

        click_label(&mut app, "Toolpath");
        assert!(app.toolpath_panel.open);
        let opened = frame(&mut app, vec![]);
        let title = visible_label(&opened, "Toolpath Planner").unwrap();
        let left = title - vec2(140.0, 0.0);
        frame(&mut app, vec![egui::Event::PointerMoved(title)]);
        frame(&mut app, vec![press(title, true)]);
        frame(&mut app, vec![egui::Event::PointerMoved(left)]);
        frame(&mut app, vec![press(left, false)]);
        let moved = frame(&mut app, vec![]);
        assert!(visible_label(&moved, "Toolpath Planner").unwrap().x < title.x - 100.0);
        assert!(visible_label(&moved, "High retract").is_none());
        assert!(visible_label(&moved, "Kerf width").is_some());
        for (tab, field) in [
            ("Leads", "Lead-in radius"),
            ("Piercing", "Pierce height"),
            ("Travel", "Travel retract"),
        ] {
            click_label(&mut app, tab);
            let switched = frame(&mut app, vec![]);
            assert!(visible_label(&switched, field).is_some());
            assert!(visible_label(&switched, "Kerf width").is_none());
            assert!(visible_label(&switched, "Calculate toolpath").is_some());
        }
        let travel = frame(&mut app, vec![]);
        assert!(visible_label(&travel, "High retract").is_some());
        assert!(visible_label(&travel, "7.30 mm").is_some());
        click_label(&mut app, "Cut");
        assert!(visible_label(&frame(&mut app, vec![]), "Kerf width").is_some());
        click_label(&mut app, "Calculate toolpath");
        let paints = |output: &egui::FullOutput, color| {
            output.shapes.iter().any(|clipped| match &clipped.shape {
                Shape::LineSegment { stroke, .. } => stroke.color == color,
                _ => false,
            })
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            let output = frame(&mut app, vec![]);
            if app.studies[0].toolpath.is_some() {
                assert!(paints(&output, viewport::CUT));
                assert!(paints(&output, viewport::HIGH_RETRACT));
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{}",
                app.studies[0].status
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        app.studies[0].view.set_orbit(true);
        assert!(paints(&frame(&mut app, vec![]), viewport::HIGH_RETRACT));
        app.studies[0].rotate_selected(90.0);
        assert!(!paints(&frame(&mut app, vec![]), viewport::CUT));
        click_label(&mut app, "Mild steel");
        click_label(&mut app, "Stainless steel");
        assert_eq!(app.studies[0].plasma.cut_speed, 3285.0);
        click_label(&mut app, "3 mm");
        click_label(&mut app, "0.5 mm · FineCut");
        let settings = app.studies[0].plasma;
        assert_eq!(settings.cut_speed, 8250.0);
        assert_eq!(settings.kerf_width, 0.6);
        assert_eq!(settings.cutting_height, 0.5);
        assert_eq!(settings.pierce_height, 2.0);
        assert_eq!(settings.pierce_delay, 0.0);
        assert_eq!(settings.xy_clearance, 1.0);
        assert!(visible_label(&frame(&mut app, vec![]), "40 A · Air · FineCut").is_some());

        click_label(&mut app, "Stainless steel");
        click_label(&mut app, "Aluminum");
        assert!(app.studies[0].selecting_plasma_thickness());
        click_label(&mut app, "Calculate toolpath");
        assert!(!app.studies[0].planning_toolpath());
        click_label(&mut app, "Select thickness");
        click_label(&mut app, "10 mm · Shielded");
        let study = &mut app.studies[0];
        assert!(!study.selecting_plasma_thickness());
        assert_eq!(study.plasma.cut_speed, 860.0);
        assert_eq!(study.plasma.lead_speed, 860.0);
        study.parts.clear();
        study.append(vec![Profile::new(
            "Rectangle",
            rectangle(xy(10.0, 7.0), xy(40.0, 23.0)),
        )]);
        let expected = study.plasma;
        click_label(&mut app, "Calculate toolpath");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            frame(&mut app, vec![]);
            let study = &app.studies[0];
            if let Some(path) = &study.toolpath {
                assert_eq!(path.settings, expected);
                break;
            }
            assert!(std::time::Instant::now() < deadline, "{}", study.status);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        click_label(&mut app, "Leads");
        click_label(&mut app, "Lead-in");
        assert!(!app.studies[0].plasma.lead_in_enabled);
        click_label(&mut app, "Lead-out");
        assert!(app.studies[0].plasma.lead_out_enabled);
        assert!(visible_label(&frame(&mut app, vec![]), "Lead speed").is_some());
        assert!(visible_label(&frame(&mut app, vec![]), "Lead-out radius").is_some());
        assert!(visible_label(&frame(&mut app, vec![]), "Early end").is_none());
        click_label(&mut app, "Lead-in");
        assert!(app.studies[0].plasma.lead_in_enabled);
        assert!(visible_label(&frame(&mut app, vec![]), "Early end").is_some());
        click_label(&mut app, "Lead-out");
        assert!(!app.studies[0].plasma.lead_out_enabled);
        assert!(app.studies[0].toolpath.is_none());
        click_label(&mut app, "Toggle cuts");
        assert!(app.studies[0].view.tool == Tool::CutContours);
        click_label(&mut app, "Close");
        assert!(!app.toolpath_panel.open);
        assert!(app.studies[0].view.tool == Tool::CutContours);
        frame(
            &mut app,
            vec![egui::Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(app.studies[0].view.tool == Tool::Select);
        click_label(&mut app, "Toolpath");
        click_label(&mut app, "×");
        assert!(!app.toolpath_panel.open);
    }
}
