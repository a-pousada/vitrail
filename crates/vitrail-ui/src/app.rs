use crate::image_caches::{BoundedLruImageCache, SingleHoverGifCache};
use crate::ipc_client::{
    DaemonFeedMessage, send_command_async, spawn_daemon_process, start_event_stream,
};
use crate::workshop_view::WorkshopState;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _, StyledExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::PathBuf;
use std::time::Duration;
use vitrail_catalog::{Catalog, CatalogEntry, CatalogFilter, CatalogSort, SyncSummary};
use vitrail_format::properties::{
    ProjectPropertyDef, ProjectPropertyKind, default_property_map, parse_project_properties,
};
use vitrail_proto::{
    DaemonStatus, OutputAssignment, OutputPowerPolicy, OutputStatus, OutputTarget, PauseRules,
    ProceduralPreset, Request, ScenePropertyValue, VideoFitMode, WallpaperSpec,
    default_socket_path,
};
use vitrail_steam::WorkshopWallpaperType;

pub(crate) const GRID_COLUMNS: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveTab {
    Library,
    Workshop,
    Studio,
}

#[derive(Debug, Clone)]
struct LivePreviewGuard {
    title: String,
    target: OutputTarget,
    previous_assignment: OutputAssignment,
}

struct ColorThemePreset {
    name: &'static str,
    primary: [f32; 3],
    accent: [f32; 3],
}

const COLOR_THEMES: [ColorThemePreset; 4] = [
    ColorThemePreset {
        name: "Cathedral Cobalt",
        primary: [0.14, 0.36, 0.78],
        accent: [0.95, 0.62, 0.18],
    },
    ColorThemePreset {
        name: "Emerald Gold",
        primary: [0.07, 0.46, 0.38],
        accent: [0.92, 0.76, 0.24],
    },
    ColorThemePreset {
        name: "Neon Amethyst",
        primary: [0.56, 0.16, 0.84],
        accent: [0.14, 0.84, 0.94],
    },
    ColorThemePreset {
        name: "Obsidian Slate",
        primary: [0.22, 0.26, 0.34],
        accent: [0.62, 0.72, 0.86],
    },
];

pub struct VitrailApp {
    socket_path: PathBuf,
    active_tab: ActiveTab,
    status: Option<DaemonStatus>,
    disconnect_reason: Option<String>,
    selected_target: OutputTarget,
    editing_assignment: OutputAssignment,

    // Procedural & video sliders
    speed_slider: Entity<SliderState>,
    intensity_slider: Entity<SliderState>,
    volume_slider: Entity<SliderState>,

    // Local Steam Library + 3-Tier Preview state
    search_input: Entity<InputState>,
    type_filter: Option<WorkshopWallpaperType>,
    pub(crate) catalog_entries: Vec<CatalogEntry>,
    sync_summary: Option<SyncSummary>,
    scanning_catalog: bool,
    pub(crate) info_notice: Option<String>,
    pub(crate) thumb_cache: Entity<BoundedLruImageCache>,
    hover_gif_cache: Entity<SingleHoverGifCache>,
    hovered_card_id: Option<String>,
    active_hover_gif: Option<(String, PathBuf)>,
    hover_task: Option<Task<()>>,
    live_preview: Option<LivePreviewGuard>,
    library_scroll: UniformListScrollHandle,
    active_scene_props_path: Option<PathBuf>,
    active_scene_prop_defs: Vec<ProjectPropertyDef>,
    pub(crate) workshop: WorkshopState,

    _subscriptions: Vec<Subscription>,
    _ipc_task: Task<()>,
    _scan_task: Option<Task<()>>,
}

