use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MatugenMode {
    #[default]
    Dark,
    Light,
    Smart,
}

impl MatugenMode {
    pub const ALL: [Self; 3] = [Self::Dark, Self::Light, Self::Smart];

    pub fn as_cli_arg(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
            Self::Smart => "smart",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Dark => "Dark",
            Self::Light => "Light",
            Self::Smart => "Smart",
        }
    }
}

impl fmt::Display for MatugenMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_cli_arg())
    }
}

impl FromStr for MatugenMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "dark" => Ok(Self::Dark),
            "light" => Ok(Self::Light),
            "smart" | "auto" => Ok(Self::Smart),
            other => Err(format!(
                "unknown matugen mode '{other}' (expected: dark, light, smart)"
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MatugenScheme {
    #[default]
    TonalSpot,
    Vibrant,
    Expressive,
    Fidelity,
    Content,
    Neutral,
    Monochrome,
    Rainbow,
    FruitSalad,
    Smart,
}

impl MatugenScheme {
    pub const ALL: [Self; 10] = [
        Self::TonalSpot,
        Self::Vibrant,
        Self::Expressive,
        Self::Fidelity,
        Self::Content,
        Self::Neutral,
        Self::Monochrome,
        Self::Rainbow,
        Self::FruitSalad,
        Self::Smart,
    ];

    pub fn as_cli_arg(self) -> &'static str {
        match self {
            Self::TonalSpot => "scheme-tonal-spot",
            Self::Vibrant => "scheme-vibrant",
            Self::Expressive => "scheme-expressive",
            Self::Fidelity => "scheme-fidelity",
            Self::Content => "scheme-content",
            Self::Neutral => "scheme-neutral",
            Self::Monochrome => "scheme-monochrome",
            Self::Rainbow => "scheme-rainbow",
            Self::FruitSalad => "scheme-fruit-salad",
            Self::Smart => "scheme-smart",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::TonalSpot => "Tonal Spot",
            Self::Vibrant => "Vibrant",
            Self::Expressive => "Expressive",
            Self::Fidelity => "Fidelity",
            Self::Content => "Content",
            Self::Neutral => "Neutral",
            Self::Monochrome => "Monochrome",
            Self::Rainbow => "Rainbow",
            Self::FruitSalad => "Fruit Salad",
            Self::Smart => "Smart",
        }
    }
}

impl fmt::Display for MatugenScheme {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_cli_arg())
    }
}

impl FromStr for MatugenScheme {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let normalized = s.trim().to_ascii_lowercase();
        let trimmed = normalized
            .strip_prefix("scheme-")
            .or_else(|| normalized.strip_prefix("scheme_"))
            .unwrap_or(&normalized);
        match trimmed {
            "tonal-spot" | "tonal_spot" | "tonalspot" => Ok(Self::TonalSpot),
            "vibrant" => Ok(Self::Vibrant),
            "expressive" => Ok(Self::Expressive),
            "fidelity" => Ok(Self::Fidelity),
            "content" => Ok(Self::Content),
            "neutral" => Ok(Self::Neutral),
            "monochrome" | "mono" => Ok(Self::Monochrome),
            "rainbow" => Ok(Self::Rainbow),
            "fruit-salad" | "fruit_salad" | "fruitsalad" => Ok(Self::FruitSalad),
            "smart" => Ok(Self::Smart),
            other => Err(format!(
                "unknown matugen scheme '{other}' (expected: scheme-tonal-spot, scheme-vibrant, scheme-expressive, scheme-fidelity, scheme-content, scheme-neutral, scheme-monochrome, scheme-rainbow, scheme-fruit-salad, scheme-smart)"
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MatugenSource {
    /// Prefer preview image (or frame 0 of GIF/video), falling back to `matugen color hex`.
    #[default]
    Auto,
    /// Use preview image or extracted frame 0 only (skip if unavailable).
    Preview,
    /// Always invoke `matugen color hex` using dominant / scheme / primary wallpaper color.
    Color,
}

impl MatugenSource {
    pub const ALL: [Self; 3] = [Self::Auto, Self::Preview, Self::Color];

    pub fn as_cli_arg(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Preview => "preview",
            Self::Color => "color",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Preview => "Preview",
            Self::Color => "Color",
        }
    }
}

impl fmt::Display for MatugenSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_cli_arg())
    }
}

