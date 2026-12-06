use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkshopWallpaperType {
    Video,
    Scene,
    Web,
    Application,
    Unknown,
}

impl WorkshopWallpaperType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Video => "video",
            Self::Scene => "scene",
            Self::Web => "web",
            Self::Application => "application",
            Self::Unknown => "unknown",
        }
    }

    pub fn from_type_str(raw: Option<&str>, entry_file: &str) -> Self {
        if let Some(s) = raw {
            match s.trim().to_ascii_lowercase().as_str() {
                "video" => return Self::Video,
                "scene" => return Self::Scene,
                "web" => return Self::Web,
                "application" | "app" => return Self::Application,
                _ => {}
            }
        }
        let lower = entry_file.trim().to_ascii_lowercase();
        if lower.ends_with(".mp4")
            || lower.ends_with(".webm")
            || lower.ends_with(".mkv")
            || lower.ends_with(".mov")
            || lower.ends_with(".avi")
            || lower.ends_with(".m4v")
        {
            Self::Video
        } else if lower.ends_with(".json") || lower.ends_with(".pkg") {
            Self::Scene
        } else if lower.ends_with(".html") || lower.ends_with(".htm") {
            Self::Web
        } else if lower.ends_with(".exe") {
            Self::Application
        } else {
            Self::Unknown
        }
    }

    pub fn parse_db_str(s: &str) -> Self {
        match s {
            "video" => Self::Video,
            "scene" => Self::Scene,
            "web" => Self::Web,
            "application" => Self::Application,
            _ => Self::Unknown,
        }
    }
}

