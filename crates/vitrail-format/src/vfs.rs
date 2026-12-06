use crate::pkg::{PkgArchive, normalize_virtual_path};
use anyhow::{Context, Result};
use std::borrow::Cow;
use std::path::{Path, PathBuf};
use tracing::debug;

/// Layered read-only virtual filesystem for Wallpaper Engine scenes:
/// 1. Workshop item directory loose files (highest priority)
/// 2. Workshop item `scene.pkg` (`PKGV` archive)
/// 3. User's legitimate local `wallpaper_engine/assets` install (runtime-only, never redistributed)
pub struct SceneVfs {
    pub item_dir: Option<PathBuf>,
    pub pkg: Option<PkgArchive>,
    pub base_assets_dir: Option<PathBuf>,
}

impl SceneVfs {
    pub fn open(scene_path: &Path, base_assets_dir: Option<PathBuf>) -> Result<Self> {
        let (item_dir, pkg_path) = if scene_path.is_dir() {
            let candidate = ["scene.pkg", "gifscene.pkg"]
                .into_iter()
                .map(|name| scene_path.join(name))
                .find(|p| p.is_file())
                .or_else(|| {
                    std::fs::read_dir(scene_path)
                        .ok()?
                        .flatten()
                        .map(|e| e.path())
                        .find(|p| {
                            p.is_file()
                                && p.extension()
                                    .and_then(|e| e.to_str())
                                    .map(|e| e.eq_ignore_ascii_case("pkg"))
                                    .unwrap_or(false)
                        })
                });
            (Some(scene_path.to_path_buf()), candidate)
        } else if scene_path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("pkg"))
            .unwrap_or(false)
        {
            (
                scene_path.parent().map(Path::to_path_buf),
                Some(scene_path.to_path_buf()),
            )
        } else {
            let parent = scene_path.parent().map(Path::to_path_buf);
            let pkg = parent
                .as_ref()
                .map(|p| p.join("scene.pkg"))
                .filter(|p| p.is_file());
            (parent, pkg)
        };

        let pkg = if let Some(p) = pkg_path {
            Some(
                PkgArchive::from_file(&p)
                    .with_context(|| format!("opening PKGV archive {}", p.display()))?,
            )
        } else {
            None
        };

        let resolved_base = base_assets_dir
            .filter(|p| p.is_dir())
            .or_else(|| vitrail_steam::discover_wallpaper_engine_assets_dir(&[]));

        debug!(
            item_dir = ?item_dir,
            has_pkg = pkg.is_some(),
            has_base_assets = resolved_base.is_some(),
            "opened SceneVfs"
        );

