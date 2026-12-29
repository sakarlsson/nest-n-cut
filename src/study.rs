use std::{
    collections::BTreeSet,
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
};

use eframe::egui;
use geo::Rect;
use serde::{Deserialize, Serialize};

use crate::{
    cut_data::{CutPreset, Material},
    gcode::ProgramEnd,
    geometry::{ORIGIN, Outline, Profile, XY, polygon, rectangle, rotate, union, xy},
    nesting::{NestResult, NestSettings, nest},
    toolpath::{self, PlasmaSettings, SpacingCheck, Toolpath},
    viewport::View,
};

pub struct Study {
    pub id: u64,
    pub name: String,
    pub sheet: Outline,
    custom_sheet_origin: Option<XY>,
    sheet_revision: u64,
    pub parts: Vec<Profile>,
    pub selected: BTreeSet<usize>,
    pub view: View,
    pub status: String,
    pub nesting: Option<Receiver<NestResult>>,
    pending_imports: Vec<Profile>,
    pub plasma: PlasmaSettings,
    pub plasma_preset: PlasmaPreset,
    pub toolpath: Option<Toolpath>,
    pub toolpath_revision: u64,
    pub program_end: ProgramEnd,
    pub toolpath_error: Option<String>,
    toolpath_work: Option<ToolpathWork>,
    spacing: Option<SpacingCheck>,
}

