use crate::config::{ConfigError, PropertyPreset};
use crate::{QualityPreset, ScenePropertyValue, VideoFitMode, WallpaperSpec};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

pub const WALLPAPER_PREFS_SCHEMA_VERSION: u32 = 1;

/// Tri-state patch operation for optional fields in `WallpaperPrefsPatch`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(tag = "op", content = "value", rename_all = "kebab-case")]
pub enum PatchField<T> {
    #[default]
    Unchanged,
    Set(T),
    Clear,
}

impl<T> PatchField<T> {
    pub fn is_unchanged(&self) -> bool {
        matches!(self, Self::Unchanged)
    }
}

/// Scope for resetting persisted per-wallpaper preferences.
///
/// Guardrail: `All` clears all live preferences (`fit`, `volume`, `muted`, `speed`, `quality`,
/// `properties`) while preserving saved named `PropertyPreset` entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WallpaperPrefsResetScope {
    #[default]
    All,
    PropertiesOnly,
}

/// Options attached to `Request::SetOutput` controlling per-wallpaper preference hydration and
/// persistence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SetOutputPrefsOptions {
    /// Skip hydrating saved `WallpaperPrefs` (e.g. `vitrailctl set --ignore-prefs`).
    pub ignore_prefs: bool,
    /// Persist modifications back to `wallpapers.toml` (`false` for ephemeral live preview).
    pub persist: bool,
    /// Caller explicitly specified `fit` (takes precedence over saved preference).
    pub explicit_fit: bool,
    /// Caller explicitly specified `volume`.
    pub explicit_volume: bool,
    /// Caller explicitly specified `muted`.
    pub explicit_muted: bool,
    /// Caller explicitly specified `speed`.
    pub explicit_speed: bool,
    /// Caller explicitly specified `properties`.
    pub explicit_properties: bool,
    /// Caller explicitly specified a one-shot output quality override (`--quality`).
    pub explicit_quality: bool,
}

impl Default for SetOutputPrefsOptions {
    fn default() -> Self {
        Self {
            ignore_prefs: false,
            persist: true,
            explicit_fit: false,
            explicit_volume: false,
            explicit_muted: false,
            explicit_speed: false,
            explicit_properties: false,
            explicit_quality: false,
        }
    }
}

/// Sparse per-wallpaper preferences persisted in `wallpapers.toml`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WallpaperPrefs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fit: Option<VideoFitMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub muted: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quality: Option<QualityPreset>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub properties: BTreeMap<String, ScenePropertyValue>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub presets: Vec<PropertyPreset>,
}

