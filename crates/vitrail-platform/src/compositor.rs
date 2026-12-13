use crate::CompositorPolicySource;
use crate::hyprland::{HyprlandEndpoints, HyprlandPolicyState};
use crate::niri::{NiriEndpoints, NiriPolicyState};
use crate::sway::{SwayEndpoints, SwayPolicyState};
use vitrail_proto::{OutputPowerPolicy, PauseRules};

/// Unified multi-compositor policy dispatcher across Wayland and X11 sessions.
#[derive(Debug, Clone)]
pub enum ActiveCompositor {
    Hyprland(HyprlandPolicyState),
    Sway(SwayPolicyState),
    Niri(NiriPolicyState),
    WaylandGeneric { desktop_label: String },
    X11Generic { desktop_label: String },
}

impl ActiveCompositor {
    pub fn discover(
        is_wayland: bool,
        hyprland_ep: Option<HyprlandEndpoints>,
        sway_ep: Option<SwayEndpoints>,
        niri_ep: Option<NiriEndpoints>,
    ) -> Self {
        if let Some(ep) = hyprland_ep {
            return Self::Hyprland(HyprlandPolicyState::new(Some(ep)));
        }
        if let Some(ep) = sway_ep {
            return Self::Sway(SwayPolicyState::new(ep));
        }
        if let Some(ep) = niri_ep {
            return Self::Niri(NiriPolicyState::new(ep));
        }
        let desktop_label = detect_desktop_label(is_wayland);
        if is_wayland {
            Self::WaylandGeneric { desktop_label }
        } else {
            Self::X11Generic { desktop_label }
        }
    }

    pub fn is_hyprland(&self) -> bool {
        matches!(self, Self::Hyprland(_))
    }

    pub fn uses_display_backend_policy(&self) -> bool {
        matches!(self, Self::WaylandGeneric { .. } | Self::X11Generic { .. })
    }

    pub fn supports_socket_cursor(&self) -> bool {
        matches!(self, Self::Hyprland(_))
    }
}

impl CompositorPolicySource for ActiveCompositor {
    fn compositor_name(&self) -> String {
        match self {
            Self::Hyprland(h) => h.compositor_name(),
            Self::Sway(s) => s.compositor_name(),
            Self::Niri(n) => n.compositor_name(),
            Self::WaylandGeneric { desktop_label } | Self::X11Generic { desktop_label } => {
                desktop_label.clone()
            }
        }
    }

    fn evaluate_output_policy(&self, output_name: &str, rules: &PauseRules) -> OutputPowerPolicy {
        match self {
            Self::Hyprland(h) => h.evaluate_output_policy(output_name, rules),
            Self::Sway(s) => s.evaluate_output_policy(output_name, rules),
            Self::Niri(n) => n.evaluate_output_policy(output_name, rules),
            Self::WaylandGeneric { .. } | Self::X11Generic { .. } => OutputPowerPolicy::Active,
        }
    }

    fn query_cursor_normalized(&self, output_name: &str) -> Option<[f32; 2]> {
        match self {
            Self::Hyprland(h) => h.query_cursor_normalized(output_name),
            Self::Sway(s) => s.query_cursor_normalized(output_name),
            Self::Niri(n) => n.query_cursor_normalized(output_name),
            Self::WaylandGeneric { .. } | Self::X11Generic { .. } => None,
        }
    }

    fn query_cursor_inside_output(&self, output_name: &str) -> Option<[f32; 2]> {
        match self {
            Self::Hyprland(h) => h.query_cursor_inside_output(output_name),
            Self::Sway(s) => s.query_cursor_inside_output(output_name),
            Self::Niri(n) => n.query_cursor_inside_output(output_name),
            Self::WaylandGeneric { .. } | Self::X11Generic { .. } => None,
        }
    }
}

/// Infers a clean human-readable compositor/desktop label from standard XDG env vars.
pub fn detect_desktop_label(is_wayland: bool) -> String {
    let raw = std::env::var("XDG_CURRENT_DESKTOP")
        .or_else(|_| std::env::var("XDG_SESSION_DESKTOP"))
        .or_else(|_| std::env::var("DESKTOP_SESSION"))
        .unwrap_or_default();
    let lower = raw.to_ascii_lowercase();
    let suffix = if is_wayland { "Wayland" } else { "X11" };

    if lower.contains("kde") || lower.contains("plasma") {
        format!("KDE Plasma ({suffix})")
    } else if lower.contains("cosmic") {
        format!("COSMIC ({suffix})")
    } else if lower.contains("gnome") {
        format!("GNOME ({suffix})")
    } else if lower.contains("xfce") {
        format!("Xfce ({suffix})")
    } else if lower.contains("cinnamon") {
        format!("Cinnamon ({suffix})")
    } else if lower.contains("river") {
        format!("River ({suffix})")
    } else if lower.contains("labwc") {
        format!("Labwc ({suffix})")
    } else if lower.contains("wayfire") {
        format!("Wayfire ({suffix})")
    } else if lower.contains("i3") {
        "i3 (X11)".to_string()
    } else if lower.contains("awesome") {
        "AwesomeWM (X11)".to_string()
    } else if lower.contains("bspwm") {
        "bspwm (X11)".to_string()
    } else if !raw.trim().is_empty() {
        format!("{} ({suffix})", raw.trim())
    } else if is_wayland {
        "Wayland (Layer-Shell)".to_string()
    } else {
        "X11 (EWMH)".to_string()
    }
}
