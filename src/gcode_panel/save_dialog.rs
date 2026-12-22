use std::{
    env,
    ffi::{OsStr, OsString},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use eframe::egui::{self, Button, Color32, Id, Modal, RichText, ScrollArea, TextEdit, Ui};

pub(super) struct SaveDialog {
    pub study: u64,
    code: String,
    stem: String,
    folder: PathBuf,
    folder_input: String,
    contents: io::Result<FolderContents>,
    error: Option<String>,
}

struct FolderContents {
    folders: Vec<OsString>,
    programs: Vec<OsString>,
    next_version: u64,
}

pub(super) enum Outcome {
    Open,
    Cancelled,
    Saved(PathBuf),
}

impl SaveDialog {
    pub fn new(study: u64, name: &str, code: String, last_folder: Option<&Path>) -> Self {
        let folder = last_folder
            .filter(|path| path.is_absolute() && path.is_dir())
            .map(Path::to_path_buf)
            .or_else(|| env::home_dir().filter(|path| path.is_dir()))
            .or_else(|| env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        let stem = export_stem(name);
        Self {
            study,
            code,
            contents: read_folder(&folder, &stem),
            folder_input: folder.to_string_lossy().into_owned(),
            folder,
            stem,
            error: None,
        }
    }

    pub fn show(&mut self, ctx: &egui::Context) -> Outcome {
        let response = Modal::new(Id::new("save-gcode")).show(ctx, |ui| self.contents(ui));
        if matches!(response.inner, Outcome::Open) && response.should_close() {
            return Outcome::Cancelled;
        }
        response.inner
    }

    fn contents(&mut self, ui: &mut Ui) -> Outcome {
        ui.set_width(470.0);
        ui.heading("Save G-code");
        let mut navigate = None;
        ui.horizontal(|ui| {
            if ui
                .add_enabled(self.folder.parent().is_some(), Button::new("Up"))
                .clicked()
            {
                navigate = self.folder.parent().map(Path::to_path_buf);
            }
            let field = ui.add(
                TextEdit::singleline(&mut self.folder_input)
                    .hint_text("Folder path")
                    .desired_width((ui.available_width() - 50.0).max(0.0)),
            );
            if field.changed() {
                self.error = None;
            }
            if ui.button("Go").clicked()
                || (field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)))
            {
                let entered = Path::new(self.folder_input.trim());
                navigate = Some(match entered.strip_prefix("~") {
                    Ok(relative) => env::home_dir()
                        .map_or_else(|| entered.to_path_buf(), |home| home.join(relative)),
                    Err(_) => self.folder.join(entered),
                });
            }
        });

        if let Ok(contents) = &self.contents {
            ScrollArea::vertical()
                .id_salt("save-gcode-folders")
                .max_height(225.0)
                .show(ui, |ui| {
                    for folder in &contents.folders {
                        let label = format!("{}/", folder.to_string_lossy());
                        if ui
                            .add(
                                Button::new(label)
                                    .wrap_mode(egui::TextWrapMode::Truncate)
                                    .frame(false),
                            )
                            .clicked()
                        {
                            navigate = Some(self.folder.join(folder));
                        }
                    }
                    for program in &contents.programs {
                        ui.add(
                            egui::Label::new(RichText::new(program.to_string_lossy()).weak())
                                .truncate(),
                        );
                    }
                });
        }
        if let Some(folder) = navigate {
            match folder.canonicalize() {
                Ok(folder) => {
                    self.contents = read_folder(&folder, &self.stem);
                    self.folder_input = folder.to_string_lossy().into_owned();
                    self.folder = folder;
                    self.error = None;
                }
                Err(error) => self.error = Some(format!("Could not open folder · {error}")),
            }
        }

        let folder_ready = self.folder_input == self.folder.to_string_lossy();
        if let Ok(contents) = &self.contents {
            ui.label(RichText::new(filename(&self.stem, contents.next_version)).monospace());
        }
        if let Some(error) = &self.error {
            ui.colored_label(Color32::LIGHT_RED, error);
        } else if let Err(error) = &self.contents {
            ui.colored_label(
                Color32::LIGHT_RED,
                format!("Could not read folder · {error}"),
            );
        }

        let (save, cancel) = ui
            .horizontal(|ui| {
                let save = ui
                    .add_enabled(
                        folder_ready && self.contents.is_ok(),
                        Button::new("Save .tap"),
                    )
                    .clicked();
                (save, ui.button("Cancel").clicked())
            })
            .inner;
        if save {
            match save_version(&self.folder, &self.stem, &self.code) {
                Ok(path) => return Outcome::Saved(path),
                Err(error) => self.error = Some(format!("Could not save G-code · {error}")),
            }
        }
        if cancel {
            Outcome::Cancelled
        } else {
            Outcome::Open
        }
    }
}

fn export_stem(name: &str) -> String {
    let mut stem = String::new();
    for character in name.chars().flat_map(char::to_lowercase) {
        if character.is_alphanumeric() {
            stem.push(character);
        } else if !stem.is_empty() && !stem.ends_with('-') {
            stem.push('-');
        }
    }
    let stem = stem.trim_end_matches('-');
    if stem.is_empty() {
        "study".into()
    } else {
        stem.into()
    }
}

fn filename(stem: &str, version: u64) -> String {
    format!("{stem}-{version}.tap")
}

fn read_folder(folder: &Path, stem: &str) -> io::Result<FolderContents> {
    let mut folders = Vec::new();
    let mut programs = Vec::new();
    let mut latest = 0;
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name();
        let is_tap = Path::new(&name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("tap"));
        if is_tap {
            latest = latest.max(file_version(&name, stem)?);
        }
        if entry.path().is_dir() {
            folders.push(name);
        } else if is_tap {
            programs.push(name);
        }
    }
    folders.sort_unstable();
    programs.sort_unstable();
    let next_version = latest.checked_add(1).ok_or_else(version_limit)?;
    Ok(FolderContents {
        folders,
        programs,
        next_version,
    })
}

fn file_version(name: &OsStr, stem: &str) -> io::Result<u64> {
    if let Some((prefix, version)) = Path::new(name)
        .file_stem()
        .and_then(OsStr::to_str)
        .and_then(|name| name.rsplit_once('-'))
        && prefix.eq_ignore_ascii_case(stem)
        && !version.is_empty()
        && version.bytes().all(|byte| byte.is_ascii_digit())
    {
        return version.parse().map_err(|_| version_limit());
    }
    Ok(0)
}

fn version_limit() -> io::Error {
    io::Error::other("The existing G-code version number is too large")
}

fn save_version(folder: &Path, stem: &str, code: &str) -> io::Result<PathBuf> {
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    file.write_all(code.as_bytes())?;
    loop {
        let version = read_folder(folder, stem)?.next_version;
        let path = folder.join(filename(stem, version));
        match file.persist_noclobber(&path) {
            Ok(_) => return Ok(path),
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => file = error.file,
            Err(error) => return Err(error.error),
        }
    }
}
