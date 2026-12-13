mod matugen;
mod playlist_scheduler;
mod web_host;

use matugen::{MatugenJob, MatugenWorker, initial_runtime_status};
use playlist_scheduler::PlaylistScheduler;

use anyhow::{Context, Result};
use calloop::generic::Generic;
use calloop::signals::{Signal, Signals};
use calloop::timer::{TimeoutAction, Timer};
use calloop::{EventLoop, Interest, LoopHandle, Mode, PostAction};
use calloop_wayland_source::WaylandSource;
use clap::Parser;
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use smithay_client_toolkit::reexports::client::backend::ObjectId;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tracing::{debug, error, info, warn};
use vitrail_format::parse_project_properties;
use vitrail_platform::audio_monitor::spawn_audio_activity_monitor;
use vitrail_platform::compositor::ActiveCompositor;
use vitrail_platform::hyprland::{HyprlandEndpoints, spawn_hyprland_observer};
use vitrail_platform::logind::spawn_logind_observers;
use vitrail_platform::mpris::spawn_mpris_observer;
use vitrail_platform::niri::{NiriEndpoints, spawn_niri_observer};
use vitrail_platform::power::is_on_battery;
use vitrail_platform::sway::{SwayEndpoints, spawn_sway_observer};
use vitrail_platform::wayland::{WaylandAppState, WaylandEvent};
use vitrail_platform::x11::{X11AppState, X11Event};
use vitrail_platform::{CompositorPolicySource, OutputMetrics, PlatformEvent};
use vitrail_proto::{
    ActiveConfig, CursorTrackingMode, DaemonEvent, DaemonStatus, MatugenRuntimeStatus,
    OutputAssignment, OutputPowerPolicy, OutputStatus, OutputTarget, PatchField, PauseRules,
    QualityConfig, Request, Response, ScenePropertyValue, SetOutputPrefsOptions, TransitionConfig,
    TransitionKind, TransitionOriginMode, TransitionOverride, VideoFitMode, WallpaperPrefs,
    WallpaperPrefsPatch, WallpaperPrefsResetScope, WallpaperPrefsStore, WallpaperSpec,
    canonical_wallpaper_key_from_spec, default_config_path, default_socket_path,
    normalize_wallpaper_key_input, read_frame, send_request, wallpaper_prefs_path_for_config,
    write_frame,
};
use vitrail_render::{
    ActiveTransition, AudioMonitorLease, GpuContext, MediaPlaybackSnapshot, OutputGpuSurface,
    ProceduralWallpaper, SceneWallpaper, SharedVideoPool, VideoWallpaper, WallpaperInstance,
    configure_vulkan_loader_env, create_transition_texture, trim_allocator_memory,
};
use web_host::WebHelperController;

#[derive(Debug, Parser)]
#[command(name = "vitraild", about = "Vitrail live wallpaper daemon")]
struct Args {
    /// Override the Unix domain socket path for IPC control.
    #[arg(long)]
    socket: Option<PathBuf>,

    /// Override the active.toml configuration file path.
    #[arg(long)]
    config: Option<PathBuf>,

    /// Only bind Wayland layer-shell surfaces to outputs explicitly targeted by `set` / `apply`.
    #[arg(long, default_value_t = false)]
    on_demand: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum OutputKey {
    Wayland(ObjectId),
    X11(u32),
}

enum DisplayBackend {
    Wayland(Box<WaylandAppState>),
    X11(Box<X11AppState>),
}

impl DisplayBackend {
    fn is_wayland(&self) -> bool {
        matches!(self, Self::Wayland(_))
    }

    fn output_keys(&self) -> Vec<OutputKey> {
        match self {
            Self::Wayland(wl) => wl.outputs.keys().cloned().map(OutputKey::Wayland).collect(),
            Self::X11(x11) => x11.outputs.keys().copied().map(OutputKey::X11).collect(),
        }
    }

    fn output_metrics(&self, key: &OutputKey) -> Option<OutputMetrics> {
        match (self, key) {
            (Self::Wayland(wl), OutputKey::Wayland(oid)) => {
                wl.outputs.get(oid).map(|h| h.metrics.clone())
            }
            (Self::X11(x11), OutputKey::X11(k)) => x11.outputs.get(k).map(|h| h.metrics.clone()),
            _ => None,
        }
    }

    fn output_ready(&self, key: &OutputKey) -> bool {
        match (self, key) {
            (Self::Wayland(wl), OutputKey::Wayland(oid)) => wl
                .outputs
                .get(oid)
                .map(|h| {
                    h.configured && h.metrics.logical_size[0] > 0 && h.metrics.logical_size[1] > 0
                })
                .unwrap_or(false),
            (Self::X11(x11), OutputKey::X11(k)) => x11
                .outputs
                .get(k)
                .map(|h| h.metrics.logical_size[0] > 0 && h.metrics.logical_size[1] > 0)
                .unwrap_or(false),
            _ => false,
        }
    }

    fn raw_handles(&self, key: &OutputKey) -> Option<(RawDisplayHandle, RawWindowHandle)> {
        match (self, key) {
            (Self::Wayland(wl), OutputKey::Wayland(oid)) => {
                wl.outputs.get(oid).and_then(|h| h.raw_handles(&wl.conn))
            }
            (Self::X11(x11), OutputKey::X11(k)) => x11.raw_handles(*k),
            _ => None,
        }
    }

    fn direct_pointer(&self, key: &OutputKey) -> (bool, [f32; 2]) {
        match (self, key) {
            (Self::Wayland(wl), OutputKey::Wayland(oid)) => wl
                .outputs
                .get(oid)
                .map(|h| (h.direct_pointer_inside, h.direct_pointer_norm))
                .unwrap_or((false, [0.5, 0.5])),
            (Self::X11(x11), OutputKey::X11(k)) => x11
                .outputs
                .get(k)
                .map(|h| (h.direct_pointer_inside, h.direct_pointer_norm))
                .unwrap_or((false, [0.5, 0.5])),
            _ => (false, [0.5, 0.5]),
        }
    }
}

enum OutputRenderBackend {
    Wgpu {
        gpu_surface: OutputGpuSurface,
        instance: Box<dyn WallpaperInstance>,
    },
    Web {
        host: WebHelperController,
    },
}

struct CapturedTransition {
    from_tex: wgpu::Texture,
    from_view: wgpu::TextureView,
    origin: [f32; 2],
    phys_size: [u32; 2],
    format: wgpu::TextureFormat,
}

struct RenderOutput {
    backend: OutputRenderBackend,
    assignment: OutputAssignment,
    policy: OutputPowerPolicy,
    paused_since: Option<Instant>,
    vram_unloaded_while_paused: bool,
    frame_callback_pending: bool,
    throttle_timer_scheduled: bool,
    force_redraw: bool,
    last_frame_at: Instant,
    last_pointer: [f32; 2],
    cursor_tracking_mode: CursorTrackingMode,
    estimated_fps: f32,
    transition: Option<ActiveTransition>,
}

fn spec_same_wgpu_source(a: &WallpaperSpec, b: &WallpaperSpec) -> bool {
    match (a, b) {
        (
            WallpaperSpec::Procedural { preset: pa, .. },
            WallpaperSpec::Procedural { preset: pb, .. },
        ) => pa == pb,
        (WallpaperSpec::Video { path: pa, .. }, WallpaperSpec::Video { path: pb, .. }) => pa == pb,
        (WallpaperSpec::Scene { path: pa, .. }, WallpaperSpec::Scene { path: pb, .. }) => pa == pb,
        _ => false,
    }
}

fn spec_same_source(a: &WallpaperSpec, b: &WallpaperSpec) -> bool {
    match (a, b) {
        (WallpaperSpec::Web { path: pa, .. }, WallpaperSpec::Web { path: pb, .. }) => pa == pb,
        _ => spec_same_wgpu_source(a, b),
    }
}

fn project_defaults_for_spec(spec: &WallpaperSpec) -> Option<BTreeMap<String, ScenePropertyValue>> {
    let root = match spec {
        WallpaperSpec::Scene { path, .. } | WallpaperSpec::Web { path, .. } => path,
        WallpaperSpec::Video { .. } | WallpaperSpec::Procedural { .. } => return None,
    };
    let defs = parse_project_properties(&root.join("project.json")).ok()?;
    let mut map = BTreeMap::new();
    for def in defs {
        map.insert(def.key.clone(), def.default_value());
    }
    Some(map)
}

fn quality_requires_gpu_reset(prev: &QualityConfig, next: &QualityConfig) -> bool {
    prev.max_texture_dim != next.max_texture_dim
        || prev.mipmaps != next.mipmaps
        || prev.hdr_fp16 != next.hdr_fp16
        || (prev.bloom_tier == 0) != (next.bloom_tier == 0)
}

fn apply_prefs_patch_to_spec(
    spec: &mut WallpaperSpec,
    patch: &WallpaperPrefsPatch,
    prop_defaults: Option<&BTreeMap<String, ScenePropertyValue>>,
) {
    match spec {
        WallpaperSpec::Video {
            fit,
            speed,
            muted,
            volume,
            ..
        } => {
            match patch.fit {
                PatchField::Unchanged => {}
                PatchField::Set(v) => *fit = v,
                PatchField::Clear => *fit = VideoFitMode::Cover,
            }
            match patch.speed {
                PatchField::Unchanged => {}
                PatchField::Set(v) if v.is_finite() => *speed = v.clamp(0.1, 4.0),
                PatchField::Set(_) | PatchField::Clear => *speed = 1.0,
            }
            match patch.muted {
                PatchField::Unchanged => {}
                PatchField::Set(v) => *muted = v,
                PatchField::Clear => *muted = true,
            }
            match patch.volume {
                PatchField::Unchanged => {}
                PatchField::Set(v) if v.is_finite() => *volume = v.clamp(0.0, 1.0),
                PatchField::Set(_) | PatchField::Clear => *volume = 0.7,
            }
        }
        WallpaperSpec::Scene {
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
        } => {
            match patch.fit {
                PatchField::Unchanged => {}
                PatchField::Set(v) => *fit = v,
                PatchField::Clear => *fit = VideoFitMode::Cover,
            }
            match patch.muted {
                PatchField::Unchanged => {}
                PatchField::Set(v) => *muted = v,
                PatchField::Clear => *muted = false,
            }
            match patch.volume {
                PatchField::Unchanged => {}
                PatchField::Set(v) if v.is_finite() => *volume = v.clamp(0.0, 1.0),
                PatchField::Set(_) | PatchField::Clear => *volume = 1.0,
            }
            if patch.replace_properties {
                properties.clear();
                if let Some(defs) = prop_defaults {
                    for (k, v) in defs {
                        properties.insert(k.clone(), v.clone());
                    }
                }
            }
            for (k, v) in &patch.properties {
                match v {
                    Some(val) => {
                        properties.insert(k.clone(), val.clone());
                    }
                    None => {
                        if let Some(def) = prop_defaults.and_then(|d| d.get(k)) {
                            properties.insert(k.clone(), def.clone());
                        } else {
                            properties.remove(k);
                        }
                    }
                }
            }
        }
        WallpaperSpec::Procedural { .. } => {}
    }
}

fn reset_spec_for_scope(
    spec: &mut WallpaperSpec,
    scope: WallpaperPrefsResetScope,
    prop_defaults: Option<&BTreeMap<String, ScenePropertyValue>>,
) {
    match spec {
        WallpaperSpec::Video {
            fit,
            speed,
            muted,
            volume,
            ..
        } => {
            if scope == WallpaperPrefsResetScope::All {
                *fit = VideoFitMode::Cover;
                *speed = 1.0;
                *muted = true;
                *volume = 0.7;
            }
        }
        WallpaperSpec::Scene {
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
        } => {
            properties.clear();
            if let Some(defs) = prop_defaults {
                for (k, v) in defs {
                    properties.insert(k.clone(), v.clone());
                }
            }
            if scope == WallpaperPrefsResetScope::All {
                *fit = VideoFitMode::Cover;
                *muted = false;
                *volume = 1.0;
            }
        }
        WallpaperSpec::Procedural { .. } => {}
    }
}

fn create_wgpu_wallpaper_instance(
    spec: &WallpaperSpec,
    video_pool: &SharedVideoPool,
    dmabuf_nv12: bool,
    quality: &QualityConfig,
) -> Box<dyn WallpaperInstance> {
    match spec {
        WallpaperSpec::Procedural { .. } => Box::new(ProceduralWallpaper::from_spec(spec)),
        WallpaperSpec::Video { .. } => match VideoWallpaper::from_spec(spec, video_pool) {
            Ok(mut v) => {
                v.set_compositor_dmabuf_nv12(dmabuf_nv12);
                Box::new(v)
            }
            Err(err) => {
                warn!(%err, "failed to create VideoWallpaper; falling back to procedural");
                Box::new(ProceduralWallpaper::from_spec(&WallpaperSpec::default()))
            }
        },
        WallpaperSpec::Scene { .. } => match SceneWallpaper::from_spec(spec, video_pool, quality) {
            Ok(s) => Box::new(s),
            Err(err) => {
                warn!(%err, "failed to create SceneWallpaper; falling back to procedural");
                Box::new(ProceduralWallpaper::from_spec(&WallpaperSpec::default()))
            }
        },
        WallpaperSpec::Web { .. } => {
            Box::new(ProceduralWallpaper::from_spec(&WallpaperSpec::default()))
        }
    }
}

fn query_demand_cursor_ctx(
    rules: &PauseRules,
    compositor: &ActiveCompositor,
    display: &DisplayBackend,
    output_name: &str,
) -> Option<(CursorTrackingMode, [f32; 2])> {
    if !rules.hyprland_background_parallax {
        return None;
    }
    if compositor.is_hyprland() {
        return compositor
            .query_cursor_normalized(output_name)
            .map(|p| (CursorTrackingMode::HyprlandDemandSocket, p));
    }
    if compositor.supports_socket_cursor() {
        return compositor
            .query_cursor_normalized(output_name)
            .map(|p| (CursorTrackingMode::CompositorSocket, p));
    }
    if let DisplayBackend::X11(x11) = display {
        return x11
            .query_cursor_normalized(output_name)
            .map(|p| (CursorTrackingMode::DirectX11, p));
    }
    None
}

struct DaemonState {
    // CRITICAL SAFETY ORDER: `render_outputs` and `gpu` MUST be declared before `display`
    // so `wgpu::Surface`s and `WebHelperController`s are dropped before Wayland/X11 connections.
    render_outputs: HashMap<OutputKey, RenderOutput>,
    gpu: Option<GpuContext>,
    web_audio_lease: AudioMonitorLease,
    video_pool: SharedVideoPool,
    display: DisplayBackend,
    compositor: ActiveCompositor,
    config_path: PathBuf,
    config: ActiveConfig,
    wallpaper_prefs_path: PathBuf,
    wallpaper_prefs: WallpaperPrefsStore,
    wallpaper_prefs_dirty: bool,
    wallpaper_prefs_flush_scheduled: bool,
    wallpaper_prefs_last_dirty: Instant,
    explicit_quality_outputs: HashSet<String>,
    on_demand: bool,
    socket_path: PathBuf,
    session_locked: bool,
    system_suspending: bool,
    external_audio_active: bool,
    on_battery: bool,
    user_idle: bool,
    last_media: MediaPlaybackSnapshot,
    global_paused_override: Option<bool>,
    subscribers: Vec<UnixStream>,
    playlists: PlaylistScheduler,
    matugen: MatugenWorker,
    matugen_status: MatugenRuntimeStatus,
    last_changed_output: Option<String>,
    last_random_transition: Option<TransitionKind>,
    transition_seed_counter: u64,
    transition_reclaim_timer_scheduled: bool,
    running: bool,
    loop_handle: LoopHandle<'static, Self>,
}

impl DaemonState {
    fn ensure_gpu(&mut self) -> Result<&GpuContext> {
        if self.gpu.is_none() {
            let gpu = GpuContext::new(None)?;
            self.video_pool.set_vulkan_bridge(gpu.vulkan_video_bridge());
            self.gpu = Some(gpu);
        }
        Ok(self.gpu.as_ref().expect("gpu initialized"))
    }

