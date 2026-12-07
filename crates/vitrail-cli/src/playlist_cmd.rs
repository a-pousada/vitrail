use anyhow::{Result, bail};
use clap::Subcommand;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use vitrail_catalog::{Catalog, CatalogEntry, CatalogFilter, CatalogSort, WallpaperOrientation};
use vitrail_proto::{
    ActiveConfig, OutputAssignment, OutputPlaylist, OutputTarget, PlaylistFilterRule, PlaylistItem,
    PlaylistOrder, PlaylistTrigger, Request, Response, VideoFitMode, WallpaperSpec,
    default_config_path, send_request,
};
use vitrail_steam::WorkshopWallpaperType;

#[derive(Debug, Subcommand)]
pub enum PlaylistCommand {
    /// Show active playlist status per monitor from vitraild.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Create or update a tag/orientation-filtered playlist for a monitor.
    Create {
        #[arg(long)]
        output: String,
        #[arg(long)]
        name: String,
        /// Any matching tag (OR; repeatable), e.g. --any-tag 3440x1440 --any-tag 4K.
        #[arg(long)]
        any_tag: Vec<String>,
        /// Required tag (AND; repeatable).
        #[arg(long)]
        tag: Vec<String>,
        /// Excluded tag (NOT; repeatable).
        #[arg(long)]
        exclude_tag: Vec<String>,
        /// Orientation filter (OR; repeatable): ultrawide, landscape, portrait, square.
        #[arg(long)]
        orientation: Vec<String>,
        #[arg(long)]
        favorites: bool,
        /// Wallpaper type: all, video, scene, web.
        #[arg(long)]
        r#type: Option<String>,
        /// Order: sequential or shuffle.
        #[arg(long, default_value = "sequential")]
        order: String,
        /// Rotation interval in seconds (minimum 10).
        #[arg(long, default_value_t = 900)]
        interval: u64,
        /// Sync group name (outputs in the same group advance on the exact same tick).
        #[arg(long)]
        sync_group: Option<String>,
        #[arg(long)]
        fit: Option<VideoFitMode>,
        /// Apply once on login/startup instead of rotating on a timer.
        #[arg(long)]
        on_login: bool,
    },
    /// One-command dual-monitor setup: Ultrawide + 4K/2K on DP-2 & Portrait/Mobile on DP-1, synchronized.
    PresetDual {
        #[arg(long, default_value = "DP-2")]
        ultrawide_output: String,
        #[arg(long, default_value = "DP-1")]
        portrait_output: String,
        #[arg(long, default_value_t = 900)]
        interval: u64,
        #[arg(long, default_value = "shuffle")]
        order: String,
        #[arg(long, default_value = "default")]
        sync_group: String,
        #[arg(long, default_value = "cover")]
        fit: VideoFitMode,
    },
    /// Re-resolve saved playlist filter rules against the local catalog.
    Refresh {
        #[arg(long, default_value = "all")]
        output: String,
    },
    /// Advance to the next wallpaper in the playlist.
    Next {
        #[arg(long, default_value = "all")]
        output: String,
    },
    /// Go back to the previous wallpaper in the playlist.
    Prev {
        #[arg(long, default_value = "all")]
        output: String,
    },
    /// Pause playlist rotation on one or all outputs.
    Pause {
        #[arg(long, default_value = "all")]
        output: String,
    },
    /// Resume playlist rotation on one or all outputs.
    Resume {
        #[arg(long, default_value = "all")]
        output: String,
    },
    /// Remove a playlist from a monitor.
    Remove {
        #[arg(long)]
        output: String,
    },
}

fn parse_target(output: &str) -> OutputTarget {
    if output.eq_ignore_ascii_case("all") {
        OutputTarget::All
    } else {
        OutputTarget::Output(output.to_string())
    }
}