impl VitrailApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let socket_path = default_socket_path();
        let editing_assignment = OutputAssignment::default();

        let speed_slider = cx.new(|_| {
            SliderState::new()
                .min(0.1)
                .max(3.0)
                .step(0.05)
                .default_value(1.0)
        });
        let intensity_slider = cx.new(|_| {
            SliderState::new()
                .min(0.2)
                .max(2.0)
                .step(0.05)
                .default_value(1.0)
        });
        let volume_slider = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(1.0)
                .step(0.02)
                .default_value(0.7)
        });
        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search Steam Workshop 431960..."));

        let thumb_cache = BoundedLruImageCache::new(96, cx);
        let hover_gif_cache = SingleHoverGifCache::new(cx);

        let mut subscriptions = Vec::new();
        subscriptions.push(
            cx.subscribe(&speed_slider, |this, _, event: &SliderEvent, cx| {
                if let SliderEvent::Change(val) = event {
                    let speed = val.end();
                    let changed = match &mut this.editing_assignment.wallpaper {
                        WallpaperSpec::Procedural { speed: cur, .. }
                        | WallpaperSpec::Video { speed: cur, .. } => {
                            if (*cur - speed).abs() > 0.005 {
                                *cur = speed;
                                true
                            } else {
                                false
                            }
                        }
                        WallpaperSpec::Scene { .. } => false,
                    };
                    if changed {
                        this.push_assignment();
                        cx.notify();
                    }
                }
            }),
        );
        subscriptions.push(
            cx.subscribe(&intensity_slider, |this, _, event: &SliderEvent, cx| {
                if let SliderEvent::Change(val) = event {
                    let intensity = val.end();
                    if let WallpaperSpec::Procedural {
                        intensity: cur_intensity,
                        ..
                    } = &mut this.editing_assignment.wallpaper
                        && (*cur_intensity - intensity).abs() > 0.005
                    {
                        *cur_intensity = intensity;
                        this.push_assignment();
                        cx.notify();
                    }
                }
            }),
        );
        subscriptions.push(
            cx.subscribe(&volume_slider, |this, _, event: &SliderEvent, cx| {
                if let SliderEvent::Change(val) = event {
                    let vol = val.end();
                    if let WallpaperSpec::Video {
                        volume: cur_vol, ..
                    } = &mut this.editing_assignment.wallpaper
                        && (*cur_vol - vol).abs() > 0.005
                    {
                        *cur_vol = vol;
                        this.push_assignment();
                        cx.notify();
                    }
                }
            }),
        );
        subscriptions.push(cx.subscribe_in(
            &search_input,
            window,
            |this, _, ev: &InputEvent, _window, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.reload_catalog_view(cx);
                }
            },
        ));

        let rx = start_event_stream(Some(socket_path.clone()));
        let ipc_task = cx.spawn(async move |this, cx| {
            while let Ok(msg) = rx.recv().await {
                let updated = this.update(cx, |app, cx| match msg {
                    DaemonFeedMessage::Connected(new_status) => {
                        let first_connect = app.status.is_none();
                        app.status = Some(new_status);
                        app.disconnect_reason = None;
                        if first_connect {
                            app.sync_editor_from_selection();
                        }
                        cx.notify();
                    }
                    DaemonFeedMessage::Disconnected(reason) => {
                        app.status = None;
                        app.disconnect_reason = Some(reason);
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    break;
                }
            }
        });

        let workshop = WorkshopState::new(window, cx, &mut subscriptions);

        let mut app = Self {
            socket_path,
            active_tab: ActiveTab::Library,
            status: None,
            disconnect_reason: Some("Connecting to vitraild...".to_string()),
            selected_target: OutputTarget::All,
            editing_assignment,
            speed_slider,
            intensity_slider,
            volume_slider,
            search_input,
            type_filter: Some(WorkshopWallpaperType::Video),
            catalog_entries: Vec::new(),
            sync_summary: None,
            scanning_catalog: false,
            info_notice: None,
            thumb_cache,
            hover_gif_cache,
            hovered_card_id: None,
            active_hover_gif: None,
            hover_task: None,
            live_preview: None,
            library_scroll: UniformListScrollHandle::new(),
            active_scene_props_path: None,
            active_scene_prop_defs: Vec::new(),
            workshop,
            _subscriptions: subscriptions,
            _ipc_task: ipc_task,
            _scan_task: None,
        };

        app.trigger_steam_scan(cx);
        app.refresh_steam_status(cx);
        app
    }

    fn trigger_steam_scan(&mut self, cx: &mut Context<Self>) {
        if self.scanning_catalog {
            return;
        }
        self.scanning_catalog = true;
        let search = self.search_input.read(cx).value().to_string();
        let wp_type = self.type_filter;

        self._scan_task = Some(cx.spawn(async move |this, cx| {
            let result = smol::unblock(move || {
                let mut cat = Catalog::open_default()?;
                let summary = cat.sync_from_steam(&[])?;
                let entries = cat.query(&CatalogFilter {
                    search,
                    wallpaper_type: wp_type,
                    sort: CatalogSort::TitleAsc,
                })?;
                anyhow::Ok((summary, entries))
            })
            .await;

            let _ = this.update(cx, |app, cx| {
                app.scanning_catalog = false;
                match result {
                    Ok((summary, entries)) => {
                        app.sync_summary = Some(summary);
                        app.catalog_entries = entries;
                        app.info_notice = None;
                    }
                    Err(err) => {
                        app.info_notice = Some(format!("Catalog scan error: {err}"));
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(crate) fn reload_catalog_view(&mut self, cx: &mut Context<Self>) {
        let search = self.search_input.read(cx).value().to_string();
        let wp_type = self.type_filter;
        self._scan_task = Some(cx.spawn(async move |this, cx| {
            let entries = smol::unblock(move || {
                let cat = Catalog::open_default()?;
                cat.query(&CatalogFilter {
                    search,
                    wallpaper_type: wp_type,
                    sort: CatalogSort::TitleAsc,
                })
            })
            .await;

            let _ = this.update(cx, |app, cx| {
                if let Ok(list) = entries {
                    app.catalog_entries = list;
                    cx.notify();
                }
            });
        }));
    }

    fn on_card_hover(
        &mut self,
        entry_id: String,
        has_animated: bool,
        hovered: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !hovered {
            if self.hovered_card_id.as_deref() == Some(entry_id.as_str()) {
                self.hovered_card_id = None;
                self.active_hover_gif = None;
                self.hover_task = None;
                self.hover_gif_cache
                    .update(cx, |cache, cx| cache.clear(window, cx));
                cx.notify();
            }
            return;
        }

        if self.hovered_card_id.as_deref() == Some(entry_id.as_str()) {
            return;
        }
        self.hovered_card_id = Some(entry_id.clone());
        self.active_hover_gif = None;
        self.hover_gif_cache
            .update(cx, |cache, cx| cache.clear(window, cx));

        if !has_animated {
            self.hover_task = None;
            cx.notify();
            return;
        }

        // Tier-2 debounced hover micro-preview: decode/load compact 256x144 GIF only after 180ms.
        let target_id = entry_id.clone();
        self.hover_task = Some(cx.spawn(async move |this, cx| {
            smol::Timer::after(Duration::from_millis(180)).await;
            let id_for_bg = target_id.clone();
            let gif_path = smol::unblock(move || {
                let cat = Catalog::open_default().ok()?;
                cat.ensure_hover_gif(&id_for_bg).ok().flatten()
            })
            .await;

            let _ = this.update(cx, |app, cx| {
                if app.hovered_card_id.as_deref() == Some(target_id.as_str())
                    && let Some(path) = gif_path
                {
                    app.active_hover_gif = Some((target_id, path));
                    cx.notify();
                }
            });
        }));
    }

    fn refresh_scene_prop_defs(&mut self) {
        if let WallpaperSpec::Scene { path, .. } = &self.editing_assignment.wallpaper {
            if self.active_scene_props_path.as_ref() != Some(path) {
                let project_json = if path.is_dir() {
                    path.join("project.json")
                } else {
                    path.parent()
                        .map(|p| p.join("project.json"))
                        .unwrap_or_else(|| path.join("project.json"))
                };
                self.active_scene_prop_defs =
                    parse_project_properties(&project_json).unwrap_or_default();
                self.active_scene_props_path = Some(path.clone());
            }
        } else {
            self.active_scene_props_path = None;
            self.active_scene_prop_defs.clear();
        }
    }

    pub(crate) fn apply_catalog_item(
        &mut self,
        entry: &CatalogEntry,
        as_live_preview: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(
            entry.wallpaper_type,
            WorkshopWallpaperType::Video | WorkshopWallpaperType::Scene
        ) {
            self.info_notice = Some(format!(
                "'{}' is a {} wallpaper (Web wallpapers arrive in M6).",
                entry.title,
                entry.wallpaper_type.as_str()
            ));
            cx.notify();
            return;
        }
        if entry.wallpaper_type == WorkshopWallpaperType::Video && !entry.entry_path.is_file() {
            self.info_notice = Some(format!(
                "Video file missing on disk: {}",
                entry.entry_path.display()
            ));
            cx.notify();
            return;
        }

        if as_live_preview && self.live_preview.is_none() {
            self.live_preview = Some(LivePreviewGuard {
                title: entry.title.clone(),
                target: self.selected_target.clone(),
                previous_assignment: self.editing_assignment.clone(),
            });
        } else if !as_live_preview {
            self.live_preview = None;
        } else if let Some(guard) = &mut self.live_preview {
            guard.title = entry.title.clone();
        }

        match entry.wallpaper_type {
            WorkshopWallpaperType::Video => {
                let (fit, speed, muted, volume) = match &self.editing_assignment.wallpaper {
                    WallpaperSpec::Video {
                        fit,
                        speed,
                        muted,
                        volume,
                        ..
                    } => (*fit, *speed, *muted, *volume),
                    WallpaperSpec::Procedural { .. } | WallpaperSpec::Scene { .. } => {
                        (VideoFitMode::Cover, 1.0, true, 0.7)
                    }
                };

                self.editing_assignment.wallpaper = WallpaperSpec::Video {
                    path: entry.entry_path.clone(),
                    fit,
                    speed,
                    muted,
                    volume,
                };
                self.speed_slider
                    .update(cx, |s, cx| s.set_value(speed, window, cx));
                self.volume_slider
                    .update(cx, |s, cx| s.set_value(volume, window, cx));
            }
            WorkshopWallpaperType::Scene => {
                let defs = parse_project_properties(&entry.root_dir.join("project.json"))
                    .unwrap_or_default();
                let defaults = default_property_map(&defs);
                self.active_scene_prop_defs = defs;
                self.active_scene_props_path = Some(entry.root_dir.clone());
                let prev_fit = match self.editing_assignment.wallpaper {
                    WallpaperSpec::Scene { fit, .. } => fit,
                    _ => VideoFitMode::Cover,
                };
                self.editing_assignment.wallpaper = WallpaperSpec::Scene {
                    path: entry.root_dir.clone(),
                    fit: prev_fit,
                    properties: defaults,
                };
            }
            _ => {}
        }

        self.refresh_scene_prop_defs();
        self.info_notice = None;
        self.push_assignment();
        cx.notify();
    }

    fn revert_live_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(guard) = self.live_preview.take() else {
            return;
        };
        self.selected_target = guard.target;
        self.editing_assignment = guard.previous_assignment;
        self.sync_sliders_from_editing(window, cx);
        self.push_assignment();
        cx.notify();
    }

    fn sync_editor_from_selection(&mut self) {
        let Some(status) = &self.status else {
            return;
        };
        let assignment = match &self.selected_target {
            OutputTarget::All => status.outputs.first().map(|o| o.assignment.clone()),
            OutputTarget::Output(name) => status
                .outputs
                .iter()
                .find(|o| o.name == *name)
                .map(|o| o.assignment.clone()),
        };
        if let Some(a) = assignment {
            self.editing_assignment = a;
            self.refresh_scene_prop_defs();
        }
    }

    fn sync_sliders_from_editing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_scene_prop_defs();
        match self.editing_assignment.wallpaper {
            WallpaperSpec::Procedural {
                speed, intensity, ..
            } => {
                self.speed_slider
                    .update(cx, |s, cx| s.set_value(speed, window, cx));
                self.intensity_slider
                    .update(cx, |s, cx| s.set_value(intensity, window, cx));
            }
            WallpaperSpec::Video { speed, volume, .. } => {
                self.speed_slider
                    .update(cx, |s, cx| s.set_value(speed, window, cx));
                self.volume_slider
                    .update(cx, |s, cx| s.set_value(volume, window, cx));
            }
            WallpaperSpec::Scene { .. } => {}
        }
    }

    fn push_assignment(&self) {
        send_command_async(
            self.socket_path.clone(),
            Request::SetOutput {
                target: self.selected_target.clone(),
                assignment: self.editing_assignment.clone(),
            },
        );
    }

    fn push_rules(&self, rules: PauseRules) {
        send_command_async(self.socket_path.clone(), Request::SetRules { rules });
    }

    fn select_target(&mut self, target: OutputTarget, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_target = target;
        self.sync_editor_from_selection();
        self.sync_sliders_from_editing(window, cx);
        cx.notify();
    }

    fn render_policy_tag(policy: OutputPowerPolicy) -> Tag {
        match policy {
            OutputPowerPolicy::Active => Tag::success().child("Active"),
            OutputPowerPolicy::Throttled { fps } => Tag::warning().child(format!("{fps} FPS")),
            OutputPowerPolicy::Paused => Tag::secondary().child("Paused"),
            OutputPowerPolicy::Suspended => Tag::info().child("Suspended"),
        }
    }

    fn render_output_card(
        &self,
        out: &OutputStatus,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let out_name = out.name.clone();
        let theme = cx.theme();
        let border_col = if selected {
            theme.primary
        } else {
            theme.border
        };

        let backend_label = match &out.video_backend {
            Some(dec) => format!("Video ({dec})"),
            None => out.presentation_path.clone(),
        };

        div()
            .id(SharedString::from(format!("monitor-{}", out.name)))
            .v_flex()
            .gap_1()
            .p_3()
            .min_w(px(240.0))
            .rounded_lg()
            .border_1()
            .border_color(border_col)
            .bg(theme.secondary)
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, window, cx| {
                this.select_target(OutputTarget::Output(out_name.clone()), window, cx);
            }))
            .child(
                div()
                    .h_flex()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(div().font_semibold().text_sm().child(out.name.clone()))
                    .child(Self::render_policy_tag(out.policy)),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!(
                        "{}x{} -> {}x{} ({:.2}x) · {}",
                        out.logical_size[0],
                        out.logical_size[1],
                        out.physical_size[0],
                        out.physical_size[1],
                        out.scale_factor,
                        backend_label
                    )),
            )
            .child(
                div()
                    .h_flex()
                    .justify_between()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!(
                        "{:.1} FPS / {:.0}Hz",
                        out.estimated_fps, out.refresh_hz
                    ))
                    .child(format!("Cursor: {}", out.cursor_tracking_mode.label())),
            )
    }

    fn render_library_tab(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let summary_text = match &self.sync_summary {
            Some(s) => format!(
                "{} Steam items ({} videos · {} scenes · {} web)",
                s.total_discovered, s.videos, s.scenes, s.webs
            ),
            None if self.scanning_catalog => "Scanning Steam Workshop 431960...".to_string(),
            None => "No Steam items indexed yet".to_string(),
        };

        let filter_pills = [
            (None, "All"),
            (Some(WorkshopWallpaperType::Video), "Videos"),
            (Some(WorkshopWallpaperType::Scene), "Scenes"),
            (Some(WorkshopWallpaperType::Web), "Web (M6)"),
        ]
        .into_iter()
        .fold(div().h_flex().gap_1(), |row, (kind, label)| {
            let active = self.type_filter == kind;
            row.child(
                Button::new(SharedString::from(format!("filter-{label}")))
                    .small()
                    .with_variant(if active {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Secondary
                    })
                    .label(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.type_filter = kind;
                        this.reload_catalog_view(cx);
                        cx.notify();
                    })),
            )
        });

        let toolbar = div()
            .h_flex()
            .items_center()
            .justify_between()
            .gap_3()
            .child(div().flex_1().child(Input::new(&self.search_input)))
            .child(filter_pills)
            .child(
                Button::new("rescan-steam")
                    .small()
                    .label(if self.scanning_catalog {
                        "Scanning..."
                    } else {
                        "Rescan Steam"
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.trigger_steam_scan(cx);
                    })),
            );

        let video_controls = if let WallpaperSpec::Video {
            fit,
            speed,
            muted,
            volume,
            ref path,
        } = self.editing_assignment.wallpaper
        {
            let file_label = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("video")
                .to_string();
            let fit_buttons =
                VideoFitMode::ALL
                    .into_iter()
                    .fold(div().h_flex().gap_1(), |row, mode| {
                        row.child(
                            Button::new(SharedString::from(format!("fit-{mode}")))
                                .small()
                                .with_variant(if fit == mode {
                                    ButtonVariant::Primary
                                } else {
                                    ButtonVariant::Secondary
                                })
                                .label(mode.display_name())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let WallpaperSpec::Video { fit: cur_fit, .. } =
                                        &mut this.editing_assignment.wallpaper
                                    {
                                        *cur_fit = mode;
                                        this.push_assignment();
                                        cx.notify();
                                    }
                                })),
                        )
                    });

            Some(
                div()
                    .h_flex()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .p_3()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.secondary)
                    .child(
                        div()
                            .v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .child(format!("Playing: {file_label}")),
                            )
                            .child(fit_buttons),
                    )
                    .child(
                        div()
                            .v_flex()
                            .w(px(170.0))
                            .gap_1()
                            .child(
                                div()
                                    .h_flex()
                                    .justify_between()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("Speed")
                                    .child(format!("{speed:.2}x")),
                            )
                            .child(Slider::new(&self.speed_slider)),
                    )
                    .child(
                        div()
                            .h_flex()
                            .items_center()
                            .gap_3()
                            .child(
                                Switch::new("video-mute")
                                    .checked(muted)
                                    .label("Mute")
                                    .on_change(cx.listener(|this, checked, _, cx| {
                                        if let WallpaperSpec::Video { muted: m, .. } =
                                            &mut this.editing_assignment.wallpaper
                                        {
                                            *m = *checked;
                                            this.push_assignment();
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(
                                div()
                                    .v_flex()
                                    .w(px(140.0))
                                    .gap_1()
                                    .child(
                                        div()
                                            .h_flex()
                                            .justify_between()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child("Vol")
                                            .child(format!("{}%", (volume * 100.0).round() as u32)),
                                    )
                                    .child(Slider::new(&self.volume_slider)),
                            ),
                    ),
            )
        } else {
            None
        };

        let scene_controls = if let WallpaperSpec::Scene {
            ref path,
            fit,
            ref properties,
        } = self.editing_assignment.wallpaper
        {
            let scene_label = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("scene")
                .to_string();
            let props_snapshot = properties.clone();
            let defs_snapshot = self.active_scene_prop_defs.clone();
            let scene_fit_buttons =
                VideoFitMode::ALL
                    .into_iter()
                    .fold(div().h_flex().gap_1(), |row, mode| {
                        row.child(
                            Button::new(SharedString::from(format!("scene-fit-{mode}")))
                                .xsmall()
                                .with_variant(if fit == mode {
                                    ButtonVariant::Primary
                                } else {
                                    ButtonVariant::Secondary
                                })
                                .label(mode.display_name())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let WallpaperSpec::Scene { fit: cur_fit, .. } =
                                        &mut this.editing_assignment.wallpaper
                                    {
                                        *cur_fit = mode;
                                        this.push_assignment();
                                        cx.notify();
                                    }
                                })),
                        )
                    });

            let mut props_row = div().h_flex().flex_wrap().gap_3().items_center();
            for def in defs_snapshot.iter().take(8) {
                let key = def.key.clone();
                let label = def.label.clone();
                match &def.kind {
                    ProjectPropertyKind::Bool { default } => {
                        let checked = match props_snapshot.get(&key) {
                            Some(ScenePropertyValue::Bool(b)) => *b,
                            _ => *default,
                        };
                        let k = key.clone();
                        props_row = props_row.child(
                            Switch::new(SharedString::from(format!("sprop-bool-{key}")))
                                .checked(checked)
                                .label(label)
                                .on_change(cx.listener(move |this, val, _, cx| {
                                    if let WallpaperSpec::Scene { properties, .. } =
                                        &mut this.editing_assignment.wallpaper
                                    {
                                        properties
                                            .insert(k.clone(), ScenePropertyValue::Bool(*val));
                                        this.push_assignment();
                                        cx.notify();
                                    }
                                })),
                        );
                    }
                    ProjectPropertyKind::Slider {
                        min,
                        max,
                        step,
                        default,
                    } => {
                        let cur = match props_snapshot.get(&key) {
                            Some(ScenePropertyValue::Float(v)) => *v,
                            _ => *default,
                        };
                        let min_v = *min;
                        let max_v = *max;
                        let step_v = *step;
                        let k_dec = key.clone();
                        let k_inc = key.clone();
                        props_row = props_row.child(
                            div()
                                .h_flex()
                                .items_center()
                                .gap_1()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(format!("{label}: {cur:.2}")),
                                )
                                .child(
                                    Button::new(SharedString::from(format!("sprop-dec-{key}")))
                                        .xsmall()
                                        .label("-")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let WallpaperSpec::Scene { properties, .. } =
                                                &mut this.editing_assignment.wallpaper
                                            {
                                                let next = (cur - step_v).clamp(min_v, max_v);
                                                properties.insert(
                                                    k_dec.clone(),
                                                    ScenePropertyValue::Float(next),
                                                );
                                                this.push_assignment();
                                                cx.notify();
                                            }
                                        })),
                                )
                                .child(
                                    Button::new(SharedString::from(format!("sprop-inc-{key}")))
                                        .xsmall()
                                        .label("+")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let WallpaperSpec::Scene { properties, .. } =
                                                &mut this.editing_assignment.wallpaper
                                            {
                                                let next = (cur + step_v).clamp(min_v, max_v);
                                                properties.insert(
                                                    k_inc.clone(),
                                                    ScenePropertyValue::Float(next),
                                                );
                                                this.push_assignment();
                                                cx.notify();
                                            }
                                        })),
                                ),
                        );
                    }
                    ProjectPropertyKind::Color { default } => {
                        let palette: [(&str, [f32; 3]); 4] = [
                            ("Def", *default),
                            ("Cyan", [0.15, 0.72, 0.92]),
                            ("Amber", [0.95, 0.62, 0.18]),
                            ("Slate", [0.12, 0.16, 0.24]),
                        ];
                        let mut swatches = div().h_flex().items_center().gap_1().child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("{label}:")),
                        );
                        for (sw_name, rgb) in palette {
                            let k = key.clone();
                            swatches =
                                swatches.child(
                                    Button::new(SharedString::from(format!(
                                        "sprop-col-{key}-{sw_name}"
                                    )))
                                    .xsmall()
                                    .label(sw_name)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let WallpaperSpec::Scene { properties, .. } =
                                            &mut this.editing_assignment.wallpaper
                                        {
                                            properties
                                                .insert(k.clone(), ScenePropertyValue::Color(rgb));
                                            this.push_assignment();
                                            cx.notify();
                                        }
                                    })),
                                );
                        }
                        props_row = props_row.child(swatches);
                    }
                    ProjectPropertyKind::Combo { options, default } => {
                        let cur = match props_snapshot.get(&key) {
                            Some(ScenePropertyValue::String(s)) => s.clone(),
                            _ => default.clone(),
                        };
                        let mut opts = div().h_flex().items_center().gap_1().child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("{label}:")),
                        );
                        for (opt_lbl, opt_val) in options.iter().take(4) {
                            let k = key.clone();
                            let v = opt_val.clone();
                            opts =
                                opts.child(
                                    Button::new(SharedString::from(format!(
                                        "sprop-cmb-{key}-{opt_val}"
                                    )))
                                    .xsmall()
                                    .with_variant(if cur == *opt_val {
                                        ButtonVariant::Primary
                                    } else {
                                        ButtonVariant::Secondary
                                    })
                                    .label(opt_lbl.clone())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let WallpaperSpec::Scene { properties, .. } =
                                            &mut this.editing_assignment.wallpaper
                                        {
                                            properties.insert(
                                                k.clone(),
                                                ScenePropertyValue::String(v.clone()),
                                            );
                                            this.push_assignment();
                                            cx.notify();
                                        }
                                    })),
                                );
                        }
                        props_row = props_row.child(opts);
                    }
                    ProjectPropertyKind::Text { .. } => {}
                }
            }

            Some(
                div()
                    .v_flex()
                    .gap_2()
                    .p_3()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.secondary)
                    .child(
                        div()
                            .h_flex()
                            .justify_between()
                            .items_center()
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .child(format!("2D Scene Active: {scene_label}")),
                            )
                            .child(
                                div()
                                    .h_flex()
                                    .items_center()
                                    .gap_3()
                                    .child(scene_fit_buttons)
                                    .child(
                                        div().text_xs().text_color(theme.muted_foreground).child(
                                            if defs_snapshot.is_empty() {
                                                "No customizable properties".to_string()
                                            } else {
                                                format!("{} properties", defs_snapshot.len())
                                            },
                                        ),
                                    ),
                            ),
                    )
                    .when(!defs_snapshot.is_empty(), |d| d.child(props_row)),
            )
        } else {
            None
        };

        let row_count = self.catalog_entries.len().div_ceil(GRID_COLUMNS);
        let view_entity = cx.entity().clone();

        let grid = uniform_list(
            "vitrail-library-grid",
            row_count,
            move |range, _window, cx| {
                let app = view_entity.read(cx);
                let theme = cx.theme().clone();
                let thumb_cache = app.thumb_cache.clone();
                let hover_gif_cache = app.hover_gif_cache.clone();
                let active_hover_gif = app.active_hover_gif.clone();
                let entries_snapshot = app.catalog_entries.clone();
                let active_path = match &app.editing_assignment.wallpaper {
                    WallpaperSpec::Video { path, .. } | WallpaperSpec::Scene { path, .. } => {
                        Some(path.clone())
                    }
                    WallpaperSpec::Procedural { .. } => None,
                };

                range
                    .map(|row_idx| {
                        let start = row_idx * GRID_COLUMNS;
                        let end = (start + GRID_COLUMNS).min(entries_snapshot.len());
                        let mut row_div = div().h_flex().w_full().gap_3().pb_3();

                        for entry in &entries_snapshot[start..end] {
                            let is_active_item = active_path
                                .as_ref()
                                .map(|p| *p == entry.entry_path || *p == entry.root_dir)
                                .unwrap_or(false);
                            let is_playable = matches!(
                                entry.wallpaper_type,
                                WorkshopWallpaperType::Video | WorkshopWallpaperType::Scene
                            );
                            let showing_gif = active_hover_gif
                                .as_ref()
                                .filter(|(id, _)| id == &entry.id)
                                .map(|(_, path)| path.clone());

                            let preview_el: AnyElement = if let Some(gif_path) = showing_gif {
                                img(gif_path)
                                    .image_cache(&hover_gif_cache)
                                    .id(SharedString::from(format!("gif-{}", entry.id)))
                                    .w_full()
                                    .h(px(142.0))
                                    .object_fit(ObjectFit::Cover)
                                    .into_any_element()
                            } else if let Some(static_path) = &entry.thumb_static_path {
                                img(static_path.clone())
                                    .image_cache(&thumb_cache)
                                    .id(SharedString::from(format!("thumb-{}", entry.id)))
                                    .w_full()
                                    .h(px(142.0))
                                    .object_fit(ObjectFit::Cover)
                                    .into_any_element()
                            } else {
                                div()
                                    .w_full()
                                    .h(px(142.0))
                                    .bg(theme.background)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("No preview")
                                    .into_any_element()
                            };

                            let type_tag = match entry.wallpaper_type {
                                WorkshopWallpaperType::Video => Tag::success().child("Video"),
                                WorkshopWallpaperType::Scene => Tag::info().child("Scene"),
                                WorkshopWallpaperType::Web => Tag::secondary().child("Web · M6"),
                                _ => Tag::secondary().child(entry.wallpaper_type.as_str()),
                            };

                            let size_mb = entry.file_size_bytes as f64 / (1024.0 * 1024.0);
                            let hover_id = entry.id.clone();
                            let hover_anim = entry.has_animated_preview;
                            let view_for_hover = view_entity.clone();
                            let entry_for_preview = entry.clone();
                            let view_for_preview = view_entity.clone();
                            let entry_for_apply = entry.clone();
                            let view_for_apply = view_entity.clone();

                            let card = div()
                                .id(SharedString::from(format!("card-{}", entry.id)))
                                .v_flex()
                                .flex_1()
                                .h(px(232.0))
                                .rounded_lg()
                                .overflow_hidden()
                                .border_1()
                                .border_color(if is_active_item {
                                    theme.primary
                                } else {
                                    theme.border
                                })
                                .bg(theme.secondary)
                                .on_hover(move |hovered, window, cx| {
                                    view_for_hover.update(cx, |this, cx| {
                                        this.on_card_hover(
                                            hover_id.clone(),
                                            hover_anim,
                                            *hovered,
                                            window,
                                            cx,
                                        );
                                    });
                                })
                                .child(preview_el)
                                .child(
                                    div()
                                        .v_flex()
                                        .gap_1()
                                        .p_2()
                                        .flex_1()
                                        .justify_between()
                                        .child(
                                            div()
                                                .h_flex()
                                                .justify_between()
                                                .items_center()
                                                .gap_1()
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .font_semibold()
                                                        .truncate()
                                                        .flex_1()
                                                        .child(entry.title.clone()),
                                                )
                                                .child(type_tag),
                                        )
                                        .child(
                                            div()
                                                .h_flex()
                                                .justify_between()
                                                .items_center()
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme.muted_foreground)
                                                        .child(format!(
                                                            "{:.0} MB{}",
                                                            size_mb,
                                                            if entry.has_animated_preview {
                                                                " · GIF"
                                                            } else {
                                                                ""
                                                            }
                                                        )),
                                                )
                                                .child(div().h_flex().gap_1().when(
                                                    is_playable,
                                                    |d| {
                                                        d.child(
                                                            Button::new(SharedString::from(
                                                                format!("prev-{}", entry.id),
                                                            ))
                                                            .xsmall()
                                                            .label("Preview")
                                                            .on_click(move |_, window, cx| {
                                                                view_for_preview.update(
                                                                    cx,
                                                                    |this, cx| {
                                                                        this.apply_catalog_item(
                                                                            &entry_for_preview,
                                                                            true,
                                                                            window,
                                                                            cx,
                                                                        );
                                                                    },
                                                                );
                                                            }),
                                                        )
                                                        .child(
                                                            Button::new(SharedString::from(
                                                                format!("apply-{}", entry.id),
                                                            ))
                                                            .xsmall()
                                                            .primary()
                                                            .label("Apply")
                                                            .on_click(move |_, window, cx| {
                                                                view_for_apply.update(
                                                                    cx,
                                                                    |this, cx| {
                                                                        this.apply_catalog_item(
                                                                            &entry_for_apply,
                                                                            false,
                                                                            window,
                                                                            cx,
                                                                        );
                                                                    },
                                                                );
                                                            }),
                                                        )
                                                    },
                                                )),
                                        ),
                                );

                            row_div = row_div.child(card);
                        }

                        // Keep last partial row aligned across 3 columns.
                        for _ in (end - start)..GRID_COLUMNS {
                            row_div = row_div.child(div().flex_1());
                        }
                        row_div
                    })
                    .collect::<Vec<_>>()
            },
        )
        .flex_1()
        .w_full()
        .track_scroll(&self.library_scroll);

        div()
            .v_flex()
            .flex_1()
            .min_h_0()
            .gap_3()
            .child(toolbar)
            .child(
                div()
                    .h_flex()
                    .justify_between()
                    .items_center()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(summary_text)
                    .child(format!(
                        "Showing {} matching items",
                        self.catalog_entries.len()
                    )),
            )
            .when_some(self.info_notice.clone(), |d, notice| {
                d.child(
                    div()
                        .p_2()
                        .rounded_md()
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.secondary)
                        .text_xs()
                        .child(notice),
                )
            })
            .when_some(video_controls, |d, controls| d.child(controls))
            .when_some(scene_controls, |d, controls| d.child(controls))
            .child(grid)
    }

    fn render_studio_tab(&mut self, rules: PauseRules, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let (
            active_preset,
            active_speed,
            active_parallax,
            active_intensity,
            active_primary,
            active_accent,
        ) = match self.editing_assignment.wallpaper {
            WallpaperSpec::Procedural {
                preset,
                speed,
                parallax,
                intensity,
                primary_color,
                accent_color,
            } => (
                preset,
                speed,
                parallax,
                intensity,
                primary_color,
                accent_color,
            ),
            WallpaperSpec::Video { .. } | WallpaperSpec::Scene { .. } => (
                ProceduralPreset::StainedGlass,
                1.0,
                true,
                1.0,
                [0.14, 0.36, 0.78],
                [0.95, 0.62, 0.18],
            ),
        };

        let preset_buttons = ProceduralPreset::ALL.into_iter().fold(
            div().h_flex().gap_2().flex_wrap(),
            |container, preset| {
                let is_active = matches!(
                    self.editing_assignment.wallpaper,
                    WallpaperSpec::Procedural { preset: p, .. } if p == preset
                );
                container.child(
                    Button::new(SharedString::from(format!("preset-{preset}")))
                        .small()
                        .with_variant(if is_active {
                            ButtonVariant::Primary
                        } else {
                            ButtonVariant::Secondary
                        })
                        .label(preset.display_name())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.live_preview = None;
                            this.editing_assignment.wallpaper = WallpaperSpec::Procedural {
                                preset,
                                speed: active_speed,
                                parallax: active_parallax,
                                intensity: active_intensity,
                                primary_color: active_primary,
                                accent_color: active_accent,
                            };
                            this.push_assignment();
                            cx.notify();
                        })),
                )
            },
        );

        let palette_buttons = COLOR_THEMES.iter().enumerate().fold(
            div().h_flex().gap_2().flex_wrap(),
            |container, (idx, pal)| {
                let active = (active_primary[0] - pal.primary[0]).abs() < 0.02
                    && (active_accent[0] - pal.accent[0]).abs() < 0.02;
                let primary = pal.primary;
                let accent = pal.accent;
                container.child(
                    Button::new(SharedString::from(format!("palette-{idx}")))
                        .small()
                        .with_variant(if active {
                            ButtonVariant::Primary
                        } else {
                            ButtonVariant::Secondary
                        })
                        .label(pal.name)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !matches!(
                                this.editing_assignment.wallpaper,
                                WallpaperSpec::Procedural { .. }
                            ) {
                                this.editing_assignment.wallpaper = WallpaperSpec::Procedural {
                                    preset: active_preset,
                                    speed: active_speed,
                                    parallax: active_parallax,
                                    intensity: active_intensity,
                                    primary_color: primary,
                                    accent_color: accent,
                                };
                            } else if let WallpaperSpec::Procedural {
                                primary_color,
                                accent_color,
                                ..
                            } = &mut this.editing_assignment.wallpaper
                            {
                                *primary_color = primary;
                                *accent_color = accent;
                            }
                            this.push_assignment();
                            cx.notify();
                        })),
                )
            },
        );

        let scale_buttons = [0.5_f32, 0.75_f32, 1.0_f32].into_iter().fold(
            div().h_flex().gap_2(),
            |container, scale| {
                let active = (self.editing_assignment.render_scale - scale).abs() < 0.02;
                let pct = (scale * 100.0).round() as u32;
                container.child(
                    Button::new(SharedString::from(format!("scale-{pct}")))
                        .small()
                        .with_variant(if active {
                            ButtonVariant::Primary
                        } else {
                            ButtonVariant::Secondary
                        })
                        .label(format!("{pct}%"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.editing_assignment.render_scale = scale;
                            this.push_assignment();
                            cx.notify();
                        })),
                )
            },
        );

        let rules_fullscreen = rules.clone();
        let rules_maximize = rules.clone();
        let rules_parallax = rules.clone();
        let throttle_buttons =
            [0u16, 10, 15, 30]
                .into_iter()
                .fold(div().h_flex().gap_2(), |container, fps| {
                    let active = rules.throttle_occupied_fps == fps;
                    let mut next_rules = rules.clone();
                    next_rules.throttle_occupied_fps = fps;
                    container.child(
                        Button::new(SharedString::from(format!("throttle-{fps}")))
                            .small()
                            .with_variant(if active {
                                ButtonVariant::Primary
                            } else {
                                ButtonVariant::Secondary
                            })
                            .label(if fps == 0 {
                                "Off".to_string()
                            } else {
                                format!("{fps} FPS")
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.push_rules(next_rules.clone());
                                cx.notify();
                            })),
                    )
                });

        div()
            .v_flex()
            .gap_4()
            .child(
                div()
                    .v_flex()
                    .gap_3()
                    .p_4()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.secondary)
                    .child(Label::new("Procedural Shader Studio").font_semibold())
                    .child(preset_buttons)
                    .child(palette_buttons)
                    .child(
                        div()
                            .v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .h_flex()
                                    .justify_between()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("Animation Speed")
                                    .child(format!("{active_speed:.2}x")),
                            )
                            .child(Slider::new(&self.speed_slider)),
                    )
                    .child(
                        div()
                            .v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .h_flex()
                                    .justify_between()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("Glow Intensity")
                                    .child(format!("{active_intensity:.2}")),
                            )
                            .child(Slider::new(&self.intensity_slider)),
                    )
                    .child(
                        div()
                            .h_flex()
                            .justify_between()
                            .items_center()
                            .child(div().text_sm().child("Internal Render Scale (wp_viewporter)"))
                            .child(scale_buttons),
                    )
                    .child(
                        Switch::new("wallpaper-parallax")
                            .checked(active_parallax)
                            .label("Enable Cursor Parallax (demand-driven; 0 polling when off)")
                            .on_change(cx.listener(|this, checked, _, cx| {
                                if let WallpaperSpec::Procedural { parallax, .. } =
                                    &mut this.editing_assignment.wallpaper
                                {
                                    *parallax = *checked;
                                    this.push_assignment();
                                    cx.notify();
                                }
                            })),
                    ),
            )
            .child(
                div()
                    .v_flex()
                    .gap_3()
                    .p_4()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.secondary)
                    .child(Label::new("Hyprland & Power Policy").font_semibold())
                    .child(
                        Switch::new("rule-fullscreen")
                            .checked(rules.pause_on_fullscreen)
                            .label("Pause output at 0 FPS on Fullscreen window")
                            .on_change(cx.listener(move |this, checked, _, cx| {
                                let mut next = rules_fullscreen.clone();
                                next.pause_on_fullscreen = *checked;
                                this.push_rules(next);
                                cx.notify();
                            })),
                    )
                    .child(
                        Switch::new("rule-maximize")
                            .checked(rules.pause_on_maximize)
                            .label("Pause output at 0 FPS on Maximized window")
                            .on_change(cx.listener(move |this, checked, _, cx| {
                                let mut next = rules_maximize.clone();
                                next.pause_on_maximize = *checked;
                                this.push_rules(next);
                                cx.notify();
                            })),
                    )
                    .child(
                        Switch::new("rule-hypr-parallax")
                            .checked(rules.hyprland_background_parallax)
                            .label(
                                "Allow Hyprland demand-driven cursor parallax behind transparent windows",
                            )
                            .on_change(cx.listener(move |this, checked, _, cx| {
                                let mut next = rules_parallax.clone();
                                next.hyprland_background_parallax = *checked;
                                this.push_rules(next);
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .h_flex()
                            .justify_between()
                            .items_center()
                            .child(div().text_sm().child("Throttle Occupied Workspace"))
                            .child(throttle_buttons),
                    ),
            )
    }
}

