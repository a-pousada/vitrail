use crate::OutputMetrics;
use anyhow::{Context, Result};
use raw_window_handle::{
    RawDisplayHandle, RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle,
};
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState, FrameCallbackData};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::client::backend::ObjectId;
use smithay_client_toolkit::reexports::client::globals::registry_queue_init;
use smithay_client_toolkit::reexports::client::protocol::{
    wl_output, wl_pointer, wl_seat, wl_surface,
};
use smithay_client_toolkit::reexports::client::{Connection, Dispatch, Proxy, QueueHandle};
use smithay_client_toolkit::reexports::protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_fractional_scale_v1::{self, WpFractionalScaleV1},
};
use smithay_client_toolkit::reexports::protocols::wp::viewporter::client::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::pointer::{PointerEvent, PointerEventKind, PointerHandler};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
    LayerSurfaceConfigure,
};
use smithay_client_toolkit::{delegate_dispatch2, delegate_registry, registry_handlers};
use std::collections::HashMap;
use std::ptr::NonNull;
use tracing::{debug, info, warn};
use vitrail_proto::{OutputPowerPolicy, PauseRules};
use wayland_protocols::ext::idle_notify::v1::client::{
    ext_idle_notification_v1::{self, ExtIdleNotificationV1},
    ext_idle_notifier_v1::ExtIdleNotifierV1,
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_dmabuf_v1::{
    self, ZwpLinuxDmabufV1,
};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1::{self, ZwlrForeignToplevelHandleV1},
    zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
};

/// Events emitted by the Wayland Layer-Shell backend to the daemon coordinator.
#[derive(Debug, Clone)]
pub enum WaylandEvent {
    OutputConfigured {
        output_id: ObjectId,
        metrics: OutputMetrics,
    },
    OutputRemoved {
        output_id: ObjectId,
    },
    FrameReady {
        output_id: ObjectId,
        time_ms: u32,
    },
    PointerActivity {
        output_id: ObjectId,
        inside: bool,
        normalized: [f32; 2],
    },
    PointerClick {
        output_id: ObjectId,
        normalized: [f32; 2],
    },
    ToplevelsChanged,
    IdleChanged(bool),
}

#[derive(Debug, Clone, Default)]
pub struct ForeignToplevelSnapshot {
    pub outputs: Vec<ObjectId>,
    pub maximized: bool,
    pub minimized: bool,
    pub activated: bool,
    pub fullscreen: bool,
}

#[derive(Debug, Clone)]
pub struct ForeignToplevelEntry {
    pub handle: ZwlrForeignToplevelHandleV1,
    pub pending: ForeignToplevelSnapshot,
    pub committed: ForeignToplevelSnapshot,
}

pub struct LayerOutputHandle {
    pub output: wl_output::WlOutput,
    pub output_id: ObjectId,
    pub surface_id: ObjectId,
    pub metrics: OutputMetrics,
    pub configured: bool,
    pub direct_pointer_inside: bool,
    pub direct_pointer_norm: [f32; 2],
    pub viewport: Option<WpViewport>,
    pub fractional_scale: Option<WpFractionalScaleV1>,
    /// Kept last so Wayland protocol helpers are destroyed before the LayerSurface itself.
    pub layer_surface: LayerSurface,
}

impl LayerOutputHandle {
    pub fn raw_handles(&self, conn: &Connection) -> Option<(RawDisplayHandle, RawWindowHandle)> {
        let display_ptr = NonNull::new(conn.backend().display_ptr() as *mut _)?;
        let surface_ptr = NonNull::new(self.layer_surface.wl_surface().id().as_ptr() as *mut _)?;
        Some((
            RawDisplayHandle::Wayland(WaylandDisplayHandle::new(display_ptr)),
            RawWindowHandle::Wayland(WaylandWindowHandle::new(surface_ptr)),
        ))
    }