impl FromStr for MatugenSource {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "preview" | "image" => Ok(Self::Preview),
            "color" | "hex" => Ok(Self::Color),
            other => Err(format!(
                "unknown matugen source '{other}' (expected: auto, preview, color)"
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MatugenConfig {
    /// Enable automatic Matugen execution when wallpapers change.
    pub enabled: bool,
    /// Light / dark / smart palette mode (`-m`).
    pub mode: MatugenMode,
    /// Material You color scheme type (`-t`).
    pub scheme: MatugenScheme,
    /// Contrast adjustment passed via `--contrast` (`-1.0..=1.0`, `0.0` = standard).
    pub contrast: f32,
    /// Strategy used to derive Matugen input from the active wallpaper.
    pub source: MatugenSource,
    /// Optional output name (e.g. `"DP-3"`) to track exclusively. `None` = auto / last changed.
    pub source_output: Option<String>,
    /// Optional explicit path to the `matugen` binary (overrides PATH lookup).
    pub binary: Option<PathBuf>,
    /// Optional explicit path to a custom Matugen config file (`-c`).
    pub config_path: Option<PathBuf>,
    /// Automatic source color index (`0..=4`) passed via `--source-color-index` when supported
    /// by Matugen v3.1+/v4.x to guarantee non-interactive headless execution.
    pub source_color_index: u8,
    /// Additional raw CLI arguments forwarded to `matugen`.
    pub extra_args: Vec<String>,
    /// Optional shell hook command executed via `sh -c` after wallpaper changes with
    /// `VITRAIL_OUTPUT`, `VITRAIL_WALLPAPER_ID`, `VITRAIL_WALLPAPER_TYPE`, `VITRAIL_IMAGE_PATH`,
    /// and `VITRAIL_COLOR_HEX` environment variables.
    pub on_change_command: Option<String>,
}

impl Default for MatugenConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            mode: MatugenMode::Dark,
            scheme: MatugenScheme::TonalSpot,
            contrast: 0.0,
            source: MatugenSource::Auto,
            source_output: None,
            binary: None,
            config_path: None,
            source_color_index: 0,
            extra_args: Vec::new(),
            on_change_command: None,
        }
    }
}

impl MatugenConfig {
    pub fn sanitized(mut self) -> Self {
        self.contrast = if self.contrast.is_finite() {
            (self.contrast.clamp(-1.0, 1.0) * 100.0).round() / 100.0
        } else {
            0.0
        };
        self.source_color_index = self.source_color_index.min(4);
        self.source_output = self
            .source_output
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        self.binary = self.binary.filter(|p| !p.as_os_str().is_empty());
        self.config_path = self.config_path.filter(|p| !p.as_os_str().is_empty());
        self.extra_args.retain(|arg| !arg.trim().is_empty());
        self.on_change_command = self
            .on_change_command
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MatugenRuntimeStatus {
    pub binary_found: bool,
    pub resolved_binary: Option<String>,
    pub running: bool,
    pub last_run_unix_ms: Option<u64>,
    pub last_output: Option<String>,
    pub last_wallpaper_id: Option<String>,
    pub last_source: Option<String>,
    pub last_ok: Option<bool>,
    pub last_error: Option<String>,
    pub run_count: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matugen_enums_parse_and_display() {
        assert_eq!("dark".parse::<MatugenMode>().unwrap(), MatugenMode::Dark);
        assert_eq!("auto".parse::<MatugenMode>().unwrap(), MatugenMode::Smart);
        assert_eq!(
            "tonal-spot".parse::<MatugenScheme>().unwrap(),
            MatugenScheme::TonalSpot
        );
        assert_eq!(
            "scheme-fruit-salad".parse::<MatugenScheme>().unwrap(),
            MatugenScheme::FruitSalad
        );
        assert_eq!(MatugenScheme::Vibrant.as_cli_arg(), "scheme-vibrant");
        assert_eq!(
            "image".parse::<MatugenSource>().unwrap(),
            MatugenSource::Preview
        );
        assert_eq!(
            "hex".parse::<MatugenSource>().unwrap(),
            MatugenSource::Color
        );
    }

    #[test]
    fn matugen_config_sanitizes_bounds_and_blanks() {
        let cfg = MatugenConfig {
            enabled: true,
            mode: MatugenMode::Light,
            scheme: MatugenScheme::Vibrant,
            contrast: 3.5,
            source: MatugenSource::Auto,
            source_output: Some("  ".into()),
            binary: Some(PathBuf::new()),
            config_path: Some(PathBuf::from("/tmp/matugen.toml")),
            source_color_index: 9,
            extra_args: vec!["--quiet".into(), "   ".into()],
            on_change_command: Some("  echo ok  ".into()),
        }
        .sanitized();

        assert!((cfg.contrast - 1.0).abs() < 1e-5);
        assert_eq!(cfg.source_color_index, 4);
        assert_eq!(cfg.source_output, None);
        assert_eq!(cfg.binary, None);
        assert_eq!(cfg.config_path, Some(PathBuf::from("/tmp/matugen.toml")));
        assert_eq!(cfg.extra_args, vec!["--quiet".to_string()]);
        assert_eq!(cfg.on_change_command.as_deref(), Some("echo ok"));
    }
}
