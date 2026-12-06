pub mod project;
pub mod vdf;

pub use project::{DiscoveredWallpaper, WorkshopWallpaperType, parse_workshop_item_dir};
pub use vdf::{
    WALLPAPER_ENGINE_APP_ID, discover_wallpaper_engine_assets_dir, discover_workshop_roots,
    parse_libraryfolders_vdf,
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
                Ok(Some(item)) => {
                    by_id.entry(item.id.clone()).or_insert(item);
                }
                Ok(None) => {}
                Err(err) => {
                    debug!(dir = %path.display(), %err, "skipping unreadable Workshop item");
                }
            }
        }
    }

    by_id.into_values().collect()
}