    /// Updates pending `wp_viewport` destination and opaque region before a Vulkan/wgpu present.
    /// Never sets `wl_surface.set_buffer_scale != 1` when `wp_viewporter` is active.
    pub fn prepare_present(
        &self,
        compositor: &CompositorState,
        qh: &QueueHandle<WaylandAppState>,
        request_frame_callback: bool,
    ) {
        let [w, h] = self.metrics.logical_size;
        if w == 0 || h == 0 {
            return;
        }
        let wl_surface = self.layer_surface.wl_surface();
        if let Some(viewport) = &self.viewport {
            viewport.set_destination(w as i32, h as i32);
        }
        if let Ok(region) = smithay_client_toolkit::compositor::Region::new(compositor) {
            region.add(0, 0, w as i32, h as i32);
            wl_surface.set_opaque_region(Some(region.wl_region()));
        }
        if request_frame_callback {
            wl_surface.frame(qh, FrameCallbackData(wl_surface.clone()));
        }
    }
}

pub struct WaylandAppState {
    pub conn: Connection,
    pub qh: QueueHandle<Self>,
    pub registry_state: RegistryState,
    pub output_state: OutputState,
    pub compositor_state: CompositorState,
    pub layer_shell: LayerShell,
    pub seat_state: SeatState,
    pub viewporter: Option<WpViewporter>,
    pub fractional_scale_manager: Option<WpFractionalScaleManagerV1>,
    pub foreign_toplevel_manager: Option<ZwlrForeignToplevelManagerV1>,
    pub foreign_toplevels: HashMap<ObjectId, ForeignToplevelEntry>,
    pub idle_notifier: Option<ExtIdleNotifierV1>,
    pub idle_notification: Option<ExtIdleNotificationV1>,
    pub dmabuf: Option<ZwpLinuxDmabufV1>,
    pub dmabuf_formats: HashMap<u32, Vec<u64>>,
    pub pointers: Vec<wl_pointer::WlPointer>,
    pub outputs: HashMap<ObjectId, LayerOutputHandle>,
    pub surface_to_output: HashMap<ObjectId, ObjectId>,
    pub pending_events: Vec<WaylandEvent>,
    pub auto_bind_outputs: bool,
}

impl WaylandAppState {
    pub fn connect() -> Result<(
        Self,
        smithay_client_toolkit::reexports::client::EventQueue<Self>,
    )> {
        Self::connect_with_auto_bind(true)
    }

    pub fn connect_with_auto_bind(
        auto_bind_outputs: bool,
    ) -> Result<(
        Self,
        smithay_client_toolkit::reexports::client::EventQueue<Self>,
    )> {
        let conn = Connection::connect_to_env().context("connecting to Wayland display")?;
        let (globals, event_queue) =
            registry_queue_init::<Self>(&conn).context("initializing Wayland registry")?;
        let qh = event_queue.handle();

        let registry_state = RegistryState::new(&globals);
        let output_state = OutputState::new(&globals, &qh);
        let compositor_state =
            CompositorState::bind(&globals, &qh).context("binding wl_compositor")?;
        let layer_shell = LayerShell::bind(&globals, &qh)
            .context("binding zwlr_layer_shell_v1 (required for background surfaces)")?;
        let seat_state = SeatState::new(&globals, &qh);

        let viewporter = globals.bind::<WpViewporter, _, _>(&qh, 1..=1, ()).ok();
        let fractional_scale_manager = globals
            .bind::<WpFractionalScaleManagerV1, _, _>(&qh, 1..=1, ())
            .ok();
        let foreign_toplevel_manager = globals
            .bind::<ZwlrForeignToplevelManagerV1, _, _>(&qh, 1..=3, ())
            .ok();
        let idle_notifier = globals.bind::<ExtIdleNotifierV1, _, _>(&qh, 1..=1, ()).ok();
        let dmabuf = globals.bind::<ZwpLinuxDmabufV1, _, _>(&qh, 1..=3, ()).ok();

        info!(
            has_viewporter = viewporter.is_some(),
            has_fractional_scale = fractional_scale_manager.is_some(),
            has_foreign_toplevel = foreign_toplevel_manager.is_some(),
            has_idle_notifier = idle_notifier.is_some(),
            has_linux_dmabuf = dmabuf.is_some(),
            "connected to Wayland compositor"
        );

        let mut state = Self {
            conn,
            qh,
            registry_state,
            output_state,
            compositor_state,
            layer_shell,
            seat_state,
            viewporter,
            fractional_scale_manager,
            foreign_toplevel_manager,
            foreign_toplevels: HashMap::new(),
            idle_notifier,
            idle_notification: None,
            dmabuf,
            dmabuf_formats: HashMap::new(),
            pointers: Vec::new(),
            outputs: HashMap::new(),
            surface_to_output: HashMap::new(),
            pending_events: Vec::new(),
            auto_bind_outputs,
        };

        // Complete one roundtrip so SCTK receives `wl_output::done` + `zxdg_output_v1`
        // (real output names like DP-1/DP-3, EDID descriptions, and refresh rates).
        let mut event_queue = event_queue;
        event_queue
            .roundtrip(&mut state)
            .context("initial Wayland roundtrip for output metadata")?;

        Ok((state, event_queue))
    }