    fn effective_quality_for(
        &self,
        output_name: &str,
        assignment: &OutputAssignment,
    ) -> QualityConfig {
        let wp_quality = self
            .wallpaper_prefs
            .get_for_spec(&assignment.wallpaper)
            .and_then(|p| p.quality);
        let explicit_out = self.explicit_quality_outputs.contains(output_name);
        self.config
            .effective_quality_for_with_wallpaper(assignment, wp_quality, explicit_out)
    }

    fn mark_wallpaper_prefs_dirty(&mut self) {
        self.wallpaper_prefs_dirty = true;
        self.wallpaper_prefs_last_dirty = Instant::now();
        if self.wallpaper_prefs_flush_scheduled {
            return;
        }
        self.wallpaper_prefs_flush_scheduled = true;
        let _ = self.loop_handle.insert_source(
            Timer::from_duration(Duration::from_millis(400)),
            |_, _, state: &mut DaemonState| {
                if !state.wallpaper_prefs_dirty {
                    state.wallpaper_prefs_flush_scheduled = false;
                    return TimeoutAction::Drop;
                }
                let elapsed = state.wallpaper_prefs_last_dirty.elapsed();
                if elapsed < Duration::from_millis(380) {
                    return TimeoutAction::ToDuration(
                        Duration::from_millis(400).saturating_sub(elapsed),
                    );
                }
                state.wallpaper_prefs_flush_scheduled = false;
                state.flush_wallpaper_prefs();
                TimeoutAction::Drop
            },
        );
    }

    fn flush_wallpaper_prefs(&mut self) {
        if !self.wallpaper_prefs_dirty {
            return;
        }
        self.wallpaper_prefs_dirty = false;
        if let Err(err) = self.wallpaper_prefs.save_atomic(&self.wallpaper_prefs_path) {
            warn!(%err, path = %self.wallpaper_prefs_path.display(), "failed to persist wallpapers.toml");
        }
    }

    fn broadcast_wallpaper_prefs(&mut self, key: String, prefs: Option<WallpaperPrefs>) {
        if self.subscribers.is_empty() {
            return;
        }
        let resp = Response::Event(DaemonEvent::WallpaperPrefsUpdated { key, prefs });
        self.subscribers
            .retain_mut(|stream| write_frame(stream, &resp).is_ok());
    }

    /// Synchronizes all active outputs currently displaying `norm_key` after a `SetWallpaperPrefs`
    /// or `ResetWallpaperPrefs` call. Pre-releases GPU resources across all affected outputs
    /// before re-upload if effective quality changes texture/FBO formats, and NEVER triggers
    /// transitions or Matugen (Guardrail #4).
    fn sync_active_outputs_for_wallpaper_key(
        &mut self,
        norm_key: &str,
        prev_qualities: &[(OutputKey, QualityConfig)],
        mutator: impl Fn(&mut WallpaperSpec, Option<&BTreeMap<String, ScenePropertyValue>>),
    ) {
        let mut active_config_changed = false;

        if canonical_wallpaper_key_from_spec(&self.config.default_assignment.wallpaper).as_deref()
            == Some(norm_key)
        {
            let defs = project_defaults_for_spec(&self.config.default_assignment.wallpaper);
            mutator(&mut self.config.default_assignment.wallpaper, defs.as_ref());
            self.config.default_assignment = self.config.default_assignment.clone().sanitized();
            active_config_changed = true;
        }
        for assignment in self.config.per_output.values_mut() {
            if canonical_wallpaper_key_from_spec(&assignment.wallpaper).as_deref() == Some(norm_key)
            {
                let defs = project_defaults_for_spec(&assignment.wallpaper);
                mutator(&mut assignment.wallpaper, defs.as_ref());
                *assignment = assignment.clone().sanitized();
                active_config_changed = true;
            }
        }

        // Phase 1: pre-release GPU resources on every affected output whose texture cap,
        // mipmaps, or HDR/bloom format changed so multi-monitor VRAM never double-peaks.
        let keys = self.display.output_keys();
        let mut affected_keys: Vec<OutputKey> = Vec::new();
        let mut released_any = false;

        for key in &keys {
            let Some(metrics) = self.display.output_metrics(key) else {
                continue;
            };
            let matches_key = self.render_outputs.get(key).is_some_and(|ro| {
                canonical_wallpaper_key_from_spec(&ro.assignment.wallpaper).as_deref()
                    == Some(norm_key)
            });
            if !matches_key {
                continue;
            }
            affected_keys.push(key.clone());

            let next_assignment = self
                .config
                .assignment_for(&metrics.name, &metrics.description);
            let next_q = self.effective_quality_for(&metrics.name, &next_assignment);
            let needs_reset = prev_qualities
                .iter()
                .find(|(k, _)| k == key)
                .is_some_and(|(_, prev_q)| quality_requires_gpu_reset(prev_q, &next_q));

            if needs_reset
                && let Some(ro) = self.render_outputs.get_mut(key)
                && let OutputRenderBackend::Wgpu { instance, .. } = &mut ro.backend
            {
                ro.transition = None;
                instance.release_gpu_resources();
                released_any = true;
            }
        }

        if released_any {
            self.reclaim_unused_memory();
        }

        // Phase 2: apply updated spec & quality in-place (zero transitions, zero Matugen).
        for key in &affected_keys {
            let Some(metrics) = self.display.output_metrics(key) else {
                continue;
            };
            let next_assignment = self
                .config
                .assignment_for(&metrics.name, &metrics.description);
            let next_q = self.effective_quality_for(&metrics.name, &next_assignment);
            let policy = self.effective_policy(&metrics.name);
            let paused = matches!(
                policy,
                OutputPowerPolicy::Paused | OutputPowerPolicy::Suspended
            );

            if let Some(ro) = self.render_outputs.get_mut(key) {
                ro.assignment = next_assignment.clone();
                match &mut ro.backend {
                    OutputRenderBackend::Wgpu { instance, .. } => {
                        instance.apply_spec(&ro.assignment.wallpaper);
                        instance.apply_quality(&next_q);
                        ro.force_redraw = true;
                    }
                    OutputRenderBackend::Web { host } => {
                        host.apply_spec(&ro.assignment.wallpaper);
                        let fps_hint = Self::effective_fps_cap(
                            policy,
                            ro.assignment.fps_limit,
                            next_q.fps_cap,
                        )
                        .unwrap_or_else(|| {
                            ((metrics.refresh_millihz / 1000).clamp(30, 120)) as u16
                        });
                        host.set_fps_hint(fps_hint);
                        host.set_paused(paused);
                    }
                }
            }
            self.render_or_schedule_output(key);
        }

        if active_config_changed && let Err(err) = self.config.save_atomic(&self.config_path) {
            warn!(%err, "failed to persist active.toml after wallpaper prefs sync");
        }
        if released_any {
            self.reclaim_unused_memory();
        }
        if !affected_keys.is_empty() || active_config_changed {
            self.broadcast_status();
        }
    }

    fn capture_active_qualities(&self) -> Vec<(OutputKey, QualityConfig)> {
        let mut out = Vec::new();
        for key in self.display.output_keys() {
            if let (Some(metrics), Some(ro)) = (
                self.display.output_metrics(&key),
                self.render_outputs.get(&key),
            ) {
                let q = self.effective_quality_for(&metrics.name, &ro.assignment);
                out.push((key, q));
            }
        }
        out
    }

    fn reclaim_unused_memory(&self) {
        self.video_pool.prune_dead_caches();
        if let Some(gpu) = &self.gpu {
            gpu.prune_dead_caches();
            let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
        }
        trim_allocator_memory();
    }

    fn next_transition_seed(&mut self) -> (u64, f32) {
        self.transition_seed_counter = self.transition_seed_counter.wrapping_add(1);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.subsec_nanos() as u64)
            .unwrap_or(0);
        let raw = self
            .transition_seed_counter
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ nanos;
        let normalized = ((raw & 0xFFFF) as f32) / 65535.0;
        (raw, normalized)
    }

    fn resolve_transition_origin(
        &self,
        key: &OutputKey,
        output_name: &str,
        mode: TransitionOriginMode,
    ) -> [f32; 2] {
        if mode == TransitionOriginMode::Center {
            return [0.5, 0.5];
        }
        let (direct_inside, direct_norm) = self.display.direct_pointer(key);
        if direct_inside {
            return [
                direct_norm[0].clamp(0.0, 1.0),
                direct_norm[1].clamp(0.0, 1.0),
            ];
        }
        if let Some(pos) = self.compositor.query_cursor_inside_output(output_name) {
            return pos;
        }
        [0.5, 0.5]
    }

    fn capture_output_frame(
        &mut self,
        key: &OutputKey,
        output_name: &str,
        origin_mode: TransitionOriginMode,
    ) -> Option<CapturedTransition> {
        let origin = self.resolve_transition_origin(key, output_name, origin_mode);
        let gpu = self.gpu.as_ref()?;
        let ro = self.render_outputs.get_mut(key)?;
        if ro.vram_unloaded_while_paused {
            return None;
        }
        let OutputRenderBackend::Wgpu {
            gpu_surface,
            instance,
        } = &mut ro.backend
        else {
            return None;
        };

        let phys = gpu_surface.size();
        let format = gpu_surface.format();
        if phys[0] == 0 || phys[1] == 0 {
            return None;
        }

        let (from_tex, from_view) =
            create_transition_texture(gpu, "vitrail-transition-from", phys, format);
        let now = Instant::now();

        // Guardrail #4: render and submit the `from_tex` capture command buffer BEFORE
        // the caller releases the old wallpaper's GPU resources.
        if let Some(prev_tr) = ro.transition.as_mut()
            && prev_tr.matches_surface(phys, format)
        {
            prev_tr.render_composite(gpu, &from_view, now);
        } else if let Err(err) = instance.render(gpu, &from_view, format, phys) {
            warn!(%err, output = %output_name, "failed capturing from_tex for transition");
            return None;
        }

        Some(CapturedTransition {
            from_tex,
            from_view,
            origin,
            phys_size: phys,
            format,
        })
    }

    fn schedule_post_transition_reclaim(&mut self) {
        if self.transition_reclaim_timer_scheduled {
            return;
        }
        self.transition_reclaim_timer_scheduled = true;
        let _ = self.loop_handle.insert_source(
            Timer::from_duration(Duration::from_millis(160)),
            |_, _, state: &mut DaemonState| {
                state.transition_reclaim_timer_scheduled = false;
                if state
                    .render_outputs
                    .values()
                    .all(|ro| ro.transition.is_none())
                {
                    state.reclaim_unused_memory();
                }
                TimeoutAction::Drop
            },
        );
    }

