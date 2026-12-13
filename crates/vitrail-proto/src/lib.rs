pub mod config;
pub mod ipc;
pub mod matugen;
pub mod playlist;
pub mod transition;
pub mod wallpaper_prefs;

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

pub use config::{ActiveConfig, PropertyPreset, default_config_path};
pub use ipc::{
    DaemonEvent, MAX_FRAME_BYTES, Request, Response, default_socket_path, read_frame, send_request,
    write_frame,
};
pub use matugen::{MatugenConfig, MatugenMode, MatugenRuntimeStatus, MatugenScheme, MatugenSource};
pub use playlist::{
    DEFAULT_PLAYLIST_INTERVAL_SECS, MIN_PLAYLIST_INTERVAL_SECS, OutputPlaylist,
    OutputPlaylistStatus, PlaylistConfig, PlaylistFilterRule, PlaylistItem, PlaylistOrder,
    PlaylistRuntimeStatus, PlaylistTrigger, TimeOfDaySlot,
};
pub use transition::{
    DEFAULT_TRANSITION_DURATION_MS, MAX_TRANSITION_DURATION_MS, MIN_TRANSITION_DURATION_MS,
    TransitionConfig, TransitionEasing, TransitionKind, TransitionOriginMode, TransitionOverride,
};
pub use wallpaper_prefs::{
    PatchField, SetOutputPrefsOptions, WALLPAPER_PREFS_SCHEMA_VERSION, WallpaperPrefs,
    WallpaperPrefsPatch, WallpaperPrefsResetScope, WallpaperPrefsStore,
    canonical_wallpaper_key_from_path, canonical_wallpaper_key_from_spec,
    default_wallpaper_prefs_path, normalize_wallpaper_key_input, scene_property_values_equal,
    wallpaper_prefs_path_for_config,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum OutputPowerPolicy {
    Active,
    Throttled { fps: u16 },
    Paused,
    Suspended,
}

impl OutputPowerPolicy {
    pub fn label(self) -> String {
        match self {
            Self::Active => "Active".to_string(),
            Self::Throttled { fps } => format!("Throttled ({fps} FPS)"),
            Self::Paused => "Paused".to_string(),
            Self::Suspended => "Suspended".to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CursorTrackingMode {
    Disabled,
    DirectWayland,
    DirectX11,
    HyprlandDemandSocket,
    CompositorSocket,
}

impl CursorTrackingMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Disabled => "Off",
            Self::DirectWayland => "Wayland Direct",
            Self::DirectX11 => "X11 Pointer",
            Self::HyprlandDemandSocket => "Hyprland Socket",
            Self::CompositorSocket => "Compositor IPC",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PauseRules {
    pub pause_on_fullscreen: bool,
    pub pause_on_maximize: bool,
    /// 0 disables throttling when non-fullscreen windows occupy the active workspace.
    pub throttle_occupied_fps: u16,
    /// Enables demand-driven Hyprland `j/cursorpos` queries ONLY when active wallpaper
    /// requires pointer coordinates and the Wayland surface does not hold direct pointer focus.
    pub hyprland_background_parallax: bool,
    /// Pause wallpapers automatically when an external audio stream is playing.
    pub pause_on_audio: bool,
    /// Pause wallpapers automatically when running on battery power (`Discharging`).
    pub pause_on_battery: bool,
    /// Pause wallpapers after this many seconds of user inactivity (`0` disables).
    pub idle_timeout_secs: u32,
}

impl Default for PauseRules {
    fn default() -> Self {
        Self {
            pause_on_fullscreen: true,
            pause_on_maximize: true,
            throttle_occupied_fps: 0,
            hyprland_background_parallax: true,
            pause_on_audio: false,
            pause_on_battery: false,
            idle_timeout_secs: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProceduralPreset {
    StainedGlass,
    FluidAurora,
    MinimalGradient,
}

impl ProceduralPreset {
    pub const ALL: [Self; 3] = [Self::StainedGlass, Self::FluidAurora, Self::MinimalGradient];

    pub fn shader_id(self) -> u32 {
        match self {
            Self::StainedGlass => 0,
            Self::FluidAurora => 1,
            Self::MinimalGradient => 2,
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::StainedGlass => "Vitrail Stained Glass",
            Self::FluidAurora => "Fluid Aurora",
            Self::MinimalGradient => "Minimal Gradient",
        }
    }
}

impl fmt::Display for ProceduralPreset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StainedGlass => f.write_str("stained-glass"),
            Self::FluidAurora => f.write_str("fluid-aurora"),
            Self::MinimalGradient => f.write_str("minimal-gradient"),
        }
    }
}

impl FromStr for ProceduralPreset {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "stained-glass" | "stained_glass" | "vitrail" => Ok(Self::StainedGlass),
            "fluid-aurora" | "fluid_aurora" | "aurora" => Ok(Self::FluidAurora),
            "minimal-gradient" | "minimal_gradient" | "gradient" | "solid" => {
                Ok(Self::MinimalGradient)
            }
            other => Err(format!(
                "unknown preset '{other}' (expected: stained-glass, fluid-aurora, minimal-gradient)"
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum VideoFitMode {
    #[default]
    Cover,
    Contain,
    Stretch,
}

impl VideoFitMode {
    pub const ALL: [Self; 3] = [Self::Cover, Self::Contain, Self::Stretch];

    pub fn shader_id(self) -> u32 {
        match self {
            Self::Cover => 0,
            Self::Contain => 1,
            Self::Stretch => 2,
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Cover => "Cover",
            Self::Contain => "Contain",
            Self::Stretch => "Stretch",
        }
    }
}

impl fmt::Display for VideoFitMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cover => f.write_str("cover"),
            Self::Contain => f.write_str("contain"),
            Self::Stretch => f.write_str("stretch"),
        }
    }
}

impl FromStr for VideoFitMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "cover" | "fill" | "crop" => Ok(Self::Cover),
            "contain" | "fit" | "letterbox" => Ok(Self::Contain),
            "stretch" => Ok(Self::Stretch),
            other => Err(format!(
                "unknown fit mode '{other}' (expected: cover, contain, stretch)"
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum QualityPreset {
    Eco,
    #[default]
    Balanced,
    High,
    Ultra,
    Custom,
}

impl QualityPreset {
    pub const ALL: [Self; 5] = [
        Self::Eco,
        Self::Balanced,
        Self::High,
        Self::Ultra,
        Self::Custom,
    ];

    pub const PRESETS_ONLY: [Self; 4] = [Self::Eco, Self::Balanced, Self::High, Self::Ultra];

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Eco => "Eco",
            Self::Balanced => "Balanced",
            Self::High => "High",
            Self::Ultra => "Ultra",
            Self::Custom => "Custom",
        }
    }

    pub fn short_summary(self) -> &'static str {
        match self {
            Self::Eco => "75% FBO, 1024px textures, 30 FPS cap, SDR, no bloom, 35% particles",
            Self::Balanced => {
                "Monitor-matched FBO, 2048px textures, 60 FPS cap, SDR 1/4 bloom, 75% particles"
            }
            Self::High => {
                "Monitor-matched FBO, 4096px textures, Native FPS, HDR FP16 1/4 bloom, 100% particles"
            }
            Self::Ultra => {
                "Full ortho FBO, 8192px textures, Native FPS, HDR FP16 1/2 bloom, 100% particles"
            }
            Self::Custom => {
                "User-customized render scale, texture cap, FPS, HDR/bloom, and particles"
            }
        }
    }
}

impl fmt::Display for QualityPreset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Eco => f.write_str("eco"),
            Self::Balanced => f.write_str("balanced"),
            Self::High => f.write_str("high"),
            Self::Ultra => f.write_str("ultra"),
            Self::Custom => f.write_str("custom"),
        }
    }
}

