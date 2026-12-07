use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use crate::nesting::{MAX_SPACING, NestSettings};

pub fn path() -> Option<PathBuf> {
    env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .map(|config| config.join("nest-n-cut").join("nesting.json"))
}

pub fn load(path: &Path) -> io::Result<NestSettings> {
    let contents = match fs::read(path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(NestSettings::default()),
        Err(error) => return Err(error),
    };
    let mut settings: NestSettings = serde_json::from_slice(&contents)?;
    settings.gap = settings.gap.clamp(0.0, MAX_SPACING);
    settings.margin = settings.margin.clamp(0.0, MAX_SPACING);
    Ok(settings)
}

pub fn save(path: &Path, settings: &NestSettings) -> io::Result<()> {
    let directory = path.parent().expect("settings path has a parent");
    fs::create_dir_all(directory)?;
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    serde_json::to_writer_pretty(&mut file, settings)?;
    file.write_all(b"\n")?;
    file.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nesting::Algorithm;

    #[test]
    fn settings_survive_reload_with_defaults_for_missing_fields() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("nest-n-cut/nesting.json");
        assert_eq!(load(&path).unwrap(), NestSettings::default());

        let settings = NestSettings {
            algorithm: Algorithm::EdgeGuided,
            gap: 1.25,
            margin: 7.5,
        };
        save(&path, &settings).unwrap();
        assert_eq!(load(&path).unwrap(), settings);
        save(&path, &NestSettings::default()).unwrap();
        assert_eq!(load(&path).unwrap(), NestSettings::default());

        fs::write(&path, br#"{"gap": 2.0}"#).unwrap();
        assert_eq!(
            load(&path).unwrap(),
            NestSettings {
                gap: 2.0,
                ..Default::default()
            }
        );
    }
}
