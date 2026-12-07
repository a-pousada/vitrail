pub mod thumbs;

use anyhow::{Context, Result};
use directories::ProjectDirs;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use tracing::{debug, warn};
use vitrail_steam::{
    DiscoveredWallpaper, WorkshopWallpaperType, discover_local_workshop, parse_workshop_item_dir,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogEntry {
    pub id: String,
    pub workshop_id: Option<String>,
    pub title: String,
    pub description: String,
    pub wallpaper_type: WorkshopWallpaperType,
    pub root_dir: PathBuf,
    pub entry_path: PathBuf,
    pub preview_path: Option<PathBuf>,
    pub has_animated_preview: bool,
    pub thumb_static_path: Option<PathBuf>,
    pub thumb_hover_path: Option<PathBuf>,
    pub tags: Vec<String>,
    pub content_rating: Option<String>,
    pub file_size_bytes: u64,
    pub mtime_secs: i64,
    #[serde(default)]
    pub is_favorite: bool,
    #[serde(default)]
    pub dominant_color: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CatalogSort {
    #[default]
    TitleAsc,
    NewestFirst,
    SizeDesc,
    FavoritesFirst,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AgeRatingFilter {
    #[default]
    All,
    Everyone,
    Questionable,
    Mature,
}

impl AgeRatingFilter {
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Everyone => "Everyone",
            Self::Questionable => "Questionable",
            Self::Mature => "Mature",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct CatalogFilter {
    pub search: String,
    pub wallpaper_type: Option<WorkshopWallpaperType>,
    pub favorites_only: bool,
    pub sort: CatalogSort,
    pub required_tags: Vec<String>,
    pub age_rating: AgeRatingFilter,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SyncSummary {
    pub total_discovered: usize,
    pub upserted: usize,
    pub removed: usize,
    pub thumbs_generated: usize,
    pub videos: usize,
    pub scenes: usize,
    pub webs: usize,
    pub other: usize,
}

pub fn default_catalog_paths() -> (PathBuf, PathBuf) {
    if let Some(dirs) = ProjectDirs::from("org", "vitrail", "vitrail") {
        let cache = dirs.cache_dir();
        return (cache.join("catalog.db"), cache.join("thumbs"));
    }
    (
        PathBuf::from("/tmp/vitrail-catalog.db"),
        PathBuf::from("/tmp/vitrail-thumbs"),
    )
}

pub struct Catalog {
    conn: Connection,
    thumbs_dir: PathBuf,
}

impl Catalog {
    pub fn open_default() -> Result<Self> {
        let (db, thumbs) = default_catalog_paths();
        Self::open(db, thumbs)
    }

    pub fn open(db_path: PathBuf, thumbs_dir: PathBuf) -> Result<Self> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating catalog dir {}", parent.display()))?;
        }
        std::fs::create_dir_all(&thumbs_dir)
            .with_context(|| format!("creating thumbs dir {}", thumbs_dir.display()))?;

        let conn = Connection::open(&db_path)
            .with_context(|| format!("opening SQLite catalog {}", db_path.display()))?;

        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             CREATE TABLE IF NOT EXISTS wallpapers (
                 id TEXT PRIMARY KEY,
                 workshop_id TEXT,
                 title TEXT NOT NULL,
                 description TEXT NOT NULL,
                 wallpaper_type TEXT NOT NULL,
                 root_dir TEXT NOT NULL,
                 entry_path TEXT NOT NULL,
                 preview_path TEXT,
                 has_animated_preview INTEGER NOT NULL,
                 thumb_static_path TEXT,
                 thumb_hover_path TEXT,
                 tags_json TEXT NOT NULL,
                 content_rating TEXT,
                 file_size_bytes INTEGER NOT NULL,
                 mtime_secs INTEGER NOT NULL,
                 is_favorite INTEGER NOT NULL DEFAULT 0,
                 dominant_color INTEGER
             );
             CREATE INDEX IF NOT EXISTS idx_wallpapers_type ON wallpapers(wallpaper_type);
             CREATE INDEX IF NOT EXISTS idx_wallpapers_workshop_id ON wallpapers(workshop_id);",
        )
        .context("initializing catalog schema")?;

        Self::migrate_schema(&conn)?;

        Ok(Self { conn, thumbs_dir })
    }

    fn migrate_schema(conn: &Connection) -> Result<()> {
        let mut stmt = conn.prepare("PRAGMA table_info(wallpapers)")?;
        let cols: HashSet<String> = stmt
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<rusqlite::Result<HashSet<_>>>()?;

        if !cols.contains("is_favorite") {
            conn.execute(
                "ALTER TABLE wallpapers ADD COLUMN is_favorite INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        if !cols.contains("dominant_color") {
            conn.execute(
                "ALTER TABLE wallpapers ADD COLUMN dominant_color INTEGER",
                [],
            )?;
        }
        Ok(())
    }

    pub fn thumbs_dir(&self) -> &Path {
        &self.thumbs_dir
    }

    pub fn sync_from_steam(&mut self, extra_steam_roots: &[PathBuf]) -> Result<SyncSummary> {
        let discovered = discover_local_workshop(extra_steam_roots);
        self.sync_discovered(&discovered)
    }

    pub fn sync_discovered(&mut self, discovered: &[DiscoveredWallpaper]) -> Result<SyncSummary> {
        struct ExistingRow {
            mtime_secs: i64,
            thumb_static: Option<String>,
            thumb_hover: Option<String>,
            dominant_color: Option<u32>,
        }

        let mut existing: HashMap<String, ExistingRow> = HashMap::new();
        {
            let mut stmt = self.conn.prepare(
                "SELECT id, mtime_secs, thumb_static_path, thumb_hover_path, dominant_color FROM wallpapers",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    ExistingRow {
                        mtime_secs: row.get::<_, i64>(1)?,
                        thumb_static: row.get::<_, Option<String>>(2)?,
                        thumb_hover: row.get::<_, Option<String>>(3)?,
                        dominant_color: row.get::<_, Option<i64>>(4)?.map(|v| v as u32),
                    },
                ))
            })?;
            for row in rows {
                let (id, info) = row?;
                existing.insert(id, info);
            }
        }

        let mut summary = SyncSummary {
            total_discovered: discovered.len(),
            ..Default::default()
        };

        let mut seen_ids = HashSet::with_capacity(discovered.len());
        let tx = self.conn.transaction()?;

        for item in discovered {
            seen_ids.insert(item.id.clone());
            match item.wallpaper_type {
                WorkshopWallpaperType::Video => summary.videos += 1,
                WorkshopWallpaperType::Scene => summary.scenes += 1,
                WorkshopWallpaperType::Web => summary.webs += 1,
                _ => summary.other += 1,
            }

            let prev = existing.get(&item.id);
            let existing_static_ok = prev
                .and_then(|r| r.thumb_static.as_deref())
                .map(|p| Path::new(p).is_file())
                .unwrap_or(false);
            let existing_hover = prev
                .and_then(|r| r.thumb_hover.clone())
                .filter(|p| Path::new(p).is_file());
            let existing_dominant = prev.and_then(|r| r.dominant_color);

            let mtime_unchanged = prev
                .map(|r| r.mtime_secs == item.mtime_secs)
                .unwrap_or(false);

            let thumb_static_path = if existing_static_ok && mtime_unchanged {
                prev.and_then(|r| r.thumb_static.clone())
            } else if let Some(preview) = &item.preview_path {
                match thumbs::generate_static_thumb(preview, &self.thumbs_dir, &item.id) {
                    Ok(p) => {
                        summary.thumbs_generated += 1;
                        Some(p.to_string_lossy().into_owned())
                    }
                    Err(err) => {
                        warn!(id = %item.id, preview = %preview.display(), %err, "failed to generate static thumbnail");
                        None
                    }
                }
            } else {
                None
            };

            let dominant_color = if mtime_unchanged && existing_dominant.is_some() {
                existing_dominant
            } else {
                thumb_static_path
                    .as_deref()
                    .and_then(|p| thumbs::extract_dominant_rgb_from_path(Path::new(p)))
            };

            if !mtime_unchanged
                || !existing_static_ok
                || (thumb_static_path.is_some() && existing_dominant.is_none())
            {
                let tags_json = serde_json::to_string(&item.tags)?;
                tx.execute(
                    "INSERT INTO wallpapers (
                        id, workshop_id, title, description, wallpaper_type,
                        root_dir, entry_path, preview_path, has_animated_preview,
                        thumb_static_path, thumb_hover_path, tags_json, content_rating,
                        file_size_bytes, mtime_secs, dominant_color
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
                    ON CONFLICT(id) DO UPDATE SET
                        workshop_id = excluded.workshop_id,
                        title = excluded.title,
                        description = excluded.description,
                        wallpaper_type = excluded.wallpaper_type,
                        root_dir = excluded.root_dir,
                        entry_path = excluded.entry_path,
                        preview_path = excluded.preview_path,
                        has_animated_preview = excluded.has_animated_preview,
                        thumb_static_path = excluded.thumb_static_path,
                        thumb_hover_path = COALESCE(excluded.thumb_hover_path, wallpapers.thumb_hover_path),
                        tags_json = excluded.tags_json,
                        content_rating = excluded.content_rating,
                        file_size_bytes = excluded.file_size_bytes,
                        mtime_secs = excluded.mtime_secs,
                        dominant_color = COALESCE(excluded.dominant_color, wallpapers.dominant_color)",
                    params![
                        item.id,
                        item.workshop_id,
                        item.title,
                        item.description,
                        item.wallpaper_type.as_str(),
                        item.root_dir.to_string_lossy().as_ref(),
                        item.entry_path.to_string_lossy().as_ref(),
                        item.preview_path
                            .as_deref()
                            .map(|p| p.to_string_lossy().into_owned()),
                        i32::from(item.has_animated_preview),
                        thumb_static_path,
                        existing_hover,
                        tags_json,
                        item.content_rating,
                        item.file_size_bytes as i64,
                        item.mtime_secs,
                        dominant_color.map(i64::from),
                    ],
                )?;
                summary.upserted += 1;
            }
        }

        for old_id in existing.keys() {
            if !seen_ids.contains(old_id) {
                tx.execute("DELETE FROM wallpapers WHERE id = ?1", params![old_id])?;
                summary.removed += 1;
            }
        }

        tx.commit()?;
        debug!(?summary, "catalog sync complete");
        Ok(summary)
    }

    pub fn query(&self, filter: &CatalogFilter) -> Result<Vec<CatalogEntry>> {
        let order_clause = match filter.sort {
            CatalogSort::TitleAsc => "ORDER BY LOWER(title) ASC",
            CatalogSort::NewestFirst => "ORDER BY mtime_secs DESC, LOWER(title) ASC",
            CatalogSort::SizeDesc => "ORDER BY file_size_bytes DESC, LOWER(title) ASC",
            CatalogSort::FavoritesFirst => "ORDER BY is_favorite DESC, LOWER(title) ASC",
        };

        let sql = format!(
            "SELECT id, workshop_id, title, description, wallpaper_type, root_dir, entry_path,
                    preview_path, has_animated_preview, thumb_static_path, thumb_hover_path,
                    tags_json, content_rating, file_size_bytes, mtime_secs, is_favorite, dominant_color
             FROM wallpapers
             WHERE (?1 IS NULL OR wallpaper_type = ?1)
               AND (?2 = 0 OR is_favorite != 0)
               AND (?3 = '' OR LOWER(title) LIKE ?4 OR LOWER(tags_json) LIKE ?4 OR COALESCE(workshop_id, '') LIKE ?4)
             {order_clause}"
        );

        let type_param = filter.wallpaper_type.map(|t| t.as_str());
        let fav_only = i32::from(filter.favorites_only);
        let search_trimmed = filter.search.trim().to_ascii_lowercase();
        let like_pattern = format!("%{search_trimmed}%");

        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(
            params![type_param, fav_only, search_trimmed, like_pattern],
            row_to_entry,
        )?;
        let mut results = Vec::new();
        for r in rows {
            let entry = r?;
            if matches_extra_filters(&entry, filter) {
                results.push(entry);
            }
        }
        Ok(results)
    }

    pub fn set_favorite(&self, id: &str, favorite: bool) -> Result<bool> {
        let changed = self.conn.execute(
            "UPDATE wallpapers SET is_favorite = ?1 WHERE id = ?2 OR workshop_id = ?2",
            params![i32::from(favorite), id],
        )?;
        Ok(changed > 0)
    }

    pub fn get_by_id_or_workshop(&self, query: &str) -> Result<Option<CatalogEntry>> {
        let trimmed = query.trim();
        let mut stmt = self.conn.prepare(
            "SELECT id, workshop_id, title, description, wallpaper_type, root_dir, entry_path,
                    preview_path, has_animated_preview, thumb_static_path, thumb_hover_path,
                    tags_json, content_rating, file_size_bytes, mtime_secs, is_favorite, dominant_color
             FROM wallpapers
             WHERE id = ?1 OR workshop_id = ?1
             LIMIT 1",
        )?;
        stmt.query_row(params![trimmed], row_to_entry)
            .optional()
            .map_err(Into::into)
    }

    /// Generates (or reuses cached) Tier-2 compact animated hover GIF on demand.
    pub fn ensure_hover_gif(&self, id: &str) -> Result<Option<PathBuf>> {
        let Some(entry) = self.get_by_id_or_workshop(id)? else {
            return Ok(None);
        };
        if !entry.has_animated_preview {
            return Ok(None);
        }
        if let Some(existing) = &entry.thumb_hover_path
            && existing.is_file()
        {
            return Ok(Some(existing.clone()));
        }
        let Some(preview) = &entry.preview_path else {
            return Ok(None);
        };
        let path = thumbs::generate_hover_gif(preview, &self.thumbs_dir, &entry.id)?;
        self.conn.execute(
            "UPDATE wallpapers SET thumb_hover_path = ?1 WHERE id = ?2",
            params![path.to_string_lossy().as_ref(), entry.id],
        )?;
        Ok(Some(path))
    }

    /// Indexes or refreshes a single downloaded Workshop directory immediately without
    /// scanning the entire local Steam library, generating its static `320x180` thumbnail.
    pub fn upsert_workshop_dir(&mut self, item_dir: &Path) -> Result<Option<CatalogEntry>> {
        let Some(item) = parse_workshop_item_dir(item_dir)? else {
            return Ok(None);
        };

        let thumb_static_path = if let Some(preview) = &item.preview_path {
            match thumbs::generate_static_thumb(preview, &self.thumbs_dir, &item.id) {
                Ok(p) => Some(p.to_string_lossy().into_owned()),
                Err(err) => {
                    warn!(id = %item.id, preview = %preview.display(), %err, "failed to generate static thumbnail");
                    None
                }
            }
        } else {
            None
        };

        let dominant_color = thumb_static_path
            .as_deref()
            .and_then(|p| thumbs::extract_dominant_rgb_from_path(Path::new(p)));

        let tags_json = serde_json::to_string(&item.tags)?;
        self.conn.execute(
            "INSERT INTO wallpapers (
                id, workshop_id, title, description, wallpaper_type,
                root_dir, entry_path, preview_path, has_animated_preview,
                thumb_static_path, thumb_hover_path, tags_json, content_rating,
                file_size_bytes, mtime_secs, dominant_color
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, NULL, ?11, ?12, ?13, ?14, ?15)
            ON CONFLICT(id) DO UPDATE SET
                workshop_id = excluded.workshop_id,
                title = excluded.title,
                description = excluded.description,
                wallpaper_type = excluded.wallpaper_type,
                root_dir = excluded.root_dir,
                entry_path = excluded.entry_path,
                preview_path = excluded.preview_path,
                has_animated_preview = excluded.has_animated_preview,
                thumb_static_path = COALESCE(excluded.thumb_static_path, wallpapers.thumb_static_path),
                thumb_hover_path = NULL,
                tags_json = excluded.tags_json,
                content_rating = excluded.content_rating,
                file_size_bytes = excluded.file_size_bytes,
                mtime_secs = excluded.mtime_secs,
                dominant_color = COALESCE(excluded.dominant_color, wallpapers.dominant_color)",
            params![
                item.id,
                item.workshop_id,
                item.title,
                item.description,
                item.wallpaper_type.as_str(),
                item.root_dir.to_string_lossy().as_ref(),
                item.entry_path.to_string_lossy().as_ref(),
                item.preview_path
                    .as_deref()
                    .map(|p| p.to_string_lossy().into_owned()),
                i32::from(item.has_animated_preview),
                thumb_static_path,
                tags_json,
                item.content_rating,
                item.file_size_bytes as i64,
                item.mtime_secs,
                dominant_color.map(i64::from),
            ],
        )?;

        self.get_by_id_or_workshop(&item.id)
    }
}