impl FromStr for QualityPreset {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "eco" | "low" | "battery" => Ok(Self::Eco),
            "balanced" | "medium" | "med" | "default" => Ok(Self::Balanced),
            "high" => Ok(Self::High),
            "ultra" | "native" | "max" => Ok(Self::Ultra),
            "custom" => Ok(Self::Custom),
            other => Err(format!(
                "unknown quality preset '{other}' (expected: eco, balanced, high, ultra, custom)"
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct QualityConfig {
    pub preset: QualityPreset,
    /// Cap/match offscreen scene FBO dimensions to monitor physical output size.
    pub match_monitor_resolution: bool,
    /// Scale factor applied to offscreen scene FBOs (0.5..=1.0).
    pub fbo_scale: f32,
    /// Scale factor applied to per-layer effect ping-pong FBOs (0.5..=1.0).
    pub effect_scale: f32,
    /// Maximum texture dimension uploaded to GPU (512..=8192).
    pub max_texture_dim: u32,
    /// Upload full `.tex` mipmap chains when available (false saves ~33% texture VRAM).
    pub mipmaps: bool,
    /// Global FPS cap when `OutputAssignment::fps_limit == 0` (0 = native monitor VSync).
    pub fps_cap: u16,
    /// Use `Rgba16Float` HDR offscreen FBOs when a scene enables bloom.
    pub hdr_fp16: bool,
    /// Separable bloom quality (`0` = Off, `1` = Quarter-res 1/4, `2` = Half-res 1/2).
    pub bloom_tier: u8,
    /// Particle system max count and emission rate multiplier (0.1..=1.0).
    pub particle_density: f32,
    /// Release GPU textures and FBOs after remaining Paused for `free_vram_delay_secs`.
    pub free_vram_on_fullscreen: bool,
    /// Delay in seconds before `free_vram_on_fullscreen` releases GPU resources (1..=300).
    pub free_vram_delay_secs: u16,
}

impl Default for QualityConfig {
    fn default() -> Self {
        Self::from_preset(QualityPreset::Balanced)
    }
}

impl QualityConfig {
    pub fn from_preset(preset: QualityPreset) -> Self {
        match preset {
            QualityPreset::Eco => Self {
                preset,
                match_monitor_resolution: true,
                fbo_scale: 0.75,
                effect_scale: 0.50,
                max_texture_dim: 1024,
                mipmaps: false,
                fps_cap: 30,
                hdr_fp16: false,
                bloom_tier: 0,
                particle_density: 0.35,
                free_vram_on_fullscreen: true,
                free_vram_delay_secs: 5,
            },
            QualityPreset::Balanced | QualityPreset::Custom => Self {
                preset,
                match_monitor_resolution: true,
                fbo_scale: 1.0,
                effect_scale: 0.75,
                max_texture_dim: 2048,
                mipmaps: true,
                fps_cap: 60,
                hdr_fp16: false,
                bloom_tier: 1,
                particle_density: 0.75,
                free_vram_on_fullscreen: true,
                free_vram_delay_secs: 10,
            },
            QualityPreset::High => Self {
                preset,
                match_monitor_resolution: true,
                fbo_scale: 1.0,
                effect_scale: 1.0,
                max_texture_dim: 4096,
                mipmaps: true,
                fps_cap: 0,
                hdr_fp16: true,
                bloom_tier: 1,
                particle_density: 1.0,
                free_vram_on_fullscreen: false,
                free_vram_delay_secs: 15,
            },
            QualityPreset::Ultra => Self {
                preset,
                match_monitor_resolution: false,
                fbo_scale: 1.0,
                effect_scale: 1.0,
                max_texture_dim: 8192,
                mipmaps: true,
                fps_cap: 0,
                hdr_fp16: true,
                bloom_tier: 2,
                particle_density: 1.0,
                free_vram_on_fullscreen: false,
                free_vram_delay_secs: 15,
            },
        }
    }

    pub fn sanitized(mut self) -> Self {
        if self.preset != QualityPreset::Custom {
            let base = Self::from_preset(self.preset);
            self.match_monitor_resolution = base.match_monitor_resolution;
            self.fbo_scale = base.fbo_scale;
            self.effect_scale = base.effect_scale;
            self.max_texture_dim = base.max_texture_dim;
            self.mipmaps = base.mipmaps;
            self.fps_cap = base.fps_cap;
            self.hdr_fp16 = base.hdr_fp16;
            self.bloom_tier = base.bloom_tier;
            self.particle_density = base.particle_density;
            self.free_vram_delay_secs = self.free_vram_delay_secs.clamp(1, 300);
            return self;
        }
        self.fbo_scale = if self.fbo_scale.is_finite() {
            self.fbo_scale.clamp(0.5, 1.0)
        } else {
            1.0
        };
        self.effect_scale = if self.effect_scale.is_finite() {
            self.effect_scale.clamp(0.5, 1.0)
        } else {
            0.75
        };
        self.max_texture_dim = self.max_texture_dim.clamp(512, 8192);
        self.fps_cap = self.fps_cap.min(360);
        self.bloom_tier = self.bloom_tier.min(2);
        self.particle_density = if self.particle_density.is_finite() {
            self.particle_density.clamp(0.1, 1.0)
        } else {
            0.75
        };
        self.free_vram_delay_secs = self.free_vram_delay_secs.clamp(1, 300);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "kebab-case")]
pub enum ScenePropertyValue {
    Float(f32),
    Bool(bool),
    Color([f32; 3]),
    String(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum WallpaperSpec {
    Procedural {
        preset: ProceduralPreset,
        #[serde(default = "default_speed")]
        speed: f32,
        #[serde(default = "default_true")]
        parallax: bool,
        #[serde(default = "default_intensity")]
        intensity: f32,
        #[serde(default = "default_primary_color")]
        primary_color: [f32; 3],
        #[serde(default = "default_accent_color")]
        accent_color: [f32; 3],
    },
    Video {
        path: PathBuf,
        #[serde(default)]
        fit: VideoFitMode,
        #[serde(default = "default_align")]
        align_x: f32,
        #[serde(default = "default_align")]
        align_y: f32,
        #[serde(default = "default_speed")]
        speed: f32,
        #[serde(default = "default_true")]
        muted: bool,
        #[serde(default = "default_volume")]
        volume: f32,
    },
    Scene {
        path: PathBuf,
        #[serde(default)]
        fit: VideoFitMode,
        #[serde(default = "default_align")]
        align_x: f32,
        #[serde(default = "default_align")]
        align_y: f32,
        #[serde(default)]
        properties: BTreeMap<String, ScenePropertyValue>,
        #[serde(default)]
        muted: bool,
        #[serde(default = "default_scene_volume")]
        volume: f32,
    },
    Web {
        /// Wallpaper root directory served over a sandboxed loopback 127.0.0.1 HTTP server.
        path: PathBuf,
        /// Entry HTML file relative to `path` (or absolute path within `path`), e.g. `index.html`.
        #[serde(default = "default_web_entry")]
        entry_html: PathBuf,
        #[serde(default)]
        fit: VideoFitMode,
        #[serde(default)]
        properties: BTreeMap<String, ScenePropertyValue>,
        #[serde(default)]
        muted: bool,
        #[serde(default = "default_scene_volume")]
        volume: f32,
    },
}

fn default_speed() -> f32 {
    1.0
}

fn default_align() -> f32 {
    0.5
}

fn default_true() -> bool {
    true
}

fn default_intensity() -> f32 {
    1.0
}

fn default_volume() -> f32 {
    0.7
}

fn default_scene_volume() -> f32 {
    1.0
}

fn default_web_entry() -> PathBuf {
    PathBuf::from("index.html")
}

fn default_primary_color() -> [f32; 3] {
    [0.14, 0.36, 0.78]
}

fn default_accent_color() -> [f32; 3] {
    [0.95, 0.62, 0.18]
}

impl Default for WallpaperSpec {
    fn default() -> Self {
        Self::Procedural {
            preset: ProceduralPreset::StainedGlass,
            speed: default_speed(),
            parallax: true,
            intensity: default_intensity(),
            primary_color: default_primary_color(),
            accent_color: default_accent_color(),
        }
    }
}

impl WallpaperSpec {
    pub fn needs_pointer(&self) -> bool {
        match self {
            Self::Procedural { parallax, .. } => *parallax,
            Self::Video { .. } => false,
            Self::Scene { .. } => true,
            Self::Web { .. } => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OutputAssignment {
    pub wallpaper: WallpaperSpec,
    /// Internal GPU render scale in 0.25..=1.0, upscaled to native logical size via wp_viewporter.
    pub render_scale: f32,
    /// 0 = native VSync pacing via wl_surface.frame (or global quality fps_cap).
    pub fps_limit: u16,
    /// Optional normalized `[x0, y0, x1, y1]` slice for multi-monitor span mode.
    #[serde(default)]
    pub span_region: Option<[f32; 4]>,
    /// Optional per-output quality preset override (`None` inherits global `ActiveConfig::quality`).
    #[serde(default)]
    pub quality_override: Option<QualityPreset>,
}

impl Default for OutputAssignment {
    fn default() -> Self {
        Self {
            wallpaper: WallpaperSpec::default(),
            render_scale: 1.0,
            fps_limit: 0,
            span_region: None,
            quality_override: None,
        }
    }
}

impl OutputAssignment {
    pub fn sanitized(mut self) -> Self {
        self.render_scale = self.render_scale.clamp(0.25, 1.0);
        if let Some(ref mut r) = self.span_region {
            for v in r.iter_mut() {
                *v = if v.is_finite() {
                    v.clamp(0.0, 1.0)
                } else {
                    0.0
                };
            }
        }
        if self.quality_override == Some(QualityPreset::Custom) {
            self.quality_override = None;
        }
        match &mut self.wallpaper {
            WallpaperSpec::Procedural {
                speed, intensity, ..
            } => {
                *speed = speed.clamp(0.0, 5.0);
                *intensity = intensity.clamp(0.1, 3.0);
            }
            WallpaperSpec::Video {
                align_x,
                align_y,
                speed,
                volume,
                ..
            } => {
                *align_x = if align_x.is_finite() {
                    align_x.clamp(0.0, 1.0)
                } else {
                    0.5
                };
                *align_y = if align_y.is_finite() {
                    align_y.clamp(0.0, 1.0)
                } else {
                    0.5
                };
                *speed = speed.clamp(0.1, 4.0);
                *volume = volume.clamp(0.0, 1.0);
            }
            WallpaperSpec::Scene {
                align_x,
                align_y,
                volume,
                ..
            } => {
                *align_x = if align_x.is_finite() {
                    align_x.clamp(0.0, 1.0)
                } else {
                    0.5
                };
                *align_y = if align_y.is_finite() {
                    align_y.clamp(0.0, 1.0)
                } else {
                    0.5
                };
                *volume = volume.clamp(0.0, 1.0);
            }
            WallpaperSpec::Web {
                entry_html, volume, ..
            } => {
                *volume = volume.clamp(0.0, 1.0);
                if entry_html.as_os_str().is_empty() {
                    *entry_html = default_web_entry();
                }
            }
        }
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "target", content = "name", rename_all = "kebab-case")]
pub enum OutputTarget {
    All,
    Output(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutputStatus {
    pub name: String,
    pub description: String,
    pub logical_size: [u32; 2],
    pub physical_size: [u32; 2],
    pub scale_factor: f64,
    pub refresh_hz: f32,
    pub policy: OutputPowerPolicy,
    pub assignment: OutputAssignment,
    pub cursor_tracking_mode: CursorTrackingMode,
    pub estimated_fps: f32,
    #[serde(default)]
    pub video_backend: Option<String>,
    #[serde(default)]
    pub presentation_path: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DaemonStatus {
    pub pid: u32,
    pub compositor: String,
    pub session_locked: bool,
    pub system_suspending: bool,
    pub global_paused_override: Option<bool>,
    pub rules: PauseRules,
    #[serde(default)]
    pub quality: QualityConfig,
    #[serde(default)]
    pub matugen: MatugenConfig,
    #[serde(default)]
    pub matugen_status: MatugenRuntimeStatus,
    #[serde(default)]
    pub transition: TransitionConfig,
    pub outputs: Vec<OutputStatus>,
    #[serde(default)]
    pub playlists: PlaylistRuntimeStatus,
}

/// Parses a `#RRGGBB` or `RRGGBB` hex string into normalized `[0.0..=1.0; 3]` RGB.
pub fn parse_hex_rgb(input: &str) -> Result<[f32; 3], String> {
    let hex = input.trim().strip_prefix('#').unwrap_or(input.trim());
    if hex.len() != 6 {
        return Err(format!(
            "expected 6-digit hex color (#RRGGBB), got '{input}'"
        ));
    }
    let r = u8::from_str_radix(&hex[0..2], 16).map_err(|e| e.to_string())?;
    let g = u8::from_str_radix(&hex[2..4], 16).map_err(|e| e.to_string())?;
    let b = u8::from_str_radix(&hex[4..6], 16).map_err(|e| e.to_string())?;
    Ok([r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_rgb_roundtrip() {
        let rgb = parse_hex_rgb("#ff8000").expect("valid hex");
        assert!((rgb[0] - 1.0).abs() < 1e-4);
        assert!((rgb[1] - 128.0 / 255.0).abs() < 1e-4);
        assert!((rgb[2] - 0.0).abs() < 1e-4);
        assert!(parse_hex_rgb("zzz").is_err());
    }

    #[test]
    fn preset_from_str() {
        assert_eq!(
            "stained-glass".parse::<ProceduralPreset>().unwrap(),
            ProceduralPreset::StainedGlass
        );
        assert_eq!(
            "aurora".parse::<ProceduralPreset>().unwrap(),
            ProceduralPreset::FluidAurora
        );
        assert_eq!(
            "minimal-gradient".parse::<ProceduralPreset>().unwrap(),
            ProceduralPreset::MinimalGradient
        );
    }

    #[test]
    fn web_spec_serde_defaults_and_sanitize() {
        let json = r#"{"kind":"web","path":"/tmp/demo-web"}"#;
        let parsed: WallpaperSpec = serde_json::from_str(json).expect("deserialize web spec");
        match &parsed {
            WallpaperSpec::Web {
                path,
                entry_html,
                fit,
                properties,
                muted,
                volume,
            } => {
                assert_eq!(path, &PathBuf::from("/tmp/demo-web"));
                assert_eq!(entry_html, &PathBuf::from("index.html"));
                assert_eq!(*fit, VideoFitMode::Cover);
                assert!(properties.is_empty());
                assert!(!muted);
                assert!((*volume - 1.0).abs() < 1e-5);
            }
            other => panic!("expected Web spec, got {other:?}"),
        }

        let assignment = OutputAssignment {
            wallpaper: WallpaperSpec::Web {
                path: PathBuf::from("/tmp/demo-web"),
                entry_html: PathBuf::new(),
                fit: VideoFitMode::Contain,
                properties: BTreeMap::new(),
                muted: false,
                volume: 2.5,
            },
            render_scale: 1.5,
            fps_limit: 0,
            span_region: None,
            quality_override: Some(QualityPreset::Custom),
        }
        .sanitized();

        assert!((assignment.render_scale - 1.0).abs() < 1e-5);
        assert_eq!(assignment.quality_override, None);
        match assignment.wallpaper {
            WallpaperSpec::Web {
                entry_html, volume, ..
            } => {
                assert_eq!(entry_html, PathBuf::from("index.html"));
                assert!((volume - 1.0).abs() < 1e-5);
            }
            other => panic!("expected Web spec, got {other:?}"),
        }
    }

    #[test]
    fn video_and_scene_align_defaults_and_clamps() {
        let legacy_scene: WallpaperSpec =
            serde_json::from_str(r#"{"kind":"scene","path":"/tmp/scene"}"#)
                .expect("legacy scene spec without align should deserialize");
        match legacy_scene {
            WallpaperSpec::Scene {
                align_x, align_y, ..
            } => {
                assert!((align_x - 0.5).abs() < 1e-5);
                assert!((align_y - 0.5).abs() < 1e-5);
            }
            other => panic!("expected Scene spec, got {other:?}"),
        }

        let clamped = OutputAssignment {
            wallpaper: WallpaperSpec::Video {
                path: PathBuf::from("/tmp/v.mp4"),
                fit: VideoFitMode::Cover,
                align_x: f32::NAN,
                align_y: 2.5,
                speed: 1.0,
                muted: true,
                volume: 0.7,
            },
            render_scale: 1.0,
            fps_limit: 0,
            span_region: None,
            quality_override: None,
        }
        .sanitized();
        match clamped.wallpaper {
            WallpaperSpec::Video {
                align_x, align_y, ..
            } => {
                assert!((align_x - 0.5).abs() < 1e-5);
                assert!((align_y - 1.0).abs() < 1e-5);
            }
            other => panic!("expected Video spec, got {other:?}"),
        }
    }

    #[test]
    fn pause_rules_toml_is_backwards_compatible() {
        let legacy = r#"
pause_on_fullscreen = true
pause_on_maximize = false
throttle_occupied_fps = 15
hyprland_background_parallax = true
"#;
        let parsed: PauseRules = toml::from_str(legacy).expect("legacy PauseRules TOML");
        assert!(parsed.pause_on_fullscreen);
        assert!(!parsed.pause_on_maximize);
        assert_eq!(parsed.throttle_occupied_fps, 15);
        assert!(!parsed.pause_on_audio);
        assert!(!parsed.pause_on_battery);
        assert_eq!(parsed.idle_timeout_secs, 0);
    }

    #[test]
    fn quality_preset_parse_and_sanitize() {
        assert_eq!("low".parse::<QualityPreset>().unwrap(), QualityPreset::Eco);
        assert_eq!(
            "medium".parse::<QualityPreset>().unwrap(),
            QualityPreset::Balanced
        );
        assert_eq!(
            "native".parse::<QualityPreset>().unwrap(),
            QualityPreset::Ultra
        );

        let custom = QualityConfig {
            preset: QualityPreset::Custom,
            fbo_scale: 2.0,
            effect_scale: f32::NAN,
            max_texture_dim: 128,
            fps_cap: 999,
            bloom_tier: 9,
            particle_density: -1.0,
            free_vram_delay_secs: 0,
            ..QualityConfig::default()
        }
        .sanitized();
        assert!((custom.fbo_scale - 1.0).abs() < 1e-5);
        assert!((custom.effect_scale - 0.75).abs() < 1e-5);
        assert_eq!(custom.max_texture_dim, 512);
        assert_eq!(custom.fps_cap, 360);
        assert_eq!(custom.bloom_tier, 2);
        assert!((custom.particle_density - 0.1).abs() < 1e-5);
        assert_eq!(custom.free_vram_delay_secs, 1);

        let eco = QualityConfig {
            preset: QualityPreset::Eco,
            free_vram_on_fullscreen: false,
            free_vram_delay_secs: 20,
            ..QualityConfig::from_preset(QualityPreset::Ultra)
        }
        .sanitized();
        assert_eq!(eco.max_texture_dim, 1024);
        assert_eq!(eco.fps_cap, 30);
        assert!(!eco.free_vram_on_fullscreen);
        assert_eq!(eco.free_vram_delay_secs, 20);
    }
}
