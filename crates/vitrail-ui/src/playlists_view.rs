use crate::app::VitrailApp;
use crate::components::primitives::{self, ButtonSize, ButtonVariant, IconButton, VitrailButton};
use crate::ipc_client::send_command_async;
use crate::theme;
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::StyledExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use vitrail_catalog::{Catalog, CatalogEntry, CatalogFilter, CatalogSort, WallpaperOrientation};
use vitrail_proto::{
    OutputAssignment, OutputPlaylist, OutputTarget, PlaylistFilterRule, PlaylistItem,
    PlaylistOrder, PlaylistTrigger, Request, VideoFitMode, WallpaperSpec,
};
use vitrail_steam::WorkshopWallpaperType;

const PLAYLIST_TAG_CHIPS: &[&str] = &[
    "3440 x 1440",
    "Ultrawide",
    "3840 x 2160",
    "2560 x 1440",
    "1920 x 1080",
    "Portrait",
    "Mobile",
];

const INTERVAL_PRESETS: &[(u64, &str)] = &[
    (60, "1m"),
    (300, "5m"),
    (900, "15m"),
    (1800, "30m"),
    (3600, "1h"),
];

fn entry_to_playlist_item(entry: &CatalogEntry, fit: VideoFitMode) -> Option<PlaylistItem> {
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

fn resolve_playlist_items(catalog: &Catalog, pl: &OutputPlaylist) -> Vec<PlaylistItem> {
    let Some(rule) = &pl.rule else {
        return pl.items.clone();
    };
    let fit = pl.fit_override.unwrap_or(VideoFitMode::Cover);
    let orientations = rule
        .orientations
        .iter()
        .filter_map(|o| WallpaperOrientation::from_str_opt(o))
        .collect();
    let entries = catalog
        .query(&CatalogFilter {
            favorites_only: rule.favorites_only,
            sort: CatalogSort::TitleAsc,
            required_tags: rule.required_tags.clone(),
            any_tags: rule.any_tags.clone(),
            excluded_tags: rule.excluded_tags.clone(),
            orientations,
            ..Default::default()
        })
        .unwrap_or_default();
    entries
        .iter()
        .filter_map(|e| entry_to_playlist_item(e, fit))
        .collect()
}

fn format_countdown(secs: u64) -> String {
    if secs >= 60 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

fn chip_button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id.into())
        .h(px(26.0))
        .px_2p5()
        .rounded(px(theme::RADIUS_SM))
        .h_flex()
        .items_center()
        .text_size(px(theme::FONT_CAPTION))
        .cursor_pointer()
        .when(active, |d| {
            d.bg(theme::tint_bg(theme::accent_cobalt()))
                .border_1()
                .border_color(theme::tint_border(theme::accent_cobalt()))
                .font_medium()
                .text_color(theme::text_primary())
        })
        .when(!active, |d| {
            d.bg(theme::bg_elevated())
                .border_1()
                .border_color(theme::border_subtle())
                .text_color(theme::text_secondary())
                .hover(|s| s.bg(theme::bg_hover()).text_color(theme::text_primary()))
        })
        .on_click(on_click)
        .child(label.into())
}

impl VitrailApp {
    pub(crate) fn push_playlists(&mut self, cx: &mut Context<Self>) {
        let mut cfg = self.playlist_config.clone().sanitized();
        let socket = self.socket_path.clone();
        self._playlist_task = Some(cx.spawn(async move |this, cx| {
            let resolved = smol::unblock(move || {
                let catalog = Catalog::open_default()?;
                let mut counts = Vec::new();
                for (out, pl) in &mut cfg.per_output {
                    if pl.rule.is_some() {
                        pl.items = resolve_playlist_items(&catalog, pl);
                    }
                    counts.push(format!("{}: {}", out, pl.items.len()));
                }
                anyhow::Ok((cfg, counts))
            })
            .await;

            match resolved {
                Ok((resolved_cfg, counts)) => {
                    send_command_async(
                        socket,
                        Request::SetPlaylists {
                            playlists: resolved_cfg.clone(),
                        },
                    );
                    let _ = this.update(cx, |app, cx| {
                        app.playlist_config = resolved_cfg;
                        app.info_notice =
                            Some(format!("Playlists applied ({})", counts.join(" · ")));
                        cx.notify();
                    });
                }
                Err(err) => {
                    let _ = this.update(cx, |app, cx| {
                        app.info_notice = Some(format!("Playlist resolve failed: {err}"));
                        cx.notify();
                    });
                }
            }
        }));
    }