        Ok(Self {
            item_dir,
            pkg,
            base_assets_dir: resolved_base,
        })
    }

    pub fn from_pkg_only(pkg: PkgArchive, base_assets_dir: Option<PathBuf>) -> Self {
        Self {
            item_dir: None,
            pkg: Some(pkg),
            base_assets_dir,
        }
    }

    pub fn read_bytes(&self, virtual_path: &str) -> Option<Cow<'_, [u8]>> {
        let norm = normalize_virtual_path(virtual_path).ok()?;

        // Layer 1: Workshop item directory loose file.
        if let Some(dir) = &self.item_dir {
            let direct = dir.join(&norm);
            if direct.is_file()
                && let Ok(bytes) = std::fs::read(&direct)
            {
                return Some(Cow::Owned(bytes));
            }
        }

        // Layer 2: Workshop item `scene.pkg`.
        if let Some(pkg) = &self.pkg
            && let Some(slice) = pkg.get(&norm)
        {
            return Some(Cow::Borrowed(slice));
        }

        // Layer 3: User's local `wallpaper_engine/assets/`.
        if let Some(base) = &self.base_assets_dir {
            let candidate = base.join(&norm);
            if candidate.is_file()
                && let Ok(bytes) = std::fs::read(&candidate)
            {
                return Some(Cow::Owned(bytes));
            }
            let lower = base.join(norm.to_ascii_lowercase());
            if lower.is_file()
                && let Ok(bytes) = std::fs::read(&lower)
            {
                return Some(Cow::Owned(bytes));
            }
            // Built-in WE effects live under `assets/effects/<name>/{materials,shaders}/effects/...`
            if let Some(stem) = Path::new(&norm).file_stem().and_then(|s| s.to_str()) {
                let stem_lower = stem.to_ascii_lowercase();
                let effect_candidate = base.join("effects").join(&stem_lower).join(&norm);
                if effect_candidate.is_file()
                    && let Ok(bytes) = std::fs::read(&effect_candidate)
                {
                    return Some(Cow::Owned(bytes));
                }
                let effect_lower = base
                    .join("effects")
                    .join(&stem_lower)
                    .join(norm.to_ascii_lowercase());
                if effect_lower.is_file()
                    && let Ok(bytes) = std::fs::read(&effect_lower)
                {
                    return Some(Cow::Owned(bytes));
                }
            }
        }

        None
    }

    pub fn read_string(&self, virtual_path: &str) -> Option<String> {
        let bytes = self.read_bytes(virtual_path)?;
        let text = String::from_utf8(bytes.into_owned()).ok()?;
        Some(text.trim_start_matches('\u{feff}').to_string())
    }

    /// Reads the primary scene JSON manifest, honoring `project.json`'s `"file"` entry
    /// (e.g. `gifscene.json`) before falling back to `scene.json` / `gifscene.json`.
    pub fn read_scene_json(&self) -> Option<String> {
        if let Some(proj_raw) = self.read_string("project.json")
            && let Ok(val) = serde_json::from_str::<serde_json::Value>(&proj_raw)
            && let Some(file) = val.get("file").and_then(|f| f.as_str())
            && file.to_ascii_lowercase().ends_with(".json")
            && let Some(s) = self.read_string(file)
        {
            return Some(s);
        }
        self.read_string("scene.json")
            .or_else(|| self.read_string("gifscene.json"))
    }

    /// Resolves a Wallpaper Engine material texture reference (e.g. `"Limbo kensei"`,
    /// `"masks/water_mask"`, `"util/noise"`) to a `.tex` virtual path.
    /// Returns `None` for special runtime render targets starting with `_rt_`.
    pub fn resolve_texture_path(&self, raw_name: &str) -> Option<String> {
        let trimmed = raw_name.trim().replace('\\', "/");
        if trimmed.is_empty() || trimmed.starts_with("_rt_") {
            return None;
        }
        let with_ext = if trimmed.to_ascii_lowercase().ends_with(".tex") {
            trimmed
        } else {
            format!("{trimmed}.tex")
        };

        let candidates = [
            format!("materials/{with_ext}"),
            with_ext.clone(),
            format!("materials/{}", with_ext.to_ascii_lowercase()),
        ];

        candidates
            .into_iter()
            .find(|c| self.read_bytes(c).is_some())
    }

    /// Resolves a shader name (e.g. `"genericimage2"`, `"effects/waterwaves"`) to `(vert, frag)`.
    pub fn read_shader_sources(&self, shader_name: &str) -> Option<(String, String)> {
        let clean = shader_name
            .trim()
            .replace('\\', "/")
            .trim_start_matches("shaders/")
            .to_string();
        if clean.is_empty() {
            return None;
        }
        let vert = self
            .read_string(&format!("shaders/{clean}.vert"))
            .or_else(|| {
                self.read_string(&format!("shaders/{}.vert", clean.to_ascii_lowercase()))
            })?;
        let frag = self
            .read_string(&format!("shaders/{clean}.frag"))
            .or_else(|| {
                self.read_string(&format!("shaders/{}.frag", clean.to_ascii_lowercase()))
            })?;
        Some((vert, frag))
    }
}