pub fn entry_to_playlist_item(entry: &CatalogEntry, fit: VideoFitMode) -> Option<PlaylistItem> {
    let wallpaper = match entry.wallpaper_type {
        WorkshopWallpaperType::Video => {
            if !entry.entry_path.is_file() {
                return None;
            }
            WallpaperSpec::Video {
                path: entry.entry_path.clone(),
                fit,
                align_x: 0.5,
                align_y: 0.5,
                speed: 1.0,
                muted: true,
                volume: 0.7,
            }
        }
        WorkshopWallpaperType::Scene => WallpaperSpec::Scene {
            path: entry.root_dir.clone(),
            fit,
            align_x: 0.5,
            align_y: 0.5,
            properties: BTreeMap::new(),
            muted: true,
            volume: 0.7,
        },
        WorkshopWallpaperType::Web => {
            let entry_html = entry
                .entry_path
                .strip_prefix(&entry.root_dir)
                .map(PathBuf::from)
                .unwrap_or_else(|_| entry.entry_path.clone());
            WallpaperSpec::Web {
                path: entry.root_dir.clone(),
                entry_html,
                fit,
                properties: BTreeMap::new(),
                muted: false,
                volume: 0.7,
            }
        }
        _ => return None,
    };

    Some(PlaylistItem {
        id: entry.id.clone(),
        title: entry.title.clone(),
        assignment: OutputAssignment {
            wallpaper,
            ..Default::default()
        }
        .sanitized(),
    })
}

pub fn resolve_rule_items(
    catalog: &Catalog,
    rule: &PlaylistFilterRule,
    fit: VideoFitMode,
) -> Result<Vec<PlaylistItem>> {
    let wallpaper_type = match rule.wallpaper_type.as_deref() {
        None | Some("all") => None,
        Some("video") => Some(WorkshopWallpaperType::Video),
        Some("scene") => Some(WorkshopWallpaperType::Scene),
        Some("web") => Some(WorkshopWallpaperType::Web),
        Some(other) => bail!("unsupported wallpaper_type `{other}` in playlist rule"),
    };
    let mut orientations = Vec::new();
    for o in &rule.orientations {
        if let Some(parsed) = WallpaperOrientation::from_str_opt(o) {
            orientations.push(parsed);
        }
    }
    let entries = catalog.query(&CatalogFilter {
        wallpaper_type,
        favorites_only: rule.favorites_only,
        sort: CatalogSort::TitleAsc,
        required_tags: rule.required_tags.clone(),
        any_tags: rule.any_tags.clone(),
        excluded_tags: rule.excluded_tags.clone(),
        orientations,
        ..Default::default()
    })?;
    Ok(entries
        .iter()
        .filter_map(|e| entry_to_playlist_item(e, fit))
        .collect())
}

