use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use serde::{Serialize, de::DeserializeOwned};

use crate::{
    nesting::{MAX_SPACING, NestSettings},
    toolpath::Preset,
};

pub fn path() -> Option<PathBuf> {
    config_path("nesting.json")
}

pub fn preset_path() -> Option<PathBuf> {
    config_path("toolpath-presets.json")
}

pub fn import_folder_path() -> Option<PathBuf> {
    config_path("dxf-import-folder.json")
}

fn config_path(filename: &str) -> Option<PathBuf> {
    env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .map(|config| config.join("nest-n-cut").join(filename))
}

pub fn load(path: &Path) -> io::Result<NestSettings> {
    let mut settings: NestSettings = read_json(path)?;
    settings.gap = settings.gap.clamp(0.0, MAX_SPACING);
    settings.margin = settings.margin.clamp(0.0, MAX_SPACING);
    Ok(settings)
}

pub fn save(path: &Path, settings: &NestSettings) -> io::Result<()> {
    write_json(path, settings)
}

pub fn load_import_folder(path: &Path) -> io::Result<Option<PathBuf>> {
    let folder: Option<OsString> = read_json(path)?;
    Ok(folder.map(PathBuf::from))
}

pub fn save_import_folder(path: &Path, folder: &Path) -> io::Result<()> {
    write_json(path, folder.as_os_str())
}

pub fn load_presets(path: &Path) -> io::Result<Vec<Preset>> {
    let presets: Vec<Preset> = read_json(path)?;
    for preset in &presets {
        preset.settings.validate().map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} · {error}", preset.name),
            )
        })?;
    }
    Ok(presets)
}

pub fn save_presets(path: &Path, presets: &[Preset]) -> io::Result<()> {
    write_json(path, presets)
}

fn read_json<T: Default + DeserializeOwned>(path: &Path) -> io::Result<T> {
    match fs::read(path) {
        Ok(contents) => Ok(serde_json::from_slice(&contents)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(error) => Err(error),
    }
}

fn write_json(path: &Path, settings: &(impl Serialize + ?Sized)) -> io::Result<()> {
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
    use crate::toolpath::PlasmaSettings;

    #[test]
    fn settings_survive_reload_with_defaults_for_missing_fields() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("nest-n-cut/nesting.json");
        let defaults = load(&path).unwrap();
        assert_eq!(defaults, NestSettings::default());
        assert_eq!((defaults.gap, defaults.margin), (12.0, 6.0));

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

    #[test]
    fn custom_plasma_presets_survive_reload() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("nest-n-cut/toolpath-presets.json");
        assert!(load_presets(&path).unwrap().is_empty());
        let values = PlasmaSettings {
            kerf_width: 1.8,
            touch_calibration: -0.15,
            lead_in_enabled: false,
            lead_speed: 1730.0,
            lead_out_enabled: true,
            lead_out_radius: 2.0,
            lead_out_angle: 45.0,
            lead_out_early: 0.5,
            xy_clearance: 2.5,
            ignore_hole_slug_clearance: false,
            travel_retract_height: Some(11.0),
            high_retract_height: Some(33.0),
            ..PlasmaSettings::default()
        };
        save_presets(
            &path,
            &[Preset {
                name: "Shop preset".into(),
                settings: values,
            }],
        )
        .unwrap();
        let presets = load_presets(&path).unwrap();
        assert_eq!(presets.len(), 1);
        assert_eq!(presets[0].name, "Shop preset");
        assert_eq!(presets[0].settings, values);

        let mut legacy = serde_json::to_value(&presets).unwrap();
        let settings = legacy[0]["settings"].as_object_mut().unwrap();
        let speed = settings.remove("lead_speed").unwrap();
        settings.insert("lead_in_speed".into(), speed);
        settings.remove("xy_clearance");
        settings.remove("ignore_hole_slug_clearance");
        settings.remove("travel_retract_height");
        settings.remove("high_retract_height");
        for key in [
            "lead_in_enabled",
            "lead_out_enabled",
            "lead_out_radius",
            "lead_out_angle",
            "lead_out_early",
        ] {
            settings.remove(key);
        }
        fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        let old = load_presets(&path).unwrap()[0].settings;
        assert_eq!(old.xy_clearance, 6.0);
        assert!(old.ignore_hole_slug_clearance);
        assert_eq!(old.resolved_travel_retract(), 7.3);
        assert_eq!(old.lead_speed, 1730.0);
        assert!(old.lead_in_enabled);
        assert!(!old.lead_out_enabled);
        assert_eq!(old.lead_out_early, 0.0);

        let settings = legacy[0]["settings"].as_object_mut().unwrap();
        settings.insert("pierce_height".into(), 90.0.into());
        fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        let old = load_presets(&path).unwrap()[0].settings;
        assert_eq!(old.resolved_travel_retract(), 90.0);
        assert_eq!(old.resolved_high_retract(), 95.0);

        let settings = legacy[0]["settings"].as_object_mut().unwrap();
        settings.insert("pierce_height".into(), 4.0.into());
        settings.insert("high_retract_height".into(), 6.0.into());
        fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        let old = load_presets(&path).unwrap()[0].settings;
        assert_eq!(old.resolved_travel_retract(), 5.0);
        assert_eq!(old.resolved_high_retract(), 6.0);
    }
}
