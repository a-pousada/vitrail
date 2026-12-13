use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

pub const DEFAULT_TRANSITION_DURATION_MS: u32 = 800;
pub const MIN_TRANSITION_DURATION_MS: u32 = 150;
pub const MAX_TRANSITION_DURATION_MS: u32 = 4000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TransitionKind {
    None,
    Crossfade,
    Wipe,
    Ripple,
    #[default]
    VitrailPrism,
    InkDraw,
    SpinningSlats,
    TileRelay,
    Glitch,
    SandFlow,
    Random,
}

impl TransitionKind {
    pub const ALL: [Self; 11] = [
        Self::None,
        Self::Crossfade,
        Self::Wipe,
        Self::Ripple,
        Self::VitrailPrism,
        Self::InkDraw,
        Self::SpinningSlats,
        Self::TileRelay,
        Self::Glitch,
        Self::SandFlow,
        Self::Random,
    ];

    /// Concrete animated GPU transitions eligible for `TransitionKind::Random`.
    pub const ANIMATED_EFFECTS: [Self; 9] = [
        Self::Crossfade,
        Self::Wipe,
        Self::Ripple,
        Self::VitrailPrism,
        Self::InkDraw,
        Self::SpinningSlats,
        Self::TileRelay,
        Self::Glitch,
        Self::SandFlow,
    ];

    pub fn display_name(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Crossfade => "Crossfade",
            Self::Wipe => "Wipe",
            Self::Ripple => "Ripple",
            Self::VitrailPrism => "Vitrail Prism",
            Self::InkDraw => "Ink Draw",
            Self::SpinningSlats => "Spinning Slats",
            Self::TileRelay => "Tile Relay",
            Self::Glitch => "Glitch",
            Self::SandFlow => "Sand Flow",
            Self::Random => "Random",
        }
    }

    pub fn short_description(self) -> &'static str {
        match self {
            Self::None => "Instant cut with zero extra GPU allocations",
            Self::Crossfade => "Smooth eased opacity dissolve",
            Self::Wipe => "Directional sweep with luminous soft edge",
            Self::Ripple => "Radial liquid refraction ring from origin",
            Self::VitrailPrism => "Stained-glass geometric shards with chromatic edge dispersion",
            Self::InkDraw => "Organic ink & edge-guided sketch reveal",
            Self::SpinningSlats => "3D perspective Venetian slats rotating into view",
            Self::TileRelay => "Staggered geometric tiles sliding in a wave",
            Self::Glitch => "Digital scanline band displacement with RGB split",
            Self::SandFlow => "Instanced color grains carried across a curl flow field",
            Self::Random => "Cycles randomly across all animated effects without repeating",
        }
    }

    pub fn is_animated(self) -> bool {
        !matches!(self, Self::None)
    }

    /// Selects a concrete animated transition for `Random`, never repeating `last`.
    pub fn pick_random(last: Option<Self>, seed: u64) -> Self {
        let count = Self::ANIMATED_EFFECTS.len();
        let start = (seed as usize) % count;
        let candidate = Self::ANIMATED_EFFECTS[start];
        if Some(candidate) == last {
            let step = 1 + ((seed >> 17) as usize % (count - 1));
            Self::ANIMATED_EFFECTS[(start + step) % count]
        } else {
            candidate
        }
    }
}

impl fmt::Display for TransitionKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::None => "none",
            Self::Crossfade => "crossfade",
            Self::Wipe => "wipe",
            Self::Ripple => "ripple",
            Self::VitrailPrism => "vitrail-prism",
            Self::InkDraw => "ink-draw",
            Self::SpinningSlats => "spinning-slats",
            Self::TileRelay => "tile-relay",
            Self::Glitch => "glitch",
            Self::SandFlow => "sand-flow",
            Self::Random => "random",
        };
        f.write_str(s)
    }
}