    pub fn drain_events(&mut self) -> Vec<WaylandEvent> {
        std::mem::take(&mut self.pending_events)
    }

    /// Returns `true` when the Wayland compositor advertises `DRM_FORMAT_NV12` via `zwp_linux_dmabuf_v1`.
    pub fn supports_dmabuf_nv12(&self) -> bool {
        const DRM_FORMAT_NV12: u32 = 0x3231_564E;
        self.dmabuf_formats.contains_key(&DRM_FORMAT_NV12)
    }

    pub fn set_idle_timeout(&mut self, timeout_secs: u32) {
        if let Some(prev) = self.idle_notification.take() {
            prev.destroy();
        }
        if timeout_secs == 0 {
            return;
        }
        let Some(notifier) = &self.idle_notifier else {
            return;
        };
        if let Some(seat) = self.seat_state.seats().next() {
            let notif = notifier.get_idle_notification(
                timeout_secs.saturating_mul(1000),
                &seat,
                &self.qh,
                (),
            );
            self.idle_notification = Some(notif);
        }
    }

    pub fn bind_output_surface(&mut self, output: wl_output::WlOutput) {
        let output_id = output.id();
        if let Some(existing) = self.outputs.get_mut(&output_id) {
            if let Some(info) = self.output_state.info(&output) {
                if let Some(name) = info.name {
                    existing.metrics.name = name;
                }
                if let Some(desc) = info.description {
                    existing.metrics.description = desc;
                }
                if let Some(mode) = info.modes.iter().find(|m| m.current) {
                    existing.metrics.refresh_millihz = mode.refresh_rate.max(0) as u32;
                }
            }
            return;
        }

        let info = self.output_state.info(&output);
        let (name, description, logical_origin, logical_size, scale_120, refresh_millihz) =
            if let Some(i) = info {
                let name = i
                    .name
                    .clone()
                    .unwrap_or_else(|| format!("output-{}", output_id.protocol_id()));
                let description = i.description.clone().unwrap_or_default();
                let logical_origin = i.logical_position.map(|(x, y)| [x, y]).unwrap_or([0, 0]);
                let logical =
                    i.logical_size
                        .map(|(w, h)| [w.max(0) as u32, h.max(0) as u32])
                        .or_else(|| {
                            i.modes.iter().find(|m| m.current).map(|m| {
                                [m.dimensions.0.max(0) as u32, m.dimensions.1.max(0) as u32]
                            })
                        })
                        .unwrap_or([0, 0]);
                let refresh = i
                    .modes
                    .iter()
                    .find(|m| m.current)
                    .map(|m| m.refresh_rate.max(0) as u32)
                    .unwrap_or(60_000);
                let scale_120 = (i.scale_factor.max(1) as u32) * 120;
                (
                    name,
                    description,
                    logical_origin,
                    logical,
                    scale_120,
                    refresh,
                )
            } else {
                (
                    format!("output-{}", output_id.protocol_id()),
                    String::new(),
                    [0, 0],
                    [0, 0],
                    120,
                    60_000,
                )
            };

        let wl_surface = self.compositor_state.create_surface(&self.qh);
        let surface_id = wl_surface.id();

        let viewport = self
            .viewporter
            .as_ref()
            .map(|vp| vp.get_viewport(&wl_surface, &self.qh, ()));
        let fractional_scale = self
            .fractional_scale_manager
            .as_ref()
            .map(|fs| fs.get_fractional_scale(&wl_surface, &self.qh, output_id.clone()));

        let layer_surface = self.layer_shell.create_layer_surface(
            &self.qh,
            wl_surface,
            Layer::Background,
            Some("vitrail"),
            Some(&output),
        );
        layer_surface.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer_surface.set_exclusive_zone(-1);
        layer_surface.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer_surface.set_size(0, 0);
        layer_surface.commit();

        info!(%name, %description, "created zwlr_layer_shell_v1 background surface");

        self.surface_to_output
            .insert(surface_id.clone(), output_id.clone());
        self.outputs.insert(
            output_id.clone(),
            LayerOutputHandle {
                output,
                output_id,
                surface_id,
                metrics: OutputMetrics {
                    name,
                    description,
                    logical_origin,
                    logical_size,
                    scale_120,
                    refresh_millihz,
                },
                configured: false,
                direct_pointer_inside: false,
                direct_pointer_norm: [0.5, 0.5],
                viewport,
                fractional_scale,
                layer_surface,
            },
        );
    }