pub fn handle_playlist_command(socket: &Path, action: PlaylistCommand) -> Result<()> {
    match action {
        PlaylistCommand::Status { json } => {
            let resp = send_request(socket, &Request::GetStatus)?;
            let Response::Status(st) = resp else {
                bail!("unexpected response: {resp:?}");
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&st.playlists)?);
            } else if st.playlists.outputs.is_empty() {
                println!("No playlists configured.");
            } else {
                for p in &st.playlists.outputs {
                    let next = p
                        .next_change_in_secs
                        .map(|s| format!("{s}s"))
                        .unwrap_or_else(|| "-".to_string());
                    let sync = p.sync_group.as_deref().unwrap_or("independent");
                    let state = if !p.enabled {
                        "disabled"
                    } else if p.paused {
                        "paused"
                    } else {
                        "active"
                    };
                    println!(
                        "{} ({}) [{} | {} | sync={}] {}/{} next={} | {}",
                        p.output,
                        p.name,
                        state,
                        p.order,
                        sync,
                        if p.total_items == 0 {
                            0
                        } else {
                            p.current_index + 1
                        },
                        p.total_items,
                        next,
                        p.current_title.as_deref().unwrap_or("-")
                    );
                }
            }
        }
        PlaylistCommand::Create {
            output,
            name,
            any_tag,
            tag,
            exclude_tag,
            orientation,
            favorites,
            r#type,
            order,
            interval,
            sync_group,
            fit,
            on_login,
        } => {
            let parsed_order = PlaylistOrder::from_str(&order).map_err(anyhow::Error::msg)?;
            let fit_mode = fit.unwrap_or(VideoFitMode::Cover);
            let rule = PlaylistFilterRule {
                any_tags: any_tag,
                required_tags: tag,
                excluded_tags: exclude_tag,
                orientations: orientation,
                favorites_only: favorites,
                wallpaper_type: r#type,
            };
            let catalog = super::open_catalog(None, None)?;
            let items = resolve_rule_items(&catalog, &rule, fit_mode)?;
            if items.is_empty() {
                bail!("no local wallpapers matched the specified playlist rules");
            }

            let mut cfg = ActiveConfig::load_or_default(&default_config_path())?;
            let trigger = if on_login {
                PlaylistTrigger::OnLogin
            } else {
                PlaylistTrigger::Timer {
                    interval_secs: interval.max(10),
                }
            };
            let count = items.len();
            cfg.playlists.per_output.insert(
                output.clone(),
                OutputPlaylist {
                    name: name.clone(),
                    enabled: true,
                    paused: false,
                    order: parsed_order,
                    trigger,
                    sync_group,
                    fit_override: fit,
                    rule: Some(rule),
                    items,
                },
            );
            match send_request(
                socket,
                &Request::SetPlaylists {
                    playlists: cfg.playlists,
                },
            )? {
                Response::Ack => {
                    println!("Saved playlist '{name}' for {output} ({count} matching wallpapers)")
                }
                Response::Error { message } => bail!("{message}"),
                other => bail!("unexpected response: {other:?}"),
            }
        }
        PlaylistCommand::PresetDual {
            ultrawide_output,
            portrait_output,
            interval,
            order,
            sync_group,
            fit,
        } => {
            let parsed_order = PlaylistOrder::from_str(&order).map_err(anyhow::Error::msg)?;
            let catalog = super::open_catalog(None, None)?;

            let uw_rule = PlaylistFilterRule {
                any_tags: vec![
                    "3440 x 1440".to_string(),
                    "Ultrawide".to_string(),
                    "3840 x 2160".to_string(),
                    "2560 x 1440".to_string(),
                ],
                excluded_tags: vec!["Portrait".to_string(), "Mobile".to_string()],
                ..Default::default()
            };
            let pt_rule = PlaylistFilterRule {
                any_tags: vec![
                    "Portrait".to_string(),
                    "Mobile".to_string(),
                    "1080 x 1920".to_string(),
                    "1440 x 2560".to_string(),
                ],
                orientations: vec!["portrait".to_string()],
                ..Default::default()
            };

            let uw_items = resolve_rule_items(&catalog, &uw_rule, fit)?;
            let pt_items = resolve_rule_items(&catalog, &pt_rule, fit)?;

            let mut cfg = ActiveConfig::load_or_default(&default_config_path())?;
            cfg.playlists.sync_interval_secs = interval.max(10);

            let uw_count = uw_items.len();
            let pt_count = pt_items.len();

            cfg.playlists.per_output.insert(
                ultrawide_output.clone(),
                OutputPlaylist {
                    name: "Ultrawide + 4K/2K".to_string(),
                    enabled: !uw_items.is_empty(),
                    paused: false,
                    order: parsed_order,
                    trigger: PlaylistTrigger::Timer {
                        interval_secs: interval.max(10),
                    },
                    sync_group: Some(sync_group.clone()),
                    fit_override: Some(fit),
                    rule: Some(uw_rule),
                    items: uw_items,
                },
            );
            cfg.playlists.per_output.insert(
                portrait_output.clone(),
                OutputPlaylist {
                    name: "Portrait / Mobile".to_string(),
                    enabled: !pt_items.is_empty(),
                    paused: false,
                    order: parsed_order,
                    trigger: PlaylistTrigger::Timer {
                        interval_secs: interval.max(10),
                    },
                    sync_group: Some(sync_group.clone()),
                    fit_override: Some(fit),
                    rule: Some(pt_rule),
                    items: pt_items,
                },
            );

            match send_request(
                socket,
                &Request::SetPlaylists {
                    playlists: cfg.playlists,
                },
            )? {
                Response::Ack => println!(
                    "Dual-monitor synced playlist configured (group={sync_group}, interval={}s):\n  {ultrawide_output}: {uw_count} wallpapers\n  {portrait_output}: {pt_count} wallpapers",
                    interval.max(10)
                ),
                Response::Error { message } => bail!("{message}"),
                other => bail!("unexpected response: {other:?}"),
            }
        }
        PlaylistCommand::Refresh { output } => {
            let mut cfg = ActiveConfig::load_or_default(&default_config_path())?;
            let catalog = super::open_catalog(None, None)?;
            let mut refreshed = 0usize;
            for (out_name, pl) in &mut cfg.playlists.per_output {
                let matches = output.eq_ignore_ascii_case("all") || out_name == &output;
                if matches && let Some(rule) = &pl.rule {
                    let fit = pl.fit_override.unwrap_or(VideoFitMode::Cover);
                    pl.items = resolve_rule_items(&catalog, rule, fit)?;
                    refreshed += 1;
                }
            }
            match send_request(
                socket,
                &Request::SetPlaylists {
                    playlists: cfg.playlists,
                },
            )? {
                Response::Ack => println!("Refreshed {refreshed} playlist(s) from local catalog"),
                Response::Error { message } => bail!("{message}"),
                other => bail!("unexpected response: {other:?}"),
            }
        }
        PlaylistCommand::Next { output } => {
            match send_request(
                socket,
                &Request::PlaylistNext {
                    target: parse_target(&output),
                },
            )? {
                Response::Ack => println!("Advanced playlist on {output}"),
                Response::Error { message } => bail!("{message}"),
                other => bail!("unexpected response: {other:?}"),
            }
        }
        PlaylistCommand::Prev { output } => {
            match send_request(
                socket,
                &Request::PlaylistPrev {
                    target: parse_target(&output),
                },
            )? {
                Response::Ack => println!("Reverted playlist on {output}"),
                Response::Error { message } => bail!("{message}"),
                other => bail!("unexpected response: {other:?}"),
            }
        }
        PlaylistCommand::Pause { output } => {
            match send_request(
                socket,
                &Request::PlaylistSetPaused {
                    target: parse_target(&output),
                    paused: true,
                },
            )? {
                Response::Ack => println!("Paused playlist on {output}"),
                Response::Error { message } => bail!("{message}"),
                other => bail!("unexpected response: {other:?}"),
            }
        }
        PlaylistCommand::Resume { output } => {
            match send_request(
                socket,
                &Request::PlaylistSetPaused {
                    target: parse_target(&output),
                    paused: false,
                },
            )? {
                Response::Ack => println!("Resumed playlist on {output}"),
                Response::Error { message } => bail!("{message}"),
                other => bail!("unexpected response: {other:?}"),
            }
        }
        PlaylistCommand::Remove { output } => {
            let mut cfg = ActiveConfig::load_or_default(&default_config_path())?;
            if cfg.playlists.per_output.remove(&output).is_none() {
                bail!("no playlist configured for output `{output}`");
            }
            match send_request(
                socket,
                &Request::SetPlaylists {
                    playlists: cfg.playlists,
                },
            )? {
                Response::Ack => println!("Removed playlist for {output}"),
                Response::Error { message } => bail!("{message}"),
                other => bail!("unexpected response: {other:?}"),
            }
        }
    }
    Ok(())
}