    fn effective_policy(&self, output_name: &str) -> OutputPowerPolicy {
        if self.system_suspending {
            return OutputPowerPolicy::Suspended;
        }
        if self.session_locked || self.global_paused_override == Some(true) {
            return OutputPowerPolicy::Paused;
        }
        if (self.config.rules.pause_on_audio && self.external_audio_active)
            || (self.config.rules.pause_on_battery && self.on_battery)
            || (self.config.rules.idle_timeout_secs > 0 && self.user_idle)
        {
            return OutputPowerPolicy::Paused;
        }
        if self.global_paused_override == Some(false) {
            return OutputPowerPolicy::Active;
        }
        if self.compositor.uses_display_backend_policy() {
            match &self.display {
                DisplayBackend::Wayland(wl) => {
                    wl.evaluate_foreign_toplevel_policy(output_name, &self.config.rules)
                }
                DisplayBackend::X11(x11) => {
                    x11.evaluate_output_policy(output_name, &self.config.rules)
                }
            }
        } else {
            self.compositor
                .evaluate_output_policy(output_name, &self.config.rules)
        }
    }

    fn query_demand_cursor(&self, output_name: &str) -> Option<(CursorTrackingMode, [f32; 2])> {
        query_demand_cursor_ctx(
            &self.config.rules,
            &self.compositor,
            &self.display,
            output_name,
        )
    }

    fn build_status(&self) -> DaemonStatus {
        let keys = self.display.output_keys();
        let mut outputs = Vec::with_capacity(keys.len());
        let is_wayland = self.display.is_wayland();

        for key in &keys {
            let Some(metrics) = self.display.output_metrics(key) else {
                continue;
            };
            let (
                assignment,
                policy,
                cursor_tracking_mode,
                estimated_fps,
                physical_size,
                video_backend,
                presentation_path,
            ) = if let Some(ro) = self.render_outputs.get(key) {
                match &ro.backend {
                    OutputRenderBackend::Wgpu {
                        gpu_surface,
                        instance,
                    } => (
                        ro.assignment.clone(),
                        ro.policy,
                        ro.cursor_tracking_mode,
                        ro.estimated_fps,
                        gpu_surface.size(),
                        instance.video_backend_name(),
                        instance.presentation_path_name().to_string(),
                    ),
                    OutputRenderBackend::Web { .. } => {
                        let phys = metrics.physical_size(ro.assignment.render_scale);
                        let eff_q = self.effective_quality_for(&metrics.name, &ro.assignment);
                        let fps_est = match Self::effective_fps_cap(
                            ro.policy,
                            ro.assignment.fps_limit,
                            eff_q.fps_cap,
                        ) {
                            Some(cap) => cap as f32,
                            None => (metrics.refresh_millihz as f32) / 1000.0,
                        };
                        let path_name = if is_wayland {
                            "webkitgtk-layer-shell".to_string()
                        } else {
                            "webkitgtk-x11-desktop".to_string()
                        };
                        (
                            ro.assignment.clone(),
                            ro.policy,
                            ro.cursor_tracking_mode,
                            fps_est,
                            phys,
                            Some("WebKitGTK 6.0".to_string()),
                            path_name,
                        )
                    }
                }
            } else {
                let assignment = self
                    .config
                    .assignment_for(&metrics.name, &metrics.description);
                let phys = metrics.physical_size(assignment.render_scale);
                (
                    assignment,
                    self.effective_policy(&metrics.name),
                    CursorTrackingMode::Disabled,
                    0.0,
                    phys,
                    None,
                    "uninitialized".to_string(),
                )
            };

            let scale_factor = metrics.scale_factor();
            outputs.push(OutputStatus {
                name: metrics.name,
                description: metrics.description,
                logical_size: metrics.logical_size,
                physical_size,
                scale_factor,
                refresh_hz: (metrics.refresh_millihz as f32) / 1000.0,
                policy,
                assignment,
                cursor_tracking_mode,
                estimated_fps,
                video_backend,
                presentation_path,
            });
        }
        outputs.sort_by(|a, b| a.name.cmp(&b.name));

        DaemonStatus {
            pid: std::process::id(),
            compositor: self.compositor.compositor_name(),
            session_locked: self.session_locked,
            system_suspending: self.system_suspending,
            global_paused_override: self.global_paused_override,
            rules: self.config.rules.clone(),
            quality: self.config.quality.clone(),
            transition: self.config.transition.clone(),
            matugen: self.config.matugen.clone(),
            matugen_status: self.matugen_status.clone(),
            outputs,
            playlists: self
                .playlists
                .build_runtime_status(&self.config.playlists, Instant::now()),
        }
    }

    fn broadcast_status(&mut self) {
        if self.subscribers.is_empty() {
            return;
        }
        let resp = Response::Event(DaemonEvent::StatusUpdated(self.build_status()));
        self.subscribers
            .retain_mut(|stream| write_frame(stream, &resp).is_ok());
    }

    fn handle_display_events(&mut self) {
        match &mut self.display {
            DisplayBackend::Wayland(wl) => {
                let events = wl.drain_events();
                let mut status_changed = false;
                let mut toplevels_changed = false;

                for event in events {
                    match event {
                        WaylandEvent::OutputConfigured { output_id, .. } => {
                            self.sync_output_surface(&OutputKey::Wayland(output_id));
                            status_changed = true;
                        }
                        WaylandEvent::OutputRemoved { output_id } => {
                            self.render_outputs.remove(&OutputKey::Wayland(output_id));
                            status_changed = true;
                        }
                        WaylandEvent::FrameReady { output_id, .. } => {
                            let key = OutputKey::Wayland(output_id);
                            if let Some(ro) = self.render_outputs.get_mut(&key) {
                                ro.frame_callback_pending = false;
                            }
                            self.render_or_schedule_output(&key);
                        }
                        WaylandEvent::PointerActivity {
                            output_id,
                            normalized,
                            ..
                        } => {
                            let key = OutputKey::Wayland(output_id);
                            if let Some(ro) = self.render_outputs.get_mut(&key) {
                                ro.last_pointer = normalized;
                            }
                        }
                        WaylandEvent::PointerClick {
                            output_id,
                            normalized,
                        } => {
                            let key = OutputKey::Wayland(output_id);
                            if let Some(ro) = self.render_outputs.get_mut(&key) {
                                ro.last_pointer = normalized;
                                if let OutputRenderBackend::Wgpu { instance, .. } = &mut ro.backend
                                {
                                    instance.on_pointer_click(normalized);
                                }
                            }
                        }
                        WaylandEvent::ToplevelsChanged => {
                            toplevels_changed = true;
                        }
                        WaylandEvent::IdleChanged(idle) => {
                            if self.user_idle != idle {
                                self.user_idle = idle;
                                toplevels_changed = true;
                            }
                        }
                    }
                }

                if toplevels_changed && self.compositor.uses_display_backend_policy() {
                    self.refresh_all_policies();
                } else if status_changed {
                    self.broadcast_status();
                }
            }
            DisplayBackend::X11(x11) => {
                let events = x11.drain_events();
                let mut status_changed = false;
                let mut policy_changed = false;

                for event in events {
                    match event {
                        X11Event::OutputConfigured { output_key, .. } => {
                            self.sync_output_surface(&OutputKey::X11(output_key));
                            status_changed = true;
                        }
                        X11Event::OutputRemoved { output_key } => {
                            self.render_outputs.remove(&OutputKey::X11(output_key));
                            status_changed = true;
                        }
                        X11Event::PolicyChanged => {
                            policy_changed = true;
                        }
                        X11Event::PointerActivity {
                            output_key,
                            normalized,
                            ..
                        } => {
                            let key = OutputKey::X11(output_key);
                            if let Some(ro) = self.render_outputs.get_mut(&key) {
                                ro.last_pointer = normalized;
                            }
                        }
                    }
                }

                if policy_changed && self.compositor.uses_display_backend_policy() {
                    self.refresh_all_policies();
                } else if status_changed {
                    self.broadcast_status();
                }
            }
        }
    }

    fn sync_output_surface(&mut self, key: &OutputKey) {
        let fallback_cfg = TransitionConfig::default();
        self.sync_output_surface_inner(key, None, None, &fallback_cfg, 0.0, false);
    }

    fn sync_output_surface_inner(
        &mut self,
        key: &OutputKey,
        captured: Option<CapturedTransition>,
        resolved_kind: Option<TransitionKind>,
        transition_cfg: &TransitionConfig,
        seed: f32,
        switched_in_phase1: bool,
    ) {
        if self.system_suspending {
            return;
        }
        let Some(metrics) = self.display.output_metrics(key) else {
            return;
        };
        if !self.display.output_ready(key) {
            return;
        }

        let assignment = self
            .config
            .assignment_for(&metrics.name, &metrics.description);
        let eff_quality = self.effective_quality_for(&metrics.name, &assignment);
        let policy = self.effective_policy(&metrics.name);
        let paused = matches!(
            policy,
            OutputPowerPolicy::Paused | OutputPowerPolicy::Suspended
        );

        // Branch A: On-demand WebKitGTK Web wallpaper helper.
        if matches!(assignment.wallpaper, WallpaperSpec::Web { .. }) {
            let fps_hint =
                Self::effective_fps_cap(policy, assignment.fps_limit, eff_quality.fps_cap)
                    .unwrap_or_else(|| ((metrics.refresh_millihz / 1000).clamp(30, 120)) as u16);

            if let Some(ro) = self.render_outputs.get_mut(key)
                && let OutputRenderBackend::Web { host } = &mut ro.backend
                && host.matches_source(&assignment.wallpaper)
            {
                host.apply_spec(&assignment.wallpaper);
                host.set_paused(paused);
                host.set_fps_hint(fps_hint);
                ro.assignment = assignment;
                ro.policy = policy;
                if paused {
                    ro.paused_since.get_or_insert_with(Instant::now);
                } else {
                    ro.paused_since = None;
                    ro.vram_unloaded_while_paused = false;
                }
                return;
            }

            // Transitioning from Wgpu (or another Web wallpaper): drop previous backend FIRST!
            let was_wgpu = self
                .render_outputs
                .get(key)
                .map(|r| matches!(r.backend, OutputRenderBackend::Wgpu { .. }))
                .unwrap_or(false);
            if let Some(mut old) = self.render_outputs.remove(key)
                && let OutputRenderBackend::Wgpu { instance, .. } = &mut old.backend
            {
                old.transition = None;
                instance.release_gpu_resources();
            }
            if was_wgpu {
                self.reclaim_unused_memory();
            }

            match (&mut self.display, key) {
                (DisplayBackend::Wayland(wl), OutputKey::Wayland(oid)) if was_wgpu => {
                    // Release mapped wl_buffer on our own Layer::Background surface so
                    // vitrail-web-helper owns the sole mapped background surface on this output.
                    wl.reset_output_surface_unmapped(oid);
                }
                (DisplayBackend::X11(x11), OutputKey::X11(xk)) => {
                    x11.set_output_window_visible(*xk, false);
                }
                _ => {}
            }

            match WebHelperController::spawn(
                &metrics.name,
                metrics.logical_origin,
                metrics.logical_size,
                &assignment.wallpaper,
                fps_hint,
                paused,
            ) {
                Ok(host) => {
                    self.render_outputs.insert(
                        key.clone(),
                        RenderOutput {
                            backend: OutputRenderBackend::Web { host },
                            assignment,
                            policy,
                            paused_since: paused.then(Instant::now),
                            vram_unloaded_while_paused: false,
                            frame_callback_pending: false,
                            throttle_timer_scheduled: false,
                            force_redraw: false,
                            last_frame_at: Instant::now(),
                            last_pointer: [0.5, 0.5],
                            cursor_tracking_mode: CursorTrackingMode::Disabled,
                            estimated_fps: 0.0,
                            transition: None,
                        },
                    );
                }
                Err(err) => {
                    error!(%err, output = %metrics.name, "failed spawning vitrail-web-helper");
                }
            }
            return;
        }

        // Branch B: Native wgpu rendering (Procedural, Video, 2D Scene).
        if let (DisplayBackend::X11(x11), OutputKey::X11(xk)) = (&self.display, key) {
            x11.set_output_window_visible(*xk, true);
        }

        let physical_size = metrics.physical_size(assignment.render_scale);

        // If previously running Web helper, stop & remove it before creating OutputGpuSurface.
        if let Some(existing) = self.render_outputs.get(key)
            && matches!(existing.backend, OutputRenderBackend::Web { .. })
        {
            self.render_outputs.remove(key);
        }

        let dmabuf_nv12 = match &self.display {
            DisplayBackend::Wayland(wl) => wl.supports_dmabuf_nv12(),
            DisplayBackend::X11(_) => false,
        };
        let mut switched_wgpu_instance = false;
        if let Some(ro) = self.render_outputs.get_mut(key) {
            if let OutputRenderBackend::Wgpu {
                gpu_surface,
                instance,
            } = &mut ro.backend
            {
                if switched_in_phase1
                    || !spec_same_wgpu_source(&ro.assignment.wallpaper, &assignment.wallpaper)
                {
                    if !switched_in_phase1 {
                        ro.transition = None;
                        instance.release_gpu_resources();
                    }
                    *instance = create_wgpu_wallpaper_instance(
                        &assignment.wallpaper,
                        &self.video_pool,
                        dmabuf_nv12,
                        &eff_quality,
                    );
                    instance.update_media_state(&self.last_media);
                    switched_wgpu_instance = !switched_in_phase1;
                } else {
                    instance.apply_spec(&assignment.wallpaper);
                    instance.apply_quality(&eff_quality);
                }
                ro.assignment = assignment.clone();
                ro.policy = policy;
                if paused {
                    ro.paused_since.get_or_insert_with(Instant::now);
                    ro.transition = None;
                } else {
                    ro.paused_since = None;
                    ro.vram_unloaded_while_paused = false;
                }
                instance.set_paused(paused);
                ro.force_redraw = true;
                if let Some(gpu) = &self.gpu {
                    gpu_surface.resize(gpu, physical_size);
                    if !paused
                        && let (Some(cap), Some(kind)) = (captured, resolved_kind)
                        && gpu_surface.size() == cap.phys_size
                        && gpu_surface.format() == cap.format
                    {
                        ro.transition = ActiveTransition::new(
                            gpu,
                            cap.from_tex,
                            cap.from_view,
                            cap.format,
                            cap.phys_size,
                            kind,
                            transition_cfg,
                            cap.origin,
                            seed,
                            false,
                        );
                    }
                }
            }
        } else {
            let Some((raw_display, raw_window)) = self.display.raw_handles(key) else {
                warn!(output = %metrics.name, "failed to extract display raw handles");
                return;
            };
            if let Err(err) = self.ensure_gpu() {
                error!(%err, "failed to initialize GPU context");
                return;
            }
            let gpu = self.gpu.as_ref().expect("gpu initialized");
            // SAFETY: `DaemonState` drops `render_outputs` before `display`, and
            // `OutputRemoved` / `PrepareForSleep` explicitly drop `OutputGpuSurface` first.
            let gpu_surface =
                match unsafe { OutputGpuSurface::new(gpu, raw_display, raw_window, physical_size) }
                {
                    Ok(s) => s,
                    Err(err) => {
                        error!(%err, output = %metrics.name, "failed to create wgpu surface");
                        return;
                    }
                };

            let mut instance = create_wgpu_wallpaper_instance(
                &assignment.wallpaper,
                &self.video_pool,
                dmabuf_nv12,
                &eff_quality,
            );
            instance.set_paused(paused);
            instance.update_media_state(&self.last_media);

            info!(
                output = %metrics.name,
                logical = ?metrics.logical_size,
                physical = ?physical_size,
                scale = metrics.scale_factor(),
                quality = %eff_quality.preset,
                "bound output surface to wgpu renderer"
            );

            self.render_outputs.insert(
                key.clone(),
                RenderOutput {
                    backend: OutputRenderBackend::Wgpu {
                        gpu_surface,
                        instance,
                    },
                    assignment,
                    policy,
                    paused_since: paused.then(Instant::now),
                    vram_unloaded_while_paused: false,
                    frame_callback_pending: false,
                    throttle_timer_scheduled: false,
                    force_redraw: true,
                    last_frame_at: Instant::now(),
                    last_pointer: [0.5, 0.5],
                    cursor_tracking_mode: CursorTrackingMode::Disabled,
                    estimated_fps: 0.0,
                    transition: None,
                },
            );
        }

        if switched_wgpu_instance {
            self.reclaim_unused_memory();
        }
        self.render_or_schedule_output(key);
    }

