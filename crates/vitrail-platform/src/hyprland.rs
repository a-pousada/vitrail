use crate::CompositorPolicySource;
use anyhow::{Context, Result};
use parking_lot::Mutex;
use serde::Deserialize;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::{debug, info, warn};
use vitrail_proto::{OutputPowerPolicy, PauseRules};

#[derive(Debug, Clone)]
pub struct HyprlandEndpoints {
    pub signature: String,
    pub command_socket: PathBuf,
    pub event_socket: PathBuf,
}

impl HyprlandEndpoints {
    pub fn discover() -> Option<Self> {
        let signature = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok()?;
        if signature.is_empty() {
            return None;
        }

        let candidates = [
            std::env::var("XDG_RUNTIME_DIR")
                .ok()
                .map(|r| PathBuf::from(r).join("hypr").join(&signature)),
            Some(PathBuf::from("/tmp/hypr").join(&signature)),
        ];

        for dir in candidates.into_iter().flatten() {
            let cmd = dir.join(".socket.sock");
            let evt = dir.join(".socket2.sock");
            if cmd.exists() && evt.exists() {
                return Some(Self {
                    signature,
                    command_socket: cmd,
                    event_socket: evt,
                });
            }
        }
        None
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct HyprWorkspaceRef {
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct HyprMonitor {
    pub id: i64,
    pub name: String,
    pub description: String,
    pub width: i32,
    pub height: i32,
    #[serde(rename = "refreshRate")]
    pub refresh_rate: f32,
    pub x: i32,
    pub y: i32,
    pub scale: f32,
    pub transform: i32,
    #[serde(rename = "dpmsStatus")]
    pub dpms_status: bool,
    pub disabled: bool,
    #[serde(rename = "activeWorkspace")]
    pub active_workspace: Option<HyprWorkspaceRef>,
    #[serde(rename = "specialWorkspace")]
    pub special_workspace: Option<HyprWorkspaceRef>,
}

impl Default for HyprMonitor {
    fn default() -> Self {
        Self {
            id: 0,
            name: String::new(),
            description: String::new(),
            width: 0,
            height: 0,
            refresh_rate: 60.0,
            x: 0,
            y: 0,
            scale: 1.0,
            transform: 0,
            dpms_status: true,
            disabled: false,
            active_workspace: None,
            special_workspace: None,
        }
    }
}

impl HyprMonitor {
    pub fn logical_dimensions(&self) -> (f32, f32) {
        let scale = if self.scale > 0.01 { self.scale } else { 1.0 };
        let w_raw = self.width.max(1) as f32;
        let h_raw = self.height.max(1) as f32;
        let (w, h) = match self.transform.rem_euclid(4) {
            1 | 3 => (h_raw, w_raw),
            _ => (w_raw, h_raw),
        };
        ((w / scale).max(1.0), (h / scale).max(1.0))
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct HyprWorkspace {
    pub id: i64,
    pub name: String,
    pub monitor: String,
    #[serde(rename = "monitorID")]
    pub monitor_id: Option<i64>,
    pub windows: i32,
    pub hasfullscreen: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct HyprClient {
    pub mapped: bool,
    pub hidden: bool,
    pub floating: bool,
    pub pinned: bool,
    /// Hyprland 0.42+ / 0.56+: 0 = none, 1 = maximize, 2 = fullscreen, 3 = maximize+fullscreen
    pub fullscreen: i32,
    pub monitor: Option<i64>,
    pub workspace: HyprWorkspaceRef,
}

#[derive(Debug, Clone, Deserialize)]
pub struct HyprCursorPos {
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Clone, Default)]
pub struct HyprlandSnapshot {
    pub monitors: HashMap<String, HyprMonitor>,
    pub workspaces: HashMap<i64, HyprWorkspace>,
    pub clients: Vec<HyprClient>,
}

impl HyprlandSnapshot {
    pub fn evaluate_output_policy(
        &self,
        output_name: &str,
        rules: &PauseRules,
    ) -> OutputPowerPolicy {
        let Some(mon) = self.monitors.get(output_name) else {
            return OutputPowerPolicy::Active;
        };

        if mon.disabled || !mon.dpms_status {
            return OutputPowerPolicy::Suspended;
        }

        let active_ws_id = mon
            .special_workspace
            .as_ref()
            .filter(|ws| ws.id != 0)
            .map(|ws| ws.id)
            .or_else(|| mon.active_workspace.as_ref().map(|ws| ws.id))
            .unwrap_or(0);

        let mut has_fullscreen = false;
        let mut has_maximize = false;
        let mut visible_windows = 0i32;

        for client in &self.clients {
            if !client.mapped || client.hidden {
                continue;
            }
            if client.workspace.id != active_ws_id {
                continue;
            }
            visible_windows = visible_windows.saturating_add(1);
            match client.fullscreen {
                1 => has_maximize = true,
                2 => has_fullscreen = true,
                3 => {
                    has_maximize = true;
                    has_fullscreen = true;
                }
                _ => {}
            }
        }

        if let Some(ws) = self.workspaces.get(&active_ws_id) {
            if ws.hasfullscreen && !has_fullscreen && !has_maximize {
                has_fullscreen = true;
            }
            visible_windows = visible_windows.max(ws.windows);
        }

        if (rules.pause_on_fullscreen && has_fullscreen)
            || (rules.pause_on_maximize && has_maximize)
        {
            return OutputPowerPolicy::Paused;
        }

        if rules.throttle_occupied_fps > 0 && visible_windows > 0 {
            return OutputPowerPolicy::Throttled {
                fps: rules.throttle_occupied_fps,
            };
        }

        OutputPowerPolicy::Active
    }

    pub fn normalize_cursor(&self, output_name: &str, cursor: HyprCursorPos) -> Option<[f32; 2]> {
        let mon = self.monitors.get(output_name)?;
        let (logical_w, logical_h) = mon.logical_dimensions();
        let u = ((cursor.x - mon.x) as f32 / logical_w).clamp(0.0, 1.0);
        let v = ((cursor.y - mon.y) as f32 / logical_h).clamp(0.0, 1.0);
        Some([u, v])
    }

    /// Normalizes a global Hyprland cursor coordinate to `[0.0..=1.0; 2]` for `output_name`,
    /// returning `None` when the cursor is outside that monitor's bounds.
    pub fn normalize_cursor_strict(
        &self,
        output_name: &str,
        cursor: HyprCursorPos,
    ) -> Option<[f32; 2]> {
        let mon = self.monitors.get(output_name)?;
        let (logical_w, logical_h) = mon.logical_dimensions();
        if logical_w <= 0.0 || logical_h <= 0.0 {
            return None;
        }
        let u = (cursor.x - mon.x) as f32 / logical_w;
        let v = (cursor.y - mon.y) as f32 / logical_h;
        if (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v) {
            Some([u, v])
        } else {
            None
        }
    }
}

pub fn query_hyprland_raw(command_socket: &Path, cmd: &str) -> Result<String> {
    let mut stream = UnixStream::connect(command_socket)
        .with_context(|| format!("connecting to Hyprland socket {}", command_socket.display()))?;
    stream.set_read_timeout(Some(Duration::from_millis(250)))?;
    stream.set_write_timeout(Some(Duration::from_millis(250)))?;
    stream.write_all(cmd.as_bytes())?;
    let mut response = String::new();
    stream.read_to_string(&mut response)?;
    Ok(response)
}

pub fn fetch_snapshot(command_socket: &Path) -> Result<HyprlandSnapshot> {
    let monitors_json = query_hyprland_raw(command_socket, "j/monitors")?;
    let workspaces_json = query_hyprland_raw(command_socket, "j/workspaces")?;
    let clients_json = query_hyprland_raw(command_socket, "j/clients")?;

    let monitors_vec: Vec<HyprMonitor> =
        serde_json::from_str(&monitors_json).context("parsing Hyprland j/monitors")?;
    let workspaces_vec: Vec<HyprWorkspace> =
        serde_json::from_str(&workspaces_json).context("parsing Hyprland j/workspaces")?;
    let clients: Vec<HyprClient> =
        serde_json::from_str(&clients_json).context("parsing Hyprland j/clients")?;

    Ok(HyprlandSnapshot {
        monitors: monitors_vec
            .into_iter()
            .map(|m| (m.name.clone(), m))
            .collect(),
        workspaces: workspaces_vec.into_iter().map(|w| (w.id, w)).collect(),
        clients,
    })
}

pub fn query_cursor_pos(command_socket: &Path) -> Result<HyprCursorPos> {
    let raw = query_hyprland_raw(command_socket, "j/cursorpos")?;
    serde_json::from_str(&raw).context("parsing Hyprland j/cursorpos")
}

/// Active Hyprland state holder used inside the daemon main loop.
#[derive(Debug, Clone)]
pub struct HyprlandPolicyState {
    endpoints: Option<HyprlandEndpoints>,
    version_label: String,
    pub snapshot: HyprlandSnapshot,
    cursor_cache: Arc<Mutex<Option<(Instant, HyprCursorPos)>>>,
}

impl HyprlandPolicyState {
    pub fn new(endpoints: Option<HyprlandEndpoints>) -> Self {
        let version_label = endpoints
            .as_ref()
            .and_then(|ep| query_hyprland_raw(&ep.command_socket, "j/version").ok())
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
            .and_then(|v| v.get("tag").and_then(|t| t.as_str()).map(str::to_string))
            .map(|tag| format!("Hyprland {tag}"))
            .unwrap_or_else(|| {
                if endpoints.is_some() {
                    "Hyprland".to_string()
                } else {
                    "Wayland (Generic)".to_string()
                }
            });

        let snapshot = endpoints
            .as_ref()
            .and_then(|ep| fetch_snapshot(&ep.command_socket).ok())
            .unwrap_or_default();

        Self {
            endpoints,
            version_label,
            snapshot,
            cursor_cache: Arc::new(Mutex::new(None)),
        }
    }

    pub fn is_hyprland(&self) -> bool {
        self.endpoints.is_some()
    }
}

impl CompositorPolicySource for HyprlandPolicyState {
    fn compositor_name(&self) -> String {
        self.version_label.clone()
    }

    fn evaluate_output_policy(&self, output_name: &str, rules: &PauseRules) -> OutputPowerPolicy {
        if self.endpoints.is_none() {
            return OutputPowerPolicy::Active;
        }
        self.snapshot.evaluate_output_policy(output_name, rules)
    }

    fn query_cursor_normalized(&self, output_name: &str) -> Option<[f32; 2]> {
        let cursor = self.cached_cursor_pos()?;
        self.snapshot.normalize_cursor(output_name, cursor)
    }

    fn query_cursor_inside_output(&self, output_name: &str) -> Option<[f32; 2]> {
        let cursor = self.cached_cursor_pos()?;
        self.snapshot.normalize_cursor_strict(output_name, cursor)
    }
}

impl HyprlandPolicyState {
    fn cached_cursor_pos(&self) -> Option<HyprCursorPos> {
        let ep = self.endpoints.as_ref()?;
        let mut guard = self.cursor_cache.lock();
        if let Some((at, ref pos)) = *guard
            && at.elapsed() < Duration::from_millis(14)
        {
            return Some(pos.clone());
        }
        let fresh = query_cursor_pos(&ep.command_socket).ok()?;
        *guard = Some((Instant::now(), fresh.clone()));
        Some(fresh)
    }
}

fn is_relevant_event(line: &str) -> bool {
    let prefix = line.split(">>").next().unwrap_or("");
    matches!(
        prefix,
        "workspace"
            | "workspacev2"
            | "focusedmon"
            | "focusedmonv2"
            | "fullscreen"
            | "openwindow"
            | "closewindow"
            | "movewindow"
            | "movewindowv2"
            | "changefloatingmode"
            | "activespecial"
            | "activespecialv2"
            | "monitoradded"
            | "monitoraddedv2"
            | "monitorremoved"
            | "monitorremovedv2"
            | "dpms"
    )
}

/// Spawns a background event-driven listener on Hyprland `.socket2.sock`.
/// Never polls on a timer — refreshes snapshot only when relevant Hyprland events arrive.
pub fn spawn_hyprland_observer(
    endpoints: HyprlandEndpoints,
    tx: calloop::channel::Sender<crate::PlatformEvent>,
) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("vitrail-hyprland".to_string())
        .spawn(move || {
            info!(
                socket = %endpoints.event_socket.display(),
                "starting Hyprland IPC observer"
            );

            if let Ok(snap) = fetch_snapshot(&endpoints.command_socket) {
                let _ = tx.send(crate::PlatformEvent::HyprlandState(snap));
            }

            loop {
                match UnixStream::connect(&endpoints.event_socket) {
                    Ok(stream) => {
                        let reader = BufReader::new(stream);
                        for line in reader.lines() {
                            match line {
                                Ok(evt) => {
                                    if is_relevant_event(&evt) {
                                        debug!(event = %evt, "Hyprland state transition");
                                        match fetch_snapshot(&endpoints.command_socket) {
                                            Ok(snap) => {
                                                if tx
                                                    .send(crate::PlatformEvent::HyprlandState(snap))
                                                    .is_err()
                                                {
                                                    return;
                                                }
                                            }
                                            Err(err) => {
                                                warn!(
                                                    err = format!("{err:#}"),
                                                    "failed to refresh Hyprland snapshot"
                                                );
                                            }
                                        }
                                    }
                                }
                                Err(err) => {
                                    warn!(%err, "Hyprland socket2 read error; reconnecting");
                                    break;
                                }
                            }
                        }
                    }
                    Err(err) => {
                        warn!(%err, "failed to connect to Hyprland socket2; retrying in 2s");
                    }
                }
                std::thread::sleep(Duration::from_secs(2));
            }
        })
        .expect("spawn vitrail-hyprland observer thread")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_snapshot() -> HyprlandSnapshot {
        let monitors_json = r#"[
            {
                "id": 0,
                "name": "DP-1",
                "description": "Acer V206HQLB",
                "width": 1366,
                "height": 768,
                "refreshRate": 59.79,
                "x": -1366,
                "y": 0,
                "scale": 1.0,
                "transform": 0,
                "dpmsStatus": true,
                "disabled": false,
                "activeWorkspace": { "id": 11, "name": "11" },
                "specialWorkspace": { "id": 0, "name": "" }
            },
            {
                "id": 2,
                "name": "DP-3",
                "description": "Primary 1440p",
                "width": 2560,
                "height": 1440,
                "refreshRate": 144.0,
                "x": 0,
                "y": 0,
                "scale": 1.25,
                "transform": 0,
                "dpmsStatus": true,
                "disabled": false,
                "activeWorkspace": { "id": 4, "name": "4" },
                "specialWorkspace": { "id": 0, "name": "" }
            }
        ]"#;

        let workspaces_json = r#"[
            { "id": 11, "name": "11", "monitor": "DP-1", "monitorID": 0, "windows": 0, "hasfullscreen": false },
            { "id": 4, "name": "4", "monitor": "DP-3", "monitorID": 2, "windows": 2, "hasfullscreen": false },
            { "id": 99, "name": "orphaned", "monitor": "", "monitorID": -1, "windows": 1, "hasfullscreen": false }
        ]"#;

        let clients_json = r#"[
            { "mapped": true, "hidden": false, "floating": false, "pinned": false, "fullscreen": 0, "monitor": 2, "workspace": { "id": 4, "name": "4" } },
            { "mapped": true, "hidden": false, "floating": false, "pinned": false, "fullscreen": 2, "monitor": -1, "workspace": { "id": 99, "name": "orphaned" } }
        ]"#;

        let monitors: Vec<HyprMonitor> = serde_json::from_str(monitors_json).unwrap();
        let workspaces: Vec<HyprWorkspace> = serde_json::from_str(workspaces_json).unwrap();
        let clients: Vec<HyprClient> = serde_json::from_str(clients_json).unwrap();

        HyprlandSnapshot {
            monitors: monitors.into_iter().map(|m| (m.name.clone(), m)).collect(),
            workspaces: workspaces.into_iter().map(|w| (w.id, w)).collect(),
            clients,
        }
    }

    #[test]
    fn parses_hyprland_056_negative_monitor_ids_and_policies() {
        let mut snap = sample_snapshot();
        let rules = PauseRules {
            pause_on_fullscreen: true,
            pause_on_maximize: true,
            throttle_occupied_fps: 15,
            hyprland_background_parallax: true,
            ..PauseRules::default()
        };

        // Empty workspace on DP-1 -> Active
        assert_eq!(
            snap.evaluate_output_policy("DP-1", &rules),
            OutputPowerPolicy::Active
        );
        // Occupied non-fullscreen workspace on DP-3 -> Throttled(15)
        assert_eq!(
            snap.evaluate_output_policy("DP-3", &rules),
            OutputPowerPolicy::Throttled { fps: 15 }
        );

        // Fullscreen client on DP-3 -> Paused
        snap.clients[0].fullscreen = 2;
        assert_eq!(
            snap.evaluate_output_policy("DP-3", &rules),
            OutputPowerPolicy::Paused
        );

        // DPMS off on DP-1 -> Suspended
        snap.monitors.get_mut("DP-1").unwrap().dpms_status = false;
        assert_eq!(
            snap.evaluate_output_policy("DP-1", &rules),
            OutputPowerPolicy::Suspended
        );
    }

    #[test]
    fn normalizes_cursor_with_negative_monitor_offset_and_fractional_scale() {
        let snap = sample_snapshot();
        // Middle of DP-1 (-1366..0, 0..768)
        let norm_dp1 = snap
            .normalize_cursor("DP-1", HyprCursorPos { x: -683, y: 384 })
            .unwrap();
        assert!((norm_dp1[0] - 0.5).abs() < 1e-3);
        assert!((norm_dp1[1] - 0.5).abs() < 1e-3);

        // DP-3 is 2560x1440 at scale 1.25 -> logical 2048x1152 at (0, 0)
        let norm_dp3 = snap
            .normalize_cursor("DP-3", HyprCursorPos { x: 1024, y: 576 })
            .unwrap();
        assert!((norm_dp3[0] - 0.5).abs() < 1e-3);
        assert!((norm_dp3[1] - 0.5).abs() < 1e-3);
    }

    #[test]
    fn tolerates_null_workspaces_and_negative_ids_in_hyprland_057() {
        let monitors_json = r#"[
            {
                "id": -1,
                "name": "DP-1",
                "description": "Vertical",
                "width": 1920,
                "height": 1080,
                "scale": 1.0,
                "transform": 1,
                "dpmsStatus": true,
                "disabled": false,
                "activeWorkspace": null,
                "specialWorkspace": null
            }
        ]"#;
        let mons: Vec<HyprMonitor> = serde_json::from_str(monitors_json).expect("parse 0.57");
        assert_eq!(mons.len(), 1);
        assert_eq!(mons[0].logical_dimensions(), (1080.0, 1920.0));
        let snap = HyprlandSnapshot {
            monitors: mons.into_iter().map(|m| (m.name.clone(), m)).collect(),
            ..Default::default()
        };
        assert_eq!(
            snap.evaluate_output_policy("DP-1", &PauseRules::default()),
            OutputPowerPolicy::Active
        );
    }
}
