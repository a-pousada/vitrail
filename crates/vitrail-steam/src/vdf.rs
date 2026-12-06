use anyhow::{Context, Result};
use directories::ProjectDirs;
use keyvalues_parser::Vdf;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use tracing::debug;

pub const WALLPAPER_ENGINE_APP_ID: &str = "431960";
pub const WALLPAPER_ENGINE_APP_ID_U32: u32 = 431960;

/// Returns Vitrail's managed Workshop directory (`~/.local/share/vitrail/workshop/content/431960`)
/// used for native downloads so Vitrail never mutates Steam's `appworkshop_431960.acf` and works
/// on standalone Linux setups without the proprietary Steam client installed.
pub fn default_managed_workshop_dir() -> PathBuf {
    if let Some(dirs) = ProjectDirs::from("org", "vitrail", "vitrail") {
        return dirs
            .data_dir()
            .join("workshop/content")
            .join(WALLPAPER_ENGINE_APP_ID);
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home)
            .join(".local/share/vitrail/workshop/content")
            .join(WALLPAPER_ENGINE_APP_ID);
    }
    PathBuf::from("/tmp/vitrail/workshop/content").join(WALLPAPER_ENGINE_APP_ID)
}

/// Parses the contents of a Steam `libraryfolders.vdf` file and returns every declared
/// library root path.
pub fn parse_libraryfolders_vdf(vdf_text: &str) -> Result<Vec<PathBuf>> {
    let parsed = keyvalues_parser::parse(vdf_text)
        .map(Vdf::from)
        .context("parsing Steam libraryfolders.vdf")?;
    let mut paths = Vec::new();

    if let Some(root_obj) = parsed.value.get_obj() {
        for (key, values) in root_obj.iter() {
            for val in values {
                if let Some(entry_obj) = val.get_obj() {
                    if let Some(path_vals) = entry_obj.get("path") {
                        for p in path_vals {
                            if let Some(s) = p.get_str()
                                && !s.trim().is_empty()
                            {
                                paths.push(PathBuf::from(s));
                            }
                        }
                    }
                } else if key.chars().all(|c| c.is_ascii_digit())
                    && let Some(s) = val.get_str()
                    && !s.trim().is_empty()
                {
                    // Legacy libraryfolders.vdf format where numbered keys directly hold paths.
                    paths.push(PathBuf::from(s));
                }
            }
        }
    }

    Ok(paths)
}

pub fn default_steam_root_candidates() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(home) = std::env::var("HOME") {
        let home = PathBuf::from(home);
        roots.push(home.join(".local/share/Steam"));
        roots.push(home.join(".steam/steam"));
        roots.push(home.join(".steam/root"));
        roots.push(home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"));
    }
    roots
}

/// Discovers and canonicalizes all unique `steamapps/workshop/content/431960` directories
/// referenced by local Steam installations and `libraryfolders.vdf`.
pub fn discover_workshop_roots(extra_steam_roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut candidate_libraries: Vec<PathBuf> = default_steam_root_candidates();
    candidate_libraries.extend(extra_steam_roots.iter().cloned());

    let mut discovered_libs = BTreeSet::new();
    let mut seen_vdfs = BTreeSet::new();

    for root in &candidate_libraries {
        if let Ok(canon) = std::fs::canonicalize(root) {
            discovered_libs.insert(canon.clone());
            let vdf_path = canon.join("steamapps/libraryfolders.vdf");
            if vdf_path.is_file() && seen_vdfs.insert(vdf_path.clone()) {
                match std::fs::read_to_string(&vdf_path)
                    .with_context(|| format!("reading {}", vdf_path.display()))
                    .and_then(|txt| parse_libraryfolders_vdf(&txt))
                {
                    Ok(vdf_paths) => {
                        for lib_path in vdf_paths {
                            if let Ok(canon_lib) = std::fs::canonicalize(&lib_path) {
                                discovered_libs.insert(canon_lib);
                            } else if lib_path.is_dir() {
                                discovered_libs.insert(lib_path);
                            }
                        }
                    }
                    Err(err) => {
                        debug!(path = %vdf_path.display(), %err, "failed to parse libraryfolders.vdf");
                    }
                }
            }
        }
    }

    let mut workshop_dirs = BTreeSet::new();
    for lib in discovered_libs {
        let ws = lib
            .join("steamapps/workshop/content")
            .join(WALLPAPER_ENGINE_APP_ID);
        if ws.is_dir() {
            if let Ok(canon_ws) = std::fs::canonicalize(&ws) {
                workshop_dirs.insert(canon_ws);
            } else {
                workshop_dirs.insert(ws);
            }
        }
        // Also support passing a workshop/content/431960 directory directly in extra_steam_roots.
        if is_direct_workshop_dir(&lib) {
            workshop_dirs.insert(lib);
        }
    }

    let managed = default_managed_workshop_dir();
    if managed.is_dir() {
        if let Ok(canon_managed) = std::fs::canonicalize(&managed) {
            workshop_dirs.insert(canon_managed);
        } else {
            workshop_dirs.insert(managed);
        }
    }

    workshop_dirs.into_iter().collect()
}

