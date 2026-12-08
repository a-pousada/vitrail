use crate::CompositorPolicySource;
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tracing::{debug, info, warn};
use vitrail_proto::{OutputPowerPolicy, PauseRules};

const I3_IPC_MAGIC: &[u8; 6] = b"i3-ipc";
const MSG_SUBSCRIBE: u32 = 2;
const MSG_GET_OUTPUTS: u32 = 3;
const MSG_GET_TREE: u32 = 4;
const MSG_GET_VERSION: u32 = 7;

#[derive(Debug, Clone)]
pub struct SwayEndpoints {
    pub socket_path: PathBuf,
    pub is_i3: bool,
}

impl SwayEndpoints {
    /// Discovers Sway (`SWAYSOCK`) first, then falls back to i3 (`I3SOCK`) on X11.
    pub fn discover() -> Option<Self> {
        if let Ok(path) = std::env::var("SWAYSOCK") {
            let p = PathBuf::from(path);
            if !p.as_os_str().is_empty() && p.exists() {
                return Some(Self {
                    socket_path: p,
                    is_i3: false,
                });
            }
        }
        if let Ok(path) = std::env::var("I3SOCK") {
            let p = PathBuf::from(path);
            if !p.as_os_str().is_empty() && p.exists() {
                return Some(Self {
                    socket_path: p,
                    is_i3: true,
                });
            }
        }
        None
    }
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
pub struct SwayRect {
    #[serde(default)]
    pub x: i32,
    #[serde(default)]
    pub y: i32,
    #[serde(default)]
    pub width: i32,
    #[serde(default)]
    pub height: i32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SwayOutput {
    pub name: String,
    #[serde(default = "default_true")]
    pub active: bool,
    /// Sway reports `power` (newer) or `dpms` (older); default to `true` when omitted (e.g. i3).
    #[serde(default)]
    pub power: Option<bool>,
    #[serde(default)]
    pub dpms: Option<bool>,
    #[serde(default)]
    pub current_workspace: Option<String>,
    #[serde(default)]
    pub rect: SwayRect,
    #[serde(default = "default_scale")]
    pub scale: f32,
}

fn default_true() -> bool {
    true
}

fn default_scale() -> f32 {
    1.0
}

impl SwayOutput {
    pub fn is_powered(&self) -> bool {
        self.active && self.power.or(self.dpms).unwrap_or(true)
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SwayNode {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(rename = "type", default)]
    pub node_type: String,
    #[serde(default)]
    pub fullscreen_mode: u8,
    #[serde(default)]
    pub visible: Option<bool>,
    #[serde(default)]
    pub pid: Option<i64>,
    #[serde(default)]
    pub app_id: Option<String>,
    #[serde(default)]
    pub window: Option<u64>,
    #[serde(default)]
    pub rect: SwayRect,
    #[serde(default)]
    pub nodes: Vec<SwayNode>,
    #[serde(default)]
    pub floating_nodes: Vec<SwayNode>,
}

#[derive(Debug, Clone, Default)]
pub struct SwayOutputActivity {
    pub visible_windows: u32,
    pub has_fullscreen: bool,
    pub has_maximize: bool,
}

#[derive(Debug, Clone, Default)]
pub struct SwaySnapshot {
    pub outputs: HashMap<String, SwayOutput>,
    pub activity: HashMap<String, SwayOutputActivity>,
}

impl SwaySnapshot {
    pub fn from_raw(outputs: Vec<SwayOutput>, tree: &SwayNode) -> Self {
        let mut output_map = HashMap::with_capacity(outputs.len());
        for out in outputs {
            output_map.insert(out.name.clone(), out);
        }

        let mut activity = HashMap::new();
        collect_output_activity(tree, &output_map, &mut activity);

        Self {
            outputs: output_map,
            activity,
        }
    }