fn row_to_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<CatalogEntry> {
    let tags_json: String = row.get(11)?;
    let tags: Vec<String> = serde_json::from_str(&tags_json).unwrap_or_default();
    let wp_type_str: String = row.get(4)?;
    Ok(CatalogEntry {
        id: row.get(0)?,
        workshop_id: row.get(1)?,
        title: row.get(2)?,
        description: row.get(3)?,
        wallpaper_type: WorkshopWallpaperType::parse_db_str(&wp_type_str),
        root_dir: PathBuf::from(row.get::<_, String>(5)?),
        entry_path: PathBuf::from(row.get::<_, String>(6)?),
        preview_path: row.get::<_, Option<String>>(7)?.map(PathBuf::from),
        has_animated_preview: row.get::<_, i32>(8)? != 0,
        thumb_static_path: row.get::<_, Option<String>>(9)?.map(PathBuf::from),
        thumb_hover_path: row.get::<_, Option<String>>(10)?.map(PathBuf::from),
        tags,
        content_rating: row.get(12)?,
        file_size_bytes: row.get::<_, i64>(13)?.max(0) as u64,
        mtime_secs: row.get(14)?,
        is_favorite: row.get::<_, i32>(15)? != 0,
        dominant_color: row.get::<_, Option<i64>>(16)?.map(|v| v as u32),
    })
}