/// Discovers the user's legitimate local `steamapps/common/wallpaper_engine/assets`
/// directory for read-only runtime asset/include resolution (zero redistribution).
pub fn discover_wallpaper_engine_assets_dir(extra_steam_roots: &[PathBuf]) -> Option<PathBuf> {
    let mut candidate_libraries: Vec<PathBuf> = default_steam_root_candidates();
    candidate_libraries.extend(extra_steam_roots.iter().cloned());

    let mut discovered_libs = BTreeSet::new();
    for root in &candidate_libraries {
        if let Ok(canon) = std::fs::canonicalize(root) {
            discovered_libs.insert(canon.clone());
            let vdf_path = canon.join("steamapps/libraryfolders.vdf");
            if vdf_path.is_file()
                && let Ok(txt) = std::fs::read_to_string(&vdf_path)
                && let Ok(vdf_paths) = parse_libraryfolders_vdf(&txt)
            {
                for p in vdf_paths {
                    if let Ok(c) = std::fs::canonicalize(&p) {
                        discovered_libs.insert(c);
                    } else if p.is_dir() {
                        discovered_libs.insert(p);
                    }
                }
            }
        }
    }

    for lib in discovered_libs {
        let assets = lib.join("steamapps/common/wallpaper_engine/assets");
        if assets.is_dir() {
            return Some(assets);
        }
    }
    None
}

fn is_direct_workshop_dir(dir: &Path) -> bool {
    dir.file_name().and_then(|n| n.to_str()) == Some(WALLPAPER_ENGINE_APP_ID)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn parses_modern_libraryfolders_vdf() {
        let sample = r#"
"libraryfolders"
{
	"0"
	{
		"path"		"/home/baka/.local/share/Steam"
		"label"		""
		"apps"
		{
			"431960"		"0"
		}
	}
	"1"
	{
		"path"		"/mnt/games/SteamLibrary"
		"apps"
		{
			"431960"		"12345"
		}
	}
}
"#;
        let paths = parse_libraryfolders_vdf(sample).expect("parse vdf");
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/home/baka/.local/share/Steam"),
                PathBuf::from("/mnt/games/SteamLibrary"),
            ]
        );
    }

    #[test]
    fn deduplicates_symlinked_steam_roots() {
        let tmp = std::env::temp_dir().join(format!("vitrail-vdf-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let real_steam = tmp.join("real_steam");
        let ws = real_steam.join("steamapps/workshop/content/431960");
        std::fs::create_dir_all(&ws).unwrap();
        let sym_steam = tmp.join("sym_steam");
        symlink(&real_steam, &sym_steam).unwrap();

        let vdf_path = real_steam.join("steamapps/libraryfolders.vdf");
        std::fs::write(
            &vdf_path,
            format!(
                "\"libraryfolders\" {{ \"0\" {{ \"path\" \"{}\" }} }}",
                real_steam.display()
            ),
        )
        .unwrap();

        let roots = discover_workshop_roots(&[real_steam.clone(), sym_steam]);
        let canon_ws = std::fs::canonicalize(&ws).unwrap();
        assert_eq!(roots.iter().filter(|p| **p == canon_ws).count(), 1);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