impl WallpaperPrefs {
    pub fn sanitized(mut self) -> Self {
        self.volume = self
            .volume
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 1.0));
        self.speed = self
            .speed
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.1, 4.0));
        if self.quality == Some(QualityPreset::Custom) {
            self.quality = None;
        }
        self
    }

    /// True if any live preference (fit, audio, speed, quality, or properties) is customized.
    pub fn has_live_overrides(&self) -> bool {
        self.fit.is_some()
            || self.volume.is_some()
            || self.muted.is_some()
            || self.speed.is_some()
            || self.quality.is_some()
            || !self.properties.is_empty()
    }

    /// True only when both live preferences AND named `PropertyPreset`s are empty.
    pub fn is_completely_empty(&self) -> bool {
        !self.has_live_overrides() && self.presets.is_empty()
    }

    pub fn apply_patch(&mut self, patch: &WallpaperPrefsPatch) {
        match patch.fit {
            PatchField::Unchanged => {}
            PatchField::Set(v) => self.fit = Some(v),
            PatchField::Clear => self.fit = None,
        }
        match patch.volume {
            PatchField::Unchanged => {}
            PatchField::Set(v) if v.is_finite() => self.volume = Some(v.clamp(0.0, 1.0)),
            PatchField::Set(_) | PatchField::Clear => self.volume = None,
        }
        match patch.muted {
            PatchField::Unchanged => {}
            PatchField::Set(v) => self.muted = Some(v),
            PatchField::Clear => self.muted = None,
        }
        match patch.speed {
            PatchField::Unchanged => {}
            PatchField::Set(v) if v.is_finite() => self.speed = Some(v.clamp(0.1, 4.0)),
            PatchField::Set(_) | PatchField::Clear => self.speed = None,
        }
        match patch.quality {
            PatchField::Unchanged => {}
            PatchField::Set(QualityPreset::Custom) | PatchField::Clear => self.quality = None,
            PatchField::Set(q) => self.quality = Some(q),
        }
        if patch.replace_properties {
            self.properties.clear();
        }
        for (k, v) in &patch.properties {
            match v {
                Some(val) => {
                    self.properties.insert(k.clone(), val.clone());
                }
                None => {
                    self.properties.remove(k);
                }
            }
        }
    }

    /// Resets live preferences according to `scope`, preserving named `presets`.
    pub fn reset(&mut self, scope: WallpaperPrefsResetScope) {
        match scope {
            WallpaperPrefsResetScope::PropertiesOnly => {
                self.properties.clear();
            }
            WallpaperPrefsResetScope::All => {
                self.fit = None;
                self.volume = None;
                self.muted = None;
                self.speed = None;
                self.quality = None;
                self.properties.clear();
            }
        }
    }

    /// Removes property entries whose values match `project.json` defaults.
    pub fn prune_default_properties(&mut self, defaults: &BTreeMap<String, ScenePropertyValue>) {
        self.properties.retain(|k, v| {
            defaults
                .get(k)
                .is_none_or(|def| !scene_property_values_equal(v, def))
        });
    }

    /// Removes scalar fields that match the built-in defaults for a concrete `WallpaperSpec` kind.
    pub fn prune_spec_defaults(&mut self, spec: &WallpaperSpec) {
        if self.fit == Some(VideoFitMode::Cover) {
            self.fit = None;
        }
        match spec {
            WallpaperSpec::Video { .. } => {
                if self.muted == Some(true) {
                    self.muted = None;
                }
                if self.volume.is_some_and(|v| (v - 0.7).abs() < 1e-3) {
                    self.volume = None;
                }
                if self.speed.is_some_and(|s| (s - 1.0).abs() < 1e-3) {
                    self.speed = None;
                }
            }
            WallpaperSpec::Scene { .. } | WallpaperSpec::Web { .. } => {
                if self.muted == Some(false) {
                    self.muted = None;
                }
                if self.volume.is_some_and(|v| (v - 1.0).abs() < 1e-3) {
                    self.volume = None;
                }
                self.speed = None;
            }
            WallpaperSpec::Procedural { .. } => {}
        }
    }

    /// Applies persisted preferences onto `spec` for fields NOT marked explicit by the caller.
    pub fn hydrate_spec(&self, spec: &mut WallpaperSpec, opts: &SetOutputPrefsOptions) {
        match spec {
            WallpaperSpec::Video {
                fit,
                speed,
                muted,
                volume,
                ..
            } => {
                if !opts.explicit_fit
                    && let Some(v) = self.fit
                {
                    *fit = v;
                }
                if !opts.explicit_speed
                    && let Some(v) = self.speed
                {
                    *speed = v.clamp(0.1, 4.0);
                }
                if !opts.explicit_muted
                    && let Some(v) = self.muted
                {
                    *muted = v;
                }
                if !opts.explicit_volume
                    && let Some(v) = self.volume
                {
                    *volume = v.clamp(0.0, 1.0);
                }
            }
            WallpaperSpec::Scene {
                fit,
                properties,
                muted,
                volume,
                ..
            }
            | WallpaperSpec::Web {
                fit,
                properties,
                muted,
                volume,
                ..
            } => {
                if !opts.explicit_fit
                    && let Some(v) = self.fit
                {
                    *fit = v;
                }
                if !opts.explicit_muted
                    && let Some(v) = self.muted
                {
                    *muted = v;
                }
                if !opts.explicit_volume
                    && let Some(v) = self.volume
                {
                    *volume = v.clamp(0.0, 1.0);
                }
                if !opts.explicit_properties {
                    for (k, v) in &self.properties {
                        properties.insert(k.clone(), v.clone());
                    }
                }
            }
            WallpaperSpec::Procedural { .. } => {}
        }
    }

    /// Captures sparse differences from a concrete `WallpaperSpec` into `self`.
    pub fn record_from_spec(
        &mut self,
        spec: &WallpaperSpec,
        prop_defaults: Option<&BTreeMap<String, ScenePropertyValue>>,
    ) {
        match spec {
            WallpaperSpec::Video {
                fit,
                speed,
                muted,
                volume,
                ..
            } => {
                self.fit = Some(*fit);
                self.speed = Some(speed.clamp(0.1, 4.0));
                self.muted = Some(*muted);
                self.volume = Some(volume.clamp(0.0, 1.0));
            }
            WallpaperSpec::Scene {
                fit,
                properties,
                muted,
                volume,
                ..
            }
            | WallpaperSpec::Web {
                fit,
                properties,
                muted,
                volume,
                ..
            } => {
                self.fit = Some(*fit);
                self.muted = Some(*muted);
                self.volume = Some(volume.clamp(0.0, 1.0));
                if let Some(defaults) = prop_defaults {
                    self.properties.clear();
                    for (k, v) in properties {
                        let is_default = defaults
                            .get(k)
                            .is_some_and(|def| scene_property_values_equal(v, def));
                        if !is_default {
                            self.properties.insert(k.clone(), v.clone());
                        }
                    }
                } else {
                    self.properties = properties.clone();
                }
            }
            WallpaperSpec::Procedural { .. } => {}
        }
        self.prune_spec_defaults(spec);
    }
}