fn entry_rating_kind(entry: &CatalogEntry) -> AgeRatingFilter {
    if let Some(r) = &entry.content_rating {
        let lower = r.trim().to_ascii_lowercase();
        if lower == "mature" || lower == "nsfw" {
            return AgeRatingFilter::Mature;
        }
        if lower == "questionable" {
            return AgeRatingFilter::Questionable;
        }
    }
    for t in &entry.tags {
        let lower = t.trim().to_ascii_lowercase();
        if lower == "mature" || lower == "nsfw" {
            return AgeRatingFilter::Mature;
        }
        if lower == "questionable" {
            return AgeRatingFilter::Questionable;
        }
    }
    AgeRatingFilter::Everyone
}

fn tag_matches_entry(entry: &CatalogEntry, req: &str) -> bool {
    let needle = req.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return true;
    }
    let aliases: &[&str] = match needle.as_str() {
        "4k" | "3840 x 2160" => &["4k", "3840", "2160"],
        "1440p" | "2560 x 1440" => &["1440", "2560", "2k"],
        "1080p" | "1920 x 1080" => &["1080", "1920", "full hd"],
        "ultrawide" => &["ultrawide", "3440", "2560 x 1080"],
        _ => &[],
    };

    let check_haystack = |hay: &str| {
        let low = hay.to_ascii_lowercase();
        if low.contains(&needle) {
            return true;
        }
        aliases.iter().any(|a| low.contains(a))
    };

    entry.tags.iter().any(|t| check_haystack(t))
        || (!aliases.is_empty()
            && (check_haystack(&entry.title) || check_haystack(&entry.description)))
}

