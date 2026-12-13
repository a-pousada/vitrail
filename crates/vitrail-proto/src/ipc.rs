use crate::{
    DaemonStatus, MatugenConfig, OutputAssignment, OutputTarget, PauseRules, PlaylistConfig,
    PropertyPreset, QualityConfig, SetOutputPrefsOptions, TransitionConfig, TransitionOverride,
    WallpaperPrefs, WallpaperPrefsPatch, WallpaperPrefsResetScope,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;
use thiserror::Error;

pub const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum IpcError {
    #[error("IPC I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("IPC JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("IPC frame size {0} exceeds maximum {MAX_FRAME_BYTES}")]
    FrameTooLarge(usize),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "kebab-case")]
pub enum Request {
    Ping,
    GetStatus,
    SetOutput {
        target: OutputTarget,
        assignment: OutputAssignment,
        #[serde(default)]
        transition: Option<TransitionOverride>,
        #[serde(default)]
        prefs: SetOutputPrefsOptions,
    },
    GetWallpaperPrefs {
        key: String,
    },
    GetAllWallpaperPrefs,
    SetWallpaperPrefs {
        key: String,
        patch: WallpaperPrefsPatch,
    },
    ResetWallpaperPrefs {
        key: String,
        #[serde(default)]
        scope: WallpaperPrefsResetScope,
    },
    SavePropertyPreset {
        key: String,
        preset: PropertyPreset,
    },
    DeletePropertyPreset {
        key: String,
        name: String,
    },
    ClearOutput {
        target: OutputTarget,
    },
    SetRules {
        rules: PauseRules,
    },
    SetQuality {
        quality: QualityConfig,
    },
    SetMatugen {
        matugen: MatugenConfig,
    },
    TriggerMatugen {
        #[serde(default)]
        output: Option<String>,
        #[serde(default)]
        force: bool,
    },
    GetTransitionConfig,
    SetTransitionConfig {
        transition: TransitionConfig,
    },
    PreviewTransition {
        target: OutputTarget,
        #[serde(default)]
        transition: Option<TransitionConfig>,
    },
    SetGlobalOverride {
        paused: Option<bool>,
    },
    SetPlaylists {
        playlists: PlaylistConfig,
    },
    PlaylistNext {
        target: OutputTarget,
    },
    PlaylistPrev {
        target: OutputTarget,
    },
    PlaylistSetPaused {
        target: OutputTarget,
        paused: bool,
    },
    ReloadConfig,
    SubscribeEvents,
    Shutdown,
}

#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "kebab-case")]
pub enum DaemonEvent {
    StatusUpdated(DaemonStatus),
    WallpaperPrefsUpdated {
        key: String,
        prefs: Option<WallpaperPrefs>,
    },
}

#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "resp", rename_all = "kebab-case")]
pub enum Response {
    Pong,
    Status(DaemonStatus),
    TransitionConfig(TransitionConfig),
    WallpaperPrefs {
        key: String,
        prefs: Option<WallpaperPrefs>,
    },
    AllWallpaperPrefs(BTreeMap<String, WallpaperPrefs>),
    Ack,
    Error {
        message: String,
    },
    Event(DaemonEvent),
}

pub fn default_socket_path() -> PathBuf {
    let runtime_dir = std::env::var("XDG_RUNTIME_DIR").ok();
    #[cfg(unix)]
    let uid = {
        // SAFETY: `geteuid` is always safe to call and has no preconditions.
        unsafe { libc::geteuid() }
    };
    #[cfg(not(unix))]
    let uid = 0u32;

    socket_path_from_runtime_dir(runtime_dir.as_deref(), uid)
}

fn socket_path_from_runtime_dir(runtime_dir: Option<&str>, uid: u32) -> PathBuf {
    if let Some(dir) = runtime_dir
        && !dir.is_empty()
    {
        return PathBuf::from(dir).join("vitrail").join("daemon.sock");
    }
    PathBuf::from(format!("/tmp/vitrail-{uid}")).join("daemon.sock")
}

pub fn write_frame<W: Write, T: Serialize>(writer: &mut W, value: &T) -> Result<(), IpcError> {
    let payload = serde_json::to_vec(value)?;
    if payload.len() > MAX_FRAME_BYTES {
        return Err(IpcError::FrameTooLarge(payload.len()));
    }
    let len = payload.len() as u32;
    writer.write_all(&len.to_le_bytes())?;
    writer.write_all(&payload)?;
    writer.flush()?;
    Ok(())
}

pub fn read_frame<R: Read, T: for<'de> Deserialize<'de>>(reader: &mut R) -> Result<T, IpcError> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf)?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len > MAX_FRAME_BYTES {
        return Err(IpcError::FrameTooLarge(len));
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload)?;
    let value = serde_json::from_slice(&payload)?;
    Ok(value)
}

pub fn send_request(socket_path: &Path, request: &Request) -> Result<Response, IpcError> {
    let mut stream = UnixStream::connect(socket_path)?;
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    write_frame(&mut stream, request)?;
    read_frame(&mut stream)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn frame_roundtrip() {
        let req = Request::SetRules {
            rules: PauseRules {
                pause_on_fullscreen: true,
                pause_on_maximize: false,
                throttle_occupied_fps: 15,
                hyprland_background_parallax: true,
                ..PauseRules::default()
            },
        };
        let mut buf = Vec::new();
        write_frame(&mut buf, &req).expect("write");
        let mut cursor = Cursor::new(buf);
        let decoded: Request = read_frame(&mut cursor).expect("read");
        assert_eq!(req, decoded);

        let q_req = Request::SetQuality {
            quality: QualityConfig::from_preset(crate::QualityPreset::Eco),
        };
        let mut q_buf = Vec::new();
        write_frame(&mut q_buf, &q_req).expect("write quality");
        let mut q_cur = Cursor::new(q_buf);
        let q_dec: Request = read_frame(&mut q_cur).expect("read quality");
        assert_eq!(q_req, q_dec);
    }

    #[test]
    fn rejects_oversized_frame() {
        let huge_len = (MAX_FRAME_BYTES as u32) + 1;
        let mut cursor = Cursor::new(huge_len.to_le_bytes().to_vec());
        let err = read_frame::<_, Request>(&mut cursor).unwrap_err();
        assert!(matches!(err, IpcError::FrameTooLarge(_)));
    }

    #[test]
    fn set_playlists_frame_roundtrip() {
        let req = Request::SetPlaylists {
            playlists: PlaylistConfig::default(),
        };
        let mut buf = Vec::new();
        write_frame(&mut buf, &req).expect("write");
        let mut cursor = Cursor::new(buf);
        let decoded: Request = read_frame(&mut cursor).expect("read");
        assert_eq!(req, decoded);
    }

    #[test]
    fn socket_path_uses_uid_scoped_fallback_without_xdg_runtime_dir() {
        assert_eq!(
            socket_path_from_runtime_dir(Some("/run/user/1000"), 1000),
            PathBuf::from("/run/user/1000/vitrail/daemon.sock")
        );
        assert_eq!(
            socket_path_from_runtime_dir(None, 1000),
            PathBuf::from("/tmp/vitrail-1000/daemon.sock")
        );
        assert_eq!(
            socket_path_from_runtime_dir(Some(""), 1000),
            PathBuf::from("/tmp/vitrail-1000/daemon.sock")
        );
    }
}
