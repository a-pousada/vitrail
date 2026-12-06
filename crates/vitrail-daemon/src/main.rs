use anyhow::{Context, Result};
use calloop::generic::Generic;
use calloop::signals::{Signal, Signals};
use calloop::timer::{TimeoutAction, Timer};
use calloop::{EventLoop, Interest, LoopHandle, Mode, PostAction};
use calloop_wayland_source::WaylandSource;
use clap::Parser;
use smithay_client_toolkit::reexports::client::backend::ObjectId;
use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tracing::{debug, error, info, warn};
use vitrail_platform::hyprland::{HyprlandEndpoints, HyprlandPolicyState, spawn_hyprland_observer};
use vitrail_platform::logind::spawn_logind_observers;
use vitrail_platform::wayland::{WaylandAppState, WaylandEvent};
use vitrail_platform::{CompositorPolicySource, PlatformEvent};
use vitrail_proto::{
    ActiveConfig, CursorTrackingMode, DaemonEvent, DaemonStatus, OutputAssignment,
    OutputPowerPolicy, OutputStatus, OutputTarget, Request, Response, WallpaperSpec,
    default_config_path, default_socket_path, read_frame, send_request, write_frame,
};
use vitrail_render::{
    GpuContext, OutputGpuSurface, ProceduralWallpaper, SceneWallpaper, SharedVideoPool,
    VideoWallpaper, WallpaperInstance,
};

#[derive(Debug, Parser)]
#[command(name = "vitraild", about = "Vitrail Wayland live wallpaper daemon")]
struct Args {
    /// Override the Unix domain socket path for IPC control.
    #[arg(long)]
    socket: Option<PathBuf>,

    /// Override the active.toml configuration file path.
    #[arg(long)]
    config: Option<PathBuf>,
}

struct RenderOutput {
    gpu_surface: OutputGpuSurface,
    instance: Box<dyn WallpaperInstance>,
    assignment: OutputAssignment,
    policy: OutputPowerPolicy,
    frame_callback_pending: bool,
    throttle_timer_scheduled: bool,
    force_redraw: bool,
    last_frame_at: Instant,
    last_pointer: [f32; 2],
    cursor_tracking_mode: CursorTrackingMode,
    estimated_fps: f32,
}

fn spec_same_kind(a: &WallpaperSpec, b: &WallpaperSpec) -> bool {
    match (a, b) {
        (WallpaperSpec::Procedural { .. }, WallpaperSpec::Procedural { .. }) => true,
        (WallpaperSpec::Video { .. }, WallpaperSpec::Video { .. }) => true,
        (WallpaperSpec::Scene { path: pa, .. }, WallpaperSpec::Scene { path: pb, .. }) => pa == pb,
        _ => false,
    }
}

fn create_wallpaper_instance(
    spec: &WallpaperSpec,
    video_pool: &SharedVideoPool,
) -> Box<dyn WallpaperInstance> {
    match spec {
        WallpaperSpec::Procedural { .. } => Box::new(ProceduralWallpaper::from_spec(spec)),
        WallpaperSpec::Video { .. } => match VideoWallpaper::from_spec(spec, video_pool) {
            Ok(v) => Box::new(v),
            Err(err) => {
                warn!(%err, "failed to create VideoWallpaper; falling back to procedural");
                Box::new(ProceduralWallpaper::from_spec(&WallpaperSpec::default()))
            }
        },
        WallpaperSpec::Scene { .. } => match SceneWallpaper::from_spec(spec, video_pool) {
            Ok(s) => Box::new(s),
            Err(err) => {
                warn!(%err, "failed to create SceneWallpaper; falling back to procedural");
                Box::new(ProceduralWallpaper::from_spec(&WallpaperSpec::default()))
            }
        },
    }
}

struct DaemonState {
    // CRITICAL SAFETY ORDER: `render_outputs` and `gpu` MUST be declared before `wayland`
    // so `wgpu::Surface`s are dropped before Wayland `LayerSurface`s and `Connection`.
    render_outputs: HashMap<ObjectId, RenderOutput>,
    gpu: Option<GpuContext>,
    video_pool: SharedVideoPool,
    wayland: WaylandAppState,
    hyprland: HyprlandPolicyState,
    config_path: PathBuf,
    config: ActiveConfig,
    socket_path: PathBuf,
    session_locked: bool,
    system_suspending: bool,
    global_paused_override: Option<bool>,
    subscribers: Vec<UnixStream>,
    running: bool,
    loop_handle: LoopHandle<'static, Self>,
}