/// Partial update sent over IPC to mutate a single wallpaper's saved preferences.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WallpaperPrefsPatch {
    #[serde(default, skip_serializing_if = "PatchField::is_unchanged")]
    pub fit: PatchField<VideoFitMode>,
    #[serde(default, skip_serializing_if = "PatchField::is_unchanged")]
    pub volume: PatchField<f32>,
    #[serde(default, skip_serializing_if = "PatchField::is_unchanged")]
    pub muted: PatchField<bool>,
    #[serde(default, skip_serializing_if = "PatchField::is_unchanged")]
    pub speed: PatchField<f32>,
    #[serde(default, skip_serializing_if = "PatchField::is_unchanged")]
    pub quality: PatchField<QualityPreset>,
    /// Property key updates: `Some(val)` sets/overwrites the key; `None` prunes it back to default.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub properties: BTreeMap<String, Option<ScenePropertyValue>>,
    /// When `true`, clears existing saved properties before applying `properties`.
    #[serde(default)]
    pub replace_properties: bool,
}

/// Root file schema for `$XDG_CONFIG_HOME/vitrail/wallpapers.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WallpaperPrefsStore {
    pub schema_version: u32,
    /// Set `true` once legacy `active.toml` `property_presets` migration has been evaluated so
    /// deleted presets never resurrect even when `active.toml` is read-only (Nix / Home Manager).
    pub migrated_legacy_presets: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub wallpapers: BTreeMap<String, WallpaperPrefs>,
}

impl Default for WallpaperPrefsStore {
    fn default() -> Self {
        Self {
            schema_version: WALLPAPER_PREFS_SCHEMA_VERSION,
            migrated_legacy_presets: false,
            wallpapers: BTreeMap::new(),
        }
    }
}

