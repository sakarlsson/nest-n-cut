use std::{
    collections::HashMap,
    env,
    ffi::OsString,
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::mpsc::SyncSender,
    thread,
    time::{Duration, SystemTime},
};

use eframe::egui;
use serde_json::json;

use crate::api::{ImportStudy, MAX_BODY_BYTES, decode_batch};

pub fn default_directory() -> Option<PathBuf> {
    env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
        .map(|data| data.join("nest-n-cut/inbox"))
}

pub fn watch(
    directory: PathBuf,
    sender: SyncSender<ImportStudy>,
    ctx: egui::Context,
) -> io::Result<()> {
    fs::create_dir_all(&directory)?;
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join(".nest-n-cut.lock"))?;
    lock.try_lock().map_err(io::Error::from)?;
    thread::Builder::new()
        .name("solidcraft-inbox".into())
        .spawn(move || {
            let _lock = lock;
            let mut previous = HashMap::new();
            while let Some(current) = scan(&directory, &previous, &sender, &ctx) {
                previous = current;
                thread::sleep(Duration::from_millis(400));
            }
        })?;
    Ok(())
}

type FileVersion = (u64, SystemTime);

fn scan(
    directory: &Path,
    previous: &HashMap<OsString, FileVersion>,
    sender: &SyncSender<ImportStudy>,
    ctx: &egui::Context,
) -> Option<HashMap<OsString, FileVersion>> {
    let mut current = HashMap::new();
    let Ok(entries) = fs::read_dir(directory) else {
        return Some(current);
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().ends_with(".nest.json") {
            continue;
        }
        let mut receipt_name = name.clone();
        receipt_name.push(".result");
        let receipt_path = directory.join(receipt_name);
        if receipt_path.exists() {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        let Some(version) = file_version(&metadata) else {
            continue;
        };
        // Give the writer a full scan interval to finish publishing the batch.
        current.insert(name.clone(), version);
        if previous.get(&name) != Some(&version) {
            continue;
        }
        let path = entry.path();
        let mut bytes = Vec::new();
        let Ok(file) = File::open(&path) else {
            continue;
        };
        if file
            .take(MAX_BODY_BYTES + 1)
            .read_to_end(&mut bytes)
            .is_err()
            || fs::symlink_metadata(path)
                .ok()
                .and_then(|current| file_version(&current))
                != Some(version)
        {
            continue;
        }
        let result = decode_batch(&bytes);
        let Ok(mut receipt) = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&receipt_path)
        else {
            continue;
        };
        let response = match result {
            Ok(study) => {
                let count = study.profiles.len();
                if sender.send(study).is_err() {
                    drop(receipt);
                    let _ = fs::remove_file(receipt_path);
                    return None;
                }
                ctx.request_repaint();
                json!({ "profiles": count })
            }
            Err((_, message)) => json!({ "error": message }),
        };
        if let Err(error) = writeln!(receipt, "{response}") {
            eprintln!(
                "Could not write receipt for {} · {error}",
                entry.path().display()
            );
        }
    }
    Some(current)
}

fn file_version(metadata: &Metadata) -> Option<FileVersion> {
    if metadata.is_file() {
        Some((metadata.len(), metadata.modified().ok()?))
    } else {
        None
    }
}
