use crate::OutputMetrics;
use anyhow::{Context, Result};
use raw_window_handle::{RawDisplayHandle, RawWindowHandle, XcbDisplayHandle, XcbWindowHandle};
use std::collections::{HashMap, HashSet};
use std::num::NonZeroU32;
use std::os::fd::{AsFd, BorrowedFd};
use std::ptr::NonNull;
use tracing::{debug, info};
use vitrail_proto::{OutputPowerPolicy, PauseRules};
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::randr::{self, ConnectionExt as _, NotifyMask};
use x11rb::protocol::xproto::{
    self, Atom, AtomEnum, ChangeWindowAttributesAux, ConfigureWindowAux, ConnectionExt as _,
    CreateWindowAux, EventMask, PropMode, StackMode, Window, WindowClass,
};
use x11rb::wrapper::ConnectionExt as _;
use x11rb::xcb_ffi::XCBConnection;

#[derive(Debug, Clone)]
pub enum X11Event {
    OutputConfigured {
        output_key: u32,
        metrics: OutputMetrics,
    },
    OutputRemoved {
        output_key: u32,
    },
    PolicyChanged,
    PointerActivity {
        output_key: u32,
        inside: bool,
        normalized: [f32; 2],
    },
}

#[derive(Debug, Clone, Copy)]
struct X11Atoms {
    wm_window_type: Atom,
    wm_window_type_desktop: Atom,
    wm_state: Atom,
    wm_state_below: Atom,
    wm_state_sticky: Atom,
    wm_state_skip_taskbar: Atom,
    wm_state_skip_pager: Atom,
    wm_state_fullscreen: Atom,
    wm_state_maximized_horz: Atom,
    wm_state_maximized_vert: Atom,
    wm_state_hidden: Atom,
    client_list: Atom,
    active_window: Atom,
    wm_desktop: Atom,
}

