use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use serde::{Serialize, de::DeserializeOwned};

use crate::{
    gcode::Mach3Settings,
    nesting::{MAX_SPACING, NestSettings},
    study::StudyDefaults,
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

pub fn gcode_folder_path() -> Option<PathBuf> {
    config_path("gcode-export-folder.json")
}

pub fn mach3_path() -> Option<PathBuf> {
    config_path("mach3.json")
}

pub fn study_defaults_path() -> Option<PathBuf> {
    config_path("study-defaults.json")
}

pub fn load_study_defaults(path: &Path) -> io::Result<StudyDefaults> {
    read_json(path)
}

pub fn save_study_defaults(path: &Path, defaults: &StudyDefaults) -> io::Result<()> {
    write_json(path, defaults)
}

pub fn load_mach3(path: &Path) -> io::Result<Mach3Settings> {
    let mut setup: Mach3Settings = read_json(path)?;
    let defaults = Mach3Settings::default();
    // Older versions saved zero for probe fields the user had not filled in.
    if setup.probe_limit == 0.0 {
        setup.probe_limit = defaults.probe_limit;
    }
    if setup.probe_feed == 0.0 {
        setup.probe_feed = defaults.probe_feed;
    }
    Ok(setup)
}

pub fn save_mach3(path: &Path, settings: &Mach3Settings) -> io::Result<()> {
    write_json(path, settings)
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

pub fn load_folder(path: &Path) -> io::Result<Option<PathBuf>> {
    let folder: Option<OsString> = read_json(path)?;
    Ok(folder.map(PathBuf::from))
}

pub fn save_folder(path: &Path, folder: &Path) -> io::Result<()> {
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
    use crate::toolpath::PlasmaSettings;
    use crate::{
        cut_data::Material,
        gcode::ProgramEnd,
        geometry::{polygon, rectangle, xy},
        nesting::Algorithm,
        study::PlasmaPreset,
    };

    #[test]
    fn study_defaults_restore_the_latest_edits_without_copying_other_study_state() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("study-defaults.json");
        let mut defaults = load_study_defaults(&path).unwrap();
        let mut original = defaults.new_study(1, "Original".into());
        let mut other = defaults.new_study(2, "Other".into());
        let before = original.settings_before_edit();
        let chart = Material::MildSteel.preset(2.0).unwrap();
        original.plasma = chart.settings(PlasmaSettings {
            lead_out_enabled: true,
            lead_out_early: 2.0,
            xy_clearance: 3.0,
            travel_retract_height: Some(11.0),
            high_retract_height: Some(33.0),
            ..PlasmaSettings::default()
        });
        original.plasma_preset = PlasmaPreset::Chart(chart);
        let triangle = polygon(vec![xy(20.0, 100.0), xy(100.0, 30.0), xy(180.0, 100.0)]).unwrap();
        let origin = xy(100.0, 60.0);
        original.set_sheet(triangle.clone());
        original.set_sheet_origin(Some(origin));
        assert!(defaults.update(before, &original));

        let before = other.settings_before_edit();
        other.program_end = ProgramEnd {
            retract: true,
            height: 45.0,
        };
        assert!(defaults.update(before, &other));
        assert!(!defaults.update(other.settings_before_edit(), &other));
        save_study_defaults(&path, &defaults).unwrap();
        let defaults_after_restart = load_study_defaults(&path).unwrap();
        for defaults in [&defaults, &defaults_after_restart] {
            let study = defaults.new_study(3, "New".into());
            assert_eq!(study.plasma, original.plasma);
            assert!(
                matches!(study.plasma_preset, PlasmaPreset::Chart(preset) if std::ptr::eq(preset, chart))
            );
            assert_eq!(study.program_end, other.program_end);
            assert_eq!(study.sheet.shape, triangle);
            assert_eq!(study.sheet_origin(), origin);
            assert!(study.parts.is_empty());
        }
        assert_eq!(original.program_end, ProgramEnd::default());
        assert_eq!(other.sheet.bounds.width(), 300.0);

        let before = original.settings_before_edit();
        original.set_sheet(rectangle(xy(10.0, 20.0), xy(80.0, 90.0)));
        original.plasma_preset = PlasmaPreset::SelectingThickness(Material::Aluminum);
        assert!(defaults.update(before, &original));
        let study = defaults.new_study(4, "New rectangle".into());
        assert_eq!(study.sheet_origin(), xy(10.0, 20.0));
        assert_eq!(study.plasma, original.plasma);
        assert!(matches!(study.plasma_preset, PlasmaPreset::Chart(_)));
    }

    #[test]
    fn mach3_loads_probe_defaults_and_preserves_saved_overrides() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("mach3.json");
        let defaults = Mach3Settings::default();
        assert_eq!(defaults.exact_stop_min_angle, 89.0);
        assert_eq!(load_mach3(&path).unwrap(), defaults);
        fs::write(
            &path,
            br#"{"probe_limit":0,"probe_feed":0,"dwell_unit":"Seconds"}"#,
        )
        .unwrap();
        assert_eq!(
            load_mach3(&path).unwrap(),
            Mach3Settings {
                dwell_unit: Some(crate::gcode::DwellUnit::Seconds),
                ..defaults
            }
        );
        let custom = Mach3Settings {
            probe_limit: -35.0,
            probe_feed: 250.0,
            exact_stop_at_corners: true,
            exact_stop_min_angle: 30.0,
            ..defaults
        };
        save_mach3(&path, &custom).unwrap();
        assert_eq!(load_mach3(&path).unwrap(), custom);
    }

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