    pub fn evaluate_output_policy(
        &self,
        output_name: &str,
        rules: &PauseRules,
    ) -> OutputPowerPolicy {
        let Some(out) = self.outputs.get(output_name) else {
            return OutputPowerPolicy::Active;
        };
        if !out.is_powered() {
            return OutputPowerPolicy::Suspended;
        }
        let act = self.activity.get(output_name).cloned().unwrap_or_default();
        if (rules.pause_on_fullscreen && act.has_fullscreen)
            || (rules.pause_on_maximize && act.has_maximize)
        {
            return OutputPowerPolicy::Paused;
        }
        if rules.throttle_occupied_fps > 0 && act.visible_windows > 0 {
            return OutputPowerPolicy::Throttled {
                fps: rules.throttle_occupied_fps,
            };
        }
        OutputPowerPolicy::Active
    }
}

fn collect_output_activity(
    node: &SwayNode,
    outputs: &HashMap<String, SwayOutput>,
    out_activity: &mut HashMap<String, SwayOutputActivity>,
) {
    if node.node_type == "output"
        && let Some(output_name) = node.name.as_deref()
        && let Some(meta) = outputs.get(output_name)
    {
        let mut act = SwayOutputActivity::default();
        if let Some(active_ws_name) = meta.current_workspace.as_deref() {
            for child in &node.nodes {
                if child.node_type == "workspace" && child.name.as_deref() == Some(active_ws_name) {
                    let ws_rect = if child.rect.width > 0 && child.rect.height > 0 {
                        child.rect
                    } else {
                        meta.rect
                    };
                    walk_workspace_nodes(child, ws_rect, false, &mut act);
                }
            }
        }
        out_activity.insert(output_name.to_string(), act);
        return;
    }

    for child in &node.nodes {
        collect_output_activity(child, outputs, out_activity);
    }
}

fn walk_workspace_nodes(
    node: &SwayNode,
    ws_rect: SwayRect,
    is_floating: bool,
    act: &mut SwayOutputActivity,
) {
    if node.fullscreen_mode >= 1 && node.visible != Some(false) {
        act.has_fullscreen = true;
    }

    let is_leaf_window = node.nodes.is_empty()
        && node.floating_nodes.is_empty()
        && (node.pid.is_some() || node.app_id.is_some() || node.window.is_some());

    if is_leaf_window && node.visible != Some(false) {
        act.visible_windows = act.visible_windows.saturating_add(1);
        if is_floating && rect_fills_workspace(node.rect, ws_rect) {
            act.has_maximize = true;
        }
    }

    for child in &node.nodes {
        walk_workspace_nodes(child, ws_rect, is_floating, act);
    }
    for child in &node.floating_nodes {
        walk_workspace_nodes(child, ws_rect, true, act);
    }
}

fn rect_fills_workspace(win: SwayRect, ws: SwayRect) -> bool {
    if ws.width <= 0 || ws.height <= 0 {
        return false;
    }
    let w_ratio = (win.width.max(0) as f32) / (ws.width as f32);
    let h_ratio = (win.height.max(0) as f32) / (ws.height as f32);
    w_ratio >= 0.98 && h_ratio >= 0.98
}

pub fn encode_i3_ipc_frame(msg_type: u32, payload: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(14 + payload.len());
    frame.extend_from_slice(I3_IPC_MAGIC);
    frame.extend_from_slice(&(payload.len() as u32).to_ne_bytes());
    frame.extend_from_slice(&msg_type.to_ne_bytes());
    frame.extend_from_slice(payload);
    frame
}

pub fn read_i3_ipc_frame<R: Read>(reader: &mut R) -> Result<(u32, Vec<u8>)> {
    let mut header = [0u8; 14];
    reader.read_exact(&mut header)?;
    if &header[0..6] != I3_IPC_MAGIC {
        bail!("invalid i3-ipc frame magic");
    }
    let len = u32::from_ne_bytes([header[6], header[7], header[8], header[9]]) as usize;
    let msg_type = u32::from_ne_bytes([header[10], header[11], header[12], header[13]]);
    if len > 16 * 1024 * 1024 {
        bail!("i3-ipc payload exceeds 16 MiB safety bound ({len} bytes)");
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload)?;
    Ok((msg_type, payload))
}

fn query_sway_raw(socket_path: &Path, msg_type: u32, payload: &[u8]) -> Result<String> {
    let mut stream = UnixStream::connect(socket_path)
        .with_context(|| format!("connecting to Sway/i3 IPC {}", socket_path.display()))?;
    stream.set_read_timeout(Some(Duration::from_millis(500)))?;
    stream.set_write_timeout(Some(Duration::from_millis(500)))?;
    let frame = encode_i3_ipc_frame(msg_type, payload);
    stream.write_all(&frame)?;
    let (_, resp) = read_i3_ipc_frame(&mut stream)?;
    String::from_utf8(resp).context("decoding Sway/i3 UTF-8 response")
}

pub fn fetch_sway_snapshot(socket_path: &Path) -> Result<SwaySnapshot> {
    let outputs_json = query_sway_raw(socket_path, MSG_GET_OUTPUTS, b"")?;
    let tree_json = query_sway_raw(socket_path, MSG_GET_TREE, b"")?;
    let outputs: Vec<SwayOutput> =
        serde_json::from_str(&outputs_json).context("parsing Sway GET_OUTPUTS")?;
    let tree: SwayNode = serde_json::from_str(&tree_json).context("parsing Sway GET_TREE")?;
    Ok(SwaySnapshot::from_raw(outputs, &tree))
}

#[derive(Debug, Clone)]
pub struct SwayPolicyState {
    endpoints: SwayEndpoints,
    version_label: String,
    pub snapshot: SwaySnapshot,
}

impl SwayPolicyState {
    pub fn new(endpoints: SwayEndpoints) -> Self {
        let prefix = if endpoints.is_i3 { "i3" } else { "Sway" };
        let version_label = query_sway_raw(&endpoints.socket_path, MSG_GET_VERSION, b"")
            .ok()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
            .and_then(|v| {
                v.get("human_readable")
                    .and_then(|s| s.as_str())
                    .map(|ver| format!("{prefix} {ver}"))
            })
            .unwrap_or_else(|| prefix.to_string());

        let snapshot = fetch_sway_snapshot(&endpoints.socket_path).unwrap_or_default();
        Self {
            endpoints,
            version_label,
            snapshot,
        }
    }