fn matches_extra_filters(entry: &CatalogEntry, filter: &CatalogFilter) -> bool {
    match filter.age_rating {
        AgeRatingFilter::All => {}
        AgeRatingFilter::Everyone => {
            if entry_rating_kind(entry) != AgeRatingFilter::Everyone {
                return false;
            }
        }
        AgeRatingFilter::Questionable => {
            if entry_rating_kind(entry) != AgeRatingFilter::Questionable {
                return false;
            }
        }
        AgeRatingFilter::Mature => {
            if entry_rating_kind(entry) != AgeRatingFilter::Mature {
                return false;
            }
        }
    }
    filter
        .required_tags
        .iter()
        .all(|req| tag_matches_entry(entry, req))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqlite_wal_sync_query_and_prune() {
        let tmp = std::env::temp_dir().join(format!("vitrail-cat-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let db = tmp.join("catalog.db");
        let thumbs = tmp.join("thumbs");
        let mut cat = Catalog::open(db, thumbs).expect("open catalog");

        let items = vec![
            DiscoveredWallpaper {
                id: "steam:1001".to_string(),
                workshop_id: Some("1001".to_string()),
                title: "Neon City 4K".to_string(),
                description: "Cyberpunk loop".to_string(),
                wallpaper_type: WorkshopWallpaperType::Video,
                root_dir: tmp.join("1001"),
                entry_path: tmp.join("1001/neon.mp4"),
                preview_path: None,
                has_animated_preview: false,
                tags: vec!["Cyberpunk".to_string()],
                content_rating: Some("Everyone".to_string()),
                file_size_bytes: 50_000_000,
                mtime_secs: 100,
            },
            DiscoveredWallpaper {
                id: "steam:1002".to_string(),
                workshop_id: Some("1002".to_string()),
                title: "Forest Scene".to_string(),
                description: "2D scene".to_string(),
                wallpaper_type: WorkshopWallpaperType::Scene,
                root_dir: tmp.join("1002"),
                entry_path: tmp.join("1002/scene.json"),
                preview_path: None,
                has_animated_preview: false,
                tags: vec!["Nature".to_string()],
                content_rating: None,
                file_size_bytes: 5_000_000,
                mtime_secs: 200,
            },
        ];

        let s1 = cat.sync_discovered(&items).unwrap();
        assert_eq!(s1.upserted, 2);
        assert_eq!(s1.videos, 1);
        assert_eq!(s1.scenes, 1);

        let vids = cat
            .query(&CatalogFilter {
                search: "neon".to_string(),
                wallpaper_type: Some(WorkshopWallpaperType::Video),
                favorites_only: false,
                sort: CatalogSort::TitleAsc,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(vids.len(), 1);
        assert_eq!(vids[0].id, "steam:1001");
        assert!(!vids[0].is_favorite);

        assert!(cat.set_favorite("steam:1001", true).unwrap());
        let favs = cat
            .query(&CatalogFilter {
                favorites_only: true,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(favs.len(), 1);
        assert!(favs[0].is_favorite);

        let by_wid = cat.get_by_id_or_workshop("1001").unwrap().unwrap();
        assert_eq!(by_wid.title, "Neon City 4K");

        // Prune removed item
        let s2 = cat.sync_discovered(&items[..1]).unwrap();
        assert_eq!(s2.removed, 1);
        assert!(cat.get_by_id_or_workshop("1002").unwrap().is_none());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn upsert_workshop_dir_indexes_single_item_with_static_thumb() {
        let tmp = std::env::temp_dir().join(format!("vitrail-upsert-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let db = tmp.join("catalog.db");
        let thumbs = tmp.join("thumbs");
        let item_dir = tmp.join("workshop/431960/888123");
        std::fs::create_dir_all(&item_dir).unwrap();
        std::fs::write(
            item_dir.join("project.json"),
            r#"{"title":"Downloaded Scene","file":"scene.json","preview":"preview.png","type":"scene","tags":["Anime"]}"#,
        )
        .unwrap();
        std::fs::write(item_dir.join("scene.json"), b"{}").unwrap();
        let img = image::RgbImage::from_pixel(16, 16, image::Rgb([40, 180, 240]));
        img.save(item_dir.join("preview.png")).unwrap();

        let mut cat = Catalog::open(db, thumbs).expect("open catalog");
        let entry = cat
            .upsert_workshop_dir(&item_dir)
            .expect("upsert")
            .expect("entry returned");
        assert_eq!(entry.workshop_id.as_deref(), Some("888123"));
        assert_eq!(entry.title, "Downloaded Scene");
        assert_eq!(entry.wallpaper_type, WorkshopWallpaperType::Scene);
        assert!(
            entry
                .thumb_static_path
                .as_deref()
                .is_some_and(|p| p.is_file())
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn query_filters_by_required_tags_and_age_rating() {
        let tmp = std::env::temp_dir().join(format!("vitrail-tags-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let db = tmp.join("catalog.db");
        let thumbs = tmp.join("thumbs");
        let mut cat = Catalog::open(db, thumbs).unwrap();

        let items = vec![
            DiscoveredWallpaper {
                id: "steam:2001".to_string(),
                workshop_id: Some("2001".to_string()),
                title: "Cyberpunk Rain 3840x2160".to_string(),
                description: "Audio responsive skyline".to_string(),
                wallpaper_type: WorkshopWallpaperType::Scene,
                root_dir: tmp.join("2001"),
                entry_path: tmp.join("2001/scene.json"),
                preview_path: None,
                has_animated_preview: false,
                tags: vec!["Cyberpunk".to_string(), "Audio Responsive".to_string()],
                content_rating: Some("Everyone".to_string()),
                file_size_bytes: 1_000_000,
                mtime_secs: 100,
            },
            DiscoveredWallpaper {
                id: "steam:2002".to_string(),
                workshop_id: Some("2002".to_string()),
                title: "Dark Fantasy".to_string(),
                description: String::new(),
                wallpaper_type: WorkshopWallpaperType::Scene,
                root_dir: tmp.join("2002"),
                entry_path: tmp.join("2002/scene.json"),
                preview_path: None,
                has_animated_preview: false,
                tags: vec!["Fantasy".to_string(), "Mature".to_string()],
                content_rating: Some("Mature".to_string()),
                file_size_bytes: 2_000_000,
                mtime_secs: 200,
            },
        ];

        cat.sync_discovered(&items).unwrap();

        let res_4k = cat
            .query(&CatalogFilter {
                required_tags: vec!["4K".to_string(), "Cyberpunk".to_string()],
                age_rating: AgeRatingFilter::Everyone,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res_4k.len(), 1);
        assert_eq!(res_4k[0].id, "steam:2001");

        let mature_only = cat
            .query(&CatalogFilter {
                age_rating: AgeRatingFilter::Mature,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(mature_only.len(), 1);
        assert_eq!(mature_only[0].id, "steam:2002");

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
