use crate::{OutputAssignment, VideoFitMode};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

pub const MIN_PLAYLIST_INTERVAL_SECS: u64 = 10;
pub const DEFAULT_PLAYLIST_INTERVAL_SECS: u64 = 900;

fn default_true() -> bool {
    true
}

fn default_interval_secs() -> u64 {
    DEFAULT_PLAYLIST_INTERVAL_SECS
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlaylistOrder {
    #[default]
    Sequential,
    Shuffle,
}

impl PlaylistOrder {
    pub fn label(self) -> &'static str {
        match self {
            Self::Sequential => "Sequential",
            Self::Shuffle => "Shuffle",
        }
    }
}

impl fmt::Display for PlaylistOrder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sequential => f.write_str("sequential"),
            Self::Shuffle => f.write_str("shuffle"),
        }
    }
}

impl FromStr for PlaylistOrder {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "sequential" | "seq" | "ordered" => Ok(Self::Sequential),
            "shuffle" | "random" => Ok(Self::Shuffle),
            other => Err(format!(
                "unknown playlist order '{other}' (expected sequential|shuffle)"
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TimeOfDaySlot {
    pub hour: u8,
    pub minute: u8,
    pub entry_index: usize,
}

impl Default for TimeOfDaySlot {
    fn default() -> Self {
        Self {
            hour: 8,
            minute: 0,
            entry_index: 0,
        }
    }
}

impl TimeOfDaySlot {
    pub fn sanitized(mut self) -> Self {
        self.hour = self.hour.min(23);
        self.minute = self.minute.min(59);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum PlaylistTrigger {
    Timer {
        #[serde(default = "default_interval_secs")]
        interval_secs: u64,
    },
    OnLogin,
    TimeOfDay {
        #[serde(default)]
        slots: Vec<TimeOfDaySlot>,
    },
}

impl Default for PlaylistTrigger {
    fn default() -> Self {
        Self::Timer {
            interval_secs: DEFAULT_PLAYLIST_INTERVAL_SECS,
        }
    }
}

impl PlaylistTrigger {
    pub fn sanitized(self) -> Self {
        match self {
            Self::Timer { interval_secs } => Self::Timer {
                interval_secs: interval_secs.max(MIN_PLAYLIST_INTERVAL_SECS),
            },
            Self::OnLogin => Self::OnLogin,
            Self::TimeOfDay { slots } => Self::TimeOfDay {
                slots: slots.into_iter().map(TimeOfDaySlot::sanitized).collect(),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PlaylistFilterRule {
    pub any_tags: Vec<String>,
    pub required_tags: Vec<String>,
    pub excluded_tags: Vec<String>,
    pub orientations: Vec<String>,
    pub favorites_only: bool,
    pub wallpaper_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlaylistItem {
    pub id: String,
    pub title: String,
    pub assignment: OutputAssignment,
}

impl PlaylistItem {
    pub fn sanitized(mut self) -> Self {
        self.assignment = self.assignment.sanitized();
        self
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OutputPlaylist {
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub paused: bool,
    pub order: PlaylistOrder,
    pub trigger: PlaylistTrigger,
    pub sync_group: Option<String>,
    pub fit_override: Option<VideoFitMode>,
    pub rule: Option<PlaylistFilterRule>,
    pub items: Vec<PlaylistItem>,
}

impl Default for OutputPlaylist {
    fn default() -> Self {
        Self {
            name: "Default Playlist".to_string(),
            enabled: false,
            paused: false,
            order: PlaylistOrder::Sequential,
            trigger: PlaylistTrigger::default(),
            sync_group: None,
            fit_override: None,
            rule: None,
            items: Vec::new(),
        }
    }
}

impl OutputPlaylist {
    pub fn sanitized(mut self) -> Self {
        if self.name.trim().is_empty() {
            self.name = "Default Playlist".to_string();
        }
        self.trigger = self.trigger.sanitized();
        self.sync_group = self
            .sync_group
            .map(|g| g.trim().to_string())
            .filter(|g| !g.is_empty());
        self.items = self
            .items
            .into_iter()
            .map(PlaylistItem::sanitized)
            .collect();
        self
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlaylistConfig {
    #[serde(default = "default_interval_secs")]
    pub sync_interval_secs: u64,
    pub per_output: BTreeMap<String, OutputPlaylist>,
}

impl Default for PlaylistConfig {
    fn default() -> Self {
        Self {
            sync_interval_secs: DEFAULT_PLAYLIST_INTERVAL_SECS,
            per_output: BTreeMap::new(),
        }
    }
}

impl PlaylistConfig {
    pub fn sanitized(mut self) -> Self {
        self.sync_interval_secs = self.sync_interval_secs.max(MIN_PLAYLIST_INTERVAL_SECS);
        self.per_output = self
            .per_output
            .into_iter()
            .map(|(k, v)| (k, v.sanitized()))
            .collect();
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputPlaylistStatus {
    pub output: String,
    pub name: String,
    pub enabled: bool,
    pub paused: bool,
    pub order: PlaylistOrder,
    pub sync_group: Option<String>,
    pub current_index: usize,
    pub total_items: usize,
    pub current_title: Option<String>,
    pub next_change_in_secs: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PlaylistRuntimeStatus {
    pub outputs: Vec<OutputPlaylistStatus>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playlist_config_sanitizes_and_roundtrips() {
        let mut cfg = PlaylistConfig {
            sync_interval_secs: 2,
            per_output: BTreeMap::new(),
        };
        cfg.per_output.insert(
            "DP-2".to_string(),
            OutputPlaylist {
                name: "  ".to_string(),
                enabled: true,
                paused: false,
                order: PlaylistOrder::Shuffle,
                trigger: PlaylistTrigger::Timer { interval_secs: 1 },
                sync_group: Some("  ".to_string()),
                fit_override: Some(VideoFitMode::Cover),
                rule: Some(PlaylistFilterRule {
                    any_tags: vec!["3440x1440".to_string(), "4K".to_string()],
                    ..Default::default()
                }),
                items: vec![PlaylistItem {
                    id: "steam:1".to_string(),
                    title: "Test".to_string(),
                    assignment: OutputAssignment::default(),
                }],
            },
        );

        let sanitized = cfg.sanitized();
        assert_eq!(sanitized.sync_interval_secs, MIN_PLAYLIST_INTERVAL_SECS);
        let dp2 = &sanitized.per_output["DP-2"];
        assert_eq!(dp2.name, "Default Playlist");
        assert_eq!(dp2.sync_group, None);
        assert_eq!(
            dp2.trigger,
            PlaylistTrigger::Timer {
                interval_secs: MIN_PLAYLIST_INTERVAL_SECS
            }
        );

        let toml_str = toml::to_string_pretty(&sanitized).expect("toml serialize");
        let parsed: PlaylistConfig = toml::from_str(&toml_str).expect("toml parse");
        assert_eq!(sanitized, parsed);
    }
}