impl Render for VitrailApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let status = self.status.clone();
        let rules = status.as_ref().map(|s| s.rules.clone()).unwrap_or_default();
        let globally_paused = status
            .as_ref()
            .and_then(|s| s.global_paused_override)
            .unwrap_or(false);

        let header = div()
            .h_flex()
            .justify_between()
            .items_center()
            .pb_3()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .h_flex()
                    .items_center()
                    .gap_3()
                    .child(div().text_xl().font_bold().child("Vitrail"))
                    .child(
                        div()
                            .h_flex()
                            .gap_1()
                            .child(
                                Button::new("tab-library")
                                    .small()
                                    .with_variant(if self.active_tab == ActiveTab::Library {
                                        ButtonVariant::Primary
                                    } else {
                                        ButtonVariant::Secondary
                                    })
                                    .label("Steam Library")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.active_tab = ActiveTab::Library;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("tab-workshop")
                                    .small()
                                    .with_variant(if self.active_tab == ActiveTab::Workshop {
                                        ButtonVariant::Primary
                                    } else {
                                        ButtonVariant::Secondary
                                    })
                                    .label("Steam Workshop")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.active_tab = ActiveTab::Workshop;
                                        if this.workshop.active_account.is_none()
                                            || this.workshop.items.is_empty()
                                        {
                                            this.refresh_steam_status(cx);
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("tab-studio")
                                    .small()
                                    .with_variant(if self.active_tab == ActiveTab::Studio {
                                        ButtonVariant::Primary
                                    } else {
                                        ButtonVariant::Secondary
                                    })
                                    .label("Procedural & Rules")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.active_tab = ActiveTab::Studio;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(if let Some(st) = &status {
                        Tag::success().child(format!("Daemon PID {}", st.pid))
                    } else {
                        Tag::danger().child("Daemon Offline")
                    })
                    .child(if let Some(st) = &status {
                        Tag::info().child(st.compositor.clone())
                    } else {
                        Tag::secondary().child("Wayland")
                    }),
            )
            .child(
                div()
                    .h_flex()
                    .gap_2()
                    .when(status.is_none(), |d| {
                        d.child(
                            Button::new("launch-daemon")
                                .primary()
                                .small()
                                .label("Start vitraild")
                                .on_click(|_, _, _| {
                                    if let Err(err) = spawn_daemon_process() {
                                        tracing::error!(%err, "failed to launch vitraild");
                                    }
                                }),
                        )
                    })
                    .when(status.is_some(), |d| {
                        let sock = self.socket_path.clone();
                        d.child(
                            Button::new("toggle-pause")
                                .small()
                                .icon(if globally_paused {
                                    IconName::Play
                                } else {
                                    IconName::Pause
                                })
                                .label(if globally_paused {
                                    "Resume All"
                                } else {
                                    "Pause All"
                                })
                                .on_click(move |_, _, _| {
                                    send_command_async(
                                        sock.clone(),
                                        Request::SetGlobalOverride {
                                            paused: if globally_paused { None } else { Some(true) },
                                        },
                                    );
                                }),
                        )
                    }),
            );

        let preview_banner = self.live_preview.as_ref().map(|guard| {
            div()
                .h_flex()
                .justify_between()
                .items_center()
                .p_3()
                .rounded_lg()
                .border_1()
                .border_color(theme.primary)
                .bg(theme.secondary)
                .child(
                    div()
                        .text_sm()
                        .font_semibold()
                        .child(format!("Live Preview Active: {}", guard.title)),
                )
                .child(
                    div()
                        .h_flex()
                        .gap_2()
                        .child(
                            Button::new("revert-preview")
                                .small()
                                .label("Revert")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.revert_live_preview(window, cx);
                                })),
                        )
                        .child(
                            Button::new("keep-preview")
                                .small()
                                .primary()
                                .label("Keep Applied")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.live_preview = None;
                                    cx.notify();
                                })),
                        ),
                )
        });

        let monitors_section = {
            let mut row = div().h_flex().gap_2().items_center().flex_wrap().child(
                Button::new("target-all")
                    .small()
                    .with_variant(if self.selected_target == OutputTarget::All {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Secondary
                    })
                    .label("All Monitors")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.select_target(OutputTarget::All, window, cx);
                    })),
            );

            if let Some(st) = &status {
                for out in &st.outputs {
                    let selected = matches!(
                        &self.selected_target,
                        OutputTarget::Output(name) if name == &out.name
                    );
                    row = row.child(self.render_output_card(out, selected, cx));
                }
            } else {
                row = row.child(
                    div().text_sm().text_color(theme.muted_foreground).child(
                        self.disconnect_reason
                            .clone()
                            .unwrap_or_else(|| "Waiting for vitraild...".to_string()),
                    ),
                );
            }
            row
        };

        let body: AnyElement = match self.active_tab {
            ActiveTab::Library => self.render_library_tab(cx).into_any_element(),
            ActiveTab::Workshop => self.render_workshop_tab(cx).into_any_element(),
            ActiveTab::Studio => self.render_studio_tab(rules, cx).into_any_element(),
        };

        div()
            .v_flex()
            .size_full()
            .p_5()
            .gap_3()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(header)
            .when_some(preview_banner, |d, b| d.child(b))
            .child(monitors_section)
            .child(body)
    }
}
