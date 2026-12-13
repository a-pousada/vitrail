use crate::{
    MatugenConfig, OutputAssignment, PauseRules, PlaylistConfig, QualityConfig, QualityPreset,
    ScenePropertyValue, TransitionConfig,
};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("failed to read config {path}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to parse TOML config {path}: {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },
    #[error("failed to serialize config: {0}")]
    Serialize(#[from] toml::ser::Error),
    #[error("failed to persist config {path}: {source}")]
    Write {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PropertyPreset {
    pub name: String,
    #[serde(default)]
    pub properties: BTreeMap<String, ScenePropertyValue>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ActiveConfig {
    pub rules: PauseRules,
    pub quality: QualityConfig,
    pub matugen: MatugenConfig,
    pub transition: TransitionConfig,
    pub default_assignment: OutputAssignment,
    pub per_output: BTreeMap<String, OutputAssignment>,
    pub playlists: PlaylistConfig,
    pub property_presets: BTreeMap<String, Vec<PropertyPreset>>,
}

impl ActiveConfig {
    pub fn effective_quality_for(&self, assignment: &OutputAssignment) -> QualityConfig {
        self.effective_quality_for_with_wallpaper(assignment, None, false)
    }

    /// Resolves effective quality with precedence:
    /// 1. Explicit one-shot CLI/command override (`explicit_output_override && assignment.quality_override`)
    /// 2. Per-wallpaper quality override (`wallpaper_quality` from `wallpapers.toml`)
    /// 3. Per-output standing override (`assignment.quality_override` from `active.toml` / Rules tab)
    /// 4. Global quality profile (`self.quality`)
    ///
    /// Always preserves global `free_vram_on_fullscreen` and `free_vram_delay_secs`.
    pub fn effective_quality_for_with_wallpaper(
        &self,
        assignment: &OutputAssignment,
        wallpaper_quality: Option<QualityPreset>,
        explicit_output_override: bool,
    ) -> QualityConfig {
        let output_preset = assignment
            .quality_override
            .filter(|&p| p != QualityPreset::Custom);
        let wp_preset = wallpaper_quality.filter(|&p| p != QualityPreset::Custom);

        let chosen = if explicit_output_override {
            output_preset.or(wp_preset)
        } else {
            wp_preset.or(output_preset)
        };

        if let Some(preset) = chosen {
            let mut q = QualityConfig::from_preset(preset);
            q.free_vram_on_fullscreen = self.quality.free_vram_on_fullscreen;
            q.free_vram_delay_secs = self.quality.free_vram_delay_secs;
            return q.sanitized();
        }
        self.quality.clone().sanitized()
    }
    pub fn assignment_for(&self, name: &str, description: &str) -> OutputAssignment {
        if !description.is_empty()
            && let Some(a) = self.per_output.get(description)
        {
            return a.clone().sanitized();
        }
        if let Some(a) = self.per_output.get(name) {
            return a.clone().sanitized();
        }
        self.default_assignment.clone().sanitized()
    }

    pub fn load_or_default(path: &Path) -> Result<Self, ConfigError> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let content = fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        let mut parsed: Self = toml::from_str(&content).map_err(|source| ConfigError::Parse {
            path: path.to_path_buf(),
            source,
        })?;
        parsed.quality = parsed.quality.sanitized();
        parsed.matugen = parsed.matugen.sanitized();
        parsed.transition = parsed.transition.sanitized();
        parsed.default_assignment = parsed.default_assignment.sanitized();
        for assignment in parsed.per_output.values_mut() {
            *assignment = assignment.clone().sanitized();
        }
        parsed.playlists = parsed.playlists.sanitized();
        Ok(parsed)
    }

    pub fn save_atomic(&self, path: &Path) -> Result<(), ConfigError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|source| ConfigError::Write {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let body = toml::to_string_pretty(self)?;
        let tmp = path.with_extension(format!("toml.tmp.{}", std::process::id()));
        {
            let mut file = fs::File::create(&tmp).map_err(|source| ConfigError::Write {
                path: tmp.clone(),
                source,
            })?;
            file.write_all(body.as_bytes())
                .map_err(|source| ConfigError::Write {
                    path: tmp.clone(),
                    source,
                })?;
            file.sync_all().map_err(|source| ConfigError::Write {
                path: tmp.clone(),
                source,
            })?;
        }
        fs::rename(&tmp, path).map_err(|source| ConfigError::Write {
            path: path.to_path_buf(),
            source,
        })?;
        Ok(())
    }
}

pub fn default_config_path() -> PathBuf {
    if let Some(dirs) = ProjectDirs::from("org", "vitrail", "vitrail") {
        return dirs.config_dir().join("active.toml");
    }
    PathBuf::from("/tmp/vitrail-active.toml")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ProceduralPreset, WallpaperSpec};

    #[test]
    fn atomic_save_and_reload() {
        let dir = std::env::temp_dir().join(format!("vitrail-cfg-test-{}", std::process::id()));
        let path = dir.join("active.toml");
        let mut cfg = ActiveConfig::default();
        cfg.rules.throttle_occupied_fps = 15;
        cfg.per_output.insert(
            "DP-1".to_string(),
            OutputAssignment {
                wallpaper: WallpaperSpec::Procedural {
                    preset: ProceduralPreset::FluidAurora,
                    speed: 1.5,
                    parallax: false,
                    intensity: 1.2,
                    primary_color: [0.1, 0.5, 0.9],
                    accent_color: [0.9, 0.2, 0.5],
                },
                render_scale: 0.75,
                fps_limit: 60,
                span_region: None,
                quality_override: Some(QualityPreset::Eco),
            },
        );
        cfg.quality = QualityConfig::from_preset(QualityPreset::High);
        cfg.save_atomic(&path).expect("save");
        let loaded = ActiveConfig::load_or_default(&path).expect("reload");
        assert_eq!(cfg, loaded);
        let eff = loaded.effective_quality_for(&loaded.per_output["DP-1"]);
        assert_eq!(eff.preset, QualityPreset::Eco);
        assert_eq!(eff.max_texture_dim, 1024);
        assert_eq!(
            eff.free_vram_on_fullscreen,
            loaded.quality.free_vram_on_fullscreen
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn span_region_and_property_presets_roundtrip() {
        let dir = std::env::temp_dir().join(format!("vitrail-span-test-{}", std::process::id()));
        let path = dir.join("active.toml");
        let mut cfg = ActiveConfig::default();
        let mut a = OutputAssignment {
            span_region: Some([0.0, 0.0, 0.65, 1.0]),
            ..Default::default()
        };
        a = a.sanitized();
        cfg.per_output.insert("DP-2".to_string(), a);
        let mut props = BTreeMap::new();
        props.insert("bloom".to_string(), ScenePropertyValue::Bool(true));
        cfg.property_presets.insert(
            "3440x1440-scene".to_string(),
            vec![PropertyPreset {
                name: "Neon Night".to_string(),
                properties: props,
            }],
        );
        cfg.save_atomic(&path).expect("save");
        let loaded = ActiveConfig::load_or_default(&path).expect("reload");
        assert_eq!(cfg, loaded);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn quality_precedence_wallpaper_beats_output_unless_explicit_override() {
        let mut cfg = ActiveConfig {
            quality: QualityConfig::from_preset(QualityPreset::High),
            ..Default::default()
        };
        cfg.quality.free_vram_on_fullscreen = true;
        cfg.quality.free_vram_delay_secs = 15;

        let mut assignment = OutputAssignment {
            quality_override: Some(QualityPreset::Balanced),
            ..Default::default()
        };

        // No wallpaper override -> per-output Balanced wins over global High.
        let q1 = cfg.effective_quality_for_with_wallpaper(&assignment, None, false);
        assert_eq!(q1.preset, QualityPreset::Balanced);
        assert_eq!(q1.free_vram_delay_secs, 15);

        // Wallpaper Eco beats per-output Balanced.
        let q2 =
            cfg.effective_quality_for_with_wallpaper(&assignment, Some(QualityPreset::Eco), false);
        assert_eq!(q2.preset, QualityPreset::Eco);
        assert!(q2.free_vram_on_fullscreen);

        // Explicit one-shot CLI override beats wallpaper Eco.
        let q3 =
            cfg.effective_quality_for_with_wallpaper(&assignment, Some(QualityPreset::Eco), true);
        assert_eq!(q3.preset, QualityPreset::Balanced);

        // Neither wallpaper nor output override -> global High.
        assignment.quality_override = None;
        let q4 = cfg.effective_quality_for_with_wallpaper(&assignment, None, false);
        assert_eq!(q4.preset, QualityPreset::High);
    }
}