pub enum PlasmaPreset {
    Chart(&'static CutPreset),
    SelectingThickness(Material),
    Saved(String),
    Custom,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub struct StudyDefaults {
    toolpath: Option<ToolpathDefaults>,
    program_end: ProgramEnd,
    sheet: Option<SheetDefaults>,
}

#[derive(Deserialize, Serialize)]
struct SheetDefaults {
    vertices: Vec<[f64; 2]>,
    custom_origin: Option<[f64; 2]>,
}

#[derive(Deserialize, PartialEq, Serialize)]
struct ToolpathDefaults {
    settings: PlasmaSettings,
    preset: DefaultPreset,
}

#[derive(Deserialize, PartialEq, Serialize)]
enum DefaultPreset {
    Chart {
        material: Material,
        thickness_mm: f64,
    },
    Saved(String),
    Custom,
}

pub struct StudySettingsBeforeEdit {
    toolpath: Option<ToolpathDefaults>,
    program_end: ProgramEnd,
    sheet_revision: u64,
}

impl StudyDefaults {
    pub fn new_study(&self, id: u64, name: String) -> Study {
        let mut study = Study::new(id, name);
        if let Some(toolpath) = &self.toolpath {
            study.plasma = toolpath.settings;
            study.plasma_preset = match &toolpath.preset {
                DefaultPreset::Chart {
                    material,
                    thickness_mm,
                } => material
                    .preset(*thickness_mm)
                    .map_or(PlasmaPreset::Custom, PlasmaPreset::Chart),
                DefaultPreset::Saved(name) => PlasmaPreset::Saved(name.clone()),
                DefaultPreset::Custom => PlasmaPreset::Custom,
            };
        }
        study.program_end = self.program_end;
        if let Some(sheet) = &self.sheet {
            match polygon(sheet.vertices.iter().map(|&[x, y]| xy(x, y)).collect()) {
                Ok(shape) => {
                    study.sheet = Outline::new(shape);
                    study.custom_sheet_origin = sheet.custom_origin.map(|[x, y]| xy(x, y));
                }
                Err(error) => study.status = format!("Could not restore the sheet · {error}"),
            }
        }
        study
    }

    pub fn update(&mut self, before: StudySettingsBeforeEdit, study: &Study) -> bool {
        let mut changed = false;
        if let Some(toolpath) = study.toolpath_defaults()
            && before.toolpath.as_ref() != Some(&toolpath)
            && self.toolpath.as_ref() != Some(&toolpath)
        {
            self.toolpath = Some(toolpath);
            changed = true;
        }
        if before.program_end != study.program_end && self.program_end != study.program_end {
            self.program_end = study.program_end;
            changed = true;
        }
        if before.sheet_revision != study.sheet_revision {
            self.sheet = Some(SheetDefaults {
                vertices: study
                    .sheet
                    .shape
                    .exterior()
                    .0
                    .iter()
                    .map(|point| [point.x, point.y])
                    .collect(),
                custom_origin: study.custom_sheet_origin.map(|point| [point.x, point.y]),
            });
            changed = true;
        }
        changed
    }
}

struct ToolpathWork {
    receiver: Receiver<Result<Toolpath, String>>,
    outdated: bool,
}

impl Study {
    pub fn new(id: u64, name: String) -> Self {
        let preset = Material::MildSteel
            .preset(3.0)
            .expect("the bundled charts contain the default preset");
        Self {
            id,
            name,
            sheet: Outline::new(rectangle(ORIGIN, xy(300.0, 200.0))),
            custom_sheet_origin: None,
            sheet_revision: 0,
            parts: Vec::new(),
            selected: BTreeSet::new(),
            view: View::default(),
            status: "Ready".into(),
            nesting: None,
            pending_imports: Vec::new(),
            plasma: preset.settings(PlasmaSettings::default()),
            plasma_preset: PlasmaPreset::Chart(preset),
            toolpath: None,
            toolpath_revision: 0,
            program_end: ProgramEnd::default(),
            toolpath_error: None,
            toolpath_work: None,
            spacing: None,
        }
    }

    pub fn bounds(&self) -> Rect {
        self.parts.iter().fold(self.sheet.bounds, |bounds, part| {
            union(bounds, part.bounds())
        })
    }

    pub fn sheet_origin(&self) -> XY {
        self.custom_sheet_origin
            .unwrap_or_else(|| self.sheet.bounds.min())
    }

    pub fn set_sheet_origin(&mut self, origin: Option<XY>) {
        self.custom_sheet_origin = origin;
        self.sheet_revision += 1;
    }

    pub fn set_sheet(&mut self, shape: geo::Polygon) {
        self.custom_sheet_origin = None;
        self.update_sheet(shape);
    }

    pub fn resize_sheet(&mut self, bounds: Rect) {
        self.update_sheet(bounds.to_polygon());
    }

    fn update_sheet(&mut self, shape: geo::Polygon) {
        self.sheet = Outline::new(shape);
        self.sheet_revision += 1;
        self.invalidate_toolpath();
    }

    pub fn settings_before_edit(&self) -> StudySettingsBeforeEdit {
        StudySettingsBeforeEdit {
            toolpath: self.toolpath_defaults(),
            program_end: self.program_end,
            sheet_revision: self.sheet_revision,
        }
    }

    fn toolpath_defaults(&self) -> Option<ToolpathDefaults> {
        let preset = match &self.plasma_preset {
            PlasmaPreset::Chart(preset) => DefaultPreset::Chart {
                material: preset.material,
                thickness_mm: preset.thickness_mm,
            },
            PlasmaPreset::Saved(name) => DefaultPreset::Saved(name.clone()),
            PlasmaPreset::Custom => DefaultPreset::Custom,
            PlasmaPreset::SelectingThickness(_) => return None,
        };
        Some(ToolpathDefaults {
            settings: self.plasma,
            preset,
        })
    }

    pub fn append(&mut self, parts: Vec<Profile>) {
        self.invalidate_toolpath();
        let start = self.parts.len();
        self.parts.extend(parts);
        self.selected = (start..self.parts.len()).collect();
    }

    pub fn import(&mut self, mut parts: Vec<Profile>) {
        if parts.is_empty() {
            return;
        }
        let count = parts.len();
        if self.nesting.is_some() {
            self.pending_imports.append(&mut parts);
            self.status = format!(
                "{} profiles queued until nesting finishes",
                self.pending_imports.len()
            );
            return;
        }
        let mut x = self.bounds().max().x + 12.0;
        for part in &mut parts {
            let bounds = part.outline.bounds;
            part.position = xy(x, self.sheet.bounds.min().y) - bounds.min();
            x += bounds.width() + 8.0;
        }
        self.append(parts);
        self.view.request_fit();
        self.status = format!(
            "Imported {count} {}",
            if count == 1 { "profile" } else { "profiles" }
        );
    }

    pub fn select(&mut self, hit: Option<usize>, extend: bool, dragging: bool) {
        if let Some(index) = hit {
            if extend {
                if !dragging && self.selected.remove(&index) {
                    return;
                }
            } else if !dragging || !self.selected.contains(&index) {
                self.selected.clear();
            }
            self.selected.insert(index);
        } else if !extend {
            self.selected.clear();
        }
    }

    pub fn take_selected(&mut self) -> Vec<Profile> {
        self.view.cancel_rotation();
        self.invalidate_toolpath();
        let selected = std::mem::take(&mut self.selected);
        let mut original_index = 0;
        self.parts
            .extract_if(.., |_| {
                let remove = selected.contains(&original_index);
                original_index += 1;
                remove
            })
            .collect()
    }

    pub fn rotate_selected(&mut self, angle: f64) {
        let Some(pivot) = self
            .selected
            .iter()
            .map(|&index| self.parts[index].bounds())
            .reduce(union)
            .map(|bounds| bounds.center())
        else {
            return;
        };
        for &index in &self.selected {
            let part = &mut self.parts[index];
            part.position = pivot + rotate(part.position - pivot, angle);
            part.angle = (part.angle + angle).rem_euclid(360.0);
        }
        self.invalidate_toolpath();
        self.status = "Rotated selection".into();
    }

    pub fn flip_selected(&mut self) {
        if self.selected.is_empty() {
            return;
        }
        self.view.cancel_rotation();
        for &index in &self.selected {
            self.parts[index].flip_left_right();
        }
        self.invalidate_toolpath();
        self.status = "Flipped selection".into();
    }

    pub fn start_nest(&mut self, ctx: &egui::Context, settings: NestSettings) {
        if self.parts.is_empty() || self.nesting.is_some() {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        let sheet = self.sheet.clone();
        let parts = self.parts.clone();
        let ctx = ctx.clone();
        match thread::Builder::new()
            .name("automatic-nesting".into())
            .spawn(move || {
                let result = nest(&sheet, parts, settings);
                let _ = sender.send(result);
                ctx.request_repaint();
            }) {
            Ok(_) => {
                self.invalidate_toolpath();
                self.nesting = Some(receiver);
                self.status = "Nesting profiles…".into();
            }
            Err(error) => self.status = format!("Could not start nesting · {error}"),
        }
    }

    pub fn poll_nest(&mut self) {
        let Some(receiver) = &self.nesting else {
            return;
        };
        match receiver.try_recv() {
            Ok(result) => {
                self.parts = result.profiles;
                self.spacing = None;
                self.selected.clear();
                let total = self.parts.len();
                self.status = if result.placed == total {
                    format!(
                        "Nested all {total} {}",
                        if total == 1 { "profile" } else { "profiles" }
                    )
                } else {
                    format!(
                        "Nested {} of {total} · {} outside sheet",
                        result.placed,
                        total - result.placed
                    )
                };
                self.view.request_fit();
                self.nesting = None;
            }
            Err(TryRecvError::Disconnected) => {
                self.status = "Nesting stopped before completing".into();
                self.nesting = None;
            }
            Err(TryRecvError::Empty) => return,
        }
        let pending = std::mem::take(&mut self.pending_imports);
        self.import(pending);
    }

    pub fn invalidate_toolpath(&mut self) {
        self.spacing = None;
        self.toolpath_error = None;
        let had_preview = self.toolpath.take().is_some();
        if let Some(work) = &mut self.toolpath_work {
            work.outdated = true;
        }
        if had_preview {
            self.status = "Calculate the toolpath again to preview your changes".into();
        }
    }

    pub fn refresh_spacing(&mut self, ctx: &egui::Context) {
        if self.spacing.is_none() && self.nesting.is_none() && !self.selecting_plasma_thickness() {
            self.spacing = Some(toolpath::check_spacing(&self.parts, self.plasma));
            ctx.request_repaint();
        }
    }

    pub fn spacing_warning(&self) -> Option<&str> {
        self.spacing.as_ref()?.first_warning.as_deref()
    }

    pub fn has_spacing_conflict(&self, index: usize) -> bool {
        self.spacing
            .as_ref()
            .is_some_and(|check| check.affected.contains(&index))
    }

    pub fn planning_toolpath(&self) -> bool {
        self.toolpath_work.is_some()
    }

    pub fn selecting_plasma_thickness(&self) -> bool {
        matches!(self.plasma_preset, PlasmaPreset::SelectingThickness(_))
    }

    pub fn start_toolpath(&mut self, ctx: &egui::Context) {
        if self.planning_toolpath()
            || self.nesting.is_some()
            || self.parts.is_empty()
            || self.selecting_plasma_thickness()
        {
            return;
        }
        self.toolpath = None;
        self.toolpath_error = None;
        let (sender, receiver) = mpsc::channel();
        let sheet = self.sheet.clone();
        let parts = self.parts.clone();
        let settings = self.plasma;
        let ctx = ctx.clone();
        match thread::Builder::new()
            .name("plasma-toolpath".into())
            .spawn(move || {
                let _ = sender.send(toolpath::plan(&sheet, &parts, settings));
                ctx.request_repaint();
            }) {
            Ok(_) => {
                self.toolpath_work = Some(ToolpathWork {
                    receiver,
                    outdated: false,
                });
                self.status = "Calculating toolpath…".into();
            }
            Err(error) => {
                self.report_toolpath_error(format!("Could not start toolpath planner · {error}"))
            }
        }
    }

    pub fn poll_toolpath(&mut self) {
        let Some(work) = &self.toolpath_work else {
            return;
        };
        let result = match work.receiver.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Disconnected) => {
                Err("Toolpath planning stopped before completing".into())
            }
            Err(TryRecvError::Empty) => return,
        };
        let outdated = work.outdated;
        self.toolpath_work = None;
        if outdated {
            if self.status == "Calculating toolpath…" {
                self.status = "Calculate the toolpath again to preview your changes".into();
            }
            return;
        }
        match result {
            Ok(path) => {
                self.status = format!("Toolpath ready · {} cuts", path.cuts.len());
                self.toolpath_revision += 1;
                self.toolpath = Some(path);
            }
            Err(error) => self.report_toolpath_error(error),
        }
    }

    fn report_toolpath_error(&mut self, message: String) {
        self.status = message.clone();
        self.toolpath_error = Some(message);
    }
}

pub fn paste_parts(study: &mut Study, copied: &[Profile], target: XY) {
    let Some(bounds) = copied.iter().map(Profile::bounds).reduce(union) else {
        return;
    };
    let offset = target - bounds.center();
    let parts = copied
        .iter()
        .cloned()
        .map(|mut part| {
            part.position = part.position + offset;
            part
        })
        .collect();
    study.append(parts);
    study.status = format!(
        "Pasted {} {}",
        copied.len(),
        if copied.len() == 1 {
            "profile"
        } else {
            "profiles"
        }
    );
}
