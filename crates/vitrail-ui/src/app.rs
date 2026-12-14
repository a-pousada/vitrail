use crate::components::display_dock::render_display_dock;
use crate::components::filter_drawer::{
    is_resolution_facet, render_active_filter_chips, render_filter_drawer,
};
use crate::components::inspector::{render_inspector, render_workshop_inspector};
use crate::components::primitives::{self, ButtonSize, ButtonVariant, NoticeTone, VitrailButton};
use crate::components::shortcuts_modal::render_shortcuts_modal;
use crate::components::sidebar::render_sidebar;
use crate::components::topbar::render_gallery_topbar;
use crate::components::wallpaper_card::{CardRenderProps, render_wallpaper_card};
use crate::image_caches::{BoundedLruImageCache, SingleHoverGifCache};
use crate::ipc_client::{DaemonFeedMessage, send_command_async, start_event_stream};
use crate::playlists_view::render_playlists_tab;
use crate::rules_view::render_rules_tab;
use crate::theme;
use crate::workshop_view::WorkshopState;
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::StyledExt as _;
use gpui_kit::component::color_picker::{ColorPickerEvent, ColorPickerState};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;
use vitrail_catalog::{
    AgeRatingFilter, Catalog, CatalogEntry, CatalogFilter, CatalogSort, SyncSummary,
};
use vitrail_format::properties::{
    ProjectPropertyDef, ProjectPropertyKind, default_property_map, parse_project_properties,
};
use vitrail_proto::{
    DaemonStatus, OutputAssignment, OutputTarget, PatchField, PauseRules, PropertyPreset,
    QualityConfig, QualityPreset, Request, ScenePropertyValue, SetOutputPrefsOptions, VideoFitMode,
    WallpaperPrefs, WallpaperPrefsPatch, WallpaperPrefsResetScope, WallpaperSpec,
    canonical_wallpaper_key_from_path, default_socket_path, scene_property_values_equal,
};
use vitrail_steam::WorkshopWallpaperType;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActiveTab {
    Library,
    Favorites,
    Workshop,
    Rules,
    Playlists,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum InspectorTab {
    #[default]
    Display,
    Properties,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum GridDensity {
    Compact,
    #[default]
    Comfortable,
    Large,
}

impl GridDensity {
    pub fn min_card_width(self) -> f32 {
        match self {
            Self::Compact => 185.0,
            Self::Comfortable => theme::MIN_CARD_WIDTH,
            Self::Large => 305.0,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Compact => "S",
            Self::Comfortable => "M",
            Self::Large => "L",
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct LivePreviewGuard {
    pub entry_id: String,
    pub title: String,
    pub target: OutputTarget,
    pub previous_assignment: OutputAssignment,
}

pub struct VitrailApp {
    pub(crate) root_focus: FocusHandle,
    pub(crate) socket_path: PathBuf,
    pub(crate) active_tab: ActiveTab,
    pub(crate) status: Option<DaemonStatus>,
    pub(crate) disconnect_reason: Option<String>,
    pub(crate) selected_target: OutputTarget,
    pub(crate) editing_assignment: OutputAssignment,

    // Procedural & video sliders
    pub(crate) speed_slider: Entity<SliderState>,
    pub(crate) intensity_slider: Entity<SliderState>,
    pub(crate) volume_slider: Entity<SliderState>,

    // Gallery filters, sort, layout & NSFW blur
    pub(crate) search_input: Entity<InputState>,
    pub(crate) type_filter: Option<WorkshopWallpaperType>,
    pub(crate) catalog_sort: CatalogSort,
    pub(crate) blur_nsfw: bool,
    pub(crate) inspector_open: bool,
    pub(crate) inspector_tab: InspectorTab,
    pub(crate) sidebar_collapsed: bool,
    pub(crate) display_dock_expanded: bool,
    pub(crate) shortcuts_modal_open: bool,
    pub(crate) grid_density: GridDensity,
    pub(crate) library_filters_open: bool,
    pub(crate) library_selected_tags: Vec<String>,
    pub(crate) library_age_rating: AgeRatingFilter,
    pub(crate) library_orientation: Option<vitrail_catalog::WallpaperOrientation>,
    pub(crate) property_filter_input: Entity<InputState>,
    pub(crate) last_grid_columns: usize,

    // Local Steam Library + 3-Tier Preview state (VRAM-bounded)
    pub(crate) all_catalog_entries: Vec<CatalogEntry>,
    pub(crate) catalog_entries: Vec<CatalogEntry>,
    pub(crate) selected_entry_id: Option<String>,
    pub(crate) sync_summary: Option<SyncSummary>,
    pub(crate) scanning_catalog: bool,
    pub(crate) info_notice: Option<String>,
    pub(crate) thumb_cache: Entity<BoundedLruImageCache>,
    pub(crate) hover_gif_cache: Entity<SingleHoverGifCache>,
    pub(crate) hovered_card_id: Option<String>,
    pub(crate) active_hover_gif: Option<(String, PathBuf)>,
    hover_task: Option<Task<()>>,
    pub(crate) live_preview: Option<LivePreviewGuard>,
    pub(crate) library_scroll: UniformListScrollHandle,
    pub(crate) inspector_scroll: ScrollHandle,
    pub(crate) rules_scroll: ScrollHandle,
    pub(crate) playlists_scroll: ScrollHandle,
    pub(crate) playlist_config: vitrail_proto::PlaylistConfig,

    // Inspector dynamic property states & staged values for non-active inspected cards
    pub(crate) inspected_props_path: Option<PathBuf>,
    pub(crate) inspected_scene_prop_defs: Vec<ProjectPropertyDef>,
    pub(crate) staged_fit: VideoFitMode,
    pub(crate) staged_scene_props: BTreeMap<String, ScenePropertyValue>,
    pub(crate) staged_scene_muted: bool,
    pub(crate) staged_scene_volume: f32,
    pub(crate) staged_video_speed: f32,
    pub(crate) staged_video_muted: bool,
    pub(crate) staged_video_volume: f32,
    pub(crate) scene_slider_states: HashMap<String, Entity<SliderState>>,
    pub(crate) scene_color_pickers: HashMap<String, Entity<ColorPickerState>>,
    pub(crate) scene_text_inputs: HashMap<String, Entity<InputState>>,
    pub(crate) wallpaper_prefs: BTreeMap<String, WallpaperPrefs>,
    scene_prop_subscriptions: Vec<Subscription>,
    prop_debounce_task: Option<Task<()>>,
    prefs_debounce_task: Option<Task<()>>,

    pub(crate) workshop: WorkshopState,

    _subscriptions: Vec<Subscription>,
    _ipc_task: Task<()>,
    _scan_task: Option<Task<()>>,
    pub(crate) _playlist_task: Option<Task<()>>,
}

impl VitrailApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let root_focus = cx.focus_handle();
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
            cx.new(|cx| InputState::new(window, cx).placeholder("Search wallpapers..."));
        let property_filter_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Filter properties..."));

        let thumb_cache = BoundedLruImageCache::new(96, cx);
        let hover_gif_cache = SingleHoverGifCache::new(cx);

        let mut subscriptions = Vec::new();
        subscriptions.push(
            cx.subscribe(&speed_slider, |this, _, event: &SliderEvent, cx| {
                if let SliderEvent::Change(val) = event {
                    let speed = val.end();
                    let changed = if this.is_inspected_entry_video_and_inactive() {
                        if (this.staged_video_speed - speed).abs() > 0.005 {
                            this.staged_video_speed = speed;
                            if let Some(entry) = this.inspected_entry().cloned() {
                                let key = Self::entry_canonical_key(&entry);
                                let patch = WallpaperPrefsPatch {
                                    speed: if (speed - 1.0).abs() < 1e-3 {
                                        PatchField::Clear
                                    } else {
                                        PatchField::Set(speed)
                                    },
                                    ..Default::default()
                                };
                                this.apply_local_prefs_patch(&key, &patch);
                                this.schedule_debounced_prefs_patch(key, patch, cx);
                            }
                            cx.notify();
                        }
                        false
                    } else {
                        match &mut this.editing_assignment.wallpaper {
                            WallpaperSpec::Procedural { speed: cur, .. }
                            | WallpaperSpec::Video { speed: cur, .. } => {
                                if (*cur - speed).abs() > 0.005 {
                                    *cur = speed;
                                    true
                                } else {
                                    false
                                }
                            }
                            WallpaperSpec::Scene { .. } | WallpaperSpec::Web { .. } => false,
                        }
                    };
                    if changed {
                        this.schedule_debounced_push(cx);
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
                        this.schedule_debounced_push(cx);
                        cx.notify();
                    }
                }
            }),
        );
        subscriptions.push(
            cx.subscribe(&volume_slider, |this, _, event: &SliderEvent, cx| {
                if let SliderEvent::Change(val) = event {
                    let vol = val.end();
                    if this.is_inspected_entry_video_and_inactive() {
                        if (this.staged_video_volume - vol).abs() > 0.005 {
                            this.staged_video_volume = vol;
                            if let Some(entry) = this.inspected_entry().cloned() {
                                let key = Self::entry_canonical_key(&entry);
                                let patch = WallpaperPrefsPatch {
                                    volume: if (vol - 0.7).abs() < 1e-3 {
                                        PatchField::Clear
                                    } else {
                                        PatchField::Set(vol)
                                    },
                                    ..Default::default()
                                };
                                this.apply_local_prefs_patch(&key, &patch);
                                this.schedule_debounced_prefs_patch(key, patch, cx);
                            }
                            cx.notify();
                        }
                    } else if this.is_inspected_entry_scene_and_inactive() {
                        if (this.staged_scene_volume - vol).abs() > 0.005 {
                            this.staged_scene_volume = vol;
                            if let Some(entry) = this.inspected_entry().cloned() {
                                let key = Self::entry_canonical_key(&entry);
                                let patch = WallpaperPrefsPatch {
                                    volume: if (vol - 1.0).abs() < 1e-3 {
                                        PatchField::Clear
                                    } else {
                                        PatchField::Set(vol)
                                    },
                                    ..Default::default()
                                };
                                this.apply_local_prefs_patch(&key, &patch);
                                this.schedule_debounced_prefs_patch(key, patch, cx);
                            }
                            cx.notify();
                        }
                    } else {
                        let changed = match &mut this.editing_assignment.wallpaper {
                            WallpaperSpec::Video {
                                volume: cur_vol, ..
                            }
                            | WallpaperSpec::Scene {
                                volume: cur_vol, ..
                            }
                            | WallpaperSpec::Web {
                                volume: cur_vol, ..
                            } => {
                                if (*cur_vol - vol).abs() > 0.005 {
                                    *cur_vol = vol;
                                    true
                                } else {
                                    false
                                }
                            }
                            WallpaperSpec::Procedural { .. } => false,
                        };
                        if changed {
                            this.schedule_debounced_push(cx);
                            cx.notify();
                        }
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
        let window_handle = window.window_handle();
        let ipc_task = cx.spawn(async move |this, cx| {
            while let Ok(msg) = rx.recv().await {
                let needs_rebuild = this.update(cx, |app, cx| match msg {
                    DaemonFeedMessage::Connected(new_status) => {
                        let first_connect = app.status.is_none();
                        app.status = Some(*new_status);
                        app.disconnect_reason = None;
                        if first_connect {
                            app.sync_editor_from_selection();
                        }
                        cx.notify();
                        if first_connect { 1u8 } else { 0u8 }
                    }
                    DaemonFeedMessage::WallpaperPrefsSnapshot(map) => {
                        app.wallpaper_prefs = map;
                        cx.notify();
                        2u8
                    }
                    DaemonFeedMessage::WallpaperPrefsUpdated { key, prefs } => {
                        let affects_inspected = app
                            .inspected_entry()
                            .is_some_and(|e| Self::entry_canonical_key(e) == key);
                        match prefs {
                            Some(p) => {
                                app.wallpaper_prefs.insert(key, p);
                            }
                            None => {
                                app.wallpaper_prefs.remove(&key);
                            }
                        }
                        cx.notify();
                        if affects_inspected { 2u8 } else { 0u8 }
                    }
                    DaemonFeedMessage::Disconnected(reason) => {
                        app.status = None;
                        app.disconnect_reason = Some(reason);
                        cx.notify();
                        0u8
                    }
                });
                match needs_rebuild {
                    Ok(1) => {
                        let _ = window_handle.update(cx, |_, window, cx| {
                            let _ = this.update(cx, |app, cx| {
                                app.sync_selection_to_active_output(window, cx);
                            });
                        });
                    }
                    Ok(2) => {
                        let _ = window_handle.update(cx, |_, window, cx| {
                            let _ = this.update(cx, |app, cx| {
                                app.rebuild_inspected_controls(window, cx);
                                cx.notify();
                            });
                        });
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
        });

        let workshop = WorkshopState::new(window, cx, &mut subscriptions);
        let active_cfg =
            vitrail_proto::ActiveConfig::load_or_default(&vitrail_proto::default_config_path())
                .unwrap_or_default();
        let playlist_config = active_cfg.playlists;
        let wallpaper_prefs = BTreeMap::new();

        let mut app = Self {
            root_focus,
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
            type_filter: None,
            catalog_sort: CatalogSort::NewestFirst,
            blur_nsfw: true,
            inspector_open: true,
            sidebar_collapsed: false,
            display_dock_expanded: true,
            shortcuts_modal_open: false,
            inspector_tab: InspectorTab::Display,
            grid_density: GridDensity::Comfortable,
            library_filters_open: false,
            library_selected_tags: Vec::new(),
            library_age_rating: AgeRatingFilter::All,
            library_orientation: None,
            property_filter_input,
            last_grid_columns: 3,
            all_catalog_entries: Vec::new(),
            catalog_entries: Vec::new(),
            selected_entry_id: None,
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
            inspector_scroll: ScrollHandle::new(),
            rules_scroll: ScrollHandle::new(),
            playlists_scroll: ScrollHandle::new(),
            playlist_config,
            inspected_props_path: None,
            inspected_scene_prop_defs: Vec::new(),
            staged_fit: VideoFitMode::Cover,
            staged_scene_props: BTreeMap::new(),
            staged_scene_muted: false,
            staged_scene_volume: 1.0,
            staged_video_speed: 1.0,
            staged_video_muted: true,
            staged_video_volume: 0.7,
            scene_slider_states: HashMap::new(),
            scene_color_pickers: HashMap::new(),
            scene_text_inputs: HashMap::new(),
            wallpaper_prefs,
            scene_prop_subscriptions: Vec::new(),
            prop_debounce_task: None,
            prefs_debounce_task: None,
            workshop,
            _subscriptions: subscriptions,
            _ipc_task: ipc_task,
            _scan_task: None,
            _playlist_task: None,
        };

        app.trigger_steam_scan_with_window(window, cx);
        app.refresh_steam_status(cx);
        app
    }

    pub(crate) fn entry_canonical_key(entry: &CatalogEntry) -> String {
        match entry.wallpaper_type {
            WorkshopWallpaperType::Video => canonical_wallpaper_key_from_path(&entry.entry_path),
            _ => canonical_wallpaper_key_from_path(&entry.root_dir),
        }
    }

    pub(crate) fn entry_prefs(&self, entry: &CatalogEntry) -> Option<&WallpaperPrefs> {
        self.wallpaper_prefs.get(&Self::entry_canonical_key(entry))
    }

    pub(crate) fn entry_presets(&self, entry: &CatalogEntry) -> Vec<PropertyPreset> {
        self.entry_prefs(entry)
            .map(|p| p.presets.clone())
            .unwrap_or_default()
    }

    pub(crate) fn inspected_quality_override(&self, entry: &CatalogEntry) -> Option<QualityPreset> {
        self.entry_prefs(entry).and_then(|p| p.quality)
    }

    pub(crate) fn inherited_quality_label(&self) -> String {
        if let Some(out_q) = self.editing_assignment.quality_override
            && out_q != QualityPreset::Custom
        {
            return format!("Output: {}", out_q.display_name());
        }
        let global_preset = self
            .status
            .as_ref()
            .map(|s| s.quality.preset)
            .unwrap_or_default();
        global_preset.display_name().to_string()
    }

    fn apply_local_prefs_patch(&mut self, key: &str, patch: &WallpaperPrefsPatch) {
        let entry = self.wallpaper_prefs.entry(key.to_string()).or_default();
        entry.apply_patch(patch);
        *entry = entry.clone().sanitized();
        if entry.is_completely_empty() {
            self.wallpaper_prefs.remove(key);
        }
    }

    pub(crate) fn favorites_count(&self) -> usize {
        self.all_catalog_entries
            .iter()
            .filter(|e| e.is_favorite)
            .count()
    }

    pub(crate) fn find_entry_for_spec(&self, spec: &WallpaperSpec) -> Option<&CatalogEntry> {
        let path = match spec {
            WallpaperSpec::Video { path, .. }
            | WallpaperSpec::Scene { path, .. }
            | WallpaperSpec::Web { path, .. } => path,
            WallpaperSpec::Procedural { .. } => return None,
        };
        self.all_catalog_entries
            .iter()
            .find(|e| e.entry_path == *path || e.root_dir == *path)
    }

    pub(crate) fn resolve_wallpaper_title(&self, spec: &WallpaperSpec) -> String {
        if let Some(entry) = self.find_entry_for_spec(spec) {
            return entry.title.clone();
        }
        match spec {
            WallpaperSpec::Procedural { preset, .. } => preset.display_name().to_string(),
            WallpaperSpec::Video { path, .. }
            | WallpaperSpec::Scene { path, .. }
            | WallpaperSpec::Web { path, .. } => path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("Wallpaper")
                .to_string(),
        }
    }

    pub(crate) fn resolve_wallpaper_thumb(&self, spec: &WallpaperSpec) -> Option<PathBuf> {
        self.find_entry_for_spec(spec)
            .and_then(|e| e.thumb_static_path.clone())
    }

    pub(crate) fn inspected_entry(&self) -> Option<&CatalogEntry> {
        if let Some(id) = &self.selected_entry_id {
            if let Some(entry) = self.all_catalog_entries.iter().find(|e| &e.id == id) {
                return Some(entry);
            }
            if let Some(entry) = self.catalog_entries.iter().find(|e| &e.id == id) {
                return Some(entry);
            }
        }
        self.find_entry_for_spec(&self.editing_assignment.wallpaper)
            .or_else(|| self.catalog_entries.first())
    }

    pub(crate) fn entry_matches_editing(&self, entry: &CatalogEntry) -> bool {
        match &self.editing_assignment.wallpaper {
            WallpaperSpec::Video { path, .. } => *path == entry.entry_path,
            WallpaperSpec::Scene { path, .. } | WallpaperSpec::Web { path, .. } => {
                *path == entry.root_dir
            }
            WallpaperSpec::Procedural { .. } => false,
        }
    }

    pub(crate) fn is_entry_applied_on_target(&self, entry: &CatalogEntry) -> bool {
        if let Some(status) = &self.status {
            let assignment = match &self.selected_target {
                OutputTarget::All => status.outputs.first().map(|o| &o.assignment),
                OutputTarget::Output(name) => status
                    .outputs
                    .iter()
                    .find(|o| o.name == *name)
                    .map(|o| &o.assignment),
            };
            if let Some(a) = assignment {
                return match &a.wallpaper {
                    WallpaperSpec::Video { path, .. } => *path == entry.entry_path,
                    WallpaperSpec::Scene { path, .. } | WallpaperSpec::Web { path, .. } => {
                        *path == entry.root_dir
                    }
                    WallpaperSpec::Procedural { .. } => false,
                };
            }
        }
        self.entry_matches_editing(entry)
    }

    pub(crate) fn is_entry_in_live_preview(&self, entry: &CatalogEntry) -> bool {
        self.live_preview
            .as_ref()
            .map(|g| g.entry_id == entry.id)
            .unwrap_or(false)
    }

    fn is_inspected_entry_video_and_inactive(&self) -> bool {
        if let Some(entry) = self.inspected_entry() {
            entry.wallpaper_type == WorkshopWallpaperType::Video
                && !self.entry_matches_editing(entry)
        } else {
            false
        }
    }

    fn is_inspected_entry_scene_and_inactive(&self) -> bool {
        if let Some(entry) = self.inspected_entry() {
            matches!(
                entry.wallpaper_type,
                WorkshopWallpaperType::Scene | WorkshopWallpaperType::Web
            ) && !self.entry_matches_editing(entry)
        } else {
            false
        }
    }

    pub(crate) fn inspected_scene_audio(&self) -> (bool, f32) {
        if let Some(entry) = self.inspected_entry()
            && self.entry_matches_editing(entry)
            && let WallpaperSpec::Scene { muted, volume, .. }
            | WallpaperSpec::Web { muted, volume, .. } = self.editing_assignment.wallpaper
        {
            return (muted, volume);
        }
        (self.staged_scene_muted, self.staged_scene_volume)
    }

    pub(crate) fn inspected_fit(&self) -> VideoFitMode {
        if let Some(entry) = self.inspected_entry()
            && self.entry_matches_editing(entry)
        {
            return match self.editing_assignment.wallpaper {
                WallpaperSpec::Video { fit, .. }
                | WallpaperSpec::Scene { fit, .. }
                | WallpaperSpec::Web { fit, .. } => fit,
                WallpaperSpec::Procedural { .. } => self.staged_fit,
            };
        }
        self.staged_fit
    }

    pub(crate) fn inspected_scene_values(&self) -> BTreeMap<String, ScenePropertyValue> {
        let mut merged = default_property_map(&self.inspected_scene_prop_defs);
        if let Some(entry) = self.inspected_entry()
            && self.entry_matches_editing(entry)
            && let WallpaperSpec::Scene { properties, .. } | WallpaperSpec::Web { properties, .. } =
                &self.editing_assignment.wallpaper
        {
            for (k, v) in properties {
                merged.insert(k.clone(), v.clone());
            }
            return merged;
        }
        for (k, v) in &self.staged_scene_props {
            merged.insert(k.clone(), v.clone());
        }
        merged
    }

    pub(crate) fn inspected_video_params(&self) -> (f32, bool, f32) {
        if let Some(entry) = self.inspected_entry()
            && self.entry_matches_editing(entry)
            && let WallpaperSpec::Video {
                speed,
                muted,
                volume,
                ..
            } = self.editing_assignment.wallpaper
        {
            return (speed, muted, volume);
        }
        (
            self.staged_video_speed,
            self.staged_video_muted,
            self.staged_video_volume,
        )
    }

    pub(crate) fn switch_tab(
        &mut self,
        tab: ActiveTab,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_tab == tab {
            return;
        }
        self.active_tab = tab;
        match tab {
            ActiveTab::Library | ActiveTab::Favorites => {
                self.reload_catalog_view(cx);
            }
            ActiveTab::Workshop => {
                if self.workshop.active_account.is_none() || self.workshop.items.is_empty() {
                    self.refresh_steam_status(cx);
                }
            }
            ActiveTab::Rules | ActiveTab::Playlists => {}
        }
        cx.notify();
    }

    pub(crate) fn toggle_favorite(&mut self, entry_id: String, cx: &mut Context<Self>) {
        let next_fav = self
            .all_catalog_entries
            .iter()
            .find(|e| e.id == entry_id)
            .map(|e| !e.is_favorite)
            .unwrap_or(true);

        for entry in &mut self.all_catalog_entries {
            if entry.id == entry_id {
                entry.is_favorite = next_fav;
            }
        }
        for entry in &mut self.catalog_entries {
            if entry.id == entry_id {
                entry.is_favorite = next_fav;
            }
        }
        if self.active_tab == ActiveTab::Favorites && !next_fav {
            self.catalog_entries.retain(|e| e.id != entry_id);
        }

        let id_for_db = entry_id.clone();
        cx.spawn(async move |_this, _cx| {
            let _ = smol::unblock(move || {
                let cat = Catalog::open_default()?;
                cat.set_favorite(&id_for_db, next_fav)
            })
            .await;
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn select_catalog_entry(
        &mut self,
        entry_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.selected_entry_id.as_deref() == Some(entry_id.as_str()) {
            return;
        }
        self.selected_entry_id = Some(entry_id);
        self.property_filter_input
            .update(cx, |inp, cx| inp.set_value("", window, cx));
        self.inspector_scroll.set_offset(point(px(0.0), px(0.0)));
        self.rebuild_inspected_controls(window, cx);
        cx.notify();
    }

    fn sync_selection_to_active_output(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(active) = self
            .find_entry_for_spec(&self.editing_assignment.wallpaper)
            .cloned()
        {
            self.selected_entry_id = Some(active.id);
        } else if self.selected_entry_id.is_none()
            && let Some(first) = self.catalog_entries.first()
        {
            self.selected_entry_id = Some(first.id.clone());
        }
        self.rebuild_inspected_controls(window, cx);
        self.sync_sliders_from_editing(window, cx);
        cx.notify();
    }

    fn rebuild_inspected_controls(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.inspected_entry().cloned() else {
            self.inspected_props_path = None;
            self.inspected_scene_prop_defs.clear();
            self.scene_slider_states.clear();
            self.scene_color_pickers.clear();
            self.scene_text_inputs.clear();
            self.scene_prop_subscriptions.clear();
            return;
        };

        let is_active = self.entry_matches_editing(&entry);
        let saved_prefs = self.entry_prefs(&entry).cloned();

        match entry.wallpaper_type {
            WorkshopWallpaperType::Scene | WorkshopWallpaperType::Web => {
                let defs = parse_project_properties(&entry.root_dir.join("project.json"))
                    .unwrap_or_default();
                let (values, muted, volume) = if is_active
                    && let WallpaperSpec::Scene {
                        properties,
                        fit,
                        muted,
                        volume,
                        ..
                    }
                    | WallpaperSpec::Web {
                        properties,
                        fit,
                        muted,
                        volume,
                        ..
                    } = &self.editing_assignment.wallpaper
                {
                    self.staged_fit = *fit;
                    let mut merged = default_property_map(&defs);
                    for (k, v) in properties {
                        merged.insert(k.clone(), v.clone());
                    }
                    (merged, *muted, *volume)
                } else {
                    let mut merged = default_property_map(&defs);
                    if let Some(saved) = &saved_prefs {
                        for (k, v) in &saved.properties {
                            merged.insert(k.clone(), v.clone());
                        }
                    }
                    self.staged_fit = saved_prefs
                        .as_ref()
                        .and_then(|p| p.fit)
                        .unwrap_or(VideoFitMode::Cover);
                    let muted = saved_prefs.as_ref().and_then(|p| p.muted).unwrap_or(false);
                    let volume = saved_prefs.as_ref().and_then(|p| p.volume).unwrap_or(1.0);
                    (merged, muted, volume)
                };

                self.staged_scene_muted = muted;
                self.staged_scene_volume = volume;
                self.volume_slider
                    .update(cx, |s, cx| s.set_value(volume, window, cx));

                self.inspected_props_path = Some(entry.root_dir.clone());
                self.inspected_scene_prop_defs = defs.clone();
                self.staged_scene_props = values.clone();

                self.scene_slider_states.clear();
                self.scene_color_pickers.clear();
                self.scene_text_inputs.clear();
                self.scene_prop_subscriptions.clear();

                for def in &defs {
                    let key = def.key.clone();
                    match &def.kind {
                        ProjectPropertyKind::Slider {
                            min,
                            max,
                            step,
                            default,
                        } => {
                            let cur = match values.get(&key) {
                                Some(ScenePropertyValue::Float(v)) => *v,
                                _ => *default,
                            };
                            let min_v = *min;
                            let max_v = if *max > *min { *max } else { *min + 1.0 };
                            let step_v = (*step).max(0.001);
                            let slider = cx.new(|_| {
                                SliderState::new()
                                    .min(min_v)
                                    .max(max_v)
                                    .step(step_v)
                                    .default_value(cur.clamp(min_v, max_v))
                            });
                            let k = key.clone();
                            self.scene_prop_subscriptions.push(cx.subscribe(
                                &slider,
                                move |this, _, event: &SliderEvent, cx| {
                                    if let SliderEvent::Change(val) = event {
                                        this.set_inspected_scene_property(
                                            k.clone(),
                                            ScenePropertyValue::Float(val.end()),
                                            true,
                                            cx,
                                        );
                                    }
                                },
                            ));
                            self.scene_slider_states.insert(key, slider);
                        }
                        ProjectPropertyKind::Color { default } => {
                            let cur = match values.get(&key) {
                                Some(ScenePropertyValue::Color(rgb)) => *rgb,
                                _ => *default,
                            };
                            let initial_hsla = theme::rgb_f32_to_hsla(cur);
                            let picker = cx.new(|cx| {
                                ColorPickerState::new(window, cx).default_value(initial_hsla)
                            });
                            let k = key.clone();
                            self.scene_prop_subscriptions.push(cx.subscribe(
                                &picker,
                                move |this, _, event: &ColorPickerEvent, cx| {
                                    if let ColorPickerEvent::Change(Some(hsla_col)) = event {
                                        let rgb = theme::hsla_to_rgb_f32(*hsla_col);
                                        this.set_inspected_scene_property(
                                            k.clone(),
                                            ScenePropertyValue::Color(rgb),
                                            false,
                                            cx,
                                        );
                                    }
                                },
                            ));
                            self.scene_color_pickers.insert(key, picker);
                        }
                        ProjectPropertyKind::Text { default } => {
                            let cur = match values.get(&key) {
                                Some(ScenePropertyValue::String(s)) => s.clone(),
                                _ => default.clone(),
                            };
                            let input = cx.new(|cx| {
                                InputState::new(window, cx)
                                    .default_value(cur)
                                    .placeholder("Value...")
                            });
                            let k = key.clone();
                            self.scene_prop_subscriptions.push(cx.subscribe_in(
                                &input,
                                window,
                                move |this, state, event: &InputEvent, _window, cx| {
                                    if matches!(
                                        event,
                                        InputEvent::Change | InputEvent::PressEnter { .. }
                                    ) {
                                        let val = state.read(cx).value().to_string();
                                        this.set_inspected_scene_property(
                                            k.clone(),
                                            ScenePropertyValue::String(val),
                                            true,
                                            cx,
                                        );
                                    }
                                },
                            ));
                            self.scene_text_inputs.insert(key, input);
                        }
                        ProjectPropertyKind::Bool { .. } | ProjectPropertyKind::Combo { .. } => {}
                    }
                }
            }
            WorkshopWallpaperType::Video => {
                self.inspected_props_path = None;
                self.inspected_scene_prop_defs.clear();
                self.scene_slider_states.clear();
                self.scene_color_pickers.clear();
                self.scene_text_inputs.clear();
                self.scene_prop_subscriptions.clear();

                let (fit, speed, muted, volume) = if is_active
                    && let WallpaperSpec::Video {
                        fit,
                        speed,
                        muted,
                        volume,
                        ..
                    } = self.editing_assignment.wallpaper
                {
                    (fit, speed, muted, volume)
                } else {
                    (
                        saved_prefs
                            .as_ref()
                            .and_then(|p| p.fit)
                            .unwrap_or(VideoFitMode::Cover),
                        saved_prefs.as_ref().and_then(|p| p.speed).unwrap_or(1.0),
                        saved_prefs.as_ref().and_then(|p| p.muted).unwrap_or(true),
                        saved_prefs.as_ref().and_then(|p| p.volume).unwrap_or(0.7),
                    )
                };
                self.staged_fit = fit;
                self.staged_video_speed = speed;
                self.staged_video_muted = muted;
                self.staged_video_volume = volume;
                self.speed_slider
                    .update(cx, |s, cx| s.set_value(speed, window, cx));
                self.volume_slider
                    .update(cx, |s, cx| s.set_value(volume, window, cx));
            }
            _ => {
                self.inspected_props_path = None;
                self.inspected_scene_prop_defs.clear();
                self.scene_slider_states.clear();
                self.scene_color_pickers.clear();
                self.scene_text_inputs.clear();
                self.scene_prop_subscriptions.clear();
            }
        }
    }

    pub(crate) fn set_inspected_scene_property(
        &mut self,
        key: String,
        value: ScenePropertyValue,
        debounce: bool,
        cx: &mut Context<Self>,
    ) {
        self.staged_scene_props.insert(key.clone(), value.clone());
        let Some(entry) = self.inspected_entry().cloned() else {
            return;
        };
        let is_active = self.entry_matches_editing(&entry);
        let is_default = self
            .inspected_scene_prop_defs
            .iter()
            .find(|d| d.key == key)
            .is_some_and(|d| scene_property_values_equal(&value, &d.default_value()));

        if is_active
            && let WallpaperSpec::Scene { properties, .. } | WallpaperSpec::Web { properties, .. } =
                &mut self.editing_assignment.wallpaper
        {
            properties.insert(key, value);
            if debounce {
                self.schedule_debounced_push(cx);
            } else {
                self.push_assignment();
            }
        } else {
            let wp_key = Self::entry_canonical_key(&entry);
            let mut props_patch = BTreeMap::new();
            props_patch.insert(key, (!is_default).then_some(value));
            let patch = WallpaperPrefsPatch {
                properties: props_patch,
                ..Default::default()
            };
            self.apply_local_prefs_patch(&wp_key, &patch);
            if debounce {
                self.schedule_debounced_prefs_patch(wp_key, patch, cx);
            } else {
                self.push_wallpaper_prefs_patch(wp_key, patch);
            }
        }
        cx.notify();
    }

    pub(crate) fn set_inspected_scene_color(
        &mut self,
        key: String,
        rgb: [f32; 3],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(picker) = self.scene_color_pickers.get(&key) {
            picker.update(cx, |p, cx| {
                p.set_value(theme::rgb_f32_to_hsla(rgb), window, cx);
            });
        }
        self.set_inspected_scene_property(key, ScenePropertyValue::Color(rgb), false, cx);
    }

    pub(crate) fn set_inspected_video_muted(&mut self, muted: bool, cx: &mut Context<Self>) {
        self.staged_video_muted = muted;
        let Some(entry) = self.inspected_entry().cloned() else {
            return;
        };
        if self.entry_matches_editing(&entry)
            && let WallpaperSpec::Video { muted: m, .. } = &mut self.editing_assignment.wallpaper
        {
            *m = muted;
            self.push_assignment();
        } else {
            let wp_key = Self::entry_canonical_key(&entry);
            let patch = WallpaperPrefsPatch {
                muted: if muted {
                    PatchField::Clear
                } else {
                    PatchField::Set(false)
                },
                ..Default::default()
            };
            self.apply_local_prefs_patch(&wp_key, &patch);
            self.push_wallpaper_prefs_patch(wp_key, patch);
        }
        cx.notify();
    }

    pub(crate) fn set_inspected_scene_muted(&mut self, muted: bool, cx: &mut Context<Self>) {
        self.staged_scene_muted = muted;
        let Some(entry) = self.inspected_entry().cloned() else {
            return;
        };
        if self.entry_matches_editing(&entry)
            && let WallpaperSpec::Scene { muted: m, .. } | WallpaperSpec::Web { muted: m, .. } =
                &mut self.editing_assignment.wallpaper
        {
            *m = muted;
            self.push_assignment();
        } else {
            let wp_key = Self::entry_canonical_key(&entry);
            let patch = WallpaperPrefsPatch {
                muted: if !muted {
                    PatchField::Clear
                } else {
                    PatchField::Set(true)
                },
                ..Default::default()
            };
            self.apply_local_prefs_patch(&wp_key, &patch);
            self.push_wallpaper_prefs_patch(wp_key, patch);
        }
        cx.notify();
    }

    pub(crate) fn set_inspected_fit(&mut self, fit: VideoFitMode, cx: &mut Context<Self>) {
        self.staged_fit = fit;
        let Some(entry) = self.inspected_entry().cloned() else {
            return;
        };
        if self.entry_matches_editing(&entry) {
            match &mut self.editing_assignment.wallpaper {
                WallpaperSpec::Video { fit: cur, .. }
                | WallpaperSpec::Scene { fit: cur, .. }
                | WallpaperSpec::Web { fit: cur, .. } => {
                    *cur = fit;
                    self.push_assignment();
                }
                WallpaperSpec::Procedural { .. } => {}
            }
        } else {
            let wp_key = Self::entry_canonical_key(&entry);
            let patch = WallpaperPrefsPatch {
                fit: if fit == VideoFitMode::Cover {
                    PatchField::Clear
                } else {
                    PatchField::Set(fit)
                },
                ..Default::default()
            };
            self.apply_local_prefs_patch(&wp_key, &patch);
            self.push_wallpaper_prefs_patch(wp_key, patch);
        }
        cx.notify();
    }

    pub(crate) fn set_inspected_quality(
        &mut self,
        quality: Option<QualityPreset>,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.inspected_entry().cloned() else {
            return;
        };
        let wp_key = Self::entry_canonical_key(&entry);
        let patch = WallpaperPrefsPatch {
            quality: match quality {
                Some(q) if q != QualityPreset::Custom => PatchField::Set(q),
                _ => PatchField::Clear,
            },
            ..Default::default()
        };
        self.apply_local_prefs_patch(&wp_key, &patch);
        self.push_wallpaper_prefs_patch(wp_key, patch);
        cx.notify();
    }

    pub(crate) fn reset_inspected_properties(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.inspected_entry().cloned() else {
            return;
        };
        let wp_key = Self::entry_canonical_key(&entry);
        let is_active = self.entry_matches_editing(&entry);

        if let Some(saved) = self.wallpaper_prefs.get_mut(&wp_key) {
            saved.reset(WallpaperPrefsResetScope::PropertiesOnly);
            if saved.is_completely_empty() {
                self.wallpaper_prefs.remove(&wp_key);
            }
        }
        send_command_async(
            self.socket_path.clone(),
            Request::ResetWallpaperPrefs {
                key: wp_key,
                scope: WallpaperPrefsResetScope::PropertiesOnly,
            },
        );

        match entry.wallpaper_type {
            WorkshopWallpaperType::Scene | WorkshopWallpaperType::Web => {
                let defaults = default_property_map(&self.inspected_scene_prop_defs);
                self.staged_scene_props = defaults.clone();
                if is_active
                    && let WallpaperSpec::Scene { properties, .. }
                    | WallpaperSpec::Web { properties, .. } =
                        &mut self.editing_assignment.wallpaper
                {
                    *properties = defaults;
                }
                self.rebuild_inspected_controls(window, cx);
            }
            WorkshopWallpaperType::Video => {
                self.reset_inspected_all_prefs(window, cx);
                return;
            }
            _ => {}
        }
        cx.notify();
    }

    pub(crate) fn reset_inspected_all_prefs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.inspected_entry().cloned() else {
            return;
        };
        let wp_key = Self::entry_canonical_key(&entry);
        let is_active = self.entry_matches_editing(&entry);

        // Guardrail #1: preserves named PropertyPresets while clearing all live preferences.
        if let Some(saved) = self.wallpaper_prefs.get_mut(&wp_key) {
            saved.reset(WallpaperPrefsResetScope::All);
            if saved.is_completely_empty() {
                self.wallpaper_prefs.remove(&wp_key);
            }
        }
        send_command_async(
            self.socket_path.clone(),
            Request::ResetWallpaperPrefs {
                key: wp_key,
                scope: WallpaperPrefsResetScope::All,
            },
        );

        self.staged_fit = VideoFitMode::Cover;
        match entry.wallpaper_type {
            WorkshopWallpaperType::Scene | WorkshopWallpaperType::Web => {
                let defaults = default_property_map(&self.inspected_scene_prop_defs);
                self.staged_scene_props = defaults.clone();
                self.staged_scene_muted = false;
                self.staged_scene_volume = 1.0;
                if is_active
                    && let WallpaperSpec::Scene {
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
                    } = &mut self.editing_assignment.wallpaper
                {
                    *fit = VideoFitMode::Cover;
                    *properties = defaults;
                    *muted = false;
                    *volume = 1.0;
                }
                self.rebuild_inspected_controls(window, cx);
            }
            WorkshopWallpaperType::Video => {
                self.staged_video_speed = 1.0;
                self.staged_video_muted = true;
                self.staged_video_volume = 0.7;
                if is_active
                    && let WallpaperSpec::Video {
                        fit,
                        speed,
                        muted,
                        volume,
                        ..
                    } = &mut self.editing_assignment.wallpaper
                {
                    *fit = VideoFitMode::Cover;
                    *speed = 1.0;
                    *muted = true;
                    *volume = 0.7;
                }
                self.speed_slider
                    .update(cx, |s, cx| s.set_value(1.0, window, cx));
                self.volume_slider
                    .update(cx, |s, cx| s.set_value(0.7, window, cx));
            }
            _ => {}
        }
        cx.notify();
    }

    pub(crate) fn save_current_property_preset(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self.inspected_entry().cloned() else {
            return;
        };
        let wp_key = Self::entry_canonical_key(&entry);
        let all_vals = self.inspected_scene_values();
        let defaults = default_property_map(&self.inspected_scene_prop_defs);
        let mut sparse = BTreeMap::new();
        for (k, v) in all_vals {
            let is_default = defaults
                .get(&k)
                .is_some_and(|d| scene_property_values_equal(&v, d));
            if !is_default {
                sparse.insert(k, v);
            }
        }
        let next_idx = self.entry_presets(&entry).len() + 1;
        let preset = PropertyPreset {
            name: format!("Preset {next_idx}"),
            properties: sparse,
        };
        self.wallpaper_prefs
            .entry(wp_key.clone())
            .or_default()
            .presets
            .push(preset.clone());
        send_command_async(
            self.socket_path.clone(),
            Request::SavePropertyPreset {
                key: wp_key,
                preset,
            },
        );
        cx.notify();
    }

    pub(crate) fn apply_property_preset(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.inspected_entry().cloned() else {
            return;
        };
        let Some(preset_props) = self
            .entry_presets(&entry)
            .into_iter()
            .find(|p| p.name == name)
            .map(|p| p.properties)
        else {
            return;
        };
        let mut merged = default_property_map(&self.inspected_scene_prop_defs);
        for (k, v) in &preset_props {
            merged.insert(k.clone(), v.clone());
        }
        self.staged_scene_props = merged.clone();
        if self.entry_matches_editing(&entry)
            && let WallpaperSpec::Scene { properties, .. } | WallpaperSpec::Web { properties, .. } =
                &mut self.editing_assignment.wallpaper
        {
            *properties = merged;
            self.push_assignment();
        } else {
            let wp_key = Self::entry_canonical_key(&entry);
            let patch = WallpaperPrefsPatch {
                properties: preset_props
                    .into_iter()
                    .map(|(k, v)| (k, Some(v)))
                    .collect(),
                replace_properties: true,
                ..Default::default()
            };
            self.apply_local_prefs_patch(&wp_key, &patch);
            self.push_wallpaper_prefs_patch(wp_key, patch);
        }
        self.rebuild_inspected_controls(window, cx);
        cx.notify();
    }

    pub(crate) fn delete_property_preset(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(entry) = self.inspected_entry().cloned() else {
            return;
        };
        let wp_key = Self::entry_canonical_key(&entry);
        if let Some(prefs) = self.wallpaper_prefs.get_mut(&wp_key) {
            prefs.presets.retain(|p| p.name != name);
            if prefs.is_completely_empty() {
                self.wallpaper_prefs.remove(&wp_key);
            }
        }
        send_command_async(
            self.socket_path.clone(),
            Request::DeletePropertyPreset {
                key: wp_key,
                name: name.to_string(),
            },
        );
        cx.notify();
    }

    fn push_wallpaper_prefs_patch(&self, key: String, patch: WallpaperPrefsPatch) {
        send_command_async(
            self.socket_path.clone(),
            Request::SetWallpaperPrefs { key, patch },
        );
    }

    fn schedule_debounced_prefs_patch(
        &mut self,
        key: String,
        patch: WallpaperPrefsPatch,
        cx: &mut Context<Self>,
    ) {
        self.prefs_debounce_task = Some(cx.spawn(async move |this, cx| {
            smol::Timer::after(Duration::from_millis(75)).await;
            let _ = this.update(cx, |app, _cx| {
                app.push_wallpaper_prefs_patch(key, patch);
            });
        }));
    }

    fn schedule_debounced_push(&mut self, cx: &mut Context<Self>) {
        self.prop_debounce_task = Some(cx.spawn(async move |this, cx| {
            smol::Timer::after(Duration::from_millis(75)).await;
            let _ = this.update(cx, |app, _cx| {
                app.push_assignment();
            });
        }));
    }

    fn trigger_steam_scan_with_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.scanning_catalog {
            return;
        }
        self.scanning_catalog = true;
        let search = self.search_input.read(cx).value().to_string();
        let wp_type = self.type_filter;
        let favorites_only = self.active_tab == ActiveTab::Favorites;
        let sort = self.catalog_sort;
        let (any_tags, required_tags): (Vec<String>, Vec<String>) = self
            .library_selected_tags
            .iter()
            .cloned()
            .partition(|t| is_resolution_facet(t));
        let orientations = self.library_orientation.into_iter().collect();
        let age_rating = self.library_age_rating;
        let window_handle = window.window_handle();

        self._scan_task = Some(cx.spawn(async move |this, cx| {
            let result = smol::unblock(move || {
                let mut cat = Catalog::open_default()?;
                let summary = cat.sync_from_steam(&[])?;
                let all_entries = cat.query(&CatalogFilter::default())?;
                let entries = cat.query(&CatalogFilter {
                    search,
                    wallpaper_type: wp_type,
                    favorites_only,
                    sort,
                    required_tags,
                    any_tags,
                    orientations,
                    age_rating,
                    ..Default::default()
                })?;
                anyhow::Ok((summary, all_entries, entries))
            })
            .await;

            let mut need_sync = false;
            let _ = this.update(cx, |app, cx| {
                app.scanning_catalog = false;
                match result {
                    Ok((summary, all_entries, entries)) => {
                        app.sync_summary = Some(summary);
                        app.all_catalog_entries = all_entries;
                        app.catalog_entries = entries;
                        app.info_notice = None;
                        need_sync = app.selected_entry_id.is_none();
                    }
                    Err(err) => {
                        app.info_notice = Some(format!("Catalog scan error: {err}"));
                    }
                }
                cx.notify();
            });
            if need_sync {
                let _ = window_handle.update(cx, |_, window, cx| {
                    let _ = this.update(cx, |app, cx| {
                        app.sync_selection_to_active_output(window, cx);
                    });
                });
            }
        }));
        cx.notify();
    }

    pub(crate) fn trigger_steam_scan(&mut self, cx: &mut Context<Self>) {
        if self.scanning_catalog {
            return;
        }
        self.scanning_catalog = true;
        let search = self.search_input.read(cx).value().to_string();
        let wp_type = self.type_filter;
        let favorites_only = self.active_tab == ActiveTab::Favorites;
        let sort = self.catalog_sort;
        let (any_tags, required_tags): (Vec<String>, Vec<String>) = self
            .library_selected_tags
            .iter()
            .cloned()
            .partition(|t| is_resolution_facet(t));
        let orientations = self.library_orientation.into_iter().collect();
        let age_rating = self.library_age_rating;

        self._scan_task = Some(cx.spawn(async move |this, cx| {
            let result = smol::unblock(move || {
                let mut cat = Catalog::open_default()?;
                let summary = cat.sync_from_steam(&[])?;
                let all_entries = cat.query(&CatalogFilter::default())?;
                let entries = cat.query(&CatalogFilter {
                    search,
                    wallpaper_type: wp_type,
                    favorites_only,
                    sort,
                    required_tags,
                    any_tags,
                    orientations,
                    age_rating,
                    ..Default::default()
                })?;
                anyhow::Ok((summary, all_entries, entries))
            })
            .await;

            let _ = this.update(cx, |app, cx| {
                app.scanning_catalog = false;
                match result {
                    Ok((summary, all_entries, entries)) => {
                        app.sync_summary = Some(summary);
                        app.all_catalog_entries = all_entries;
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
        let favorites_only = self.active_tab == ActiveTab::Favorites;
        let sort = self.catalog_sort;
        let (any_tags, required_tags): (Vec<String>, Vec<String>) = self
            .library_selected_tags
            .iter()
            .cloned()
            .partition(|t| is_resolution_facet(t));
        let orientations = self.library_orientation.into_iter().collect();
        let age_rating = self.library_age_rating;

        self._scan_task = Some(cx.spawn(async move |this, cx| {
            let entries = smol::unblock(move || {
                let cat = Catalog::open_default()?;
                let all_entries = cat.query(&CatalogFilter::default())?;
                let filtered = cat.query(&CatalogFilter {
                    search,
                    wallpaper_type: wp_type,
                    favorites_only,
                    sort,
                    required_tags,
                    any_tags,
                    orientations,
                    age_rating,
                    ..Default::default()
                })?;
                anyhow::Ok((all_entries, filtered))
            })
            .await;

            let _ = this.update(cx, |app, cx| {
                if let Ok((all_entries, list)) = entries {
                    app.all_catalog_entries = all_entries;
                    app.catalog_entries = list;
                    cx.notify();
                }
            });
        }));
    }

    pub(crate) fn on_card_hover(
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

    pub(crate) fn apply_catalog_item(
        &mut self,
        entry: &CatalogEntry,
        as_live_preview: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(
            entry.wallpaper_type,
            WorkshopWallpaperType::Video
                | WorkshopWallpaperType::Scene
                | WorkshopWallpaperType::Web
        ) {
            self.info_notice = Some(format!(
                "'{}' is an unsupported '{}' wallpaper.",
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

        let same_inspected = self.selected_entry_id.as_deref() == Some(entry.id.as_str());
        self.selected_entry_id = Some(entry.id.clone());

        if as_live_preview && self.live_preview.is_none() {
            self.live_preview = Some(LivePreviewGuard {
                entry_id: entry.id.clone(),
                title: entry.title.clone(),
                target: self.selected_target.clone(),
                previous_assignment: self.editing_assignment.clone(),
            });
        } else if !as_live_preview {
            self.live_preview = None;
        } else if let Some(guard) = &mut self.live_preview {
            guard.entry_id = entry.id.clone();
            guard.title = entry.title.clone();
        }

        let saved_prefs = self.entry_prefs(entry).cloned();
        match entry.wallpaper_type {
            WorkshopWallpaperType::Video => {
                let (fit, speed, muted, volume) = if same_inspected {
                    (
                        self.staged_fit,
                        self.staged_video_speed,
                        self.staged_video_muted,
                        self.staged_video_volume,
                    )
                } else {
                    (
                        saved_prefs
                            .as_ref()
                            .and_then(|p| p.fit)
                            .unwrap_or(VideoFitMode::Cover),
                        saved_prefs.as_ref().and_then(|p| p.speed).unwrap_or(1.0),
                        saved_prefs.as_ref().and_then(|p| p.muted).unwrap_or(true),
                        saved_prefs.as_ref().and_then(|p| p.volume).unwrap_or(0.7),
                    )
                };

                self.editing_assignment.wallpaper = WallpaperSpec::Video {
                    path: entry.entry_path.clone(),
                    fit,
                    align_x: 0.5,
                    align_y: 0.5,
                    speed,
                    muted,
                    volume,
                };
            }
            WorkshopWallpaperType::Scene => {
                let defs = parse_project_properties(&entry.root_dir.join("project.json"))
                    .unwrap_or_default();
                let (fit, properties, muted, volume) = if same_inspected
                    && self.inspected_props_path.as_ref() == Some(&entry.root_dir)
                {
                    (
                        self.staged_fit,
                        self.staged_scene_props.clone(),
                        self.staged_scene_muted,
                        self.staged_scene_volume,
                    )
                } else {
                    let mut merged = default_property_map(&defs);
                    if let Some(saved) = &saved_prefs {
                        for (k, v) in &saved.properties {
                            merged.insert(k.clone(), v.clone());
                        }
                    }
                    (
                        saved_prefs
                            .as_ref()
                            .and_then(|p| p.fit)
                            .unwrap_or(VideoFitMode::Cover),
                        merged,
                        saved_prefs.as_ref().and_then(|p| p.muted).unwrap_or(false),
                        saved_prefs.as_ref().and_then(|p| p.volume).unwrap_or(1.0),
                    )
                };
                self.editing_assignment.wallpaper = WallpaperSpec::Scene {
                    path: entry.root_dir.clone(),
                    fit,
                    align_x: 0.5,
                    align_y: 0.5,
                    properties,
                    muted,
                    volume,
                };
            }
            WorkshopWallpaperType::Web => {
                let defs = parse_project_properties(&entry.root_dir.join("project.json"))
                    .unwrap_or_default();
                let (fit, properties, muted, volume) = if same_inspected
                    && self.inspected_props_path.as_ref() == Some(&entry.root_dir)
                {
                    (
                        self.staged_fit,
                        self.staged_scene_props.clone(),
                        self.staged_scene_muted,
                        self.staged_scene_volume,
                    )
                } else {
                    let mut merged = default_property_map(&defs);
                    if let Some(saved) = &saved_prefs {
                        for (k, v) in &saved.properties {
                            merged.insert(k.clone(), v.clone());
                        }
                    }
                    (
                        saved_prefs
                            .as_ref()
                            .and_then(|p| p.fit)
                            .unwrap_or(VideoFitMode::Cover),
                        merged,
                        saved_prefs.as_ref().and_then(|p| p.muted).unwrap_or(false),
                        saved_prefs.as_ref().and_then(|p| p.volume).unwrap_or(1.0),
                    )
                };
                let entry_html = entry
                    .entry_path
                    .strip_prefix(&entry.root_dir)
                    .map(PathBuf::from)
                    .unwrap_or_else(|_| entry.entry_path.clone());
                self.editing_assignment.wallpaper = WallpaperSpec::Web {
                    path: entry.root_dir.clone(),
                    entry_html,
                    fit,
                    properties,
                    muted,
                    volume,
                };
            }
            _ => {}
        }

        self.rebuild_inspected_controls(window, cx);
        self.info_notice = None;
        // Guardrail #3: leave explicit_* flags false so Apply hydrates saved prefs on daemon
        // without clobbering them with raw defaults, and keep `persist: false` for Live Preview.
        self.push_assignment_with_prefs(SetOutputPrefsOptions {
            ignore_prefs: false,
            persist: !as_live_preview,
            ..Default::default()
        });
        cx.notify();
    }

    pub(crate) fn revert_live_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(guard) = self.live_preview.take() else {
            return;
        };
        self.selected_target = guard.target;
        self.editing_assignment = guard.previous_assignment;
        self.sync_sliders_from_editing(window, cx);
        self.rebuild_inspected_controls(window, cx);
        self.push_assignment_with_prefs(SetOutputPrefsOptions {
            ignore_prefs: false,
            persist: false,
            ..Default::default()
        });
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
        }
    }

    fn sync_sliders_from_editing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
            WallpaperSpec::Scene { volume, .. } | WallpaperSpec::Web { volume, .. } => {
                self.volume_slider
                    .update(cx, |s, cx| s.set_value(volume, window, cx));
            }
        }
    }

    pub(crate) fn push_assignment(&self) {
        self.push_assignment_with_prefs(SetOutputPrefsOptions {
            ignore_prefs: false,
            persist: self.live_preview.is_none(),
            ..Default::default()
        });
    }

    pub(crate) fn push_assignment_with_prefs(&self, prefs: SetOutputPrefsOptions) {
        send_command_async(
            self.socket_path.clone(),
            Request::SetOutput {
                target: self.selected_target.clone(),
                assignment: self.editing_assignment.clone(),
                transition: None,
                prefs,
            },
        );
    }

    pub(crate) fn push_rules(&self, rules: PauseRules) {
        send_command_async(self.socket_path.clone(), Request::SetRules { rules });
    }

    pub(crate) fn push_quality(&self, quality: QualityConfig) {
        send_command_async(self.socket_path.clone(), Request::SetQuality { quality });
    }

    pub(crate) fn push_transition(&self, transition: vitrail_proto::TransitionConfig) {
        send_command_async(
            self.socket_path.clone(),
            Request::SetTransitionConfig { transition },
        );
    }

    pub(crate) fn preview_transition(&self, transition: Option<vitrail_proto::TransitionConfig>) {
        send_command_async(
            self.socket_path.clone(),
            Request::PreviewTransition {
                target: self.selected_target.clone(),
                transition,
            },
        );
    }

    pub(crate) fn push_matugen(&self, matugen: vitrail_proto::MatugenConfig) {
        send_command_async(self.socket_path.clone(), Request::SetMatugen { matugen });
    }

    pub(crate) fn trigger_matugen(&self, output: Option<String>) {
        send_command_async(
            self.socket_path.clone(),
            Request::TriggerMatugen {
                output,
                force: true,
            },
        );
    }

    pub(crate) fn select_target(
        &mut self,
        target: OutputTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_target = target;
        self.sync_editor_from_selection();
        self.sync_selection_to_active_output(window, cx);
    }

    fn is_any_text_input_focused(&self, window: &Window, cx: &App) -> bool {
        if self
            .search_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
            || self
                .property_filter_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            || self
                .workshop
                .workshop_search_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            || self
                .workshop
                .page_jump_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            || self
                .workshop
                .steam_user_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            || self
                .workshop
                .steam_pass_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            || self
                .workshop
                .steam_guard_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        {
            return true;
        }
        self.scene_text_inputs
            .values()
            .any(|inp| inp.read(cx).focus_handle(cx).is_focused(window))
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;

        if key == "escape" {
            if self.shortcuts_modal_open {
                self.shortcuts_modal_open = false;
                cx.notify();
                return;
            }
            if self.is_any_text_input_focused(window, cx) {
                self.root_focus.focus(window, cx);
                return;
            }
            if self.live_preview.is_some() {
                self.revert_live_preview(window, cx);
            }
            return;
        }

        // Do not intercept typing keys when an input field owns focus.
        if self.is_any_text_input_focused(window, cx) {
            return;
        }
        if mods.control || mods.alt || mods.platform {
            return;
        }

        if key == "?" || (key == "/" && mods.shift) {
            self.shortcuts_modal_open = !self.shortcuts_modal_open;
            cx.notify();
            return;
        }

        match key {
            "1" => self.switch_tab(ActiveTab::Library, window, cx),
            "2" => self.switch_tab(ActiveTab::Favorites, window, cx),
            "3" => self.switch_tab(ActiveTab::Workshop, window, cx),
            "4" => self.switch_tab(ActiveTab::Rules, window, cx),
            "5" => self.switch_tab(ActiveTab::Playlists, window, cx),
            "i" => {
                self.inspector_open = !self.inspector_open;
                cx.notify();
            }
            "[" | "b" => {
                self.sidebar_collapsed = !self.sidebar_collapsed;
                cx.notify();
            }
            "d" => {
                self.display_dock_expanded = !self.display_dock_expanded;
                cx.notify();
            }
            "f" => {
                if let Some(entry_id) = self.inspected_entry().map(|e| e.id.clone()) {
                    self.toggle_favorite(entry_id, cx);
                }
            }
            "p" => {
                if let Some(status) = &self.status {
                    let paused = status.global_paused_override.unwrap_or(false);
                    send_command_async(
                        self.socket_path.clone(),
                        Request::SetGlobalOverride {
                            paused: if paused { None } else { Some(true) },
                        },
                    );
                }
            }
            "/" => match self.active_tab {
                ActiveTab::Library | ActiveTab::Favorites => {
                    self.search_input.update(cx, |s, cx| s.focus(window, cx));
                }
                ActiveTab::Workshop => {
                    self.workshop
                        .workshop_search_input
                        .update(cx, |s, cx| s.focus(window, cx));
                }
                ActiveTab::Rules | ActiveTab::Playlists => {}
            },
            "left" | "right" | "up" | "down" => {
                if !matches!(self.active_tab, ActiveTab::Library | ActiveTab::Favorites)
                    || self.catalog_entries.is_empty()
                {
                    return;
                }
                let cols = self.last_grid_columns.max(1);
                let len = self.catalog_entries.len();
                let cur_idx = self
                    .selected_entry_id
                    .as_deref()
                    .and_then(|id| self.catalog_entries.iter().position(|e| e.id == id))
                    .unwrap_or(0);
                let next_idx = match key {
                    "left" => cur_idx.saturating_sub(1),
                    "right" => (cur_idx + 1).min(len - 1),
                    "up" => cur_idx.saturating_sub(cols),
                    "down" => (cur_idx + cols).min(len - 1),
                    _ => cur_idx,
                };
                if let Some(entry) = self.catalog_entries.get(next_idx).cloned() {
                    self.select_catalog_entry(entry.id, window, cx);
                    self.library_scroll
                        .scroll_to_item(next_idx / cols, ScrollStrategy::Nearest);
                }
            }
            "space" => {
                if !matches!(self.active_tab, ActiveTab::Library | ActiveTab::Favorites) {
                    return;
                }
                if let Some(entry) = self.inspected_entry().cloned() {
                    if self.is_entry_in_live_preview(&entry) {
                        self.revert_live_preview(window, cx);
                    } else {
                        self.apply_catalog_item(&entry, true, window, cx);
                    }
                }
            }
            "enter" => {
                if !matches!(self.active_tab, ActiveTab::Library | ActiveTab::Favorites) {
                    return;
                }
                if let Some(entry) = self.inspected_entry().cloned() {
                    self.apply_catalog_item(&entry, false, window, cx);
                }
            }
            _ => {}
        }
    }

    pub(crate) fn compute_grid_geometry(
        &self,
        window: &Window,
        has_inspector: bool,
    ) -> (usize, f32) {
        let vw: f32 = window.viewport_size().width.into();
        let sidebar_w = if self.sidebar_collapsed {
            theme::SIDEBAR_COLLAPSED_WIDTH
        } else {
            theme::SIDEBAR_WIDTH
        };
        let inspector_w = if has_inspector {
            theme::INSPECTOR_WIDTH + theme::INSPECTOR_INSET
        } else {
            0.0
        };
        let min_card_w = self.grid_density.min_card_width();
        let avail_w = (vw - sidebar_w - inspector_w - theme::GALLERY_PADDING * 2.0).max(min_card_w);

        let cols = (((avail_w + theme::GRID_GAP) / (min_card_w + theme::GRID_GAP)).floor()
            as usize)
            .clamp(2, 5);
        let card_w = (avail_w - theme::GRID_GAP * (cols.saturating_sub(1) as f32)) / cols as f32;
        let thumb_h = (card_w * 9.0 / 16.0).round().clamp(108.0, 240.0);
        let card_h = thumb_h + theme::CARD_FOOTER_HEIGHT;
        (cols, card_h)
    }

    fn render_library_zone(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (cols, card_h) = self.compute_grid_geometry(window, self.inspector_open);
        self.last_grid_columns = cols;

        let vw: f32 = window.viewport_size().width.into();
        let sidebar_w = if self.sidebar_collapsed {
            theme::SIDEBAR_COLLAPSED_WIDTH
        } else {
            theme::SIDEBAR_WIDTH
        };
        let inspector_w = if self.inspector_open {
            theme::INSPECTOR_WIDTH + theme::INSPECTOR_INSET
        } else {
            0.0
        };
        let gallery_w = vw - sidebar_w - inspector_w;
        let compact_topbar = gallery_w < 840.0;

        let topbar = render_gallery_topbar(self, compact_topbar, cx);

        let row_count = self.catalog_entries.len().div_ceil(cols);
        let view_entity = cx.entity().clone();
        let is_favorites_tab = self.active_tab == ActiveTab::Favorites;
        let scanning = self.scanning_catalog;

        let grid: AnyElement = if row_count == 0 {
            primitives::empty_state(
                if is_favorites_tab {
                    LucideIcon::Heart
                } else {
                    LucideIcon::LayoutGrid
                },
                if scanning {
                    "Scanning local Steam Workshop library..."
                } else if is_favorites_tab {
                    "No favorite wallpapers yet"
                } else {
                    "No wallpapers match your filter"
                },
                if is_favorites_tab {
                    "Click the heart on any wallpaper card to pin it here."
                } else {
                    "Try clearing the search query or switch filters above."
                },
                Vec::new(),
            )
            .into_any_element()
        } else {
            uniform_list(
                "vitrail-library-grid",
                row_count,
                move |range, _window, cx| {
                    let app = view_entity.read(cx);
                    let thumb_cache = app.thumb_cache.clone();
                    let hover_gif_cache = app.hover_gif_cache.clone();
                    let active_hover_gif = app.active_hover_gif.clone();
                    let hovered_id = app.hovered_card_id.clone();
                    let selected_id = app.selected_entry_id.clone();
                    let show_type_always = app.type_filter.is_none();
                    let blur_nsfw = app.blur_nsfw;
                    let entries_snapshot = app.catalog_entries.clone();
                    let active_path = match &app.editing_assignment.wallpaper {
                        WallpaperSpec::Video { path, .. }
                        | WallpaperSpec::Scene { path, .. }
                        | WallpaperSpec::Web { path, .. } => Some(path.clone()),
                        WallpaperSpec::Procedural { .. } => None,
                    };

                    range
                        .map(|row_idx| {
                            let start = row_idx * cols;
                            let end = (start + cols).min(entries_snapshot.len());
                            let mut row_div = div()
                                .h_flex()
                                .w_full()
                                .gap(px(theme::GRID_GAP))
                                .pb(px(theme::GRID_GAP));

                            for entry in &entries_snapshot[start..end] {
                                let is_active_on_target = active_path
                                    .as_ref()
                                    .map(|p| *p == entry.entry_path || *p == entry.root_dir)
                                    .unwrap_or(false);
                                let is_previewing = app.is_entry_in_live_preview(entry);
                                let is_selected = selected_id.as_deref() == Some(entry.id.as_str());
                                let is_hovered = hovered_id.as_deref() == Some(entry.id.as_str());
                                let hover_gif = active_hover_gif
                                    .as_ref()
                                    .filter(|(id, _)| id == &entry.id)
                                    .map(|(_, path)| path.clone());

                                row_div = row_div.child(render_wallpaper_card(
                                    entry,
                                    CardRenderProps {
                                        card_height: card_h,
                                        is_selected,
                                        is_active_on_target,
                                        is_previewing,
                                        is_hovered,
                                        show_type_badge_always: show_type_always,
                                        blur_nsfw,
                                        hover_gif,
                                        thumb_cache: thumb_cache.clone(),
                                        hover_gif_cache: hover_gif_cache.clone(),
                                    },
                                    view_entity.clone(),
                                    cx,
                                ));
                            }

                            for _ in (end - start)..cols {
                                row_div = row_div.child(div().flex_1().min_w_0());
                            }
                            row_div
                        })
                        .collect::<Vec<_>>()
                },
            )
            .flex_1()
            .w_full()
            .track_scroll(&self.library_scroll)
            .into_any_element()
        };

        let preview_banner = self.live_preview.as_ref().map(|lp| {
            let preview_entry = self
                .all_catalog_entries
                .iter()
                .find(|e| e.id == lp.entry_id)
                .cloned();
            let title = lp.title.clone();
            let mut actions = Vec::new();
            if let Some(entry) = preview_entry {
                actions.push(
                    VitrailButton::new("lib-preview-apply", "Apply")
                        .variant(ButtonVariant::Primary)
                        .size(ButtonSize::Sm)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.apply_catalog_item(&entry, false, window, cx);
                        }))
                        .into_any_element(),
                );
            }
            actions.push(
                VitrailButton::new("lib-preview-revert", "Revert")
                    .variant(ButtonVariant::Ghost)
                    .size(ButtonSize::Sm)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.revert_live_preview(window, cx);
                    }))
                    .into_any_element(),
            );
            (
                format!("Live previewing \"{title}\" (Esc to revert)"),
                actions,
            )
        });

        let app_for_dismiss = cx.entity().clone();
        let app_for_tags = cx.entity().clone();
        let app_for_age = cx.entity().clone();
        let app_for_reset = cx.entity().clone();
        let filter_drawer = self.library_filters_open.then(|| {
            let toggle_cb: crate::components::filter_drawer::TagCallback = Rc::new({
                let e = app_for_tags.clone();
                move |tag, _, cx| {
                    e.update(cx, |this, cx| {
                        if let Some(pos) = this.library_selected_tags.iter().position(|t| t == &tag)
                        {
                            this.library_selected_tags.remove(pos);
                        } else {
                            this.library_selected_tags.push(tag);
                        }
                        this.reload_catalog_view(cx);
                        cx.notify();
                    });
                }
            });
            let age_cb: crate::components::filter_drawer::AgeCallback = Rc::new({
                let e = app_for_age.clone();
                move |rating, _, cx| {
                    e.update(cx, |this, cx| {
                        this.library_age_rating = rating;
                        this.reload_catalog_view(cx);
                        cx.notify();
                    });
                }
            });
            let reset_cb: primitives::ClickHandler = Rc::new({
                let e = app_for_reset.clone();
                move |_, _, cx| {
                    e.update(cx, |this, cx| {
                        this.library_selected_tags.clear();
                        this.library_age_rating = AgeRatingFilter::All;
                        this.library_orientation = None;
                        this.reload_catalog_view(cx);
                        cx.notify();
                    });
                }
            });
            let app_for_orient = cx.entity().clone();
            let orient_cb: crate::components::filter_drawer::OrientationCallback = Rc::new(
                move |orient: Option<vitrail_catalog::WallpaperOrientation>,
                      _: &mut Window,
                      cx: &mut App| {
                    app_for_orient.update(cx, |this, cx| {
                        this.library_orientation = orient;
                        this.reload_catalog_view(cx);
                        cx.notify();
                    });
                },
            );
            render_filter_drawer(
                "lib",
                &self.library_selected_tags,
                self.library_age_rating,
                Some((self.library_orientation, orient_cb)),
                toggle_cb,
                age_cb,
                reset_cb,
            )
        });

        let active_chips = render_active_filter_chips(
            "lib",
            &self.library_selected_tags,
            self.library_age_rating,
            Rc::new({
                let e = cx.entity().clone();
                move |tag, _, cx| {
                    e.update(cx, |this, cx| {
                        this.library_selected_tags.retain(|t| t != &tag);
                        this.reload_catalog_view(cx);
                        cx.notify();
                    });
                }
            }),
            Rc::new({
                let e = cx.entity().clone();
                move |_, _, cx| {
                    e.update(cx, |this, cx| {
                        this.library_age_rating = AgeRatingFilter::All;
                        this.reload_catalog_view(cx);
                        cx.notify();
                    });
                }
            }),
            Rc::new({
                let e = cx.entity().clone();
                move |_, _, cx| {
                    e.update(cx, |this, cx| {
                        this.library_selected_tags.clear();
                        this.library_age_rating = AgeRatingFilter::All;
                        this.library_orientation = None;
                        this.reload_catalog_view(cx);
                        cx.notify();
                    });
                }
            }),
        );

        div().v_flex().flex_1().min_h_0().child(topbar).child(
            div()
                .v_flex()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .px(px(theme::GALLERY_PADDING))
                .pt(px(theme::GALLERY_PADDING))
                .pb(px(theme::SPACE_1))
                .gap_3()
                .when_some(filter_drawer, |d, drawer| d.child(drawer))
                .when_some(active_chips, |d, chips| d.child(chips))
                .when_some(preview_banner, |d, (msg, actions)| {
                    d.child(primitives::notice_banner(
                        NoticeTone::Preview,
                        msg,
                        actions,
                        None,
                        None,
                    ))
                })
                .when_some(self.info_notice.clone(), |d, notice| {
                    d.child(primitives::notice_banner(
                        NoticeTone::Info,
                        notice,
                        Vec::new(),
                        Some("dismiss-notice"),
                        Some(Rc::new(move |_, _, cx| {
                            app_for_dismiss.update(cx, |this, cx| {
                                this.info_notice = None;
                                cx.notify();
                            });
                        })),
                    ))
                })
                .child(grid),
        )
    }
}

impl Render for VitrailApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rules = self
            .status
            .as_ref()
            .map(|s| s.rules.clone())
            .unwrap_or_default();
        let quality = self
            .status
            .as_ref()
            .map(|s| s.quality.clone())
            .unwrap_or_default();
        let transition = self
            .status
            .as_ref()
            .map(|s| s.transition.clone())
            .unwrap_or_default();
        let matugen = self
            .status
            .as_ref()
            .map(|s| s.matugen.clone())
            .unwrap_or_default();
        let matugen_status = self
            .status
            .as_ref()
            .map(|s| s.matugen_status.clone())
            .unwrap_or_default();

        let sidebar = render_sidebar(self, cx);
        let show_library_inspector = self.inspector_open
            && matches!(self.active_tab, ActiveTab::Library | ActiveTab::Favorites);
        let show_workshop_inspector =
            self.active_tab == ActiveTab::Workshop && self.workshop.selected_workshop_id.is_some();

        let center_is_library =
            matches!(self.active_tab, ActiveTab::Library | ActiveTab::Favorites);
        let center_body: AnyElement = match self.active_tab {
            ActiveTab::Library | ActiveTab::Favorites => {
                self.render_library_zone(window, cx).into_any_element()
            }
            ActiveTab::Workshop => self.render_workshop_tab(window, cx).into_any_element(),
            ActiveTab::Rules => render_rules_tab(
                self,
                rules,
                quality,
                transition,
                matugen,
                matugen_status,
                cx,
            )
            .into_any_element(),
            ActiveTab::Playlists => render_playlists_tab(self, cx).into_any_element(),
        };

        let inspector: Option<AnyElement> = if show_library_inspector {
            Some(render_inspector(self, cx).into_any_element())
        } else if show_workshop_inspector {
            Some(render_workshop_inspector(self, cx).into_any_element())
        } else {
            None
        };

        let display_dock = render_display_dock(self, cx);

        div()
            .id("vitrail-root")
            .relative()
            .track_focus(&self.root_focus)
            .on_key_down(cx.listener(Self::handle_key_down))
            .flex()
            .flex_row()
            .size_full()
            .overflow_hidden()
            .bg(theme::bg_canvas())
            .text_color(theme::text_primary())
            .child(sidebar)
            .child(
                div()
                    .v_flex()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .h_full()
                    .overflow_hidden()
                    .child(
                        div()
                            .v_flex()
                            .flex_1()
                            .min_h_0()
                            .overflow_hidden()
                            .when(!center_is_library, |d| {
                                d.px(px(theme::GALLERY_PADDING))
                                    .pt(px(theme::GALLERY_PADDING))
                                    .pb(px(theme::SPACE_3))
                            })
                            .child(center_body),
                    )
                    .child(display_dock),
            )
            .when_some(inspector, |d, insp| d.child(insp))
            .when(self.shortcuts_modal_open, |d| {
                d.child(render_shortcuts_modal(self, cx))
            })
    }
}