    pub(crate) fn apply_dual_monitor_preset(&mut self, cx: &mut Context<Self>) {
        let mut uw_out = "DP-2".to_string();
        let mut pt_out = "DP-1".to_string();
        if let Some(st) = &self.status {
            for o in &st.outputs {
                if o.logical_size[1] > o.logical_size[0] {
                    pt_out = o.name.clone();
                } else if (o.logical_size[0] as f32 / o.logical_size[1].max(1) as f32) >= 2.0 {
                    uw_out = o.name.clone();
                }
            }
        }

        let interval = self.playlist_config.sync_interval_secs.max(10);
        self.playlist_config.per_output.insert(
            uw_out,
            OutputPlaylist {
                name: "Ultrawide + 4K/2K".to_string(),
                enabled: true,
                paused: false,
                order: PlaylistOrder::Shuffle,
                trigger: PlaylistTrigger::Timer {
                    interval_secs: interval,
                },
                sync_group: Some("default".to_string()),
                fit_override: Some(VideoFitMode::Cover),
                rule: Some(PlaylistFilterRule {
                    any_tags: vec![
                        "3440 x 1440".to_string(),
                        "Ultrawide".to_string(),
                        "3840 x 2160".to_string(),
                        "2560 x 1440".to_string(),
                    ],
                    excluded_tags: vec!["Portrait".to_string(), "Mobile".to_string()],
                    ..Default::default()
                }),
                items: Vec::new(),
            },
        );
        self.playlist_config.per_output.insert(
            pt_out,
            OutputPlaylist {
                name: "Portrait / Mobile".to_string(),
                enabled: true,
                paused: false,
                order: PlaylistOrder::Shuffle,
                trigger: PlaylistTrigger::Timer {
                    interval_secs: interval,
                },
                sync_group: Some("default".to_string()),
                fit_override: Some(VideoFitMode::Cover),
                rule: Some(PlaylistFilterRule {
                    any_tags: vec![
                        "Portrait".to_string(),
                        "Mobile".to_string(),
                        "1080 x 1920".to_string(),
                        "1440 x 2560".to_string(),
                    ],
                    orientations: vec!["portrait".to_string()],
                    ..Default::default()
                }),
                items: Vec::new(),
            },
        );
        self.push_playlists(cx);
    }

    fn ensure_output_playlist_mut(&mut self, output: &str) -> &mut OutputPlaylist {
        let interval = self.playlist_config.sync_interval_secs.max(10);
        self.playlist_config
            .per_output
            .entry(output.to_string())
            .or_insert_with(|| OutputPlaylist {
                name: format!("{output} Playlist"),
                enabled: false,
                paused: false,
                order: PlaylistOrder::Shuffle,
                trigger: PlaylistTrigger::Timer {
                    interval_secs: interval,
                },
                sync_group: Some("default".to_string()),
                fit_override: Some(VideoFitMode::Cover),
                rule: Some(PlaylistFilterRule::default()),
                items: Vec::new(),
            })
    }
}