    fn effective_fps_cap(
        policy: OutputPowerPolicy,
        assignment_cap: u16,
        quality_cap: u16,
    ) -> Option<u16> {
        let combined = match (assignment_cap > 0, quality_cap > 0) {
            (true, true) => Some(assignment_cap.min(quality_cap)),
            (true, false) => Some(assignment_cap),
            (false, true) => Some(quality_cap),
            (false, false) => None,
        };
        match policy {
            OutputPowerPolicy::Paused | OutputPowerPolicy::Suspended => Some(0),
            OutputPowerPolicy::Throttled { fps } => Some(combined.map_or(fps, |c| fps.min(c))),
            OutputPowerPolicy::Active => combined,
        }
    }

    fn render_or_schedule_output(&mut self, key: &OutputKey) {
        if self.system_suspending {
            return;
        }
        let Some(metrics) = self.display.output_metrics(key) else {
            return;
        };
        let (direct_pointer_inside, direct_pointer_norm) = self.display.direct_pointer(key);
        let new_policy = self.effective_policy(&metrics.name);
        let is_wayland = self.display.is_wayland();

        let Some(ro) = self.render_outputs.get_mut(key) else {
            return;
        };
        ro.policy = new_policy;

        let paused = matches!(
            new_policy,
            OutputPowerPolicy::Paused | OutputPowerPolicy::Suspended
        );

        let OutputRenderBackend::Wgpu {
            gpu_surface,
            instance,
        } = &mut ro.backend
        else {
            if let OutputRenderBackend::Web { host } = &mut ro.backend {
                host.set_paused(paused);
            }
            return;
        };

        if paused {
            instance.set_paused(true);
            ro.paused_since.get_or_insert_with(Instant::now);
            ro.estimated_fps = 0.0;
            ro.cursor_tracking_mode = CursorTrackingMode::Disabled;
            ro.transition = None;
            return;
        }
        ro.paused_since = None;
        if ro.vram_unloaded_while_paused {
            ro.vram_unloaded_while_paused = false;
            ro.force_redraw = true;
            ro.transition = None;
        }
        instance.set_paused(false);

        if ro.frame_callback_pending {
            return;
        }

        let format = gpu_surface.format();
        let phys = gpu_surface.size();
        if ro
            .transition
            .as_ref()
            .is_some_and(|t| !t.matches_surface(phys, format))
        {
            ro.transition = None;
        }
        let transition_active = ro.transition.is_some();

        let now = Instant::now();
        let dt_check = now.saturating_duration_since(ro.last_frame_at);

        if !transition_active && !ro.force_redraw && !instance.poll_frame_ready(dt_check) {
            if !ro.throttle_timer_scheduled {
                ro.throttle_timer_scheduled = true;
                let delay = instance
                    .next_wakeup_delay()
                    .unwrap_or(Duration::from_millis(8));
                let k = key.clone();
                let _ = self.loop_handle.insert_source(
                    Timer::from_duration(delay),
                    move |_, _, state: &mut DaemonState| {
                        if let Some(r) = state.render_outputs.get_mut(&k) {
                            r.throttle_timer_scheduled = false;
                        }
                        state.render_or_schedule_output(&k);
                        TimeoutAction::Drop
                    },
                );
            }
            return;
        }
        ro.force_redraw = false;

        let wp_q = self
            .wallpaper_prefs
            .get_for_spec(&ro.assignment.wallpaper)
            .and_then(|p| p.quality);
        let quality_fps_cap = self
            .config
            .effective_quality_for_with_wallpaper(
                &ro.assignment,
                wp_q,
                self.explicit_quality_outputs.contains(&metrics.name),
            )
            .fps_cap;
        let effective_cap =
            Self::effective_fps_cap(new_policy, ro.assignment.fps_limit, quality_fps_cap).map(
                |cap| {
                    if transition_active && cap > 0 {
                        cap.max(60)
                    } else {
                        cap
                    }
                },
            );
        if let Some(cap) = effective_cap
            && cap > 0
        {
            let min_interval = Duration::from_secs_f64(1.0 / (cap as f64));
            let elapsed = now.saturating_duration_since(ro.last_frame_at);
            if elapsed < min_interval {
                if !ro.throttle_timer_scheduled {
                    ro.throttle_timer_scheduled = true;
                    let delay = min_interval - elapsed;
                    let k = key.clone();
                    let _ = self.loop_handle.insert_source(
                        Timer::from_duration(delay),
                        move |_, _, state: &mut DaemonState| {
                            if let Some(r) = state.render_outputs.get_mut(&k) {
                                r.throttle_timer_scheduled = false;
                            }
                            state.render_or_schedule_output(&k);
                            TimeoutAction::Drop
                        },
                    );
                }
                return;
            }
        }

        let target_pointer = if !instance.needs_pointer() || new_policy != OutputPowerPolicy::Active
        {
            ro.cursor_tracking_mode = CursorTrackingMode::Disabled;
            ro.last_pointer
        } else if direct_pointer_inside {
            ro.cursor_tracking_mode = if is_wayland {
                CursorTrackingMode::DirectWayland
            } else {
                CursorTrackingMode::DirectX11
            };
            ro.last_pointer = direct_pointer_norm;
            direct_pointer_norm
        } else if let Some((mode, p)) = query_demand_cursor_ctx(
            &self.config.rules,
            &self.compositor,
            &self.display,
            &metrics.name,
        ) {
            ro.cursor_tracking_mode = mode;
            ro.last_pointer = p;
            p
        } else {
            ro.cursor_tracking_mode = CursorTrackingMode::Disabled;
            ro.last_pointer
        };

        let dt = now.saturating_duration_since(ro.last_frame_at);
        ro.last_frame_at = now;
        if dt.as_secs_f32() > 0.0001 {
            let inst_fps = 1.0 / dt.as_secs_f32();
            ro.estimated_fps = if ro.estimated_fps == 0.0 {
                inst_fps
            } else {
                ro.estimated_fps * 0.85 + inst_fps * 0.15
            };
        }

        instance.update(dt, target_pointer);

        let Some(gpu) = &self.gpu else {
            return;
        };

        let frame = match gpu_surface.acquire_frame() {
            wgpu::CurrentSurfaceTexture::Success(f)
            | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                debug!(output = %metrics.name, "reconfiguring lost/outdated wgpu surface");
                gpu_surface.reconfigure(gpu);
                match gpu_surface.acquire_frame() {
                    wgpu::CurrentSurfaceTexture::Success(f)
                    | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
                    other => {
                        warn!(?other, output = %metrics.name, "surface recovery failed on retry");
                        return;
                    }
                }
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                debug!(output = %metrics.name, "surface acquire skipped (timeout/occluded)");
                return;
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                error!(output = %metrics.name, "wgpu surface validation error");
                return;
            }
        };

        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let format = gpu_surface.format();
        let phys = gpu_surface.size();
        let mut transition_finished = false;
        if let Some(tr) = ro.transition.as_mut() {
            if let Err(err) = instance.render(gpu, tr.to_view(), format, phys) {
                error!(%err, output = %metrics.name, "wallpaper render into transition target failed");
                ro.transition = None;
                drop(frame);
                return;
            }
            // Guardrail #1: start animation clock AFTER the destination wallpaper finishes its
            // first render (including cold 4K scene ensure_gpu() and video first frame).
            let render_done_at = Instant::now();
            tr.mark_destination_rendered(instance.has_initial_frame(), render_done_at);
            tr.render_composite(gpu, &view, render_done_at);
            transition_finished = tr.is_finished(render_done_at);
        } else if let Err(err) = instance.render(gpu, &view, format, phys) {
            error!(%err, output = %metrics.name, "wallpaper render failed");
            drop(frame);
            return;
        }

        match (&self.display, key) {
            (DisplayBackend::Wayland(wl), OutputKey::Wayland(oid)) => {
                // CRITICAL Wayland + Vulkan invariant: queue wp_viewport + wl_surface.frame()
                // and flush BEFORE vkQueuePresentKHR latches them.
                if let Some(handle) = wl.outputs.get(oid) {
                    handle.prepare_present(&wl.compositor_state, &wl.qh, true);
                    let _ = wl.conn.flush();
                    ro.frame_callback_pending = true;
                }
                gpu.queue.present(frame);
            }
            (DisplayBackend::X11(_), OutputKey::X11(_)) => {
                gpu.queue.present(frame);
                if !ro.throttle_timer_scheduled {
                    ro.throttle_timer_scheduled = true;
                    let hz = ((metrics.refresh_millihz as f64) / 1000.0).clamp(24.0, 240.0);
                    let interval = Duration::from_secs_f64(1.0 / hz);
                    let k = key.clone();
                    let _ = self.loop_handle.insert_source(
                        Timer::from_duration(interval),
                        move |_, _, state: &mut DaemonState| {
                            if let Some(r) = state.render_outputs.get_mut(&k) {
                                r.throttle_timer_scheduled = false;
                            }
                            state.render_or_schedule_output(&k);
                            TimeoutAction::Drop
                        },
                    );
                }
            }
            _ => {
                gpu.queue.present(frame);
            }
        }