impl DaemonState {
    fn ensure_gpu(&mut self) -> Result<&GpuContext> {
        if self.gpu.is_none() {
            self.gpu = Some(GpuContext::new(None)?);
        }
        Ok(self.gpu.as_ref().expect("gpu initialized"))
    }

    fn effective_policy(&self, output_name: &str) -> OutputPowerPolicy {
        if self.system_suspending {
            return OutputPowerPolicy::Suspended;
        }
        if self.session_locked || self.global_paused_override == Some(true) {
            return OutputPowerPolicy::Paused;
        }
        if self.global_paused_override == Some(false) {
            return OutputPowerPolicy::Active;
        }
        self.hyprland
            .evaluate_output_policy(output_name, &self.config.rules)
    }

    fn build_status(&self) -> DaemonStatus {
        let mut outputs = Vec::with_capacity(self.wayland.outputs.len());
        for (output_id, handle) in &self.wayland.outputs {
            let (
                assignment,
                policy,
                cursor_tracking_mode,
                estimated_fps,
                physical_size,
                video_backend,
                presentation_path,
            ) = if let Some(ro) = self.render_outputs.get(output_id) {
                (
                    ro.assignment.clone(),
                    ro.policy,
                    ro.cursor_tracking_mode,
                    ro.estimated_fps,
                    ro.gpu_surface.size(),
                    ro.instance.video_backend_name(),
                    ro.instance.presentation_path_name().to_string(),
                )
            } else {
                let assignment = self
                    .config
                    .assignment_for(&handle.metrics.name, &handle.metrics.description);
                let phys = handle.metrics.physical_size(assignment.render_scale);
                (
                    assignment,
                    self.effective_policy(&handle.metrics.name),
                    CursorTrackingMode::Disabled,
                    0.0,
                    phys,
                    None,
                    "uninitialized".to_string(),
                )
            };

            outputs.push(OutputStatus {
                name: handle.metrics.name.clone(),
                description: handle.metrics.description.clone(),
                logical_size: handle.metrics.logical_size,
                physical_size,
                scale_factor: handle.metrics.scale_factor(),
                refresh_hz: (handle.metrics.refresh_millihz as f32) / 1000.0,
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
            compositor: self.hyprland.compositor_name(),
            session_locked: self.session_locked,
            system_suspending: self.system_suspending,
            global_paused_override: self.global_paused_override,
            rules: self.config.rules.clone(),
            outputs,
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

    fn handle_wayland_events(&mut self) {
        let events = self.wayland.drain_events();
        let mut status_changed = false;

        for event in events {
            match event {
                WaylandEvent::OutputConfigured { output_id, .. } => {
                    self.sync_output_surface(&output_id);
                    status_changed = true;
                }
                WaylandEvent::OutputRemoved { output_id } => {
                    // Drop wgpu::Surface explicitly (already removed in WaylandAppState only
                    // after compositor destroyed output; ensure no stale GPU surface remains).
                    self.render_outputs.remove(&output_id);
                    status_changed = true;
                }
                WaylandEvent::FrameReady { output_id, .. } => {
                    if let Some(ro) = self.render_outputs.get_mut(&output_id) {
                        ro.frame_callback_pending = false;
                    }
                    self.render_or_schedule_output(&output_id);
                }
                WaylandEvent::PointerActivity {
                    output_id,
                    normalized,
                    ..
                } => {
                    if let Some(ro) = self.render_outputs.get_mut(&output_id) {
                        ro.last_pointer = normalized;
                    }
                }
            }
        }

        if status_changed {
            self.broadcast_status();
        }
    }

    fn sync_output_surface(&mut self, output_id: &ObjectId) {
        if self.system_suspending {
            return;
        }
        let (output_name, output_desc, logical_size, scale_factor, physical_size, raw_handles) = {
            let Some(handle) = self.wayland.outputs.get(output_id) else {
                return;
            };
            if !handle.configured
                || handle.metrics.logical_size[0] == 0
                || handle.metrics.logical_size[1] == 0
            {
                return;
            }
            let assignment = self
                .config
                .assignment_for(&handle.metrics.name, &handle.metrics.description);
            let phys = handle.metrics.physical_size(assignment.render_scale);
            (
                handle.metrics.name.clone(),
                handle.metrics.description.clone(),
                handle.metrics.logical_size,
                handle.metrics.scale_factor(),
                phys,
                handle.raw_handles(&self.wayland.conn),
            )
        };

        let assignment = self.config.assignment_for(&output_name, &output_desc);
        let policy = self.effective_policy(&output_name);

        if let Some(ro) = self.render_outputs.get_mut(output_id) {
            if !spec_same_kind(&ro.assignment.wallpaper, &assignment.wallpaper) {
                ro.instance.release_gpu_resources();
                ro.instance = create_wallpaper_instance(&assignment.wallpaper, &self.video_pool);
            } else {
                ro.instance.apply_spec(&assignment.wallpaper);
            }
            ro.assignment = assignment.clone();
            ro.policy = policy;
            ro.instance.set_paused(matches!(
                policy,
                OutputPowerPolicy::Paused | OutputPowerPolicy::Suspended
            ));
            ro.force_redraw = true;
            if let Some(gpu) = &self.gpu {
                ro.gpu_surface.resize(gpu, physical_size);
            }
        } else {
            let Some((raw_display, raw_window)) = raw_handles else {
                warn!(output = %output_name, "failed to extract Wayland raw handles");
                return;
            };
            if let Err(err) = self.ensure_gpu() {
                error!(%err, "failed to initialize GPU context");
                return;
            }
            let gpu = self.gpu.as_ref().expect("gpu initialized");
            // SAFETY: `DaemonState` drops `render_outputs` before `wayland`, and
            // `OutputRemoved` / `PrepareForSleep` explicitly drop `OutputGpuSurface` first.
            let gpu_surface =
                match unsafe { OutputGpuSurface::new(gpu, raw_display, raw_window, physical_size) }
                {
                    Ok(s) => s,
                    Err(err) => {
                        error!(%err, output = %output_name, "failed to create wgpu surface");
                        return;
                    }
                };

            let mut instance = create_wallpaper_instance(&assignment.wallpaper, &self.video_pool);
            instance.set_paused(matches!(
                policy,
                OutputPowerPolicy::Paused | OutputPowerPolicy::Suspended
            ));

            info!(
                output = %output_name,
                logical = ?logical_size,
                physical = ?physical_size,
                scale = scale_factor,
                "bound output surface to wgpu renderer"
            );

            self.render_outputs.insert(
                output_id.clone(),
                RenderOutput {
                    gpu_surface,
                    instance,
                    assignment,
                    policy,
                    frame_callback_pending: false,
                    throttle_timer_scheduled: false,
                    force_redraw: true,
                    last_frame_at: Instant::now(),
                    last_pointer: [0.5, 0.5],
                    cursor_tracking_mode: CursorTrackingMode::Disabled,
                    estimated_fps: 0.0,
                },
            );
        }

        self.render_or_schedule_output(output_id);
    }

    fn effective_fps_cap(policy: OutputPowerPolicy, assignment_cap: u16) -> Option<u16> {
        match policy {
            OutputPowerPolicy::Paused | OutputPowerPolicy::Suspended => Some(0),
            OutputPowerPolicy::Throttled { fps } => {
                if assignment_cap > 0 {
                    Some(fps.min(assignment_cap))
                } else {
                    Some(fps)
                }
            }
            OutputPowerPolicy::Active => {
                if assignment_cap > 0 {
                    Some(assignment_cap)
                } else {
                    None
                }
            }
        }
    }

    fn render_or_schedule_output(&mut self, output_id: &ObjectId) {
        if self.system_suspending {
            return;
        }
        let Some(handle) = self.wayland.outputs.get(output_id) else {
            return;
        };
        let output_name = handle.metrics.name.clone();
        let direct_pointer_inside = handle.direct_pointer_inside;
        let direct_pointer_norm = handle.direct_pointer_norm;

        let new_policy = self.effective_policy(&output_name);
        let Some(ro) = self.render_outputs.get_mut(output_id) else {
            return;
        };
        ro.policy = new_policy;

        if matches!(
            new_policy,
            OutputPowerPolicy::Paused | OutputPowerPolicy::Suspended
        ) {
            ro.instance.set_paused(true);
            ro.estimated_fps = 0.0;
            ro.cursor_tracking_mode = CursorTrackingMode::Disabled;
            return;
        }
        ro.instance.set_paused(false);

        if ro.frame_callback_pending {
            return;
        }

        let now = Instant::now();
        let dt_check = now.saturating_duration_since(ro.last_frame_at);

        // Skip redundant GPU render passes & Wayland commits for video wallpapers when
        // no new decoded video frame has arrived yet (e.g., 30 FPS video on a 180 Hz display).
        if !ro.force_redraw && !ro.instance.poll_frame_ready(dt_check) {
            if !ro.throttle_timer_scheduled {
                ro.throttle_timer_scheduled = true;
                let delay = ro
                    .instance
                    .next_wakeup_delay()
                    .unwrap_or(Duration::from_millis(8));
                let oid = output_id.clone();
                let _ = self.loop_handle.insert_source(
                    Timer::from_duration(delay),
                    move |_, _, state: &mut DaemonState| {
                        if let Some(r) = state.render_outputs.get_mut(&oid) {
                            r.throttle_timer_scheduled = false;
                        }
                        state.render_or_schedule_output(&oid);
                        TimeoutAction::Drop
                    },
                );
            }
            return;
        }
        ro.force_redraw = false;

        if let Some(cap) = Self::effective_fps_cap(new_policy, ro.assignment.fps_limit)
            && cap > 0
        {
            let min_interval = Duration::from_secs_f64(1.0 / (cap as f64));
            let elapsed = now.saturating_duration_since(ro.last_frame_at);
            if elapsed < min_interval {
                if !ro.throttle_timer_scheduled {
                    ro.throttle_timer_scheduled = true;
                    let delay = min_interval - elapsed;
                    let oid = output_id.clone();
                    let _ = self.loop_handle.insert_source(
                        Timer::from_duration(delay),
                        move |_, _, state: &mut DaemonState| {
                            if let Some(r) = state.render_outputs.get_mut(&oid) {
                                r.throttle_timer_scheduled = false;
                            }
                            state.render_or_schedule_output(&oid);
                            TimeoutAction::Drop
                        },
                    );
                }
                return;
            }
        }

        // Demand-driven cursor tracking: zero IPC queries unless wallpaper uses pointer AND
        // output is Active AND direct Wayland pointer is not already on the background surface.
        let target_pointer = if !ro.instance.needs_pointer()
            || new_policy != OutputPowerPolicy::Active
        {
            ro.cursor_tracking_mode = CursorTrackingMode::Disabled;
            ro.last_pointer
        } else if direct_pointer_inside {
            ro.cursor_tracking_mode = CursorTrackingMode::DirectWayland;
            ro.last_pointer = direct_pointer_norm;
            direct_pointer_norm
        } else if self.config.rules.hyprland_background_parallax && self.hyprland.is_hyprland() {
            ro.cursor_tracking_mode = CursorTrackingMode::HyprlandDemandSocket;
            if let Some(p) = self.hyprland.query_cursor_normalized(&output_name) {
                ro.last_pointer = p;
                p
            } else {
                ro.last_pointer
            }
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

        ro.instance.update(dt, target_pointer);

        let Some(gpu) = &self.gpu else {
            return;
        };

        let frame = match ro.gpu_surface.acquire_frame() {
            wgpu::CurrentSurfaceTexture::Success(f)
            | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                debug!(output = %output_name, "reconfiguring lost/outdated wgpu surface");
                ro.gpu_surface.reconfigure(gpu);
                match ro.gpu_surface.acquire_frame() {
                    wgpu::CurrentSurfaceTexture::Success(f)
                    | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
                    other => {
                        warn!(?other, output = %output_name, "surface recovery failed on retry");
                        return;
                    }
                }
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                debug!(output = %output_name, "surface acquire skipped (timeout/occluded)");
                return;
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                error!(output = %output_name, "wgpu surface validation error");
                return;
            }
        };

        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let format = ro.gpu_surface.format();
        let phys = ro.gpu_surface.size();
        if let Err(err) = ro.instance.render(gpu, &view, format, phys) {
            error!(%err, output = %output_name, "wallpaper render failed");
            drop(frame);
            return;
        }

        // CRITICAL Wayland + Vulkan invariant:
        // Queue `wp_viewport.set_destination`, `set_opaque_region`, and `wl_surface.frame()`
        // and flush the Wayland display connection BEFORE `frame.present()`, because Vulkan's
        // `vkQueuePresentKHR` performs the `wl_surface.commit()` that latches them.
        let handle = self.wayland.outputs.get(output_id).expect("output exists");
        handle.prepare_present(&self.wayland.compositor_state, &self.wayland.qh, true);
        let _ = self.wayland.conn.flush();
        ro.frame_callback_pending = true;

        gpu.queue.present(frame);
    }

    fn refresh_all_policies(&mut self) {
        let output_ids: Vec<ObjectId> = self.wayland.outputs.keys().cloned().collect();
        for oid in output_ids {
            let Some(handle) = self.wayland.outputs.get(&oid) else {
                continue;
            };
            let new_policy = self.effective_policy(&handle.metrics.name);
            let should_kick = if let Some(ro) = self.render_outputs.get_mut(&oid) {
                let prev = ro.policy;
                ro.policy = new_policy;
                if matches!(
                    new_policy,
                    OutputPowerPolicy::Paused | OutputPowerPolicy::Suspended
                ) {
                    ro.instance.set_paused(true);
                    ro.estimated_fps = 0.0;
                    ro.cursor_tracking_mode = CursorTrackingMode::Disabled;
                    false
                } else {
                    ro.instance.set_paused(false);
                    matches!(
                        prev,
                        OutputPowerPolicy::Paused | OutputPowerPolicy::Suspended
                    ) || !ro.frame_callback_pending
                }
            } else {
                false
            };

            if should_kick {
                self.render_or_schedule_output(&oid);
            }
        }
        self.broadcast_status();
    }

    fn apply_config_to_outputs(&mut self) {
        let output_ids: Vec<ObjectId> = self.wayland.outputs.keys().cloned().collect();
        for oid in output_ids {
            self.sync_output_surface(&oid);
        }
        self.refresh_all_policies();
    }

    fn handle_platform_event(&mut self, evt: PlatformEvent) {
        match evt {
            PlatformEvent::HyprlandState(snapshot) => {
                self.hyprland.snapshot = snapshot;
                self.refresh_all_policies();
            }
            PlatformEvent::SessionLockChanged(locked) => {
                info!(locked, "logind session lock state changed");
                self.session_locked = locked;
                self.refresh_all_policies();
            }
            PlatformEvent::PrepareForSleep(gate) => {
                info!("draining all GPU surfaces before system suspend");
                self.system_suspending = true;
                for ro in self.render_outputs.values_mut() {
                    ro.instance.release_gpu_resources();
                }
                // Drop all wgpu::Surfaces BEFORE dropping the GpuContext.
                self.render_outputs.clear();
                self.gpu = None;
                self.broadcast_status();
                gate.mark_drained();
            }
            PlatformEvent::ResumeFromSleep => {
                info!("recreating GPU context and Wayland surfaces after resume");
                self.system_suspending = false;
                self.wayland.recreate_all_surfaces();
                self.broadcast_status();
            }
        }
    }

    fn handle_ipc_connection(&mut self, mut stream: UnixStream) {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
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
            Request::SetOutput { target, assignment } => {
                let sanitized = assignment.sanitized();
                match target {
                    OutputTarget::All => {
                        self.config.default_assignment = sanitized.clone();
                        for v in self.config.per_output.values_mut() {
                            *v = sanitized.clone();
                        }
                    }
                    OutputTarget::Output(name) => {
                        self.config.per_output.insert(name, sanitized);
                    }
                }
                if let Err(err) = self.config.save_atomic(&self.config_path) {
                    warn!(%err, "failed to persist active.toml");
                }
                self.apply_config_to_outputs();
                Response::Ack
            }
            Request::SetRules { rules } => {
                self.config.rules = rules;
                if let Err(err) = self.config.save_atomic(&self.config_path) {
                    warn!(%err, "failed to persist active.toml");
                }
                self.refresh_all_policies();
                Response::Ack
            }
            Request::SetGlobalOverride { paused } => {
                self.global_paused_override = paused;
                self.refresh_all_policies();
                Response::Ack
            }
            Request::ReloadConfig => match ActiveConfig::load_or_default(&self.config_path) {
                Ok(cfg) => {
                    self.config = cfg;
                    self.apply_config_to_outputs();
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

    fn shutdown_cleanly(&mut self) {
        info!("shutting down vitraild cleanly");
        for ro in self.render_outputs.values_mut() {
            ro.instance.release_gpu_resources();
        }
        // Drop GPU surfaces strictly before Wayland surfaces & Connection.
        self.render_outputs.clear();
        self.gpu = None;

        let output_ids: Vec<ObjectId> = self.wayland.outputs.keys().cloned().collect();
        for oid in output_ids {
            self.wayland.remove_output_surface(&oid);
        }
        let _ = self.wayland.conn.flush();
        let _ = std::fs::remove_file(&self.socket_path);
    }
}

fn bind_ipc_socket(socket_path: &Path) -> Result<UnixListener> {
    if let Some(parent) = socket_path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating IPC directory {}", parent.display()))?;
        let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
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
    listener.set_nonblocking(true)?;
    Ok(listener)
}

fn main() -> Result<()> {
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

    let listener = bind_ipc_socket(&socket_path)?;
    let (wayland, event_queue) = WaylandAppState::connect()?;
    let hypr_endpoints = HyprlandEndpoints::discover();
    let hyprland = HyprlandPolicyState::new(hypr_endpoints.clone());

    let mut event_loop: EventLoop<'static, DaemonState> =
        EventLoop::try_new().context("creating calloop event loop")?;
    let loop_handle = event_loop.handle();

    let (platform_tx, platform_rx) = calloop::channel::channel::<PlatformEvent>();
    if let Some(ep) = hypr_endpoints {
        spawn_hyprland_observer(ep, platform_tx.clone());
    }
    spawn_logind_observers(platform_tx);

    loop_handle
        .insert_source(platform_rx, |event, _, state: &mut DaemonState| {
            if let calloop::channel::Event::Msg(msg) = event {
                state.handle_platform_event(msg);
            }
        })
        .map_err(|e| anyhow::anyhow!("registering platform channel: {e}"))?;

    loop_handle
        .insert_source(
            WaylandSource::new(wayland.conn.clone(), event_queue),
            |_, queue, state: &mut DaemonState| queue.dispatch_pending(&mut state.wayland),
        )
        .map_err(|e| anyhow::anyhow!("registering WaylandSource: {e}"))?;

    loop_handle
        .insert_source(
            Generic::new(listener, Interest::READ, Mode::Level),
            |_, listener, state: &mut DaemonState| {
                loop {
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

    // Lightweight 1 Hz telemetry push ONLY when UI subscribers are connected.
    loop_handle
        .insert_source(
            Timer::from_duration(Duration::from_secs(1)),
            |_, _, state: &mut DaemonState| {
                if !state.subscribers.is_empty() {
                    state.broadcast_status();
                }
                TimeoutAction::ToDuration(Duration::from_secs(1))
            },
        )
        .map_err(|e| anyhow::anyhow!("registering telemetry timer: {e}"))?;

    let mut state = DaemonState {
        render_outputs: HashMap::new(),
        gpu: None,
        video_pool: SharedVideoPool::new(),
        wayland,
        hyprland,
        config_path,
        config,
        socket_path: socket_path.clone(),
        session_locked: false,
        system_suspending: false,
        global_paused_override: None,
        subscribers: Vec::new(),
        running: true,
        loop_handle: loop_handle.clone(),
    };

    info!(
        socket = %socket_path.display(),
        compositor = %state.hyprland.compositor_name(),
        "vitraild ready"
    );

    // Flush any layer surfaces created during the initial Wayland roundtrip and drain events.
    let _ = state.wayland.conn.flush();
    state.handle_wayland_events();

    while state.running {
        event_loop.dispatch(Some(Duration::from_millis(500)), &mut state)?;
        state.handle_wayland_events();
    }

    state.shutdown_cleanly();
    Ok(())
}