impl X11Atoms {
    fn intern(conn: &XCBConnection) -> Result<Self> {
        let intern_one =
            |name: &[u8]| -> Result<Atom> { Ok(conn.intern_atom(false, name)?.reply()?.atom) };
        Ok(Self {
            wm_window_type: intern_one(b"_NET_WM_WINDOW_TYPE")?,
            wm_window_type_desktop: intern_one(b"_NET_WM_WINDOW_TYPE_DESKTOP")?,
            wm_state: intern_one(b"_NET_WM_STATE")?,
            wm_state_below: intern_one(b"_NET_WM_STATE_BELOW")?,
            wm_state_sticky: intern_one(b"_NET_WM_STATE_STICKY")?,
            wm_state_skip_taskbar: intern_one(b"_NET_WM_STATE_SKIP_TASKBAR")?,
            wm_state_skip_pager: intern_one(b"_NET_WM_STATE_SKIP_PAGER")?,
            wm_state_fullscreen: intern_one(b"_NET_WM_STATE_FULLSCREEN")?,
            wm_state_maximized_horz: intern_one(b"_NET_WM_STATE_MAXIMIZED_HORZ")?,
            wm_state_maximized_vert: intern_one(b"_NET_WM_STATE_MAXIMIZED_VERT")?,
            wm_state_hidden: intern_one(b"_NET_WM_STATE_HIDDEN")?,
            client_list: intern_one(b"_NET_CLIENT_LIST")?,
            active_window: intern_one(b"_NET_ACTIVE_WINDOW")?,
            wm_desktop: intern_one(b"_NET_WM_DESKTOP")?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct X11Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl X11Rect {
    pub fn intersects(&self, other: &Self) -> bool {
        let ax2 = self.x.saturating_add(self.width as i32);
        let ay2 = self.y.saturating_add(self.height as i32);
        let bx2 = other.x.saturating_add(other.width as i32);
        let by2 = other.y.saturating_add(other.height as i32);
        self.x < bx2 && ax2 > other.x && self.y < by2 && ay2 > other.y
    }

    pub fn normalize_point(&self, px: i32, py: i32) -> [f32; 2] {
        let w = self.width.max(1) as f32;
        let h = self.height.max(1) as f32;
        [
            ((px - self.x) as f32 / w).clamp(0.0, 1.0),
            ((py - self.y) as f32 / h).clamp(0.0, 1.0),
        ]
    }
}

#[derive(Debug, Clone)]
pub struct X11ClientWindowState {
    pub rect: X11Rect,
    pub fullscreen: bool,
    pub maximized: bool,
    pub hidden: bool,
}

#[derive(Debug, Clone, Default)]
pub struct X11PolicySnapshot {
    pub monitors: HashMap<String, X11Rect>,
    pub clients: Vec<X11ClientWindowState>,
}

impl X11PolicySnapshot {
    pub fn evaluate_output_policy(
        &self,
        output_name: &str,
        rules: &PauseRules,
    ) -> OutputPowerPolicy {
        let Some(mon_rect) = self.monitors.get(output_name) else {
            return OutputPowerPolicy::Active;
        };

        let mut visible_windows = 0u32;
        let mut has_fullscreen = false;
        let mut has_maximize = false;

        for client in &self.clients {
            if client.hidden || !mon_rect.intersects(&client.rect) {
                continue;
            }
            visible_windows = visible_windows.saturating_add(1);
            if client.fullscreen {
                has_fullscreen = true;
            }
            if client.maximized {
                has_maximize = true;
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

pub struct X11OutputHandle {
    pub output_key: u32,
    pub window: Window,
    pub rect: X11Rect,
    pub metrics: OutputMetrics,
    pub direct_pointer_inside: bool,
    pub direct_pointer_norm: [f32; 2],
}

pub struct X11AppState {
    pub conn: XCBConnection,
    pub screen_num: usize,
    pub root: Window,
    atoms: X11Atoms,
    pub outputs: HashMap<u32, X11OutputHandle>,
    window_to_output: HashMap<Window, u32>,
    pub policy_snapshot: X11PolicySnapshot,
    pending_events: Vec<X11Event>,
}

impl X11AppState {
    pub fn connect() -> Result<Self> {
        let (conn, screen_num) =
            XCBConnection::connect(None).context("connecting to X11 display via XCB")?;
        let root = conn.setup().roots[screen_num].root;
        let atoms = X11Atoms::intern(&conn).context("interning X11 EWMH atoms")?;

        let _ = conn.change_window_attributes(
            root,
            &ChangeWindowAttributesAux::new()
                .event_mask(EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY),
        );
        let _ = conn.randr_select_input(
            root,
            NotifyMask::SCREEN_CHANGE | NotifyMask::CRTC_CHANGE | NotifyMask::OUTPUT_CHANGE,
        );
        let _ = conn.flush();

        let mut state = Self {
            conn,
            screen_num,
            root,
            atoms,
            outputs: HashMap::new(),
            window_to_output: HashMap::new(),
            policy_snapshot: X11PolicySnapshot::default(),
            pending_events: Vec::new(),
        };

        state.sync_randr_outputs()?;
        state.refresh_ewmh_policy();
        info!(
            outputs = state.outputs.len(),
            screen = state.screen_num,
            "connected to X11 display backend"
        );
        Ok(state)
    }

    pub fn raw_fd(&self) -> BorrowedFd<'_> {
        self.conn.as_fd()
    }

    pub fn raw_handles(&self, output_key: u32) -> Option<(RawDisplayHandle, RawWindowHandle)> {
        let handle = self.outputs.get(&output_key)?;
        let raw_conn = NonNull::new(self.conn.get_raw_xcb_connection())?;
        let win_id = NonZeroU32::new(handle.window)?;
        let display = RawDisplayHandle::Xcb(XcbDisplayHandle::new(
            Some(raw_conn),
            self.screen_num as i32,
        ));
        let window = RawWindowHandle::Xcb(XcbWindowHandle::new(win_id));
        Some((display, window))
    }

    pub fn drain_events(&mut self) -> Vec<X11Event> {
        std::mem::take(&mut self.pending_events)
    }

    pub fn dispatch_pending(&mut self) -> Result<()> {
        let mut randr_changed = false;
        let mut policy_changed = false;

        while let Some(event) = self.conn.poll_for_event()? {
            match event {
                Event::RandrScreenChangeNotify(_) | Event::RandrNotify(_) => {
                    randr_changed = true;
                }
                Event::PropertyNotify(ev) => {
                    if (ev.window == self.root
                        && (ev.atom == self.atoms.client_list
                            || ev.atom == self.atoms.active_window))
                        || ev.atom == self.atoms.wm_state
                    {
                        policy_changed = true;
                    }
                }
                Event::MotionNotify(ev) => {
                    if let Some(&key) = self.window_to_output.get(&ev.event)
                        && let Some(out) = self.outputs.get_mut(&key)
                    {
                        let norm = [
                            (ev.event_x as f32 / out.rect.width.max(1) as f32).clamp(0.0, 1.0),
                            (ev.event_y as f32 / out.rect.height.max(1) as f32).clamp(0.0, 1.0),
                        ];
                        out.direct_pointer_inside = true;
                        out.direct_pointer_norm = norm;
                        self.pending_events.push(X11Event::PointerActivity {
                            output_key: key,
                            inside: true,
                            normalized: norm,
                        });
                    }
                }
                Event::LeaveNotify(ev) => {
                    if let Some(&key) = self.window_to_output.get(&ev.event)
                        && let Some(out) = self.outputs.get_mut(&key)
                    {
                        out.direct_pointer_inside = false;
                        self.pending_events.push(X11Event::PointerActivity {
                            output_key: key,
                            inside: false,
                            normalized: out.direct_pointer_norm,
                        });
                    }
                }
                _ => {}
            }
        }

        if randr_changed {
            let _ = self.sync_randr_outputs();
            policy_changed = true;
        }
        if policy_changed {
            self.refresh_ewmh_policy();
            self.pending_events.push(X11Event::PolicyChanged);
        }
        Ok(())
    }

    pub fn evaluate_output_policy(
        &self,
        output_name: &str,
        rules: &PauseRules,
    ) -> OutputPowerPolicy {
        self.policy_snapshot
            .evaluate_output_policy(output_name, rules)
    }

    pub fn query_cursor_normalized(&self, output_name: &str) -> Option<[f32; 2]> {
        let mon_rect = self.policy_snapshot.monitors.get(output_name)?;
        let reply = self.conn.query_pointer(self.root).ok()?.reply().ok()?;
        Some(mon_rect.normalize_point(reply.root_x as i32, reply.root_y as i32))
    }

    pub fn set_output_window_visible(&self, output_key: u32, visible: bool) {
        if let Some(out) = self.outputs.get(&output_key) {
            if visible {
                let _ = self.conn.map_window(out.window);
                let _ = self.conn.configure_window(
                    out.window,
                    &ConfigureWindowAux::new().stack_mode(StackMode::BELOW),
                );
            } else {
                let _ = self.conn.unmap_window(out.window);
            }
            let _ = self.conn.flush();
        }
    }

    pub fn recreate_all_outputs(&mut self) {
        let _ = self.sync_randr_outputs();
        self.refresh_ewmh_policy();
    }

    pub fn destroy_all_windows(&mut self) {
        for (_, out) in self.outputs.drain() {
            let _ = self.conn.destroy_window(out.window);
        }
        self.window_to_output.clear();
        let _ = self.conn.flush();
    }

    fn sync_randr_outputs(&mut self) -> Result<()> {
        let discovered = self.discover_randr_monitors();
        let mut live_keys = HashSet::with_capacity(discovered.len());

        for (key, name, desc, rect, refresh_millihz) in discovered {
            live_keys.insert(key);
            let metrics = OutputMetrics {
                name: name.clone(),
                description: desc,
                logical_origin: [rect.x, rect.y],
                logical_size: [rect.width, rect.height],
                scale_120: 120,
                refresh_millihz,
            };

            if let Some(existing) = self.outputs.get_mut(&key) {
                let geom_changed = existing.rect != rect
                    || existing.metrics.name != metrics.name
                    || existing.metrics.refresh_millihz != metrics.refresh_millihz;
                if geom_changed {
                    let _ = self.conn.configure_window(
                        existing.window,
                        &ConfigureWindowAux::new()
                            .x(rect.x)
                            .y(rect.y)
                            .width(rect.width)
                            .height(rect.height)
                            .stack_mode(StackMode::BELOW),
                    );
                    existing.rect = rect;
                    existing.metrics = metrics.clone();
                    self.pending_events.push(X11Event::OutputConfigured {
                        output_key: key,
                        metrics,
                    });
                }
            } else {
                let win = self.create_desktop_window(rect)?;
                self.window_to_output.insert(win, key);
                self.outputs.insert(
                    key,
                    X11OutputHandle {
                        output_key: key,
                        window: win,
                        rect,
                        metrics: metrics.clone(),
                        direct_pointer_inside: false,
                        direct_pointer_norm: [0.5, 0.5],
                    },
                );
                self.pending_events.push(X11Event::OutputConfigured {
                    output_key: key,
                    metrics,
                });
            }
        }

        let stale_keys: Vec<u32> = self
            .outputs
            .keys()
            .copied()
            .filter(|k| !live_keys.contains(k))
            .collect();
        for key in stale_keys {
            if let Some(old) = self.outputs.remove(&key) {
                self.window_to_output.remove(&old.window);
                let _ = self.conn.destroy_window(old.window);
                self.pending_events
                    .push(X11Event::OutputRemoved { output_key: key });
            }
        }

        self.policy_snapshot.monitors.clear();
        for out in self.outputs.values() {
            self.policy_snapshot
                .monitors
                .insert(out.metrics.name.clone(), out.rect);
        }

        let _ = self.conn.flush();
        Ok(())
    }

    fn discover_randr_monitors(&self) -> Vec<(u32, String, String, X11Rect, u32)> {
        let mut results = Vec::new();
        if let Ok(res_cookie) = self.conn.randr_get_screen_resources_current(self.root)
            && let Ok(res) = res_cookie.reply()
        {
            let mode_rates: HashMap<u32, u32> = res
                .modes
                .iter()
                .map(|m| {
                    let total = (m.htotal as u64) * (m.vtotal as u64);
                    let mhz = if total > 0 && m.dot_clock > 0 {
                        ((m.dot_clock as u64 * 1000) / total) as u32
                    } else {
                        60_000
                    };
                    (m.id, mhz.clamp(24_000, 480_000))
                })
                .collect();

            for &output_id in &res.outputs {
                let Ok(out_cookie) = self
                    .conn
                    .randr_get_output_info(output_id, res.config_timestamp)
                else {
                    continue;
                };
                let Ok(info) = out_cookie.reply() else {
                    continue;
                };
                if info.crtc == 0 || info.connection != randr::Connection::CONNECTED {
                    continue;
                }
                let Ok(crtc_cookie) = self
                    .conn
                    .randr_get_crtc_info(info.crtc, res.config_timestamp)
                else {
                    continue;
                };
                let Ok(crtc) = crtc_cookie.reply() else {
                    continue;
                };
                if crtc.width == 0 || crtc.height == 0 {
                    continue;
                }
                let name = String::from_utf8_lossy(&info.name).to_string();
                let refresh_millihz = mode_rates.get(&crtc.mode).copied().unwrap_or(60_000);
                let rect = X11Rect {
                    x: crtc.x as i32,
                    y: crtc.y as i32,
                    width: crtc.width as u32,
                    height: crtc.height as u32,
                };
                results.push((
                    output_id,
                    name.clone(),
                    format!("X11 RandR {name}"),
                    rect,
                    refresh_millihz,
                ));
            }
        }

        if results.is_empty() {
            let screen = &self.conn.setup().roots[self.screen_num];
            let rect = X11Rect {
                x: 0,
                y: 0,
                width: screen.width_in_pixels.max(1) as u32,
                height: screen.height_in_pixels.max(1) as u32,
            };
            results.push((
                1,
                "X11-0".to_string(),
                "X11 Root Screen".to_string(),
                rect,
                60_000,
            ));
        }

        results
    }

    fn create_desktop_window(&self, rect: X11Rect) -> Result<Window> {
        let screen = &self.conn.setup().roots[self.screen_num];
        let win = self.conn.generate_id()?;

        let aux = CreateWindowAux::new()
            .background_pixel(screen.black_pixel)
            .event_mask(
                EventMask::EXPOSURE
                    | EventMask::STRUCTURE_NOTIFY
                    | EventMask::POINTER_MOTION
                    | EventMask::LEAVE_WINDOW,
            );

        self.conn.create_window(
            screen.root_depth,
            win,
            self.root,
            rect.x as i16,
            rect.y as i16,
            rect.width as u16,
            rect.height as u16,
            0,
            WindowClass::INPUT_OUTPUT,
            screen.root_visual,
            &aux,
        )?;

        let _ = self.conn.change_property32(
            PropMode::REPLACE,
            win,
            self.atoms.wm_window_type,
            AtomEnum::ATOM,
            &[self.atoms.wm_window_type_desktop],
        );

        let _ = self.conn.change_property32(
            PropMode::REPLACE,
            win,
            self.atoms.wm_state,
            AtomEnum::ATOM,
            &[
                self.atoms.wm_state_below,
                self.atoms.wm_state_sticky,
                self.atoms.wm_state_skip_taskbar,
                self.atoms.wm_state_skip_pager,
            ],
        );

        // Pin to all virtual desktops (0xFFFFFFFF per EWMH spec).
        let _ = self.conn.change_property32(
            PropMode::REPLACE,
            win,
            self.atoms.wm_desktop,
            AtomEnum::CARDINAL,
            &[0xFFFF_FFFF],
        );

        self.conn.map_window(win)?;
        let _ = self.conn.configure_window(
            win,
            &ConfigureWindowAux::new()
                .x(rect.x)
                .y(rect.y)
                .width(rect.width)
                .height(rect.height)
                .stack_mode(StackMode::BELOW),
        );
        self.conn.flush()?;
        debug!(win, ?rect, "created X11 _NET_WM_WINDOW_TYPE_DESKTOP window");
        Ok(win)
    }

    fn refresh_ewmh_policy(&mut self) {
        let mut clients = Vec::new();
        let own_windows: HashSet<Window> = self.outputs.values().map(|o| o.window).collect();

        let Ok(prop_cookie) = self.conn.get_property(
            false,
            self.root,
            self.atoms.client_list,
            AtomEnum::WINDOW,
            0,
            1024,
        ) else {
            return;
        };
        let Ok(prop) = prop_cookie.reply() else {
            return;
        };
        let Some(window_ids) = prop.value32() else {
            self.policy_snapshot.clients = clients;
            return;
        };

        for win in window_ids {
            if own_windows.contains(&win) {
                continue;
            }
            // Ignore desktop-type windows (e.g., our own web helper or desktop icons).
            if let Ok(t_cookie) =
                self.conn
                    .get_property(false, win, self.atoms.wm_window_type, AtomEnum::ATOM, 0, 16)
                && let Ok(t_reply) = t_cookie.reply()
                && let Some(mut types) = t_reply.value32()
                && types.any(|a| a == self.atoms.wm_window_type_desktop)
            {
                continue;
            }

            let Ok(attrs_cookie) = self.conn.get_window_attributes(win) else {
                continue;
            };
            let Ok(attrs) = attrs_cookie.reply() else {
                continue;
            };
            if attrs.map_state != xproto::MapState::VIEWABLE {
                continue;
            }

            let mut fullscreen = false;
            let mut max_h = false;
            let mut max_v = false;
            let mut hidden = false;

            if let Ok(s_cookie) =
                self.conn
                    .get_property(false, win, self.atoms.wm_state, AtomEnum::ATOM, 0, 32)
                && let Ok(s_reply) = s_cookie.reply()
                && let Some(states) = s_reply.value32()
            {
                for atom in states {
                    if atom == self.atoms.wm_state_fullscreen {
                        fullscreen = true;
                    } else if atom == self.atoms.wm_state_maximized_horz {
                        max_h = true;
                    } else if atom == self.atoms.wm_state_maximized_vert {
                        max_v = true;
                    } else if atom == self.atoms.wm_state_hidden {
                        hidden = true;
                    }
                }
            }

            let Ok(geom_cookie) = self.conn.get_geometry(win) else {
                continue;
            };
            let Ok(geom) = geom_cookie.reply() else {
                continue;
            };
            let (rx, ry) = match self
                .conn
                .translate_coordinates(win, self.root, 0, 0)
                .ok()
                .and_then(|c| c.reply().ok())
            {
                Some(t) => (t.dst_x as i32, t.dst_y as i32),
                None => (geom.x as i32, geom.y as i32),
            };

            clients.push(X11ClientWindowState {
                rect: X11Rect {
                    x: rx,
                    y: ry,
                    width: geom.width as u32,
                    height: geom.height as u32,
                },
                fullscreen,
                maximized: max_h && max_v,
                hidden,
            });
        }

        self.policy_snapshot.clients = clients;
    }
}

impl Drop for X11AppState {
    fn drop(&mut self) {
        self.destroy_all_windows();
    }
}

/// Applies `_NET_WM_WINDOW_TYPE_DESKTOP` + `BELOW`/`STICKY`/`SKIP_TASKBAR`/`SKIP_PAGER`
/// and geometry `(x, y, w, h)` to an externally owned X11 window (used by `vitrail-web-helper`).
pub fn configure_external_x11_desktop_window(
    window: u32,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
) -> Result<()> {
    let (conn, _screen_num) = XCBConnection::connect(None)?;
    let atoms = X11Atoms::intern(&conn)?;

    conn.change_property32(
        PropMode::REPLACE,
        window,
        atoms.wm_window_type,
        AtomEnum::ATOM,
        &[atoms.wm_window_type_desktop],
    )?;
    conn.change_property32(
        PropMode::REPLACE,
        window,
        atoms.wm_state,
        AtomEnum::ATOM,
        &[
            atoms.wm_state_below,
            atoms.wm_state_sticky,
            atoms.wm_state_skip_taskbar,
            atoms.wm_state_skip_pager,
        ],
    )?;
    conn.change_property32(
        PropMode::REPLACE,
        window,
        atoms.wm_desktop,
        AtomEnum::CARDINAL,
        &[0xFFFF_FFFF],
    )?;
    conn.configure_window(
        window,
        &ConfigureWindowAux::new()
            .x(x)
            .y(y)
            .width(width.max(1))
            .height(height.max(1))
            .stack_mode(StackMode::BELOW),
    )?;
    conn.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x11_rect_intersection_and_cursor_norm() {
        let mon = X11Rect {
            x: 1920,
            y: 0,
            width: 2560,
            height: 1440,
        };
        let win_on_mon = X11Rect {
            x: 2000,
            y: 100,
            width: 800,
            height: 600,
        };
        let win_other_mon = X11Rect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        };
        assert!(mon.intersects(&win_on_mon));
        assert!(!mon.intersects(&win_other_mon));

        let center = mon.normalize_point(1920 + 1280, 720);
        assert!((center[0] - 0.5).abs() < 1e-4);
        assert!((center[1] - 0.5).abs() < 1e-4);
    }

    #[test]
    fn x11_ewmh_policy_pauses_fullscreen_and_ignores_hidden() {
        let mut snap = X11PolicySnapshot::default();
        snap.monitors.insert(
            "DP-1".into(),
            X11Rect {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            },
        );
        snap.clients.push(X11ClientWindowState {
            rect: X11Rect {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            },
            fullscreen: true,
            maximized: false,
            hidden: true,
        });

        let rules = PauseRules {
            pause_on_fullscreen: true,
            pause_on_maximize: true,
            throttle_occupied_fps: 15,
            hyprland_background_parallax: true,
            ..PauseRules::default()
        };
        assert_eq!(
            snap.evaluate_output_policy("DP-1", &rules),
            OutputPowerPolicy::Active
        );

        snap.clients[0].hidden = false;
        assert_eq!(
            snap.evaluate_output_policy("DP-1", &rules),
            OutputPowerPolicy::Paused
        );
    }
}