        if transition_finished {
            ro.transition = None;
            gpu.prune_dead_caches();
            self.schedule_post_transition_reclaim();
        }
    }

    /// 30 Hz demand-driven feeder for active `WallpaperSpec::Web` helpers:
    /// opens `@DEFAULT_MONITOR@` FFT ONLY when a Web wallpaper called `wallpaperRegisterAudioListener`,
    /// and forwards cursor coordinates ONLY when it attached `mousemove`/`pointermove` listeners.
    fn tick_web_helpers(&mut self) {
        let mut any_web_needs_audio = false;
        let mut web_cursor_targets: Vec<(OutputKey, String)> = Vec::new();

        for (key, ro) in &mut self.render_outputs {
            if let OutputRenderBackend::Web { host } = &mut ro.backend {
                host.check_exited();
                if !matches!(
                    ro.policy,
                    OutputPowerPolicy::Paused | OutputPowerPolicy::Suspended
                ) {
                    if host.needs_audio() {
                        any_web_needs_audio = true;
                    }
                    if host.needs_pointer()
                        && ro.policy == OutputPowerPolicy::Active
                        && let Some(metrics) = self.display.output_metrics(key)
                    {
                        web_cursor_targets.push((key.clone(), metrics.name));
                    }
                }
            }
        }

        self.web_audio_lease.set_active(any_web_needs_audio);
        if any_web_needs_audio {
            let spectrum = self.web_audio_lease.snapshot();
            for ro in self.render_outputs.values_mut() {
                if let OutputRenderBackend::Web { host } = &mut ro.backend
                    && !matches!(
                        ro.policy,
                        OutputPowerPolicy::Paused | OutputPowerPolicy::Suspended
                    )
                    && host.needs_audio()
                {
                    host.send_audio_spectrum(&spectrum);
                }
            }
        }

        for (key, out_name) in web_cursor_targets {
            if let Some((mode, uv)) = self.query_demand_cursor(&out_name)
                && let Some(ro) = self.render_outputs.get_mut(&key)
                && let OutputRenderBackend::Web { host } = &mut ro.backend
            {
                ro.cursor_tracking_mode = mode;
                host.send_cursor(uv);
            }
        }
    }

    fn check_fullscreen_vram_unload(&mut self) {
        let mut unloaded_any = false;
        for (key, ro) in &mut self.render_outputs {
            if !matches!(
                ro.policy,
                OutputPowerPolicy::Paused | OutputPowerPolicy::Suspended
            ) || ro.vram_unloaded_while_paused
            {
                continue;
            }
            let out_name = self
                .display
                .output_metrics(key)
                .map(|m| m.name)
                .unwrap_or_default();
            let wp_q = self
                .wallpaper_prefs
                .get_for_spec(&ro.assignment.wallpaper)
                .and_then(|p| p.quality);
            let eff_q = self.config.effective_quality_for_with_wallpaper(
                &ro.assignment,
                wp_q,
                self.explicit_quality_outputs.contains(&out_name),
            );
            if !eff_q.free_vram_on_fullscreen {
                continue;
            }
            let delay = Duration::from_secs(eff_q.free_vram_delay_secs.max(1) as u64);
            if ro
                .paused_since
                .is_some_and(|since| since.elapsed() >= delay)
                && let OutputRenderBackend::Wgpu { instance, .. } = &mut ro.backend
            {
                ro.transition = None;
                instance.release_gpu_resources();
                ro.vram_unloaded_while_paused = true;
                unloaded_any = true;
            }
        }
        if unloaded_any {
            info!("released paused wallpaper GPU resources to save VRAM (free_vram_on_fullscreen)");
            self.reclaim_unused_memory();
        }
    }

    fn refresh_all_policies(&mut self) {
        let keys = self.display.output_keys();
        for key in keys {
            let Some(metrics) = self.display.output_metrics(&key) else {
                continue;
            };
            let new_policy = self.effective_policy(&metrics.name);
            let paused = matches!(
                new_policy,
                OutputPowerPolicy::Paused | OutputPowerPolicy::Suspended
            );

            let should_kick = if let Some(ro) = self.render_outputs.get_mut(&key) {
                let prev = ro.policy;
                ro.policy = new_policy;
                let wp_q = self
                    .wallpaper_prefs
                    .get_for_spec(&ro.assignment.wallpaper)
                    .and_then(|p| p.quality);
                let eff_q = self.config.effective_quality_for_with_wallpaper(
                    &ro.assignment,
                    wp_q,
                    self.explicit_quality_outputs.contains(&metrics.name),
                );
                match &mut ro.backend {
                    OutputRenderBackend::Wgpu { instance, .. } => {
                        if paused {
                            instance.set_paused(true);
                            ro.paused_since.get_or_insert_with(Instant::now);
                            ro.estimated_fps = 0.0;
                            ro.cursor_tracking_mode = CursorTrackingMode::Disabled;
                            false
                        } else {
                            ro.paused_since = None;
                            if ro.vram_unloaded_while_paused {
                                ro.vram_unloaded_while_paused = false;
                                ro.force_redraw = true;
                            }
                            instance.set_paused(false);
                            matches!(
                                prev,
                                OutputPowerPolicy::Paused | OutputPowerPolicy::Suspended
                            ) || !ro.frame_callback_pending
                        }
                    }
                    OutputRenderBackend::Web { host } => {
                        host.set_paused(paused);
                        if paused {
                            ro.paused_since.get_or_insert_with(Instant::now);
                            ro.cursor_tracking_mode = CursorTrackingMode::Disabled;
                        } else {
                            ro.paused_since = None;
                            ro.vram_unloaded_while_paused = false;
                        }
                        let fps_hint = Self::effective_fps_cap(
                            new_policy,
                            ro.assignment.fps_limit,
                            eff_q.fps_cap,
                        )
                        .unwrap_or_else(|| {
                            ((metrics.refresh_millihz / 1000).clamp(30, 120)) as u16
                        });
                        host.set_fps_hint(fps_hint);
                        false
                    }
                }
            } else {
                false
            };

            if should_kick {
                self.render_or_schedule_output(&key);
            }
        }
        self.broadcast_status();
    }

    fn apply_config_to_outputs(&mut self) {
        self.apply_config_to_outputs_with_override(None);
    }

    fn apply_config_to_outputs_with_override(
        &mut self,
        transition_override: Option<TransitionOverride>,
    ) {
        let keys = self.display.output_keys();
        let eff_transition = match transition_override {
            Some(ov) => ov.apply_to(&self.config.transition),
            None => self.config.transition.clone().sanitized(),
        };

        // Phase 1 (anti-VRAM double-peak): for EVERY output switching to a visually distinct
        // Wgpu wallpaper, capture `from_tex` (submitting before drop per Guardrail #4), drop its
        // old transition, release old GPU resources, and drop the old WallpaperInstance BEFORE
        // loading any new wallpaper in Phase 2.
        let mut captured: Vec<Option<CapturedTransition>> = (0..keys.len()).map(|_| None).collect();
        let mut switched_flags: Vec<bool> = vec![false; keys.len()];
        let mut any_switched = false;
        let mut any_captured = false;

        if !self.system_suspending {
            for (idx, key) in keys.iter().enumerate() {
                if !self.display.output_ready(key) {
                    continue;
                }
                let Some(metrics) = self.display.output_metrics(key) else {
                    continue;
                };
                let assignment = self
                    .config
                    .assignment_for(&metrics.name, &metrics.description);
                if matches!(assignment.wallpaper, WallpaperSpec::Web { .. }) {
                    continue;
                }
                let policy = self.effective_policy(&metrics.name);
                let paused = matches!(
                    policy,
                    OutputPowerPolicy::Paused | OutputPowerPolicy::Suspended
                );

                let needs_switch = self.render_outputs.get(key).is_some_and(|ro| {
                    matches!(ro.backend, OutputRenderBackend::Wgpu { .. })
                        && !spec_same_wgpu_source(&ro.assignment.wallpaper, &assignment.wallpaper)
                });
                if !needs_switch {
                    continue;
                }

                if eff_transition.is_active()
                    && !paused
                    && let Some(cap) =
                        self.capture_output_frame(key, &metrics.name, eff_transition.origin_mode)
                {
                    captured[idx] = Some(cap);
                    any_captured = true;
                }

                if let Some(ro) = self.render_outputs.get_mut(key)
                    && let OutputRenderBackend::Wgpu { instance, .. } = &mut ro.backend
                {
                    ro.transition = None;
                    instance.release_gpu_resources();
                    // Drop the old Box<dyn WallpaperInstance> (and all its Arc<SharedGpuTexture> /
                    // SharedVideoStream handles) immediately by swapping in a zero-allocation stub.
                    *instance = Box::new(ProceduralWallpaper::from_spec(&WallpaperSpec::default()));
                    switched_flags[idx] = true;
                    any_switched = true;
                }
            }
        }

        // Single GPU poll + cache prune + malloc_trim BEFORE Phase 2 uploads any new wallpaper.
        if any_switched {
            self.reclaim_unused_memory();
        }

        // Phase 2: resolve one shared transition kind & seed for synchronized multi-monitor playback,
        // create new wallpaper instances, and attach `ActiveTransition` where captured.
        let (resolved_kind, seed_norm) = if any_captured {
            let (raw_seed, seed_f) = self.next_transition_seed();
            let kind = if eff_transition.kind == TransitionKind::Random {
                let picked = TransitionKind::pick_random(self.last_random_transition, raw_seed);
                self.last_random_transition = Some(picked);
                picked
            } else {
                eff_transition.kind
            };
            (Some(kind), seed_f)
        } else {
            (None, 0.0)
        };

        for ((key, cap), switched) in keys.into_iter().zip(captured).zip(switched_flags) {
            self.sync_output_surface_inner(
                &key,
                cap,
                resolved_kind,
                &eff_transition,
                seed_norm,
                switched,
            );
        }
        self.refresh_all_policies();
    }

    fn handle_platform_event(&mut self, evt: PlatformEvent) {
        match evt {
            PlatformEvent::HyprlandState(snapshot) => {
                if let ActiveCompositor::Hyprland(h) = &mut self.compositor {
                    h.snapshot = snapshot;
                }
                self.refresh_all_policies();
            }
            PlatformEvent::SwayState(snapshot) => {
                if let ActiveCompositor::Sway(s) = &mut self.compositor {
                    s.snapshot = snapshot;
                }
                self.refresh_all_policies();
            }
            PlatformEvent::NiriState(snapshot) => {
                if let ActiveCompositor::Niri(n) = &mut self.compositor {
                    n.snapshot = snapshot;
                }
                self.refresh_all_policies();
            }
            PlatformEvent::SessionLockChanged(locked) => {
                info!(locked, "logind session lock state changed");
                self.session_locked = locked;
                self.refresh_all_policies();
            }
            PlatformEvent::PrepareForSleep(gate) => {
                info!("draining all GPU surfaces and stopping web helpers before system suspend");
                self.system_suspending = true;
                self.web_audio_lease.set_active(false);
                for ro in self.render_outputs.values_mut() {
                    match &mut ro.backend {
                        OutputRenderBackend::Wgpu { instance, .. } => {
                            instance.release_gpu_resources();
                        }
                        OutputRenderBackend::Web { host } => {
                            host.stop();
                        }
                    }
                }
                // Drop all wgpu::Surfaces and detach shared Vulkan video contexts BEFORE dropping GpuContext.
                self.render_outputs.clear();
                self.video_pool.clear_vulkan_bridge();
                self.gpu = None;
                self.broadcast_status();
                gate.mark_drained();
            }
            PlatformEvent::ResumeFromSleep => {
                info!("recreating GPU context and display surfaces after resume");
                self.system_suspending = false;
                match &mut self.display {
                    DisplayBackend::Wayland(wl) => wl.recreate_all_surfaces(),
                    DisplayBackend::X11(x11) => x11.recreate_all_outputs(),
                }
                self.apply_config_to_outputs();
                self.broadcast_status();
            }
            PlatformEvent::ExternalAudioActiveChanged(active) => {
                if self.external_audio_active != active {
                    self.external_audio_active = active;
                    self.refresh_all_policies();
                }
            }
            PlatformEvent::BatteryStateChanged(bat) => {
                if self.on_battery != bat {
                    self.on_battery = bat;
                    self.refresh_all_policies();
                }
            }
            PlatformEvent::MprisChanged(mpris) => {
                let media = MediaPlaybackSnapshot {
                    enabled: mpris.enabled,
                    playback_state: mpris.playback_state,
                    title: mpris.title,
                    artist: mpris.artist,
                    album_title: mpris.album_title,
                    album_artist: mpris.album_artist,
                    genres: mpris.genres,
                    content_type: mpris.content_type,
                    art_url: mpris.art_url,
                };
                if self.last_media != media {
                    self.last_media = media;
                    for ro in self.render_outputs.values_mut() {
                        if let OutputRenderBackend::Wgpu { instance, .. } = &mut ro.backend {
                            instance.update_media_state(&self.last_media);
                        }
                    }
                }
            }
        }
    }

    fn handle_ipc_connection(&mut self, mut stream: UnixStream) {
        if !verify_peer_same_uid(&stream) {
            warn!("rejecting IPC connection from unauthorized peer UID");
            return;
        }
        let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));

        let request: Request = match read_frame(&mut stream) {
            Ok(req) => req,
            Err(err) => {
                debug!(%err, "ignoring malformed IPC connection");
                return;
            }
        };

        match request {
            Request::SubscribeEvents => {
                self.subscribers.retain(is_ipc_stream_alive);
                if self.subscribers.len() >= MAX_IPC_SUBSCRIBERS {
                    let _ = write_frame(
                        &mut stream,
                        &Response::Error {
                            message: "too many active IPC subscribers".to_string(),
                        },
                    );
                    return;
                }
                let initial = Response::Event(DaemonEvent::StatusUpdated(self.build_status()));
                if write_frame(&mut stream, &initial).is_ok() {
                    let _ = stream.set_write_timeout(Some(Duration::from_millis(150)));
                    self.subscribers.push(stream);
                }
            }
            other => {
                let response = self.process_request(other);
                let _ = write_frame(&mut stream, &response);
            }
        }
    }

    fn process_request(&mut self, request: Request) -> Response {
        match request {
            Request::Ping => Response::Pong,
            Request::GetStatus => Response::Status(self.build_status()),
            Request::SetOutput {
                target,
                assignment,
                transition,
                prefs,
            } => {
                let mut sanitized = assignment.sanitized();
                let prev_assignment = match &target {
                    OutputTarget::Output(name) => self
                        .config
                        .per_output
                        .get(name)
                        .cloned()
                        .unwrap_or_else(|| self.config.default_assignment.clone()),
                    OutputTarget::All => self.config.default_assignment.clone(),
                };
                let same_source =
                    spec_same_source(&prev_assignment.wallpaper, &sanitized.wallpaper);

                // Hydrate saved per-wallpaper preferences when switching wallpapers (unless --ignore-prefs).
                if !prefs.ignore_prefs
                    && !same_source
                    && let Some(saved) = self.wallpaper_prefs.get_for_spec(&sanitized.wallpaper)
                {
                    saved.hydrate_spec(&mut sanitized.wallpaper, &prefs);
                    sanitized = sanitized.sanitized();
                }

                // Track explicit one-shot CLI `--quality` overrides so they outrank wallpaper quality
                // for this output until the wallpaper changes or quality override is cleared.
                let target_output_names: Vec<String> = match &target {
                    OutputTarget::All => self
                        .display
                        .output_keys()
                        .iter()
                        .filter_map(|k| self.display.output_metrics(k).map(|m| m.name))
                        .collect(),
                    OutputTarget::Output(name) => vec![name.clone()],
                };
                if prefs.explicit_quality && sanitized.quality_override.is_some() {
                    for name in &target_output_names {
                        self.explicit_quality_outputs.insert(name.clone());
                    }
                } else if !same_source || sanitized.quality_override.is_none() {
                    for name in &target_output_names {
                        self.explicit_quality_outputs.remove(name);
                    }
                }

                // Persist sparse wallpaper prefs diff if enabled and this call modified fields
                // (or edited an already-active wallpaper).
                let has_explicit_spec_edit = prefs.explicit_fit
                    || prefs.explicit_volume
                    || prefs.explicit_muted
                    || prefs.explicit_speed
                    || prefs.explicit_properties;
                if prefs.persist
                    && !prefs.ignore_prefs
                    && (same_source || has_explicit_spec_edit)
                    && let Some(wp_key) = canonical_wallpaper_key_from_spec(&sanitized.wallpaper)
                {
                    let prop_defaults = project_defaults_for_spec(&sanitized.wallpaper);
                    let prev_saved = self.wallpaper_prefs.wallpapers.get(&wp_key).cloned();
                    {
                        let entry = self
                            .wallpaper_prefs
                            .wallpapers
                            .entry(wp_key.clone())
                            .or_default();
                        entry.record_from_spec(&sanitized.wallpaper, prop_defaults.as_ref());
                        *entry = entry.clone().sanitized();
                    }
                    if self
                        .wallpaper_prefs
                        .wallpapers
                        .get(&wp_key)
                        .is_some_and(WallpaperPrefs::is_completely_empty)
                    {
                        self.wallpaper_prefs.wallpapers.remove(&wp_key);
                    }
                    let next_saved = self.wallpaper_prefs.wallpapers.get(&wp_key).cloned();
                    if prev_saved != next_saved {
                        self.mark_wallpaper_prefs_dirty();
                        self.broadcast_wallpaper_prefs(wp_key, next_saved);
                    }
                }

                // Capture previous effective qualities in case explicit_quality changed on same_source.
                let prev_qualities = if same_source {
                    Some(self.capture_active_qualities())
                } else {
                    None
                };

                let bind_filter = match &target {
                    OutputTarget::All => {
                        self.config.default_assignment = sanitized.clone();
                        for v in self.config.per_output.values_mut() {
                            *v = sanitized.clone();
                        }
                        None
                    }
                    OutputTarget::Output(name) => {
                        self.config.per_output.insert(name.clone(), sanitized);
                        Some(name.clone())
                    }
                };
                if self.on_demand
                    && let DisplayBackend::Wayland(wl) = &mut self.display
                {
                    wl.bind_outputs_by_target(bind_filter.as_deref());
                }

                // Pre-release GPU resources if same-source quality override changed texture/FBO formats.
                if let Some(prev_qs) = prev_qualities {
                    let mut released_any = false;
                    for key in self.display.output_keys() {
                        let Some(metrics) = self.display.output_metrics(&key) else {
                            continue;
                        };
                        let next_a = self
                            .config
                            .assignment_for(&metrics.name, &metrics.description);
                        let next_q = self.effective_quality_for(&metrics.name, &next_a);
                        if prev_qs
                            .iter()
                            .find(|(k, _)| k == &key)
                            .is_some_and(|(_, pq)| quality_requires_gpu_reset(pq, &next_q))
                            && let Some(ro) = self.render_outputs.get_mut(&key)
                            && let OutputRenderBackend::Wgpu { instance, .. } = &mut ro.backend
                        {
                            ro.transition = None;
                            instance.release_gpu_resources();
                            released_any = true;
                        }
                    }
                    if released_any {
                        self.reclaim_unused_memory();
                    }
                }

                if let Err(err) = self.config.save_atomic(&self.config_path) {
                    warn!(%err, "failed to persist active.toml");
                }
                self.apply_config_to_outputs_with_override(transition);
                self.reclaim_unused_memory();
                if !same_source {
                    self.notify_matugen_change(&target);
                }
                Response::Ack
            }
            Request::GetWallpaperPrefs { key } => {
                let norm = normalize_wallpaper_key_input(&key);
                let prefs = self.wallpaper_prefs.wallpapers.get(&norm).cloned();
                Response::WallpaperPrefs { key: norm, prefs }
            }
            Request::GetAllWallpaperPrefs => {
                Response::AllWallpaperPrefs(self.wallpaper_prefs.wallpapers.clone())
            }
            Request::SetWallpaperPrefs { key, patch } => {
                let prev_qualities = self.capture_active_qualities();
                let (norm_key, _) = self.wallpaper_prefs.apply_patch(&key, &patch);

                // If any active output displays this wallpaper, prune defaults accurately and
                // drop any stale explicit output override when the user sets wallpaper quality.
                let matching_spec = self.find_active_spec_for_key(&norm_key);
                if let Some(spec) = &matching_spec
                    && let Some(entry) = self.wallpaper_prefs.wallpapers.get_mut(&norm_key)
                {
                    if let Some(defs) = project_defaults_for_spec(spec) {
                        entry.prune_default_properties(&defs);
                    }
                    entry.prune_spec_defaults(spec);
                }
                self.wallpaper_prefs.prune_empty();

                if !patch.quality.is_unchanged() {
                    for out_key in self.display.output_keys() {
                        if let (Some(metrics), Some(ro)) = (
                            self.display.output_metrics(&out_key),
                            self.render_outputs.get(&out_key),
                        ) && canonical_wallpaper_key_from_spec(&ro.assignment.wallpaper)
                            .as_deref()
                            == Some(norm_key.as_str())
                        {
                            self.explicit_quality_outputs.remove(&metrics.name);
                        }
                    }
                }

                let next_prefs = self.wallpaper_prefs.wallpapers.get(&norm_key).cloned();
                self.mark_wallpaper_prefs_dirty();
                self.broadcast_wallpaper_prefs(norm_key.clone(), next_prefs.clone());

                self.sync_active_outputs_for_wallpaper_key(
                    &norm_key,
                    &prev_qualities,
                    |spec, defs| apply_prefs_patch_to_spec(spec, &patch, defs),
                );
                Response::WallpaperPrefs {
                    key: norm_key,
                    prefs: next_prefs,
                }
            }
            Request::ResetWallpaperPrefs { key, scope } => {
                let prev_qualities = self.capture_active_qualities();
                let (norm_key, next_prefs) = self.wallpaper_prefs.reset(&key, scope);
                if scope == WallpaperPrefsResetScope::All {
                    for out_key in self.display.output_keys() {
                        if let (Some(metrics), Some(ro)) = (
                            self.display.output_metrics(&out_key),
                            self.render_outputs.get(&out_key),
                        ) && canonical_wallpaper_key_from_spec(&ro.assignment.wallpaper)
                            .as_deref()
                            == Some(norm_key.as_str())
                        {
                            self.explicit_quality_outputs.remove(&metrics.name);
                        }
                    }
                }
                self.mark_wallpaper_prefs_dirty();
                self.broadcast_wallpaper_prefs(norm_key.clone(), next_prefs.clone());

                self.sync_active_outputs_for_wallpaper_key(
                    &norm_key,
                    &prev_qualities,
                    |spec, defs| reset_spec_for_scope(spec, scope, defs),
                );
                Response::WallpaperPrefs {
                    key: norm_key,
                    prefs: next_prefs,
                }
            }
            Request::SavePropertyPreset { key, preset } => {
                let (norm_key, next_prefs) = self.wallpaper_prefs.save_preset(&key, preset);
                self.mark_wallpaper_prefs_dirty();
                self.broadcast_wallpaper_prefs(norm_key.clone(), Some(next_prefs.clone()));
                Response::WallpaperPrefs {
                    key: norm_key,
                    prefs: Some(next_prefs),
                }
            }
            Request::DeletePropertyPreset { key, name } => {
                let (norm_key, next_prefs) = self.wallpaper_prefs.delete_preset(&key, &name);
                self.mark_wallpaper_prefs_dirty();
                self.broadcast_wallpaper_prefs(norm_key.clone(), next_prefs.clone());
                Response::WallpaperPrefs {
                    key: norm_key,
                    prefs: next_prefs,
                }
            }
            Request::GetTransitionConfig => {
                Response::TransitionConfig(self.config.transition.clone())
            }
            Request::SetTransitionConfig { transition } => {
                self.config.transition = transition.sanitized();
                if let Err(err) = self.config.save_atomic(&self.config_path) {
                    warn!(%err, "failed to persist active.toml");
                }
                self.broadcast_status();
                Response::Ack
            }
            Request::PreviewTransition { target, transition } => {
                // Guardrail #3: PreviewTransition NEVER saves active.toml, NEVER triggers Matugen,
                // and NEVER reloads the underlying wallpaper.
                let preview_cfg = transition
                    .unwrap_or_else(|| self.config.transition.clone())
                    .sanitized();
                if preview_cfg.kind == TransitionKind::None || self.system_suspending {
                    return Response::Ack;
                }
                let (raw_seed, seed_f) = self.next_transition_seed();
                let resolved_kind = if preview_cfg.kind == TransitionKind::Random {
                    let picked = TransitionKind::pick_random(self.last_random_transition, raw_seed);
                    self.last_random_transition = Some(picked);
                    picked
                } else {
                    preview_cfg.kind
                };

                let keys = self.display.output_keys();
                for key in keys {
                    let Some(metrics) = self.display.output_metrics(&key) else {
                        continue;
                    };
                    let matches_target = match &target {
                        OutputTarget::All => true,
                        OutputTarget::Output(name) => {
                            metrics.name == *name || metrics.description == *name
                        }
                    };
                    if !matches_target {
                        continue;
                    }
                    let policy = self.effective_policy(&metrics.name);
                    if matches!(
                        policy,
                        OutputPowerPolicy::Paused | OutputPowerPolicy::Suspended
                    ) {
                        continue;
                    }
                    let Some(cap) =
                        self.capture_output_frame(&key, &metrics.name, preview_cfg.origin_mode)
                    else {
                        continue;
                    };
                    if let (Some(gpu), Some(ro)) =
                        (self.gpu.as_ref(), self.render_outputs.get_mut(&key))
                    {
                        ro.transition = ActiveTransition::new(
                            gpu,
                            cap.from_tex,
                            cap.from_view,
                            cap.format,
                            cap.phys_size,
                            resolved_kind,
                            &preview_cfg,
                            cap.origin,
                            seed_f,
                            true,
                        );
                        ro.force_redraw = true;
                    }
                    self.render_or_schedule_output(&key);
                }
                Response::Ack
            }
            Request::ClearOutput { target } => {
                match &target {
                    OutputTarget::All => self.config.per_output.clear(),
                    OutputTarget::Output(name) => {
                        self.config.per_output.remove(name);
                    }
                }

                match &mut self.display {
                    DisplayBackend::Wayland(wl) => {
                        let matching_ids: Vec<ObjectId> = wl
                            .outputs
                            .iter()
                            .filter(|(_, handle)| match &target {
                                OutputTarget::All => true,
                                OutputTarget::Output(name) => {
                                    handle.metrics.name == *name
                                        || handle.metrics.description == *name
                                }
                            })
                            .map(|(oid, _)| oid.clone())
                            .collect();

                        for oid in matching_ids {
                            if let Some(mut ro) =
                                self.render_outputs.remove(&OutputKey::Wayland(oid.clone()))
                            {
                                match &mut ro.backend {
                                    OutputRenderBackend::Wgpu { instance, .. } => {
                                        instance.release_gpu_resources();
                                    }
                                    OutputRenderBackend::Web { host } => {
                                        host.stop();
                                    }
                                }
                            }
                            wl.remove_output_surface(&oid);
                        }
                        let _ = wl.conn.flush();
                    }
                    DisplayBackend::X11(x11) => {
                        let matching_keys: Vec<u32> = x11
                            .outputs
                            .iter()
                            .filter(|(_, handle)| match &target {
                                OutputTarget::All => true,
                                OutputTarget::Output(name) => {
                                    handle.metrics.name == *name
                                        || handle.metrics.description == *name
                                }
                            })
                            .map(|(k, _)| *k)
                            .collect();

                        for xk in matching_keys {
                            if let Some(mut ro) = self.render_outputs.remove(&OutputKey::X11(xk)) {
                                match &mut ro.backend {
                                    OutputRenderBackend::Wgpu { instance, .. } => {
                                        instance.release_gpu_resources();
                                    }
                                    OutputRenderBackend::Web { host } => {
                                        host.stop();
                                    }
                                }
                            }
                        }
                    }
                }
                if let Err(err) = self.config.save_atomic(&self.config_path) {
                    warn!(%err, "failed to persist active.toml");
                }
                self.reclaim_unused_memory();
                self.broadcast_status();
                Response::Ack
            }
            Request::SetRules { rules } => {
                let idle_secs = rules.idle_timeout_secs;
                self.config.rules = rules;
                if let DisplayBackend::Wayland(wl) = &mut self.display {
                    wl.set_idle_timeout(idle_secs);
                }
                if idle_secs == 0 {
                    self.user_idle = false;
                }
                if let Err(err) = self.config.save_atomic(&self.config_path) {
                    warn!(%err, "failed to persist active.toml");
                }
                self.refresh_all_policies();
                Response::Ack
            }
            Request::SetQuality { quality } => {
                let next_global = quality.sanitized();
                // Pre-release GPU resources across ALL outputs whose texture cap, mipmaps, or
                // FBO format changes BEFORE uploading new textures so VRAM never double-peaks.
                let mut released_any = false;
                for (key, ro) in &mut self.render_outputs {
                    let out_name = self
                        .display
                        .output_metrics(key)
                        .map(|m| m.name)
                        .unwrap_or_default();
                    let wp_q = self
                        .wallpaper_prefs
                        .get_for_spec(&ro.assignment.wallpaper)
                        .and_then(|p| p.quality);
                    let explicit_out = self.explicit_quality_outputs.contains(&out_name);
                    let prev_q = self.config.effective_quality_for_with_wallpaper(
                        &ro.assignment,
                        wp_q,
                        explicit_out,
                    );
                    let mut preview_cfg = self.config.clone();
                    preview_cfg.quality = next_global.clone();
                    let next_q = preview_cfg.effective_quality_for_with_wallpaper(
                        &ro.assignment,
                        wp_q,
                        explicit_out,
                    );
                    if quality_requires_gpu_reset(&prev_q, &next_q)
                        && let OutputRenderBackend::Wgpu { instance, .. } = &mut ro.backend
                    {
                        instance.release_gpu_resources();
                        released_any = true;
                    }
                }
                self.config.quality = next_global;
                if released_any {
                    self.reclaim_unused_memory();
                }
                if let Err(err) = self.config.save_atomic(&self.config_path) {
                    warn!(%err, "failed to persist active.toml");
                }
                self.apply_config_to_outputs();
                self.reclaim_unused_memory();
                Response::Ack
            }
            Request::SetMatugen { matugen } => {
                let next = matugen.sanitized();
                let should_sync = next.enabled || next.on_change_command.is_some();
                self.config.matugen = next.clone();
                if let Err(err) = self.config.save_atomic(&self.config_path) {
                    warn!(%err, "failed to persist active.toml");
                }
                if should_sync {
                    self.trigger_matugen_current(None, false);
                } else {
                    self.matugen.refresh_binary(next);
                }
                self.broadcast_status();
                Response::Ack
            }
            Request::TriggerMatugen { output, force } => {
                self.trigger_matugen_current(output.as_deref(), force);
                Response::Ack
            }
            Request::SetGlobalOverride { paused } => {
                self.global_paused_override = paused;
                self.refresh_all_policies();
                Response::Ack
            }
            Request::SetPlaylists { playlists } => {
                self.config.playlists = playlists.sanitized();
                let updates = self
                    .playlists
                    .sync_with_config(&self.config.playlists, Instant::now());
                self.apply_playlist_updates(updates);
                if let Err(err) = self.config.save_atomic(&self.config_path) {
                    warn!(%err, "failed to persist active.toml");
                }
                self.broadcast_status();
                Response::Ack
            }
            Request::PlaylistNext { target } => {
                let updates =
                    self.playlists
                        .advance(&self.config.playlists, &target, true, Instant::now());
                self.apply_playlist_updates(updates);
                if let Err(err) = self.config.save_atomic(&self.config_path) {
                    warn!(%err, "failed to persist active.toml");
                }
                self.broadcast_status();
                Response::Ack
            }
            Request::PlaylistPrev { target } => {
                let updates =
                    self.playlists
                        .advance(&self.config.playlists, &target, false, Instant::now());
                self.apply_playlist_updates(updates);
                if let Err(err) = self.config.save_atomic(&self.config_path) {
                    warn!(%err, "failed to persist active.toml");
                }
                self.broadcast_status();
                Response::Ack
            }
            Request::PlaylistSetPaused { target, paused } => {
                for (name, pl) in &mut self.config.playlists.per_output {
                    let matches = match &target {
                        OutputTarget::All => true,
                        OutputTarget::Output(out) => out == name,
                    };
                    if matches {
                        pl.paused = paused;
                    }
                }
                if let Err(err) = self.config.save_atomic(&self.config_path) {
                    warn!(%err, "failed to persist active.toml");
                }
                self.broadcast_status();
                Response::Ack
            }
            Request::ReloadConfig => match ActiveConfig::load_or_default(&self.config_path) {
                Ok(cfg) => {
                    self.config = cfg;
                    if let Ok(store) =
                        WallpaperPrefsStore::load_or_default(&self.wallpaper_prefs_path)
                    {
                        self.wallpaper_prefs = store;
                        self.wallpaper_prefs_dirty = false;
                    }
                    self.explicit_quality_outputs.clear();
                    let updates = self
                        .playlists
                        .sync_with_config(&self.config.playlists, Instant::now());
                    self.apply_playlist_updates(updates);
                    self.apply_config_to_outputs();
                    if self.config.matugen.enabled
                        || self.config.matugen.on_change_command.is_some()
                    {
                        self.trigger_matugen_current(None, false);
                    } else {
                        self.matugen.refresh_binary(self.config.matugen.clone());
                    }
                    Response::Ack
                }
                Err(err) => Response::Error {
                    message: err.to_string(),
                },
            },
            Request::Shutdown => {
                info!("received IPC Shutdown request");
                self.running = false;
                Response::Ack
            }
            Request::SubscribeEvents => Response::Ack,
        }
    }

    fn find_active_spec_for_key(&self, norm_key: &str) -> Option<WallpaperSpec> {
        for ro in self.render_outputs.values() {
            if canonical_wallpaper_key_from_spec(&ro.assignment.wallpaper).as_deref()
                == Some(norm_key)
            {
                return Some(ro.assignment.wallpaper.clone());
            }
        }
        for a in self.config.per_output.values() {
            if canonical_wallpaper_key_from_spec(&a.wallpaper).as_deref() == Some(norm_key) {
                return Some(a.wallpaper.clone());
            }
        }
        if canonical_wallpaper_key_from_spec(&self.config.default_assignment.wallpaper).as_deref()
            == Some(norm_key)
        {
            return Some(self.config.default_assignment.wallpaper.clone());
        }
        None
    }

    fn apply_playlist_updates(&mut self, updates: Vec<(String, OutputAssignment)>) {
        if updates.is_empty() {
            return;
        }
        let mut matugen_pick: Option<(String, WallpaperSpec)> = None;
        let pinned_output = self.config.matugen.source_output.clone();

        for (output_name, assignment) in updates {
            let mut sanitized = assignment.sanitized();
            if let Some(saved) = self.wallpaper_prefs.get_for_spec(&sanitized.wallpaper) {
                saved.hydrate_spec(&mut sanitized.wallpaper, &SetOutputPrefsOptions::default());
                sanitized = sanitized.sanitized();
            }
            self.explicit_quality_outputs.remove(&output_name);
            if let Some(pinned) = &pinned_output {
                if &output_name == pinned {
                    matugen_pick = Some((output_name.clone(), sanitized.wallpaper.clone()));
                }
            } else if matugen_pick.is_none() {
                matugen_pick = Some((output_name.clone(), sanitized.wallpaper.clone()));
            }
            self.config
                .per_output
                .insert(output_name.clone(), sanitized);
            if self.on_demand
                && let DisplayBackend::Wayland(wl) = &mut self.display
            {
                wl.bind_outputs_by_target(Some(output_name.as_str()));
            }
        }
        self.apply_config_to_outputs();

        if let Some((out_name, spec)) = matugen_pick {
            self.last_changed_output = Some(out_name.clone());
            self.submit_matugen_if_active(out_name, spec, false);
        }
    }

    fn resolve_matugen_output_spec(
        &self,
        requested_output: Option<&str>,
    ) -> (String, WallpaperSpec) {
        let mut connected: Vec<(String, String)> = self
            .display
            .output_keys()
            .into_iter()
            .filter_map(|k| {
                self.display
                    .output_metrics(&k)
                    .map(|m| (m.name, m.description))
            })
            .collect();
        connected.sort_by(|a, b| a.0.cmp(&b.0));

        let target_name = requested_output
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| self.config.matugen.source_output.clone())
            .or_else(|| self.last_changed_output.clone())
            .or_else(|| connected.first().map(|(n, _)| n.clone()));

        if let Some(name) = target_name {
            let desc = connected
                .iter()
                .find(|(n, d)| n == &name || d == &name)
                .map(|(_, d)| d.as_str())
                .unwrap_or("");
            let assignment = self.config.assignment_for(&name, desc);
            return (name, assignment.wallpaper);
        }

        (
            "default".to_string(),
            self.config.default_assignment.wallpaper.clone(),
        )
    }

    fn notify_matugen_change(&mut self, target: &OutputTarget) {
        if let OutputTarget::Output(name) = target {
            self.last_changed_output = Some(name.clone());
        }
        if !self.config.matugen.enabled && self.config.matugen.on_change_command.is_none() {
            return;
        }
        if let Some(pinned) = self.config.matugen.source_output.clone() {
            let matches_pinned = match target {
                OutputTarget::All => true,
                OutputTarget::Output(name) => {
                    name == &pinned
                        || self
                            .display
                            .output_keys()
                            .into_iter()
                            .filter_map(|k| self.display.output_metrics(&k))
                            .any(|m| {
                                (m.name == pinned || m.description == pinned)
                                    && (m.name == *name || m.description == *name)
                            })
                }
            };
            if !matches_pinned {
                return;
            }
            let (out_name, spec) = self.resolve_matugen_output_spec(Some(&pinned));
            self.submit_matugen_if_active(out_name, spec, false);
        } else {
            let requested = match target {
                OutputTarget::All => None,
                OutputTarget::Output(name) => Some(name.as_str()),
            };
            let (out_name, spec) = self.resolve_matugen_output_spec(requested);
            self.submit_matugen_if_active(out_name, spec, false);
        }
    }

    fn trigger_matugen_current(&mut self, requested_output: Option<&str>, force: bool) {
        let (out_name, spec) = self.resolve_matugen_output_spec(requested_output);
        self.submit_matugen_if_active(out_name, spec, force);
    }

    fn submit_matugen_if_active(&self, output: String, spec: WallpaperSpec, force: bool) {
        if !force && !self.config.matugen.enabled && self.config.matugen.on_change_command.is_none()
        {
            return;
        }
        self.matugen.submit(MatugenJob {
            output,
            spec,
            config: self.config.matugen.clone(),
            force,
        });
    }

    fn shutdown_cleanly(&mut self) {
        info!("shutting down vitraild cleanly");
        self.flush_wallpaper_prefs();
        self.matugen.shutdown();
        self.web_audio_lease.set_active(false);
        for ro in self.render_outputs.values_mut() {
            match &mut ro.backend {
                OutputRenderBackend::Wgpu { instance, .. } => {
                    instance.release_gpu_resources();
                }
                OutputRenderBackend::Web { host } => {
                    host.stop();
                }
            }
        }
        // Drop GPU surfaces and detach shared Vulkan video contexts BEFORE dropping GpuContext.
        self.render_outputs.clear();
        self.video_pool.clear_vulkan_bridge();
        self.gpu = None;

        match &mut self.display {
            DisplayBackend::Wayland(wl) => {
                let output_ids: Vec<ObjectId> = wl.outputs.keys().cloned().collect();
                for oid in output_ids {
                    wl.remove_output_surface(&oid);
                }
                let _ = wl.conn.flush();
            }
            DisplayBackend::X11(x11) => {
                x11.destroy_all_windows();
            }
        }
        let _ = std::fs::remove_file(&self.socket_path);
    }
}