impl WallpaperPrefsStore {
    /// Loads `wallpapers.toml` or returns a clean default store if missing.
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
        if parsed.schema_version == 0 {
            parsed.schema_version = WALLPAPER_PREFS_SCHEMA_VERSION;
        }
        for prefs in parsed.wallpapers.values_mut() {
            *prefs = prefs.clone().sanitized();
        }
        parsed.prune_empty();
        Ok(parsed)
    }

    /// Atomically persists `wallpapers.toml` via `.tmp.<pid>` + `sync_all()` + `rename`.
    pub fn save_atomic(&self, path: &Path) -> Result<(), ConfigError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|source| ConfigError::Write {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let mut clean = self.clone();
        clean.schema_version = WALLPAPER_PREFS_SCHEMA_VERSION;
        for prefs in clean.wallpapers.values_mut() {
            *prefs = prefs.clone().sanitized();
        }
        clean.prune_empty();

        let body = toml::to_string_pretty(&clean)?;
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

    pub fn prune_empty(&mut self) {
        self.wallpapers.retain(|_, v| !v.is_completely_empty());
    }

    pub fn get(&self, key: &str) -> Option<&WallpaperPrefs> {
        let norm = normalize_wallpaper_key_input(key);
        self.wallpapers.get(&norm)
    }

    pub fn get_for_spec(&self, spec: &WallpaperSpec) -> Option<&WallpaperPrefs> {
        let key = canonical_wallpaper_key_from_spec(spec)?;
        self.wallpapers.get(&key)
    }

    pub fn apply_patch(
        &mut self,
        key: &str,
        patch: &WallpaperPrefsPatch,
    ) -> (String, Option<WallpaperPrefs>) {
        let norm = normalize_wallpaper_key_input(key);
        let entry = self.wallpapers.entry(norm.clone()).or_default();
        entry.apply_patch(patch);
        *entry = entry.clone().sanitized();
        if entry.is_completely_empty() {
            self.wallpapers.remove(&norm);
            (norm, None)
        } else {
            let cloned = entry.clone();
            (norm, Some(cloned))
        }
    }

    pub fn reset(
        &mut self,
        key: &str,
        scope: WallpaperPrefsResetScope,
    ) -> (String, Option<WallpaperPrefs>) {
        let norm = normalize_wallpaper_key_input(key);
        if let Some(entry) = self.wallpapers.get_mut(&norm) {
            entry.reset(scope);
            if entry.is_completely_empty() {
                self.wallpapers.remove(&norm);
                return (norm, None);
            }
            return (norm, Some(entry.clone()));
        }
        (norm, None)
    }

    pub fn save_preset(&mut self, key: &str, preset: PropertyPreset) -> (String, WallpaperPrefs) {
        let norm = normalize_wallpaper_key_input(key);
        let entry = self.wallpapers.entry(norm.clone()).or_default();
        if let Some(existing) = entry.presets.iter_mut().find(|p| p.name == preset.name) {
            existing.properties = preset.properties;
        } else {
            entry.presets.push(preset);
        }
        (norm, entry.clone())
    }

    pub fn delete_preset(&mut self, key: &str, name: &str) -> (String, Option<WallpaperPrefs>) {
        let norm = normalize_wallpaper_key_input(key);
        if let Some(entry) = self.wallpapers.get_mut(&norm) {
            entry.presets.retain(|p| p.name != name);
            if entry.is_completely_empty() {
                self.wallpapers.remove(&norm);
                return (norm, None);
            }
            return (norm, Some(entry.clone()));
        }
        (norm, None)
    }

    /// One-time migration of legacy `active.toml` `[property_presets]` into `wallpapers.toml`.
    /// Never modifies `active.toml` (safe when `active.toml` is read-only under Nix / Home Manager).
    /// Returns `true` if `wallpapers.toml` should be saved to record migrated presets + flag.
    pub fn migrate_legacy_presets_from(
        &mut self,
        legacy_presets: &BTreeMap<String, Vec<PropertyPreset>>,
    ) -> bool {
        if self.migrated_legacy_presets {
            return false;
        }
        self.migrated_legacy_presets = true;
        let mut imported_any = false;
        for (raw_key, list) in legacy_presets {
            if list.is_empty() {
                continue;
            }
            let norm = normalize_legacy_preset_key(raw_key);
            let entry = self.wallpapers.entry(norm).or_default();
            for preset in list {
                if !entry.presets.iter().any(|p| p.name == preset.name) {
                    entry.presets.push(preset.clone());
                    imported_any = true;
                }
            }
        }
        self.prune_empty();
        imported_any
    }
}

/// Derives the `wallpapers.toml` path alongside an `active.toml` config path.
pub fn wallpaper_prefs_path_for_config(config_path: &Path) -> PathBuf {
    config_path.with_file_name("wallpapers.toml")
}

/// Default `$XDG_CONFIG_HOME/vitrail/wallpapers.toml` path.
pub fn default_wallpaper_prefs_path() -> PathBuf {
    wallpaper_prefs_path_for_config(&crate::default_config_path())
}

/// Approximate equality helper for pruning scene properties that equal `project.json` defaults.
pub fn scene_property_values_equal(a: &ScenePropertyValue, b: &ScenePropertyValue) -> bool {
    match (a, b) {
        (ScenePropertyValue::Bool(x), ScenePropertyValue::Bool(y)) => x == y,
        (ScenePropertyValue::Float(x), ScenePropertyValue::Float(y)) => (x - y).abs() < 1e-4,
        (ScenePropertyValue::Color(x), ScenePropertyValue::Color(y)) => {
            (x[0] - y[0]).abs() < 1e-3 && (x[1] - y[1]).abs() < 1e-3 && (x[2] - y[2]).abs() < 1e-3
        }
        (ScenePropertyValue::String(x), ScenePropertyValue::String(y)) => x == y,
        _ => false,
    }
}

/// Extracts a canonical key (`workshop:<id>` or `path:<normalized>`) from a filesystem path.
pub fn canonical_wallpaper_key_from_path(path: &Path) -> String {
    if let Some(id) = extract_workshop_431960_id(path) {
        return format!("workshop:{id}");
    }
    let normalized = fs::canonicalize(path).unwrap_or_else(|_| lexical_normalize(path));
    format!("path:{}", normalized.to_string_lossy())
}