    pub fn endpoints(&self) -> &SwayEndpoints {
        &self.endpoints
    }
}

impl CompositorPolicySource for SwayPolicyState {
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

/// Spawns an event-driven Sway/i3 IPC subscriber (`workspace`, `window`, `output`).
/// Zero timer polling: blocks in kernel read on the Unix socket until an event arrives.
pub fn spawn_sway_observer(
    endpoints: SwayEndpoints,
    tx: calloop::channel::Sender<crate::PlatformEvent>,
) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("vitrail-sway".to_string())
        .spawn(move || {
            let mut backoff = Duration::from_millis(250);
            loop {
                match UnixStream::connect(&endpoints.socket_path) {
                    Ok(mut stream) => {
                        let sub_frame =
                            encode_i3_ipc_frame(MSG_SUBSCRIBE, br#"["workspace","window","output"]"#);
                        if let Err(err) = stream.write_all(&sub_frame) {
                            warn!(%err, "failed to subscribe to Sway/i3 IPC");
                            std::thread::sleep(backoff);
                            continue;
                        }
                        if let Err(err) = read_i3_ipc_frame(&mut stream) {
                            warn!(%err, "failed reading Sway/i3 subscribe ack");
                            std::thread::sleep(backoff);
                            continue;
                        }

                        info!(socket = %endpoints.socket_path.display(), "connected to Sway/i3 event stream");
                        backoff = Duration::from_millis(250);

                        if let Ok(snap) = fetch_sway_snapshot(&endpoints.socket_path) {
                            let _ = tx.send(crate::PlatformEvent::SwayState(snap));
                        }

                        loop {
                            match read_i3_ipc_frame(&mut stream) {
                                Ok((evt_type, _payload)) => {
                                    debug!(evt_type, "Sway/i3 IPC event");
                                    match fetch_sway_snapshot(&endpoints.socket_path) {
                                        Ok(snap) => {
                                            if tx.send(crate::PlatformEvent::SwayState(snap)).is_err()
                                            {
                                                return;
                                            }
                                        }
                                        Err(err) => {
                                            debug!(%err, "failed refreshing Sway/i3 snapshot");
                                        }
                                    }
                                }
                                Err(err) => {
                                    warn!(%err, "Sway/i3 IPC event stream disconnected");
                                    break;
                                }
                            }
                        }
                    }
                    Err(err) => {
                        warn!(%err, "failed to connect to Sway/i3 socket; retrying");
                    }
                }
                std::thread::sleep(backoff);
                backoff = (backoff * 2).min(Duration::from_secs(5));
            }
        })
        .expect("spawn vitrail-sway thread")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn i3_ipc_frame_roundtrip() {
        let payload = br#"["workspace","window"]"#;
        let encoded = encode_i3_ipc_frame(MSG_SUBSCRIBE, payload);
        let mut cursor = Cursor::new(encoded);
        let (ty, decoded) = read_i3_ipc_frame(&mut cursor).expect("decode i3-ipc");
        assert_eq!(ty, MSG_SUBSCRIBE);
        assert_eq!(decoded, payload);
    }

    #[test]
    fn sway_policy_evaluates_fullscreen_maximize_occupied_and_dpms() {
        let outputs = vec![
            SwayOutput {
                name: "DP-1".into(),
                active: true,
                power: Some(true),
                dpms: None,
                current_workspace: Some("1".into()),
                rect: SwayRect {
                    x: 0,
                    y: 0,
                    width: 2560,
                    height: 1440,
                },
                scale: 1.0,
            },
            SwayOutput {
                name: "DP-2".into(),
                active: true,
                power: Some(false),
                dpms: None,
                current_workspace: Some("2".into()),
                rect: SwayRect {
                    x: 2560,
                    y: 0,
                    width: 1920,
                    height: 1080,
                },
                scale: 1.0,
            },
        ];

        let tree_fullscreen = SwayNode {
            node_type: "root".into(),
            nodes: vec![SwayNode {
                node_type: "output".into(),
                name: Some("DP-1".into()),
                nodes: vec![SwayNode {
                    node_type: "workspace".into(),
                    name: Some("1".into()),
                    rect: outputs[0].rect,
                    nodes: vec![SwayNode {
                        node_type: "con".into(),
                        app_id: Some("mpv".into()),
                        fullscreen_mode: 1,
                        visible: Some(true),
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        };

        let rules = PauseRules {
            pause_on_fullscreen: true,
            pause_on_maximize: true,
            throttle_occupied_fps: 15,
            hyprland_background_parallax: true,
            ..PauseRules::default()
        };

        let snap = SwaySnapshot::from_raw(outputs.clone(), &tree_fullscreen);
        assert_eq!(
            snap.evaluate_output_policy("DP-1", &rules),
            OutputPowerPolicy::Paused
        );
        assert_eq!(
            snap.evaluate_output_policy("DP-2", &rules),
            OutputPowerPolicy::Suspended
        );

        let tree_occupied = SwayNode {
            node_type: "root".into(),
            nodes: vec![SwayNode {
                node_type: "output".into(),
                name: Some("DP-1".into()),
                nodes: vec![SwayNode {
                    node_type: "workspace".into(),
                    name: Some("1".into()),
                    rect: outputs[0].rect,
                    nodes: vec![SwayNode {
                        node_type: "con".into(),
                        app_id: Some("foot".into()),
                        fullscreen_mode: 0,
                        visible: Some(true),
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        };

        let snap2 = SwaySnapshot::from_raw(outputs, &tree_occupied);
        assert_eq!(
            snap2.evaluate_output_policy("DP-1", &rules),
            OutputPowerPolicy::Throttled { fps: 15 }
        );
    }
}
