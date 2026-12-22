use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::toolpath::PlasmaSettings;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub enum Material {
    #[serde(rename = "Mild steel")]
    MildSteel,
    #[serde(rename = "Stainless steel")]
    StainlessSteel,
    Aluminum,
}

impl Material {
    pub const ALL: [Self; 3] = [Self::MildSteel, Self::StainlessSteel, Self::Aluminum];

    pub fn label(self) -> &'static str {
        match self {
            Self::MildSteel => "Mild steel",
            Self::StainlessSteel => "Stainless steel",
            Self::Aluminum => "Aluminum",
        }
    }

    pub fn presets(self) -> impl Iterator<Item = &'static CutPreset> {
        presets()
            .iter()
            .filter(move |preset| preset.material == self)
    }

    pub fn preset(self, thickness_mm: f64) -> Option<&'static CutPreset> {
        self.presets()
            .find(|preset| preset.thickness_mm == thickness_mm)
    }
}

pub struct CutPreset {
    pub material: Material,
    pub thickness_mm: f64,
    pub current_a: u32,
    pub consumables: &'static str,
    cut_speed: f64,
    kerf_width: f64,
    cutting_height: f64,
    pierce_height: f64,
    pierce_delay: f64,
}

impl CutPreset {
    pub fn settings(&self, base: PlasmaSettings) -> PlasmaSettings {
        PlasmaSettings {
            cut_speed: self.cut_speed,
            kerf_width: self.kerf_width,
            cutting_height: self.cutting_height,
            pierce_height: self.pierce_height,
            pierce_delay: self.pierce_delay,
            lead_speed: PlasmaSettings::default().lead_speed.min(self.cut_speed),
            ..base
        }
    }
}

#[derive(Deserialize)]
struct Catalog {
    charts: Vec<Chart>,
}

#[derive(Deserialize)]
struct Chart {
    material: Material,
    process: String,
    gas: String,
    metric: Vec<MetricRow>,
}

#[derive(Deserialize)]
struct MetricRow {
    thickness_mm: f64,
    current_a: u32,
    cut_height_mm: Option<f64>,
    pierce_height_mm: Option<f64>,
    pierce_delay_s: Option<f64>,
    kerf_width_mm: f64,
    #[serde(alias = "recommended")]
    best_quality: CutQuality,
}

#[derive(Deserialize)]
struct CutQuality {
    cut_speed_mm_per_min: f64,
}

fn presets() -> &'static [CutPreset] {
    static PRESETS: OnceLock<Vec<CutPreset>> = OnceLock::new();
    PRESETS.get_or_init(|| {
        let catalog: Catalog = serde_json::from_str(include_str!(
            "../cut-data/hypertherm-powermax45-duramax-810050-r0.json"
        ))
        .expect("valid bundled Powermax45 cut charts");
        let mut presets: Vec<CutPreset> = Vec::new();
        for (process, consumables) in [("45 A", "Shielded"), ("FineCut", "FineCut")] {
            for chart in &catalog.charts {
                if chart.gas != "Air" || chart.process != process {
                    continue;
                }
                for row in &chart.metric {
                    let (Some(cutting_height), Some(pierce_height), Some(pierce_delay)) =
                        (row.cut_height_mm, row.pierce_height_mm, row.pierce_delay_s)
                    else {
                        // Edge-start rows do not supply the required pierce settings.
                        continue;
                    };
                    if presets.iter().any(|preset| {
                        preset.material == chart.material && preset.thickness_mm == row.thickness_mm
                    }) {
                        continue;
                    }
                    presets.push(CutPreset {
                        material: chart.material,
                        thickness_mm: row.thickness_mm,
                        current_a: row.current_a,
                        consumables,
                        cut_speed: row.best_quality.cut_speed_mm_per_min,
                        kerf_width: row.kerf_width_mm,
                        cutting_height,
                        pierce_height,
                        pierce_delay,
                    });
                }
            }
        }
        presets.sort_by(|a, b| a.thickness_mm.total_cmp(&b.thickness_mm));
        presets
    })
}
