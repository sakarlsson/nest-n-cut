use std::{
    ffi::OsStr,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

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

pub(super) fn suggested_filename(folder: Option<&Path>, study_name: &str) -> String {
    let stem = export_stem(study_name);
    let version = folder.map_or(Ok(1), |folder| next_version(folder, &stem));
    match version {
        Ok(version) => format!("{stem}-{version}.tap"),
        Err(_) => format!("{stem}.tap"),
    }
}

fn next_version(folder: &Path, stem: &str) -> io::Result<u64> {
    let mut latest = 0;
    for entry in fs::read_dir(folder)? {
        let name = entry?.file_name();
        if Path::new(&name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("tap"))
        {
            latest = latest.max(file_version(&name, stem)?);
        }
    }
    latest.checked_add(1).ok_or_else(version_limit)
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

pub(super) fn save_file(selected_path: &Path, code: &str) -> io::Result<PathBuf> {
    let folder = selected_path
        .parent()
        .filter(|folder| !folder.as_os_str().is_empty())
        .ok_or_else(|| io::Error::other("The selected file has no parent folder"))?;
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    file.write_all(code.as_bytes())?;

    if selected_path.extension().is_none() {
        let path = selected_path.with_extension("tap");
        // The system dialog confirmed the path without the extension.
        file.persist_noclobber(&path)?;
        Ok(path)
    } else {
        file.persist(selected_path)?;
        Ok(selected_path.to_path_buf())
    }
}