pub fn render_playlists_tab(
    app: &VitrailApp,
    cx: &mut Context<VitrailApp>,
) -> impl IntoElement + use<> {
    let mut output_names: BTreeSet<String> =
        app.playlist_config.per_output.keys().cloned().collect();
    if let Some(st) = &app.status {
        for o in &st.outputs {
            output_names.insert(o.name.clone());
        }
    }
    if output_names.is_empty() {
        output_names.insert("DP-2".to_string());
        output_names.insert("DP-1".to_string());
    }

    let sync_interval = app.playlist_config.sync_interval_secs;
    let any_paused = app
        .status
        .as_ref()
        .is_some_and(|s| s.playlists.outputs.iter().any(|o| o.enabled && o.paused));

    let sync_bar = div()
        .v_flex()
        .gap_3()
        .p_4()
        .rounded(px(theme::RADIUS_CARD))
        .bg(theme::bg_rail())
        .border_1()
        .border_color(theme::border_subtle())
        .child(
            div()
                .h_flex()
                .items_center()
                .justify_between()
                .flex_wrap()
                .gap_3()
                .child(
                    div()
                        .v_flex()
                        .gap_1()
                        .child(
                            div()
                                .text_lg()
                                .font_semibold()
                                .text_color(theme::text_primary())
                                .child("Synchronized Playlists"),
                        )
                        .child(
                            div()
                                .text_size(px(theme::FONT_CAPTION))
                                .text_color(theme::text_secondary())
                                .child("Separate wallpapers by resolution/tags per monitor and advance outputs in sync."),
                        ),
                )
                .child(
                    div()
                        .h_flex()
                        .items_center()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            VitrailButton::new("pl-preset-dual", "Dual-Monitor Preset (DP-2 + DP-1)")
                                .variant(ButtonVariant::Primary)
                                .size(ButtonSize::Sm)
                                .icon(LucideIcon::Sparkles)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.apply_dual_monitor_preset(cx);
                                })),
                        )
                        .child(
                            IconButton::new("pl-sync-prev", LucideIcon::ChevronLeft, "Previous (All Synced)")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    send_command_async(
                                        this.socket_path.clone(),
                                        Request::PlaylistPrev {
                                            target: OutputTarget::All,
                                        },
                                    );
                                    cx.notify();
                                })),
                        )
                        .child(
                            IconButton::new("pl-sync-next", LucideIcon::ChevronRight, "Next (All Synced)")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    send_command_async(
                                        this.socket_path.clone(),
                                        Request::PlaylistNext {
                                            target: OutputTarget::All,
                                        },
                                    );
                                    cx.notify();
                                })),
                        )
                        .child(
                            VitrailButton::new(
                                "pl-sync-pause",
                                if any_paused { "Resume All" } else { "Pause All" },
                            )
                            .variant(ButtonVariant::Secondary)
                            .size(ButtonSize::Sm)
                            .icon(if any_paused {
                                LucideIcon::Play
                            } else {
                                LucideIcon::Pause
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                send_command_async(
                                    this.socket_path.clone(),
                                    Request::PlaylistSetPaused {
                                        target: OutputTarget::All,
                                        paused: !any_paused,
                                    },
                                );
                                cx.notify();
                            })),
                        )
                        .child(
                            VitrailButton::new("pl-refresh-all", "Apply & Refresh")
                                .variant(ButtonVariant::Secondary)
                                .size(ButtonSize::Sm)
                                .icon(LucideIcon::RefreshCw)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.push_playlists(cx);
                                })),
                        ),
                ),
        )
        .child(
            div()
                .h_flex()
                .items_center()
                .gap_2()
                .flex_wrap()
                .child(
                    div()
                        .text_size(px(theme::FONT_CAPTION))
                        .font_medium()
                        .text_color(theme::text_muted())
                        .child("Sync Timer:"),
                )
                .children(INTERVAL_PRESETS.iter().map(|&(secs, label)| {
                    let active = sync_interval == secs;
                    chip_button(
                        format!("pl-sync-int-{secs}"),
                        label,
                        active,
                        cx.listener(move |this, _, _, cx| {
                            this.playlist_config.sync_interval_secs = secs;
                            for pl in this.playlist_config.per_output.values_mut() {
                                if pl.sync_group.is_some()
                                    && matches!(pl.trigger, PlaylistTrigger::Timer { .. })
                                {
                                    pl.trigger = PlaylistTrigger::Timer {
                                        interval_secs: secs,
                                    };
                                }
                            }
                            this.push_playlists(cx);
                        }),
                    )
                })),
        );

    let cards = output_names.into_iter().map(|out_name| {
        let pl = app
            .playlist_config
            .per_output
            .get(&out_name)
            .cloned()
            .unwrap_or_else(|| OutputPlaylist {
                name: format!("{out_name} Playlist"),
                ..Default::default()
            });
        let runtime = app
            .status
            .as_ref()
            .and_then(|s| s.playlists.outputs.iter().find(|o| o.output == out_name));
        let dim_label = app
            .status
            .as_ref()
            .and_then(|s| s.outputs.iter().find(|o| o.name == out_name))
            .map(|o| format!("{}x{}", o.logical_size[0], o.logical_size[1]))
            .unwrap_or_else(|| "Output".to_string());

        let (status_badge_text, status_color) = match runtime {
            Some(r) if r.enabled && !r.paused => (
                format!(
                    "Active {}/{} · next {}",
                    if r.total_items == 0 {
                        0
                    } else {
                        r.current_index + 1
                    },
                    r.total_items,
                    r.next_change_in_secs
                        .map(format_countdown)
                        .unwrap_or_else(|| "-".to_string())
                ),
                theme::status_ok(),
            ),
            Some(r) if r.enabled && r.paused => (
                format!("Paused ({} items)", r.total_items),
                theme::status_warn(),
            ),
            _ => ("Disabled".to_string(), theme::text_muted()),
        };

        let current_title = runtime
            .and_then(|r| r.current_title.clone())
            .unwrap_or_else(|| "No active item".to_string());

        let any_tags = pl
            .rule
            .as_ref()
            .map(|r| r.any_tags.clone())
            .unwrap_or_default();
        let orientations = pl
            .rule
            .as_ref()
            .map(|r| r.orientations.clone())
            .unwrap_or_default();

        let out_toggle = out_name.clone();
        let out_sync = out_name.clone();
        let out_seq = out_name.clone();
        let out_shuf = out_name.clone();
        let out_timer = out_name.clone();
        let out_login = out_name.clone();
        let out_prev = out_name.clone();
        let out_next = out_name.clone();
        let out_apply = out_name.clone();

        div()
            .v_flex()
            .gap_3()
            .p_4()
            .rounded(px(theme::RADIUS_CARD))
            .bg(theme::bg_rail())
            .border_1()
            .border_color(theme::border_subtle())
            .child(
                div()
                    .h_flex()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        div()
                            .h_flex()
                            .items_center()
                            .gap_2()
                            .child(theme::lucide(
                                LucideIcon::Monitor,
                                theme::ICON_MD,
                                theme::accent_cobalt(),
                            ))
                            .child(
                                div()
                                    .text_base()
                                    .font_semibold()
                                    .text_color(theme::text_primary())
                                    .child(format!("{out_name} · {}", pl.name)),
                            )
                            .child(primitives::status_indicator(
                                theme::accent_cobalt(),
                                dim_label,
                            ))
                            .child(primitives::status_indicator(
                                status_color,
                                status_badge_text,
                            )),
                    )
                    .child(
                        div()
                            .h_flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                IconButton::new(
                                    format!("pl-{out_name}-prev"),
                                    LucideIcon::ChevronLeft,
                                    "Previous",
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        send_command_async(
                                            this.socket_path.clone(),
                                            Request::PlaylistPrev {
                                                target: OutputTarget::Output(out_prev.clone()),
                                            },
                                        );
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                IconButton::new(
                                    format!("pl-{out_name}-next"),
                                    LucideIcon::ChevronRight,
                                    "Next",
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        send_command_async(
                                            this.socket_path.clone(),
                                            Request::PlaylistNext {
                                                target: OutputTarget::Output(out_next.clone()),
                                            },
                                        );
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                VitrailButton::new(
                                    format!("pl-{out_name}-enable"),
                                    if pl.enabled { "Enabled" } else { "Enable" },
                                )
                                .variant(if pl.enabled {
                                    ButtonVariant::Primary
                                } else {
                                    ButtonVariant::Secondary
                                })
                                .size(ButtonSize::Sm)
                                .icon(LucideIcon::Check)
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        let entry = this.ensure_output_playlist_mut(&out_toggle);
                                        entry.enabled = !entry.enabled;
                                        this.push_playlists(cx);
                                    },
                                )),
                            ),
                    ),
            )
            .child(
                div()
                    .text_size(px(theme::FONT_CAPTION))
                    .text_color(theme::text_secondary())
                    .child(format!("Current: {current_title}")),
            )
            .child(
                div()
                    .h_flex()
                    .items_center()
                    .gap_2()
                    .flex_wrap()
                    .child(chip_button(
                        format!("pl-{out_name}-sync"),
                        if pl.sync_group.is_some() {
                            "Sync: Group"
                        } else {
                            "Sync: Independent"
                        },
                        pl.sync_group.is_some(),
                        cx.listener(move |this, _, _, cx| {
                            let entry = this.ensure_output_playlist_mut(&out_sync);
                            entry.sync_group = if entry.sync_group.is_some() {
                                None
                            } else {
                                Some("default".to_string())
                            };
                            cx.notify();
                        }),
                    ))
                    .child(chip_button(
                        format!("pl-{out_name}-seq"),
                        "Sequential",
                        pl.order == PlaylistOrder::Sequential,
                        cx.listener(move |this, _, _, cx| {
                            this.ensure_output_playlist_mut(&out_seq).order =
                                PlaylistOrder::Sequential;
                            cx.notify();
                        }),
                    ))
                    .child(chip_button(
                        format!("pl-{out_name}-shuf"),
                        "Shuffle",
                        pl.order == PlaylistOrder::Shuffle,
                        cx.listener(move |this, _, _, cx| {
                            this.ensure_output_playlist_mut(&out_shuf).order =
                                PlaylistOrder::Shuffle;
                            cx.notify();
                        }),
                    ))
                    .child(chip_button(
                        format!("pl-{out_name}-timer"),
                        "Timer",
                        matches!(pl.trigger, PlaylistTrigger::Timer { .. }),
                        cx.listener(move |this, _, _, cx| {
                            let secs = this.playlist_config.sync_interval_secs.max(10);
                            this.ensure_output_playlist_mut(&out_timer).trigger =
                                PlaylistTrigger::Timer {
                                    interval_secs: secs,
                                };
                            cx.notify();
                        }),
                    ))
                    .child(chip_button(
                        format!("pl-{out_name}-login"),
                        "On Login",
                        matches!(pl.trigger, PlaylistTrigger::OnLogin),
                        cx.listener(move |this, _, _, cx| {
                            this.ensure_output_playlist_mut(&out_login).trigger =
                                PlaylistTrigger::OnLogin;
                            cx.notify();
                        }),
                    )),
            )
            .child(
                div()
                    .v_flex()
                    .gap_1p5()
                    .child(
                        div()
                            .text_size(px(theme::FONT_CAPTION))
                            .font_medium()
                            .text_color(theme::text_muted())
                            .child("Match Any Resolution / Orientation Tag (OR)"),
                    )
                    .child(
                        div()
                            .h_flex()
                            .items_center()
                            .gap_1p5()
                            .flex_wrap()
                            .children(PLAYLIST_TAG_CHIPS.iter().map(|&tag| {
                                let active = any_tags.iter().any(|t| t == tag);
                                let out_c = out_name.clone();
                                chip_button(
                                    format!("pl-{out_name}-tag-{tag}"),
                                    tag,
                                    active,
                                    cx.listener(move |this, _, _, cx| {
                                        let entry = this.ensure_output_playlist_mut(&out_c);
                                        let rule = entry
                                            .rule
                                            .get_or_insert_with(PlaylistFilterRule::default);
                                        if let Some(pos) =
                                            rule.any_tags.iter().position(|t| t == tag)
                                        {
                                            rule.any_tags.remove(pos);
                                        } else {
                                            rule.any_tags.push(tag.to_string());
                                        }
                                        cx.notify();
                                    }),
                                )
                            }))
                            .children(["ultrawide", "landscape", "portrait"].iter().map(
                                |&orient| {
                                    let active = orientations.iter().any(|o| o == orient);
                                    let out_c = out_name.clone();
                                    chip_button(
                                        format!("pl-{out_name}-orient-{orient}"),
                                        format!("Orient: {orient}"),
                                        active,
                                        cx.listener(move |this, _, _, cx| {
                                            let entry = this.ensure_output_playlist_mut(&out_c);
                                            let rule = entry
                                                .rule
                                                .get_or_insert_with(PlaylistFilterRule::default);
                                            if let Some(pos) =
                                                rule.orientations.iter().position(|o| o == orient)
                                            {
                                                rule.orientations.remove(pos);
                                            } else {
                                                rule.orientations.push(orient.to_string());
                                            }
                                            cx.notify();
                                        }),
                                    )
                                },
                            )),
                    ),
            )
            .child(
                div().h_flex().justify_end().child(
                    VitrailButton::new(format!("pl-{out_name}-save"), "Apply & Save")
                        .variant(ButtonVariant::Secondary)
                        .size(ButtonSize::Sm)
                        .icon(LucideIcon::Check)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let entry = this.ensure_output_playlist_mut(&out_apply);
                            entry.enabled = true;
                            this.push_playlists(cx);
                        })),
                ),
            )
    });

    div()
        .id("playlists-scroll-view")
        .v_flex()
        .flex_1()
        .min_h_0()
        .gap_4()
        .overflow_y_scroll()
        .track_scroll(&app.playlists_scroll)
        .child(sync_bar)
        .children(cards)
}