const MAX_IPC_SUBSCRIBERS: usize = 32;
const MAX_IPC_ACCEPTS_PER_TICK: usize = 64;

#[cfg(target_os = "linux")]
fn verify_peer_same_uid(stream: &UnixStream) -> bool {
    use std::os::fd::AsRawFd as _;

    let mut cred = libc::ucred {
        pid: 0,
        uid: u32::MAX,
        gid: u32::MAX,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: `stream` is a valid open Unix socket FD, `cred` is properly aligned and sized,
    // and `len` is initialized to `size_of::<libc::ucred>()`.
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast::<libc::c_void>(),
            &mut len,
        )
    };
    // SAFETY: `geteuid` is always safe to call and has no preconditions.
    let euid = unsafe { libc::geteuid() };
    rc == 0 && (len as usize) == std::mem::size_of::<libc::ucred>() && cred.uid == euid
}

#[cfg(not(target_os = "linux"))]
fn verify_peer_same_uid(_stream: &UnixStream) -> bool {
    true
}

#[cfg(unix)]
fn is_ipc_stream_alive(stream: &UnixStream) -> bool {
    use std::os::fd::AsRawFd as _;

    let mut pfd = libc::pollfd {
        fd: stream.as_raw_fd(),
        events: libc::POLLHUP | libc::POLLERR | libc::POLLNVAL,
        revents: 0,
    };
    // SAFETY: `pfd` points to a valid single `pollfd` struct with a live socket FD.
    let rc = unsafe { libc::poll(&mut pfd, 1, 0) };
    if rc < 0 {
        return false;
    }
    (pfd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL)) == 0
}

