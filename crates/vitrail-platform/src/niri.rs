use crate::CompositorPolicySource;
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tracing::{debug, info, warn};
use vitrail_proto::{OutputPowerPolicy, PauseRules};

#[derive(Debug, Clone)]
pub struct NiriEndpoints {
    pub socket_path: PathBuf,
}

impl NiriEndpoints {
    pub fn discover() -> Option<Self> {
        let raw = std::env::var("NIRI_SOCKET").ok()?;
        let path = PathBuf::from(raw);
        if !path.as_os_str().is_empty() && path.exists() {
            Some(Self { socket_path: path })
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct NiriOutputInfo {
    pub name: String,
    pub logical_width: u32,
    pub logical_height: u32,
}

#[derive(Debug, Clone, Default)]
pub struct NiriWorkspaceInfo {
    pub id: u64,
    pub output: Option<String>,
    pub is_active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct NiriWindowInfo {
    pub id: u64,
    pub workspace_id: Option<u64>,
    pub is_fullscreen: bool,
    pub window_size: Option<[u32; 2]>,
}

#[derive(Debug, Clone, Default)]
pub struct NiriSnapshot {
    pub outputs: HashMap<String, NiriOutputInfo>,
    pub workspaces: Vec<NiriWorkspaceInfo>,
    pub windows: Vec<NiriWindowInfo>,
}

impl NiriSnapshot {
    pub fn parse_from_values(
        outputs_val: &Value,
        workspaces_val: &Value,
        windows_val: &Value,
    ) -> Self {
        let mut outputs = HashMap::new();
        if let Some(map) = unwrap_niri_ok(outputs_val, "Outputs").and_then(Value::as_object) {
            for (name, entry) in map {
                let logical = entry.get("logical");
                let w = logical
                    .and_then(|l| l.get("width"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u32;
                let h = logical
                    .and_then(|l| l.get("height"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u32;
                outputs.insert(
                    name.clone(),
                    NiriOutputInfo {
                        name: name.clone(),
                        logical_width: w,
                        logical_height: h,
                    },
                );
            }
        }

        let mut workspaces = Vec::new();
        if let Some(arr) = unwrap_niri_ok(workspaces_val, "Workspaces").and_then(Value::as_array) {
            for ws in arr {
                let Some(id) = ws.get("id").and_then(Value::as_u64) else {
                    continue;
                };
                let output = ws.get("output").and_then(Value::as_str).map(str::to_string);
                let is_active = ws
                    .get("is_active")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                workspaces.push(NiriWorkspaceInfo {
                    id,
                    output,
                    is_active,
                });
            }
        }

        let mut windows = Vec::new();
        if let Some(arr) = unwrap_niri_ok(windows_val, "Windows").and_then(Value::as_array) {
            for win in arr {
                let Some(id) = win.get("id").and_then(Value::as_u64) else {
                    continue;
                };
                let workspace_id = win.get("workspace_id").and_then(Value::as_u64);
                let is_fullscreen = win
                    .get("is_fullscreen")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let window_size = win
                    .get("layout")
                    .and_then(|l| l.get("window_size"))
                    .and_then(Value::as_array)
                    .and_then(|pair| {
                        let w = pair.first()?.as_u64()? as u32;
                        let h = pair.get(1)?.as_u64()? as u32;
                        Some([w, h])
                    });
                windows.push(NiriWindowInfo {
                    id,
                    workspace_id,
                    is_fullscreen,
                    window_size,
                });
            }
        }

        Self {
            outputs,
            workspaces,
            windows,
        }
    }

    pub fn evaluate_output_policy(
        &self,
        output_name: &str,
        rules: &PauseRules,
    ) -> OutputPowerPolicy {
        let active_ws = self
            .workspaces
            .iter()
            .find(|ws| ws.is_active && ws.output.as_deref() == Some(output_name));
        let Some(ws) = active_ws else {
            return OutputPowerPolicy::Active;
        };

        let out_dims = self
            .outputs
            .get(output_name)
            .map(|o| (o.logical_width, o.logical_height));

        let mut visible_windows = 0u32;
        let mut has_fullscreen = false;
        let mut has_maximize = false;

        for win in &self.windows {
            if win.workspace_id != Some(ws.id) {
                continue;
            }
            visible_windows = visible_windows.saturating_add(1);
            if win.is_fullscreen {
                has_fullscreen = true;
            } else if let (Some([ww, wh]), Some((ow, oh))) = (win.window_size, out_dims)
                && ow > 0
                && oh > 0
            {
                let wr = (ww as f32) / (ow as f32);
                let hr = (wh as f32) / (oh as f32);
                if wr >= 0.995 && hr >= 0.995 {
                    has_fullscreen = true;
                } else if wr >= 0.97 && hr >= 0.92 {
                    has_maximize = true;
                }
            }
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
}

fn unwrap_niri_ok<'a>(val: &'a Value, variant: &str) -> Option<&'a Value> {
    let ok = val.get("Ok")?;
    ok.get(variant).or(Some(ok))
}

fn query_niri_json(socket_path: &Path, request_json: &str) -> Result<Value> {
    let mut stream = UnixStream::connect(socket_path)
        .with_context(|| format!("connecting to Niri socket {}", socket_path.display()))?;
    stream.set_read_timeout(Some(Duration::from_millis(500)))?;
    stream.set_write_timeout(Some(Duration::from_millis(500)))?;
    writeln!(stream, "{request_json}")?;
    stream.flush()?;

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let n = reader.read_line(&mut line)?;
    if n == 0 {
        bail!("Niri IPC closed connection without response");
    }
    serde_json::from_str(&line).context("parsing Niri JSON response")
}

pub fn fetch_niri_snapshot(socket_path: &Path) -> Result<NiriSnapshot> {
    let outputs_val = query_niri_json(socket_path, "\"Outputs\"")?;
    let workspaces_val = query_niri_json(socket_path, "\"Workspaces\"")?;
    let windows_val = query_niri_json(socket_path, "\"Windows\"")?;
    Ok(NiriSnapshot::parse_from_values(
        &outputs_val,
        &workspaces_val,
        &windows_val,
    ))
}

#[derive(Debug, Clone)]
pub struct NiriPolicyState {
    endpoints: NiriEndpoints,
    version_label: String,
    pub snapshot: NiriSnapshot,
}

impl NiriPolicyState {
    pub fn new(endpoints: NiriEndpoints) -> Self {
        let version_label = query_niri_json(&endpoints.socket_path, "\"Version\"")
            .ok()
            .and_then(|v| {
                unwrap_niri_ok(&v, "Version")
                    .and_then(Value::as_str)
                    .map(|ver| format!("Niri {ver}"))
            })
            .unwrap_or_else(|| "Niri".to_string());

        let snapshot = fetch_niri_snapshot(&endpoints.socket_path).unwrap_or_default();
        Self {
            endpoints,
            version_label,
            snapshot,
        }
    }

    pub fn endpoints(&self) -> &NiriEndpoints {
        &self.endpoints
    }
}

impl CompositorPolicySource for NiriPolicyState {
    fn compositor_name(&self) -> String {
        self.version_label.clone()
    }

    fn evaluate_output_policy(&self, output_name: &str, rules: &PauseRules) -> OutputPowerPolicy {
        self.snapshot.evaluate_output_policy(output_name, rules)
    }

    fn query_cursor_normalized(&self, _output_name: &str) -> Option<[f32; 2]> {
        None
    }
}

/// Spawns an event-driven Niri IPC `EventStream` listener.
pub fn spawn_niri_observer(
    endpoints: NiriEndpoints,
    tx: calloop::channel::Sender<crate::PlatformEvent>,
) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("vitrail-niri".to_string())
        .spawn(move || {
            let mut backoff = Duration::from_millis(250);
            loop {
                match UnixStream::connect(&endpoints.socket_path) {
                    Ok(mut stream) => {
                        if let Err(err) = writeln!(stream, "\"EventStream\"") {
                            warn!(%err, "failed writing Niri EventStream request");
                            std::thread::sleep(backoff);
                            continue;
                        }
                        let _ = stream.flush();
                        info!(socket = %endpoints.socket_path.display(), "connected to Niri EventStream");
                        backoff = Duration::from_millis(250);

                        if let Ok(snap) = fetch_niri_snapshot(&endpoints.socket_path) {
                            let _ = tx.send(crate::PlatformEvent::NiriState(snap));
                        }

                        let mut reader = BufReader::new(stream);
                        let mut line = String::new();
                        loop {
                            line.clear();
                            match reader.read_line(&mut line) {
                                Ok(0) => {
                                    warn!("Niri EventStream disconnected; reconnecting");
                                    break;
                                }
                                Ok(_) => {
                                    let trimmed = line.trim();
                                    if trimmed.is_empty() {
                                        continue;
                                    }
                                    if is_relevant_niri_event(trimmed) {
                                        debug!(event = trimmed, "Niri IPC event");
                                        if let Ok(snap) =
                                            fetch_niri_snapshot(&endpoints.socket_path)
                                            && tx
                                                .send(crate::PlatformEvent::NiriState(snap))
                                                .is_err()
                                        {
                                            return;
                                        }
                                    }
                                }
                                Err(err) => {
                                    warn!(%err, "Niri EventStream read error");
                                    break;
                                }
                            }
                        }
                    }
                    Err(err) => {
                        warn!(%err, "failed connecting to Niri socket; retrying");
                    }
                }
                std::thread::sleep(backoff);
                backoff = (backoff * 2).min(Duration::from_secs(5));
            }
        })
        .expect("spawn vitrail-niri thread")
}

fn is_relevant_niri_event(line: &str) -> bool {
    line.contains("WorkspacesChanged")
        || line.contains("WorkspaceActivated")
        || line.contains("WindowsChanged")
        || line.contains("WindowOpenedOrChanged")
        || line.contains("WindowClosed")
        || line.contains("WindowLayoutsChanged")
        || line.contains("WindowFocusChanged")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn niri_snapshot_parses_and_evaluates_policy() {
        let outputs = json!({
            "Ok": {
                "Outputs": {
                    "DP-1": { "logical": { "width": 2560, "height": 1440 } }
                }
            }
        });
        let workspaces = json!({
            "Ok": {
                "Workspaces": [
                    { "id": 10, "output": "DP-1", "is_active": true },
                    { "id": 11, "output": "DP-1", "is_active": false }
                ]
            }
        });
        let windows_fs = json!({
            "Ok": {
                "Windows": [
                    {
                        "id": 1,
                        "workspace_id": 10,
                        "layout": { "window_size": [2560, 1440] }
                    }
                ]
            }
        });

        let rules = PauseRules {
            pause_on_fullscreen: true,
            pause_on_maximize: true,
            throttle_occupied_fps: 20,
            hyprland_background_parallax: true,
            ..PauseRules::default()
        };

        let snap = NiriSnapshot::parse_from_values(&outputs, &workspaces, &windows_fs);
        assert_eq!(
            snap.evaluate_output_policy("DP-1", &rules),
            OutputPowerPolicy::Paused
        );

        let windows_small = json!({
            "Ok": {
                "Windows": [
                    {
                        "id": 2,
                        "workspace_id": 10,
                        "layout": { "window_size": [1200, 900] }
                    }
                ]
            }
        });
        let snap2 = NiriSnapshot::parse_from_values(&outputs, &workspaces, &windows_small);
        assert_eq!(
            snap2.evaluate_output_policy("DP-1", &rules),
            OutputPowerPolicy::Throttled { fps: 20 }
        );
    }
}