/// Extracts a canonical key from a `WallpaperSpec` (`None` for built-in procedural presets).
pub fn canonical_wallpaper_key_from_spec(spec: &WallpaperSpec) -> Option<String> {
    match spec {
        WallpaperSpec::Video { path, .. }
        | WallpaperSpec::Scene { path, .. }
        | WallpaperSpec::Web { path, .. } => Some(canonical_wallpaper_key_from_path(path)),
        WallpaperSpec::Procedural { .. } => None,
    }
}

/// Normalizes CLI / UI inputs (`3539244485`, `steam:3539244485`, `workshop:3539244485`,
/// `path:/...`, or filesystem paths) into a canonical `WallpaperPrefsStore` key.
pub fn normalize_wallpaper_key_input(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(id) = trimmed
        .strip_prefix("workshop:")
        .or_else(|| trimmed.strip_prefix("steam:"))
        && !id.is_empty()
        && id.chars().all(|c| c.is_ascii_digit())
    {
        return format!("workshop:{id}");
    }
    if !trimmed.is_empty() && trimmed.chars().all(|c| c.is_ascii_digit()) {
        return format!("workshop:{trimmed}");
    }
    if let Some(rest) = trimmed.strip_prefix("path:") {
        return canonical_wallpaper_key_from_path(Path::new(rest));
    }
    canonical_wallpaper_key_from_path(Path::new(trimmed))
}

fn normalize_legacy_preset_key(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(id) = trimmed
        .strip_prefix("steam:")
        .or_else(|| trimmed.strip_prefix("workshop:"))
        && !id.is_empty()
        && id.chars().all(|c| c.is_ascii_digit())
    {
        return format!("workshop:{id}");
    }
    if !trimmed.is_empty() && trimmed.chars().all(|c| c.is_ascii_digit()) {
        return format!("workshop:{trimmed}");
    }
    if trimmed.contains('/') {
        return canonical_wallpaper_key_from_path(Path::new(trimmed));
    }
    trimmed.to_string()
}