#[cfg(not(unix))]
fn is_ipc_stream_alive(stream: &UnixStream) -> bool {
    stream.peer_addr().is_ok()
}

fn bind_ipc_socket(socket_path: &Path) -> Result<UnixListener> {
    if let Some(parent) = socket_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating IPC directory {}", parent.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;

            let meta = std::fs::symlink_metadata(parent)
                .with_context(|| format!("stat IPC directory {}", parent.display()))?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                anyhow::bail!(
                    "IPC parent path {} is not a real directory",
                    parent.display()
                );
            }
            // SAFETY: `geteuid` is always safe to call and has no preconditions.
            let euid = unsafe { libc::geteuid() };
            if meta.uid() == euid {
                std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))
                    .with_context(|| format!("setting 0700 permissions on {}", parent.display()))?;
            } else {
                // Allow explicitly passed shared sticky directories such as `/tmp` owned by root,
                // while rejecting user-owned directories pre-created by another unprivileged user.
                let is_root_sticky = meta.uid() == 0 && (meta.mode() & 0o1000) != 0;
                if !is_root_sticky {
                    anyhow::bail!(
                        "refusing to bind IPC socket in {} owned by uid {} (expected {})",
                        parent.display(),
                        meta.uid(),
                        euid
                    );
                }
            }
        }
    }

    if socket_path.exists() {
        if matches!(
            send_request(socket_path, &Request::Ping),
            Ok(Response::Pong)
        ) {
            anyhow::bail!(
                "another vitraild instance is already running at {}",
                socket_path.display()
            );
        }
        let _ = std::fs::remove_file(socket_path);
    }

    let listener = UnixListener::bind(socket_path)
        .with_context(|| format!("binding IPC socket {}", socket_path.display()))?;
    std::fs::set_permissions(socket_path, std::fs::Permissions::from_mode(0o600))
        .with_context(|| format!("setting 0600 permissions on {}", socket_path.display()))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