impl FromStr for TransitionKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "none" | "off" | "instant" => Ok(Self::None),
            "crossfade" | "fade" => Ok(Self::Crossfade),
            "wipe" | "sweep" => Ok(Self::Wipe),
            "ripple" | "radial" | "wave" => Ok(Self::Ripple),
            "vitrail-prism" | "vitrail_prism" | "prism" | "vitrail" => Ok(Self::VitrailPrism),
            "ink-draw" | "ink_draw" | "ink" | "draw" | "drawing" => Ok(Self::InkDraw),
            "spinning-slats" | "spinning_slats" | "slats" | "blinds" => Ok(Self::SpinningSlats),
            "tile-relay" | "tile_relay" | "tiles" | "relay" => Ok(Self::TileRelay),
            "glitch" => Ok(Self::Glitch),
            "sand-flow" | "sand_flow" | "sand" | "sandy" => Ok(Self::SandFlow),
            "random" | "shuffle" => Ok(Self::Random),
            other => Err(format!(
                "unknown transition '{other}' (expected: none, crossfade, wipe, ripple, vitrail-prism, ink-draw, spinning-slats, tile-relay, glitch, sand-flow, random)"
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TransitionEasing {
    Linear,
    #[default]
    EaseOutCubic,
    EaseInOutCubic,
    EaseOutExpo,
}

impl TransitionEasing {
    pub const ALL: [Self; 4] = [
        Self::EaseOutCubic,
        Self::EaseInOutCubic,
        Self::EaseOutExpo,
        Self::Linear,
    ];

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Linear => "Linear",
            Self::EaseOutCubic => "Ease Out Cubic",
            Self::EaseInOutCubic => "Ease In-Out Cubic",
            Self::EaseOutExpo => "Ease Out Expo",
        }
    }

    pub fn apply(self, t: f32) -> f32 {
        let x = t.clamp(0.0, 1.0);
        if x <= 0.0 {
            return 0.0;
        }
        if x >= 1.0 {
            return 1.0;
        }
        match self {
            Self::Linear => x,
            Self::EaseOutCubic => {
                let inv = 1.0 - x;
                1.0 - inv * inv * inv
            }
            Self::EaseInOutCubic => {
                if x < 0.5 {
                    4.0 * x * x * x
                } else {
                    let inv = -2.0 * x + 2.0;
                    1.0 - (inv * inv * inv) * 0.5
                }
            }
            Self::EaseOutExpo => 1.0 - 2.0f32.powf(-10.0 * x),
        }
    }
}

impl fmt::Display for TransitionEasing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::Linear => "linear",
            Self::EaseOutCubic => "ease-out-cubic",
            Self::EaseInOutCubic => "ease-in-out-cubic",
            Self::EaseOutExpo => "ease-out-expo",
        };
        f.write_str(s)
    }
}

impl FromStr for TransitionEasing {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "linear" => Ok(Self::Linear),
            "ease-out-cubic" | "ease_out_cubic" | "out-cubic" | "cubic" => Ok(Self::EaseOutCubic),
            "ease-in-out-cubic" | "ease_in_out_cubic" | "in-out-cubic" | "in-out" => {
                Ok(Self::EaseInOutCubic)
            }
            "ease-out-expo" | "ease_out_expo" | "out-expo" | "expo" => Ok(Self::EaseOutExpo),
            other => Err(format!(
                "unknown easing '{other}' (expected: linear, ease-out-cubic, ease-in-out-cubic, ease-out-expo)"
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TransitionOriginMode {
    #[default]
    Cursor,
    Center,
}

impl TransitionOriginMode {
    pub const ALL: [Self; 2] = [Self::Cursor, Self::Center];

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Cursor => "Cursor",
            Self::Center => "Center",
        }
    }
}

impl fmt::Display for TransitionOriginMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cursor => f.write_str("cursor"),
            Self::Center => f.write_str("center"),
        }
    }
}

impl FromStr for TransitionOriginMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "cursor" | "pointer" | "mouse" => Ok(Self::Cursor),
            "center" | "centre" | "middle" => Ok(Self::Center),
            other => Err(format!(
                "unknown origin mode '{other}' (expected: cursor, center)"
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TransitionConfig {
    pub enabled: bool,
    pub kind: TransitionKind,
    pub duration_ms: u32,
    pub easing: TransitionEasing,
    pub angle_deg: f32,
    pub origin_mode: TransitionOriginMode,
}

impl Default for TransitionConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            kind: TransitionKind::VitrailPrism,
            duration_ms: DEFAULT_TRANSITION_DURATION_MS,
            easing: TransitionEasing::EaseOutCubic,
            angle_deg: 0.0,
            origin_mode: TransitionOriginMode::Cursor,
        }
    }
}