    pub fn remove_output_surface(&mut self, output_id: &ObjectId) {
        if let Some(handle) = self.outputs.remove(output_id) {
            self.surface_to_output.remove(&handle.surface_id);
            if let Some(vp) = handle.viewport {
                vp.destroy();
            }
            if let Some(fs) = handle.fractional_scale {
                fs.destroy();
            }
            drop(handle.layer_surface);
            self.pending_events.push(WaylandEvent::OutputRemoved {
                output_id: output_id.clone(),
            });
        }
    }

    /// Replaces an output's `LayerSurface` with a fresh unmapped `Layer::Background` surface
    /// (no `wl_buffer` attached) while keeping `WlOutput` & metrics intact.
    /// Called strictly AFTER dropping any `wgpu::Surface` bound to that output, so an external
    /// `vitrail-web-helper` owns the sole mapped background surface with 0 MB `vitraild` VRAM.
    pub fn reset_output_surface_unmapped(&mut self, output_id: &ObjectId) {
        let Some(old) = self.outputs.remove(output_id) else {
            return;
        };
        self.surface_to_output.remove(&old.surface_id);
        if let Some(vp) = old.viewport {
            vp.destroy();
        }
        if let Some(fs) = old.fractional_scale {
            fs.destroy();
        }
        drop(old.layer_surface);

        let wl_surface = self.compositor_state.create_surface(&self.qh);
        let surface_id = wl_surface.id();
        let viewport = self
            .viewporter
            .as_ref()
            .map(|vp| vp.get_viewport(&wl_surface, &self.qh, ()));
        let fractional_scale = self
            .fractional_scale_manager
            .as_ref()
            .map(|fs| fs.get_fractional_scale(&wl_surface, &self.qh, output_id.clone()));

        let layer_surface = self.layer_shell.create_layer_surface(
            &self.qh,
            wl_surface,
            Layer::Background,
            Some("vitrail"),
            Some(&old.output),
        );
        layer_surface.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer_surface.set_exclusive_zone(-1);
        layer_surface.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer_surface.set_size(0, 0);
        // Clear input region while unmapped so an external Web helper receives all desktop clicks.
        if let Ok(empty_region) =
            smithay_client_toolkit::compositor::Region::new(&self.compositor_state)
        {
            layer_surface
                .wl_surface()
                .set_input_region(Some(empty_region.wl_region()));
        }
        layer_surface.commit();

        self.surface_to_output
            .insert(surface_id.clone(), output_id.clone());
        self.outputs.insert(
            output_id.clone(),
            LayerOutputHandle {
                output: old.output,
                output_id: old.output_id,
                surface_id,
                metrics: old.metrics,
                configured: false,
                direct_pointer_inside: false,
                direct_pointer_norm: [0.5, 0.5],
                viewport,
                fractional_scale,
                layer_surface,
            },
        );
        let _ = self.conn.flush();
    }

