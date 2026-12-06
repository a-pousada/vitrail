#[cfg(feature = "network")]
pub mod auth;
#[cfg(feature = "network")]
pub mod keyring_store;
pub mod project;
#[cfg(feature = "network")]
pub mod runtime;
pub mod vdf;
#[cfg(feature = "network")]
pub mod workshop;

pub use project::{DiscoveredWallpaper, WorkshopWallpaperType, parse_workshop_item_dir};
pub use vdf::{
    WALLPAPER_ENGINE_APP_ID, WALLPAPER_ENGINE_APP_ID_U32, default_managed_workshop_dir,
    discover_wallpaper_engine_assets_dir, discover_workshop_roots, parse_libraryfolders_vdf,
};

use std::collections::BTreeMap;
use std::path::PathBuf;
use tracing::{debug, warn};

/// Discovers all locally installed Wallpaper Engine (AppID `431960`) Workshop items
/// across canonicalized Steam library roots (deduplicating symlinks like `~/.steam/steam`).
pub fn discover_local_workshop(extra_steam_roots: &[PathBuf]) -> Vec<DiscoveredWallpaper> {
    let workshop_roots = discover_workshop_roots(extra_steam_roots);
    let mut by_id: BTreeMap<String, DiscoveredWallpaper> = BTreeMap::new();

    for root in workshop_roots {
        let Ok(entries) = std::fs::read_dir(&root) else {
            warn!(dir = %root.display(), "failed to read Workshop 431960 directory");
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            match parse_workshop_item_dir(&path) {
                Ok(Some(item)) => match by_id.get(&item.id) {
                    Some(existing) if existing.mtime_secs >= item.mtime_secs => {}
                    _ => {
                        by_id.insert(item.id.clone(), item);
                    }
                },
                Ok(None) => {}
                Err(err) => {
                    debug!(dir = %path.display(), %err, "skipping unreadable Workshop item");
                }
            }
        }
    }

    by_id.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_newer_mtime_when_duplicate_workshop_id_exists() {
        let tmp =
            std::env::temp_dir().join(format!("vitrail-dedup-mtime-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let root_a = tmp.join("a/431960");
        let root_b = tmp.join("b/431960");
        let item_a = root_a.join("999001");
        let item_b = root_b.join("999001");
        std::fs::create_dir_all(&item_a).unwrap();
        std::fs::write(
            item_a.join("project.json"),
            r#"{"title":"Old Copy","file":"v.mp4","type":"video"}"#,
        )
        .unwrap();
        std::fs::write(item_a.join("v.mp4"), b"old").unwrap();

        // Sleep slightly over 1s so mtime_secs differs cleanly on coarse filesystems.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        std::fs::create_dir_all(&item_b).unwrap();
        std::fs::write(
            item_b.join("project.json"),
            r#"{"title":"New Copy","file":"v.mp4","type":"video"}"#,
        )
        .unwrap();
        std::fs::write(item_b.join("v.mp4"), b"new").unwrap();

        let items = discover_local_workshop(&[root_a, root_b]);
        let found = items
            .into_iter()
            .find(|i| i.workshop_id.as_deref() == Some("999001"))
            .expect("999001 discovered");
        assert_eq!(found.title, "New Copy");
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