fn extract_workshop_431960_id(path: &Path) -> Option<String> {
    let parts: Vec<&str> = path
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect();
    for window in parts.windows(4) {
        if window[0] == "workshop"
            && window[1] == "content"
            && window[2] == "431960"
            && !window[3].is_empty()
            && window[3].chars().all(|c| c.is_ascii_digit())
        {
            return Some(window[3].to_string());
        }
    }
    None
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_keys_unify_steam_vitrail_and_video_subpaths() {
        let steam_scene =
            Path::new("/home/user/.local/share/Steam/steamapps/workshop/content/431960/3539244485");
        let vitrail_scene =
            Path::new("/home/user/.local/share/vitrail/workshop/content/431960/3539244485");
        let steam_video = Path::new(
            "/home/user/.local/share/Steam/steamapps/workshop/content/431960/3256698852/loop.mp4",
        );

        assert_eq!(
            canonical_wallpaper_key_from_path(steam_scene),
            "workshop:3539244485"
        );
        assert_eq!(
            canonical_wallpaper_key_from_path(vitrail_scene),
            "workshop:3539244485"
        );
        assert_eq!(
            canonical_wallpaper_key_from_path(steam_video),
            "workshop:3256698852"
        );
        assert_eq!(
            normalize_wallpaper_key_input("3539244485"),
            "workshop:3539244485"
        );
        assert_eq!(
            normalize_wallpaper_key_input("steam:3539244485"),
            "workshop:3539244485"
        );
        assert_eq!(
            normalize_wallpaper_key_input("workshop:3539244485"),
            "workshop:3539244485"
        );
        assert_eq!(
            canonical_wallpaper_key_from_path(Path::new("/tmp/foo/../bar.mp4")),
            "path:/tmp/bar.mp4"
        );
    }

    #[test]
    fn sparse_serialization_and_empty_entry_pruning() {
        let mut store = WallpaperPrefsStore::default();
        let patch = WallpaperPrefsPatch {
            muted: PatchField::Set(true),
            volume: PatchField::Set(0.35),
            quality: PatchField::Set(QualityPreset::Eco),
            ..Default::default()
        };
        let (key, saved) = store.apply_patch("3539244485", &patch);
        assert_eq!(key, "workshop:3539244485");
        assert!(saved.is_some());

        let toml_text = toml::to_string_pretty(&store).expect("serialize");
        assert!(toml_text.contains("muted = true"));
        assert!(toml_text.contains("quality = \"eco\""));
        assert!(!toml_text.contains("fit ="));
        assert!(!toml_text.contains("speed ="));
        assert!(!toml_text.contains("\npresets ="));
        assert!(!toml_text.contains("[[wallpapers."));

        let (_, after_reset) = store.reset("workshop:3539244485", WallpaperPrefsResetScope::All);
        assert!(after_reset.is_none());
        assert!(store.wallpapers.is_empty());
    }

    #[test]
    fn reset_all_preserves_named_property_presets_and_only_prunes_when_presets_deleted() {
        let mut store = WallpaperPrefsStore::default();
        let mut preset_props = BTreeMap::new();
        preset_props.insert("bloom".to_string(), ScenePropertyValue::Bool(true));

        store.save_preset(
            "steam:3539244485",
            PropertyPreset {
                name: "Night Glow".to_string(),
                properties: preset_props.clone(),
            },
        );
        store.apply_patch(
            "3539244485",
            &WallpaperPrefsPatch {
                fit: PatchField::Set(VideoFitMode::Contain),
                muted: PatchField::Set(true),
                volume: PatchField::Set(0.4),
                quality: PatchField::Set(QualityPreset::Eco),
                properties: BTreeMap::from([(
                    "water".to_string(),
                    Some(ScenePropertyValue::Bool(false)),
                )]),
                ..Default::default()
            },
        );

        let (_, after_reset) = store.reset("3539244485", WallpaperPrefsResetScope::All);
        let after_reset = after_reset.expect("entry retained because preset exists");
        assert!(!after_reset.has_live_overrides());
        assert_eq!(after_reset.fit, None);
        assert_eq!(after_reset.muted, None);
        assert_eq!(after_reset.volume, None);
        assert_eq!(after_reset.quality, None);
        assert!(after_reset.properties.is_empty());
        assert_eq!(after_reset.presets.len(), 1);
        assert_eq!(after_reset.presets[0].name, "Night Glow");

        let (_, after_delete) = store.delete_preset("3539244485", "Night Glow");
        assert!(after_delete.is_none());
        assert!(store.wallpapers.is_empty());
    }

    #[test]
    fn legacy_preset_migration_is_idempotent_and_deleted_presets_do_not_resurrect() {
        let dir =
            std::env::temp_dir().join(format!("vitrail-prefs-migrate-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let prefs_path = dir.join("wallpapers.toml");

        let mut legacy = BTreeMap::new();
        legacy.insert(
            "steam:3539244485".to_string(),
            vec![PropertyPreset {
                name: "Preset 1".to_string(),
                properties: BTreeMap::from([(
                    "flare".to_string(),
                    ScenePropertyValue::Bool(false),
                )]),
            }],
        );

        let mut store = WallpaperPrefsStore::load_or_default(&prefs_path).expect("load empty");
        assert!(!store.migrated_legacy_presets);
        assert!(store.migrate_legacy_presets_from(&legacy));
        assert!(store.migrated_legacy_presets);
        assert_eq!(store.wallpapers["workshop:3539244485"].presets.len(), 1);
        store.save_atomic(&prefs_path).expect("save migrated");

        // User deletes the migrated preset and saves while legacy active.toml stays read-only.
        store.delete_preset("workshop:3539244485", "Preset 1");
        assert!(store.wallpapers.is_empty());
        store.save_atomic(&prefs_path).expect("save after delete");

        // Restart: reload wallpapers.toml and run migration again against unchanged legacy map.
        let mut reloaded = WallpaperPrefsStore::load_or_default(&prefs_path).expect("reload");
        assert!(reloaded.migrated_legacy_presets);
        assert!(!reloaded.migrate_legacy_presets_from(&legacy));
        assert!(reloaded.wallpapers.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn property_default_pruning_keeps_diff_sparse() {
        let mut defaults = BTreeMap::new();
        defaults.insert("bloom".to_string(), ScenePropertyValue::Bool(true));
        defaults.insert("speed".to_string(), ScenePropertyValue::Float(1.0));
        defaults.insert(
            "tint".to_string(),
            ScenePropertyValue::Color([0.2, 0.4, 0.8]),
        );

        let mut prefs = WallpaperPrefs::default();
        prefs
            .properties
            .insert("bloom".to_string(), ScenePropertyValue::Bool(true));
        prefs
            .properties
            .insert("speed".to_string(), ScenePropertyValue::Float(1.00001));
        prefs.properties.insert(
            "tint".to_string(),
            ScenePropertyValue::Color([0.9, 0.1, 0.2]),
        );

        prefs.prune_default_properties(&defaults);
        assert_eq!(prefs.properties.len(), 1);
        assert!(prefs.properties.contains_key("tint"));
    }
}