    /// Evaluates pause/throttle policy using `zwlr_foreign_toplevel_management_v1` for compositors
    /// without a bespoke socket IPC (KDE Plasma, COSMIC, River, Labwc, Wayfire).
    pub fn evaluate_foreign_toplevel_policy(
        &self,
        output_name: &str,
        rules: &PauseRules,
    ) -> OutputPowerPolicy {
        if self.foreign_toplevel_manager.is_none() {
            return OutputPowerPolicy::Active;
        }
        let target_oid = self
            .outputs
            .iter()
            .find(|(_, h)| h.metrics.name == output_name)
            .map(|(oid, _)| oid);
        let single_output = self.outputs.len() <= 1;
        evaluate_foreign_toplevel_snapshots(
            self.foreign_toplevels.values().map(|e| &e.committed),
            target_oid,
            single_output,
            rules,
        )
    }

    pub fn bind_outputs_by_target(&mut self, output_name: Option<&str>) {
        let candidates: Vec<wl_output::WlOutput> = self
            .output_state
            .outputs()
            .filter(|out| {
                if self.outputs.contains_key(&out.id()) {
                    return false;
                }
                let Some(target) = output_name else {
                    return true;
                };
                self.output_state.info(out).is_some_and(|info| {
                    info.name.as_deref() == Some(target)
                        || info.description.as_deref() == Some(target)
                })
            })
            .collect();
        for output in candidates {
            self.bind_output_surface(output);
        }
        let _ = self.conn.flush();
    }

    pub fn recreate_all_surfaces(&mut self) {
        let outputs: Vec<wl_output::WlOutput> = if self.auto_bind_outputs {
            self.output_state.outputs().collect()
        } else {
            self.outputs.values().map(|h| h.output.clone()).collect()
        };
        let existing_ids: Vec<ObjectId> = self.outputs.keys().cloned().collect();
        for id in existing_ids {
            self.remove_output_surface(&id);
        }
        for output in outputs {
            self.bind_output_surface(output);
        }
        let _ = self.conn.flush();
    }
}

impl CompositorHandler for WaylandAppState {
    fn scale_factor_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        new_factor: i32,
    ) {
        if self.fractional_scale_manager.is_some() {
            return;
        }
        if let Some(output_id) = self.surface_to_output.get(&surface.id()).cloned()
            && let Some(handle) = self.outputs.get_mut(&output_id)
        {
            handle.metrics.scale_120 = (new_factor.max(1) as u32) * 120;
            if handle.configured {
                self.pending_events.push(WaylandEvent::OutputConfigured {
                    output_id,
                    metrics: handle.metrics.clone(),
                });
            }
        }
    }

    fn transform_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_transform: wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        time: u32,
    ) {
        if let Some(output_id) = self.surface_to_output.get(&surface.id()).cloned() {
            self.pending_events.push(WaylandEvent::FrameReady {
                output_id,
                time_ms: time,
            });
        }
    }

    fn surface_enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for WaylandAppState {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        if self.auto_bind_outputs {
            self.bind_output_surface(output);
        }
    }

    fn update_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        let output_id = output.id();
        let Some(info) = self.output_state.info(&output) else {
            return;
        };
        if let Some(handle) = self.outputs.get_mut(&output_id) {
            if let Some(name) = info.name {
                handle.metrics.name = name;
            }
            if let Some(desc) = info.description {
                handle.metrics.description = desc;
            }
            if let Some((x, y)) = info.logical_position {
                handle.metrics.logical_origin = [x, y];
            }
            if let Some(mode) = info.modes.iter().find(|m| m.current) {
                handle.metrics.refresh_millihz = mode.refresh_rate.max(0) as u32;
            }
            if handle.configured {
                self.pending_events.push(WaylandEvent::OutputConfigured {
                    output_id,
                    metrics: handle.metrics.clone(),
                });
            }
        }
    }

    fn output_destroyed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        let output_id = output.id();
        info!(?output_id, "Wayland output removed");
        self.remove_output_surface(&output_id);
    }
}