impl TransitionConfig {
    pub fn sanitized(mut self) -> Self {
        self.duration_ms = self
            .duration_ms
            .clamp(MIN_TRANSITION_DURATION_MS, MAX_TRANSITION_DURATION_MS);
        self.angle_deg = if self.angle_deg.is_finite() {
            self.angle_deg.rem_euclid(360.0)
        } else {
            0.0
        };
        self
    }

    pub fn is_active(&self) -> bool {
        self.enabled && self.kind != TransitionKind::None && self.duration_ms > 0
    }
}

/// Optional one-shot transition override attached to `Request::SetOutput`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TransitionOverride {
    pub kind: Option<TransitionKind>,
    pub duration_ms: Option<u32>,
    pub easing: Option<TransitionEasing>,
    pub angle_deg: Option<f32>,
    pub origin_mode: Option<TransitionOriginMode>,
}

impl TransitionOverride {
    pub fn apply_to(&self, base: &TransitionConfig) -> TransitionConfig {
        let mut eff = base.clone();
        if let Some(kind) = self.kind {
            eff.kind = kind;
            eff.enabled = kind != TransitionKind::None;
        }
        if let Some(ms) = self.duration_ms {
            eff.duration_ms = ms;
        }
        if let Some(easing) = self.easing {
            eff.easing = easing;
        }
        if let Some(angle) = self.angle_deg {
            eff.angle_deg = angle;
        }
        if let Some(origin) = self.origin_mode {
            eff.origin_mode = origin;
        }
        eff.sanitized()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_transition_kinds_and_easings() {
        for kind in TransitionKind::ALL {
            let s = kind.to_string();
            assert_eq!(s.parse::<TransitionKind>().unwrap(), kind);
        }
        for easing in TransitionEasing::ALL {
            let s = easing.to_string();
            assert_eq!(s.parse::<TransitionEasing>().unwrap(), easing);
        }
        for origin in TransitionOriginMode::ALL {
            let s = origin.to_string();
            assert_eq!(s.parse::<TransitionOriginMode>().unwrap(), origin);
        }
    }

    #[test]
    fn easing_curves_are_bounded_and_exact_at_endpoints() {
        for easing in TransitionEasing::ALL {
            assert_eq!(easing.apply(-0.5), 0.0);
            assert_eq!(easing.apply(0.0), 0.0);
            assert_eq!(easing.apply(1.0), 1.0);
            assert_eq!(easing.apply(1.5), 1.0);
            let mut prev = 0.0f32;
            for i in 1..=100 {
                let y = easing.apply(i as f32 / 100.0);
                assert!(y >= prev - 1e-5, "{easing:?} not monotonic at step {i}");
                assert!((0.0..=1.0).contains(&y));
                prev = y;
            }
        }
    }

    #[test]
    fn random_picker_never_repeats_previous_transition() {
        let mut last = None;
        for step in 0..200u64 {
            let seed = step
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let picked = TransitionKind::pick_random(last, seed);
            assert_ne!(picked, TransitionKind::None);
            assert_ne!(picked, TransitionKind::Random);
            if let Some(prev) = last {
                assert_ne!(picked, prev, "random repeated {prev:?} at step {step}");
            }
            last = Some(picked);
        }
    }

    #[test]
    fn transition_config_sanitizes_and_applies_override() {
        let cfg = TransitionConfig {
            enabled: false,
            kind: TransitionKind::None,
            duration_ms: 10,
            easing: TransitionEasing::Linear,
            angle_deg: -45.0,
            origin_mode: TransitionOriginMode::Center,
        }
        .sanitized();
        assert_eq!(cfg.duration_ms, MIN_TRANSITION_DURATION_MS);
        assert!((cfg.angle_deg - 315.0).abs() < 1e-4);
        assert!(!cfg.is_active());

        let ov = TransitionOverride {
            kind: Some(TransitionKind::Ripple),
            duration_ms: Some(600),
            ..Default::default()
        };
        let eff = ov.apply_to(&cfg);
        assert!(eff.is_active());
        assert_eq!(eff.kind, TransitionKind::Ripple);
        assert_eq!(eff.duration_ms, 600);
    }
}
