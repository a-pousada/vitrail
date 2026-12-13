pub mod audio_monitor;
pub mod compositor;
pub mod hyprland;
pub mod logind;
pub mod mpris;
pub mod niri;
pub mod power;
pub mod sway;
pub mod wayland;
pub mod x11;

use parking_lot::{Condvar, Mutex};
use std::sync::Arc;
use vitrail_proto::{OutputPowerPolicy, PauseRules};

#[derive(Debug, Clone)]
pub struct OutputMetrics {
    pub name: String,
    pub description: String,
    pub logical_origin: [i32; 2],
    pub logical_size: [u32; 2],
    pub scale_120: u32,
    pub refresh_millihz: u32,
}

impl OutputMetrics {
    pub fn scale_factor(&self) -> f64 {
        (self.scale_120.max(1) as f64) / 120.0
    }

    pub fn physical_size(&self, render_scale: f32) -> [u32; 2] {
        let factor = self.scale_factor() * (render_scale.clamp(0.25, 1.0) as f64);
        let w = ((self.logical_size[0] as f64) * factor).round().max(1.0) as u32;
        let h = ((self.logical_size[1] as f64) * factor).round().max(1.0) as u32;
        [w, h]
    }
}

/// Acknowledgment gate used by `LogindObserver` to hold the `delay` sleep inhibitor
/// until the daemon has finished draining Vulkan queues and dropping all Wayland surfaces.
#[derive(Debug, Clone, Default)]
pub struct SleepDrainGate {
    inner: Arc<(Mutex<bool>, Condvar)>,
}

impl SleepDrainGate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn mark_drained(&self) {
        let (lock, cvar) = &*self.inner;
        let mut drained = lock.lock();
        *drained = true;
        cvar.notify_all();
    }

    pub fn wait_timeout(&self, timeout: std::time::Duration) -> bool {
        let (lock, cvar) = &*self.inner;
        let mut drained = lock.lock();
        if *drained {
            return true;
        }
        let _ = cvar.wait_for(&mut drained, timeout);
        *drained
    }
}

#[derive(Debug, Clone)]
pub enum PlatformEvent {
    HyprlandState(hyprland::HyprlandSnapshot),
    SwayState(sway::SwaySnapshot),
    NiriState(niri::NiriSnapshot),
    SessionLockChanged(bool),
    PrepareForSleep(SleepDrainGate),
    ResumeFromSleep,
    ExternalAudioActiveChanged(bool),
    BatteryStateChanged(bool),
    MprisChanged(mpris::MprisSnapshot),
}

pub trait CompositorPolicySource {
    fn compositor_name(&self) -> String;
    fn evaluate_output_policy(&self, output_name: &str, rules: &PauseRules) -> OutputPowerPolicy;
    /// Demand-driven global cursor lookup normalized to `[0.0..=1.0; 2]` for `output_name`.
    /// Must only be invoked when the active wallpaper requires pointer input and direct Wayland
    /// pointer focus is not held on the background surface.
    fn query_cursor_normalized(&self, output_name: &str) -> Option<[f32; 2]>;

    /// Like `query_cursor_normalized`, but returns `None` when the global cursor lies outside
    /// `output_name`'s logical bounds instead of clamping to the monitor edge.
    fn query_cursor_inside_output(&self, _output_name: &str) -> Option<[f32; 2]> {
        None
    }
}