impl LayerShellHandler for WaylandAppState {
    fn closed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, layer: &LayerSurface) {
        let surface_id = layer.wl_surface().id();
        if let Some(output_id) = self.surface_to_output.get(&surface_id).cloned() {
            warn!(?output_id, "compositor closed layer surface");
            self.remove_output_surface(&output_id);
        }
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _serial: u32,
    ) {
        let surface_id = layer.wl_surface().id();
        let Some(output_id) = self.surface_to_output.get(&surface_id).cloned() else {
            return;
        };
        if let Some(handle) = self.outputs.get_mut(&output_id) {
            let (w, h) = configure.new_size;
            if w > 0 && h > 0 {
                handle.metrics.logical_size = [w, h];
            }
            if handle.metrics.logical_size[0] == 0 || handle.metrics.logical_size[1] == 0 {
                return;
            }
            handle.configured = true;
            debug!(
                output = %handle.metrics.name,
                logical = ?handle.metrics.logical_size,
                scale_120 = handle.metrics.scale_120,
                "layer surface configured"
            );
            self.pending_events.push(WaylandEvent::OutputConfigured {
                output_id,
                metrics: handle.metrics.clone(),
            });
        }
    }
}

impl SeatHandler for WaylandAppState {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _seat: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer
            && let Ok(pointer) = self.seat_state.get_pointer(qh, &seat)
        {
            self.pointers.push(pointer);
        }
    }

    fn remove_capability(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer {
            for ptr in self.pointers.drain(..) {
                ptr.release();
            }
        }
    }

    fn remove_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _seat: wl_seat::WlSeat) {
    }
}

impl PointerHandler for WaylandAppState {
    fn pointer_frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _pointer: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for event in events {
            let Some(output_id) = self.surface_to_output.get(&event.surface.id()).cloned() else {
                continue;
            };
            let Some(handle) = self.outputs.get_mut(&output_id) else {
                continue;
            };
            let [lw, lh] = handle.metrics.logical_size;
            if lw == 0 || lh == 0 {
                continue;
            }
            let norm = [
                (event.position.0 as f32 / lw as f32).clamp(0.0, 1.0),
                (event.position.1 as f32 / lh as f32).clamp(0.0, 1.0),
            ];
            match event.kind {
                PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                    handle.direct_pointer_inside = true;
                    handle.direct_pointer_norm = norm;
                    self.pending_events.push(WaylandEvent::PointerActivity {
                        output_id,
                        inside: true,
                        normalized: norm,
                    });
                }
                PointerEventKind::Leave { .. } => {
                    handle.direct_pointer_inside = false;
                    self.pending_events.push(WaylandEvent::PointerActivity {
                        output_id,
                        inside: false,
                        normalized: handle.direct_pointer_norm,
                    });
                }
                PointerEventKind::Press { button: 0x110, .. } => {
                    handle.direct_pointer_inside = true;
                    handle.direct_pointer_norm = norm;
                    self.pending_events.push(WaylandEvent::PointerClick {
                        output_id,
                        normalized: norm,
                    });
                }
                _ => {}
            }
        }
    }
}