impl fmt::Display for WorkshopWallpaperType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Deserialize)]
struct RawProjectJson {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    file: Option<String>,
    #[serde(default)]
    preview: Option<String>,
    #[serde(rename = "type", default)]
    wallpaper_type: Option<String>,
    #[serde(default)]
    tags: Option<Vec<String>>,
    #[serde(default)]
    contentrating: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredWallpaper {
    pub id: String,
    pub workshop_id: Option<String>,
    pub title: String,
    pub description: String,
    pub wallpaper_type: WorkshopWallpaperType,
    pub root_dir: PathBuf,
    pub entry_path: PathBuf,
    pub preview_path: Option<PathBuf>,
    pub has_animated_preview: bool,
    pub tags: Vec<String>,
    pub content_rating: Option<String>,
    pub file_size_bytes: u64,
    pub mtime_secs: i64,
}

/// Safely resolves a relative path inside `item_dir`, normalizing Windows backslashes
/// and rejecting absolute paths or `..` directory traversal components.
pub fn resolve_confined_path(item_dir: &Path, raw_rel: &str) -> Option<PathBuf> {
    let normalized = raw_rel.trim().replace('\\', "/");
    if normalized.is_empty() {
        return None;
    }
    let rel = Path::new(&normalized);
    if rel.is_absolute() {
        return None;
    }
    let mut clean = PathBuf::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if clean.as_os_str().is_empty() {
        return None;
    }
    Some(item_dir.join(clean))
}

fn find_fallback_preview(item_dir: &Path) -> Option<PathBuf> {
    for candidate in [
        "preview.gif",
        "preview.jpg",
        "preview.jpeg",
        "preview.png",
        "preview.webp",
    ] {
        let p = item_dir.join(candidate);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn dir_or_file_mtime(path: &Path) -> i64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn compute_dir_size(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        if let Ok(meta) = entry.metadata()
            && meta.is_file()
        {
            total = total.saturating_add(meta.len());
        }
    }
    total
}

/// Parses a single Steam Workshop item directory containing `project.json`.
/// Returns `Ok(None)` if `project.json` does not exist.
pub fn parse_workshop_item_dir(item_dir: &Path) -> Result<Option<DiscoveredWallpaper>> {
    let project_path = item_dir.join("project.json");
    if !project_path.is_file() {
        return Ok(None);
    }

    let raw_bytes = std::fs::read(&project_path)
        .with_context(|| format!("reading {}", project_path.display()))?;
    // Strip optional UTF-8 BOM occasionally written by Windows editors.
    let raw_str = std::str::from_utf8(&raw_bytes)
        .with_context(|| format!("decoding UTF-8 in {}", project_path.display()))?
        .trim_start_matches('\u{feff}');
    let raw: RawProjectJson = serde_json::from_str(raw_str)
        .with_context(|| format!("parsing JSON in {}", project_path.display()))?;

    let folder_name = item_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("unknown")
        .to_string();

    let workshop_id = if folder_name.chars().all(|c| c.is_ascii_digit()) {
        Some(folder_name.clone())
    } else {
        None
    };

    let id = match &workshop_id {
        Some(wid) => format!("steam:{wid}"),
        None => format!("local:{folder_name}"),
    };

    let entry_rel = raw.file.as_deref().unwrap_or_default();
    let Some(entry_path) = resolve_confined_path(item_dir, entry_rel) else {
        anyhow::bail!(
            "missing or unsafe entry file path '{entry_rel}' in {}",
            project_path.display()
        );
    };

    let wallpaper_type =
        WorkshopWallpaperType::from_type_str(raw.wallpaper_type.as_deref(), entry_rel);

    let preview_path = raw
        .preview
        .as_deref()
        .and_then(|rel| resolve_confined_path(item_dir, rel))
        .filter(|p| p.is_file())
        .or_else(|| find_fallback_preview(item_dir));

    let has_animated_preview = preview_path
        .as_deref()
        .and_then(|p| p.extension().and_then(|e| e.to_str()))
        .map(|ext| ext.eq_ignore_ascii_case("gif"))
        .unwrap_or(false);

    let title = raw
        .title
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| folder_name.clone());

    let mtime_secs = dir_or_file_mtime(&project_path)
        .max(preview_path.as_deref().map(dir_or_file_mtime).unwrap_or(0));

    let file_size_bytes = if entry_path.is_file() {
        std::fs::metadata(&entry_path)
            .map(|m| m.len())
            .unwrap_or_else(|_| compute_dir_size(item_dir))
    } else {
        compute_dir_size(item_dir)
    };

    Ok(Some(DiscoveredWallpaper {
        id,
        workshop_id,
        title,
        description: raw.description.unwrap_or_default(),
        wallpaper_type,
        root_dir: item_dir.to_path_buf(),
        entry_path,
        preview_path,
        has_animated_preview,
        tags: raw.tags.unwrap_or_default(),
        content_rating: raw.contentrating,
        file_size_bytes,
        mtime_secs,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mixed_case_and_cjk_filenames() {
        let tmp = std::env::temp_dir().join(format!("vitrail-proj-test-{}", std::process::id()));
        let item = tmp.join("1098847996");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&item).unwrap();

        std::fs::write(item.join("「君の名は。」完整版.mp4"), b"dummy-video").unwrap();
        std::fs::write(item.join("preview.gif"), b"GIF89a").unwrap();
        std::fs::write(
            item.join("project.json"),
            "{\r\n\t\"file\" : \"「君の名は。」完整版.mp4\",\r\n\t\"preview\" : \"preview.gif\",\r\n\t\"title\" : \"Your Name\",\r\n\t\"type\" : \"Video\",\r\n\t\"tags\" : [\"Anime\"]\r\n}",
        )
        .unwrap();

        let parsed = parse_workshop_item_dir(&item)
            .expect("parse")
            .expect("some");
        assert_eq!(parsed.id, "steam:1098847996");
        assert_eq!(parsed.workshop_id.as_deref(), Some("1098847996"));
        assert_eq!(parsed.wallpaper_type, WorkshopWallpaperType::Video);
        assert!(parsed.has_animated_preview);
        assert!(parsed.entry_path.ends_with("「君の名は。」完整版.mp4"));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn rejects_parent_dir_traversal() {
        let dir = Path::new("/tmp/item");
        assert!(resolve_confined_path(dir, "../etc/passwd").is_none());
        assert!(resolve_confined_path(dir, "/etc/passwd").is_none());
        assert_eq!(
            resolve_confined_path(dir, r"sub\video.mp4"),
            Some(PathBuf::from("/tmp/item/sub/video.mp4"))
        );
    }
}