fn main() -> Result<()> {
    // Configure Vulkan ICD loader before spawning threads or initializing wgpu so
    // software ICDs (lavapipe/dzn/gfxstream + libLLVM) stay unmapped when hardware GPU exists.
    configure_vulkan_loader_env();

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let args = Args::parse();
    let socket_path = args.socket.unwrap_or_else(default_socket_path);
    let config_path = args.config.unwrap_or_else(default_config_path);
    let config = ActiveConfig::load_or_default(&config_path).unwrap_or_else(|err| {
        warn!(%err, path = %config_path.display(), "using default config");
        ActiveConfig::default()
    });
    let wallpaper_prefs_path = wallpaper_prefs_path_for_config(&config_path);
    let mut wallpaper_prefs = WallpaperPrefsStore::load_or_default(&wallpaper_prefs_path)
        .unwrap_or_else(|err| {
            warn!(%err, path = %wallpaper_prefs_path.display(), "using default wallpaper prefs");
            WallpaperPrefsStore::default()
        });
    if wallpaper_prefs.migrate_legacy_presets_from(&config.property_presets) {
        if let Err(err) = wallpaper_prefs.save_atomic(&wallpaper_prefs_path) {
            warn!(%err, path = %wallpaper_prefs_path.display(), "failed saving migrated wallpapers.toml");
        } else {
            info!(
                path = %wallpaper_prefs_path.display(),
                "migrated legacy property_presets from active.toml into wallpapers.toml"
            );
        }
    }

    let listener = bind_ipc_socket(&socket_path)?;

    let mut event_loop: EventLoop<'static, DaemonState> =
        EventLoop::try_new().context("creating calloop event loop")?;
    let loop_handle = event_loop.handle();

    let display = match WaylandAppState::connect_with_auto_bind(!args.on_demand) {
        Ok((wayland, event_queue)) => {
            loop_handle
                .insert_source(
                    WaylandSource::new(wayland.conn.clone(), event_queue),
                    |_, queue, state: &mut DaemonState| {
                        if let DisplayBackend::Wayland(wl) = &mut state.display {
                            queue.dispatch_pending(wl)
                        } else {
                            Ok(0)
                        }
                    },
                )
                .map_err(|e| anyhow::anyhow!("registering WaylandSource: {e}"))?;
            DisplayBackend::Wayland(Box::new(wayland))
        }
        Err(wl_err) => {
            warn!(
                %wl_err,
                "Wayland zwlr_layer_shell_v1 unavailable; attempting X11 RandR + EWMH desktop fallback"
            );
            let x11 = X11AppState::connect().with_context(|| {
                format!(
                    "failed both Wayland ({wl_err}) and X11 fallback (is WAYLAND_DISPLAY or DISPLAY set?)"
                )
            })?;
            let x11_fd = x11
                .raw_fd()
                .try_clone_to_owned()
                .context("cloning XCB fd for calloop")?;
            loop_handle
                .insert_source(
                    Generic::new(x11_fd, Interest::READ, Mode::Level),
                    |_, _, state: &mut DaemonState| {
                        if let DisplayBackend::X11(x) = &mut state.display
                            && let Err(err) = x.dispatch_pending()
                        {
                            warn!(%err, "X11 event dispatch error");
                        }
                        Ok(PostAction::Continue)
                    },
                )
                .map_err(|e| anyhow::anyhow!("registering X11 calloop source: {e}"))?;
            DisplayBackend::X11(Box::new(x11))
        }
    };

    let hypr_ep = HyprlandEndpoints::discover();
    let sway_ep = SwayEndpoints::discover();
    let niri_ep = NiriEndpoints::discover();
    let compositor = ActiveCompositor::discover(
        display.is_wayland(),
        hypr_ep.clone(),
        sway_ep.clone(),
        niri_ep.clone(),
    );

    let (platform_tx, platform_rx) = calloop::channel::channel::<PlatformEvent>();
    match &compositor {
        ActiveCompositor::Hyprland(_) => {
            if let Some(ep) = hypr_ep {
                spawn_hyprland_observer(ep, platform_tx.clone());
            }
        }
        ActiveCompositor::Sway(s) => {
            spawn_sway_observer(s.endpoints().clone(), platform_tx.clone());
        }
        ActiveCompositor::Niri(n) => {
            spawn_niri_observer(n.endpoints().clone(), platform_tx.clone());
        }
        ActiveCompositor::WaylandGeneric { .. } | ActiveCompositor::X11Generic { .. } => {}
    }
    spawn_logind_observers(platform_tx.clone());
    spawn_audio_activity_monitor(platform_tx.clone());
    spawn_mpris_observer(platform_tx);

    loop_handle
        .insert_source(platform_rx, |event, _, state: &mut DaemonState| {
            if let calloop::channel::Event::Msg(msg) = event {
                state.handle_platform_event(msg);
            }
        })
        .map_err(|e| anyhow::anyhow!("registering platform channel: {e}"))?;

    loop_handle
        .insert_source(
            Generic::new(listener, Interest::READ, Mode::Level),
            |_, listener, state: &mut DaemonState| {
                for _ in 0..MAX_IPC_ACCEPTS_PER_TICK {
                    match listener.accept() {
                        Ok((stream, _)) => state.handle_ipc_connection(stream),
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
                        Err(err) => {
                            warn!(%err, "IPC accept error");
                            break;
                        }
                    }
                }
                Ok(PostAction::Continue)
            },
        )
        .map_err(|e| anyhow::anyhow!("registering IPC listener: {e}"))?;

    let signals = Signals::new(&[Signal::SIGINT, Signal::SIGTERM])
        .context("registering SIGINT/SIGTERM handlers")?;
    loop_handle
        .insert_source(signals, |evt, _, state: &mut DaemonState| {
            info!(signal = ?evt.signal(), "received termination signal");
            state.running = false;
        })
        .map_err(|e| anyhow::anyhow!("registering signal source: {e}"))?;

    // Lightweight 1 Hz timer: battery check + fullscreen VRAM unload + playlist tick + telemetry.
    loop_handle
        .insert_source(
            Timer::from_duration(Duration::from_secs(1)),
            |_, _, state: &mut DaemonState| {
                let bat = is_on_battery();
                if state.on_battery != bat {
                    state.on_battery = bat;
                    state.refresh_all_policies();
                }
                state.check_fullscreen_vram_unload();
                let global_paused = state.session_locked
                    || state.system_suspending
                    || state.global_paused_override == Some(true);
                let updates =
                    state
                        .playlists
                        .tick(&state.config.playlists, Instant::now(), global_paused);
                if !updates.is_empty() {
                    state.apply_playlist_updates(updates);
                    if let Err(err) = state.config.save_atomic(&state.config_path) {
                        warn!(%err, "failed to persist active.toml after playlist tick");
                    }
                    state.broadcast_status();
                } else if !state.subscribers.is_empty() {
                    state.broadcast_status();
                }
                TimeoutAction::ToDuration(Duration::from_secs(1))
            },
        )
        .map_err(|e| anyhow::anyhow!("registering telemetry timer: {e}"))?;

    // Demand-driven 30 Hz audio FFT & cursor feeder for active Web helpers (no-op when no Web active).
    loop_handle
        .insert_source(
            Timer::from_duration(Duration::from_millis(33)),
            |_, _, state: &mut DaemonState| {
                if state
                    .render_outputs
                    .values()
                    .any(|r| matches!(r.backend, OutputRenderBackend::Web { .. }))
                {
                    state.tick_web_helpers();
                    TimeoutAction::ToDuration(Duration::from_millis(33))
                } else {
                    state.web_audio_lease.set_active(false);
                    TimeoutAction::ToDuration(Duration::from_millis(250))
                }
            },
        )
        .map_err(|e| anyhow::anyhow!("registering web helper feeder timer: {e}"))?;

    let (matugen_status_tx, matugen_status_rx) = calloop::channel::channel();
    let initial_matugen_status = initial_runtime_status(&config.matugen);
    let matugen_worker = MatugenWorker::spawn(config.matugen.clone(), matugen_status_tx);

    loop_handle
        .insert_source(matugen_status_rx, |event, _, state: &mut DaemonState| {
            if let calloop::channel::Event::Msg(next_status) = event {
                state.matugen_status = next_status;
                state.broadcast_status();
            }
        })
        .map_err(|e| anyhow::anyhow!("registering matugen status channel: {e}"))?;

    let initial_idle_secs = config.rules.idle_timeout_secs;
    let initial_on_battery = is_on_battery();
    let video_pool = SharedVideoPool::new();
    let web_audio_lease = video_pool.audio_monitor().lease();
    let mut state = DaemonState {
        render_outputs: HashMap::new(),
        gpu: None,
        web_audio_lease,
        video_pool,
        display,
        compositor,
        config_path,
        config,
        wallpaper_prefs_path,
        wallpaper_prefs,
        wallpaper_prefs_dirty: false,
        wallpaper_prefs_flush_scheduled: false,
        wallpaper_prefs_last_dirty: Instant::now(),
        explicit_quality_outputs: HashSet::new(),
        on_demand: args.on_demand,
        socket_path: socket_path.clone(),
        session_locked: false,
        system_suspending: false,
        external_audio_active: false,
        on_battery: initial_on_battery,
        user_idle: false,
        last_media: MediaPlaybackSnapshot::default(),
        global_paused_override: None,
        subscribers: Vec::new(),
        playlists: PlaylistScheduler::new(),
        matugen: matugen_worker,
        matugen_status: initial_matugen_status,
        last_changed_output: None,
        last_random_transition: None,
        transition_seed_counter: 0,
        transition_reclaim_timer_scheduled: false,
        running: true,
        loop_handle: loop_handle.clone(),
    };

    let initial_playlist_updates = state
        .playlists
        .sync_with_config(&state.config.playlists, Instant::now());
    state.apply_playlist_updates(initial_playlist_updates);

    info!(
        socket = %socket_path.display(),
        compositor = %state.compositor.compositor_name(),
        backend = if state.display.is_wayland() { "wayland" } else { "x11" },
        "vitraild ready"
    );

    if let DisplayBackend::Wayland(wl) = &mut state.display {
        wl.set_idle_timeout(initial_idle_secs);
        let _ = wl.conn.flush();
    }
    state.handle_display_events();

    while state.running {
        event_loop.dispatch(Some(Duration::from_millis(500)), &mut state)?;
        state.handle_display_events();
    }

    state.shutdown_cleanly();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_peer_same_uid_accepts_same_process_pair() {
        let (a, _b) = UnixStream::pair().expect("unix stream pair");
        assert!(verify_peer_same_uid(&a));
    }

    #[test]
    fn is_ipc_stream_alive_detects_peer_disconnect() {
        let (a, b) = UnixStream::pair().expect("unix stream pair");
        assert!(is_ipc_stream_alive(&a));
        drop(b);
        assert!(!is_ipc_stream_alive(&a));
    }

    #[test]
    fn bind_ipc_socket_sets_restrictive_permissions() {
        let tmp_dir = std::env::temp_dir().join(format!("vitrail_ipc_perm_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        let sock_path = tmp_dir.join("daemon.sock");

        let listener = bind_ipc_socket(&sock_path).expect("bind ipc socket");
        let dir_mode = std::fs::metadata(&tmp_dir).unwrap().permissions().mode() & 0o777;
        let sock_mode = std::fs::metadata(&sock_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(sock_mode, 0o600);

        drop(listener);
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