impl ProvidesRegistryState for WaylandAppState {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

impl Dispatch<WpViewporter, ()> for WaylandAppState {
    fn event(
        _state: &mut Self,
        _proxy: &WpViewporter,
        _event: <WpViewporter as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qhandle: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WpViewport, ()> for WaylandAppState {
    fn event(
        _state: &mut Self,
        _proxy: &WpViewport,
        _event: <WpViewport as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qhandle: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WpFractionalScaleManagerV1, ()> for WaylandAppState {
    fn event(
        _state: &mut Self,
        _proxy: &WpFractionalScaleManagerV1,
        _event: <WpFractionalScaleManagerV1 as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qhandle: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WpFractionalScaleV1, ObjectId> for WaylandAppState {
    fn event(
        state: &mut Self,
        _proxy: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        output_id: &ObjectId,
        _conn: &Connection,
        _qhandle: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event
            && let Some(handle) = state.outputs.get_mut(output_id)
        {
            let new_scale = scale.max(1);
            if handle.metrics.scale_120 != new_scale {
                handle.metrics.scale_120 = new_scale;
                debug!(
                    output = %handle.metrics.name,
                    scale_120 = new_scale,
                    "wp_fractional_scale_v1 updated"
                );
                if handle.configured {
                    state.pending_events.push(WaylandEvent::OutputConfigured {
                        output_id: output_id.clone(),
                        metrics: handle.metrics.clone(),
                    });
                }
            }
        }
    }
}

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for WaylandAppState {
    fn event(
        state: &mut Self,
        _proxy: &ZwlrForeignToplevelManagerV1,
        event: zwlr_foreign_toplevel_manager_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qhandle: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_foreign_toplevel_manager_v1::Event::Toplevel { toplevel } => {
                let id = toplevel.id();
                state.foreign_toplevels.insert(
                    id,
                    ForeignToplevelEntry {
                        handle: toplevel,
                        pending: ForeignToplevelSnapshot::default(),
                        committed: ForeignToplevelSnapshot::default(),
                    },
                );
            }
            zwlr_foreign_toplevel_manager_v1::Event::Finished => {
                state.foreign_toplevel_manager = None;
                state.foreign_toplevels.clear();
            }
            _ => {}
        }
    }

    wayland_client::event_created_child!(
        WaylandAppState,
        ZwlrForeignToplevelManagerV1,
        [
            zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ())
        ]
    );
}

impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for WaylandAppState {
    fn event(
        state: &mut Self,
        proxy: &ZwlrForeignToplevelHandleV1,
        event: zwlr_foreign_toplevel_handle_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qhandle: &QueueHandle<Self>,
    ) {
        let id = proxy.id();
        match event {
            zwlr_foreign_toplevel_handle_v1::Event::OutputEnter { output } => {
                if let Some(entry) = state.foreign_toplevels.get_mut(&id) {
                    let oid = output.id();
                    if !entry.pending.outputs.contains(&oid) {
                        entry.pending.outputs.push(oid);
                    }
                }
            }
            zwlr_foreign_toplevel_handle_v1::Event::OutputLeave { output } => {
                if let Some(entry) = state.foreign_toplevels.get_mut(&id) {
                    let oid = output.id();
                    entry.pending.outputs.retain(|o| o != &oid);
                }
            }
            zwlr_foreign_toplevel_handle_v1::Event::State { state: raw_states } => {
                if let Some(entry) = state.foreign_toplevels.get_mut(&id) {
                    entry.pending.maximized = false;
                    entry.pending.minimized = false;
                    entry.pending.activated = false;
                    entry.pending.fullscreen = false;
                    for &chunk in raw_states.as_chunks::<4>().0 {
                        let code = u32::from_ne_bytes(chunk);
                        if let Ok(st) = zwlr_foreign_toplevel_handle_v1::State::try_from(code) {
                            match st {
                                zwlr_foreign_toplevel_handle_v1::State::Maximized => {
                                    entry.pending.maximized = true;
                                }
                                zwlr_foreign_toplevel_handle_v1::State::Minimized => {
                                    entry.pending.minimized = true;
                                }
                                zwlr_foreign_toplevel_handle_v1::State::Activated => {
                                    entry.pending.activated = true;
                                }
                                zwlr_foreign_toplevel_handle_v1::State::Fullscreen => {
                                    entry.pending.fullscreen = true;
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
            zwlr_foreign_toplevel_handle_v1::Event::Done => {
                if let Some(entry) = state.foreign_toplevels.get_mut(&id) {
                    entry.committed = entry.pending.clone();
                    state.pending_events.push(WaylandEvent::ToplevelsChanged);
                }
            }
            zwlr_foreign_toplevel_handle_v1::Event::Closed => {
                if let Some(entry) = state.foreign_toplevels.remove(&id) {
                    entry.handle.destroy();
                    state.pending_events.push(WaylandEvent::ToplevelsChanged);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtIdleNotifierV1, ()> for WaylandAppState {
    fn event(
        _state: &mut Self,
        _proxy: &ExtIdleNotifierV1,
        _event: <ExtIdleNotifierV1 as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtIdleNotificationV1, ()> for WaylandAppState {
    fn event(
        state: &mut Self,
        _proxy: &ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            ext_idle_notification_v1::Event::Idled => {
                state.pending_events.push(WaylandEvent::IdleChanged(true));
            }
            ext_idle_notification_v1::Event::Resumed => {
                state.pending_events.push(WaylandEvent::IdleChanged(false));
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwpLinuxDmabufV1, ()> for WaylandAppState {
    fn event(
        state: &mut Self,
        _proxy: &ZwpLinuxDmabufV1,
        event: zwp_linux_dmabuf_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            zwp_linux_dmabuf_v1::Event::Format { format } => {
                state.dmabuf_formats.entry(format).or_default();
            }
            zwp_linux_dmabuf_v1::Event::Modifier {
                format,
                modifier_hi,
                modifier_lo,
            } => {
                let modifier = ((modifier_hi as u64) << 32) | (modifier_lo as u64);
                state
                    .dmabuf_formats
                    .entry(format)
                    .or_default()
                    .push(modifier);
            }
            _ => {}
        }
    }
}

pub fn evaluate_foreign_toplevel_snapshots<'a>(
    snapshots: impl IntoIterator<Item = &'a ForeignToplevelSnapshot>,
    target_output: Option<&ObjectId>,
    single_output_fallback: bool,
    rules: &PauseRules,
) -> OutputPowerPolicy {
    let mut visible_windows = 0u32;
    let mut has_fullscreen = false;
    let mut has_maximize = false;

    for snap in snapshots {
        if snap.minimized {
            continue;
        }
        let matches_output = match target_output {
            Some(oid) => {
                snap.outputs.contains(oid) || (snap.outputs.is_empty() && single_output_fallback)
            }
            None => single_output_fallback,
        };
        if !matches_output {
            continue;
        }
        visible_windows = visible_windows.saturating_add(1);
        if snap.fullscreen {
            has_fullscreen = true;
        }
        if snap.maximized {
            has_maximize = true;
        }
    }

    if (rules.pause_on_fullscreen && has_fullscreen) || (rules.pause_on_maximize && has_maximize) {
        return OutputPowerPolicy::Paused;
    }
    if rules.throttle_occupied_fps > 0 && visible_windows > 0 {
        return OutputPowerPolicy::Throttled {
            fps: rules.throttle_occupied_fps,
        };
    }
    OutputPowerPolicy::Active
}

delegate_registry!(WaylandAppState);
delegate_dispatch2!(WaylandAppState);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foreign_toplevel_policy_evaluates_fullscreen_maximize_and_minimized() {
        let rules = PauseRules {
            pause_on_fullscreen: true,
            pause_on_maximize: true,
            throttle_occupied_fps: 10,
            hyprland_background_parallax: true,
            ..PauseRules::default()
        };

        let minimized = ForeignToplevelSnapshot {
            outputs: vec![],
            maximized: false,
            minimized: true,
            activated: false,
            fullscreen: true,
        };
        assert_eq!(
            evaluate_foreign_toplevel_snapshots([&minimized], None, true, &rules),
            OutputPowerPolicy::Active
        );

        let maximized = ForeignToplevelSnapshot {
            outputs: vec![],
            maximized: true,
            minimized: false,
            activated: true,
            fullscreen: false,
        };
        assert_eq!(
            evaluate_foreign_toplevel_snapshots([&maximized], None, true, &rules),
            OutputPowerPolicy::Paused
        );

        let normal = ForeignToplevelSnapshot {
            outputs: vec![],
            maximized: false,
            minimized: false,
            activated: true,
            fullscreen: false,
        };
        assert_eq!(
            evaluate_foreign_toplevel_snapshots([&normal], None, true, &rules),
            OutputPowerPolicy::Throttled { fps: 10 }
        );
    }
}
