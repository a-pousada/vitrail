use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tracing::{debug, info, warn};
use vitrail_proto::{ScenePropertyValue, VideoFitMode, WallpaperSpec};
use vitrail_render::AudioSpectrumFrame;

#[derive(Debug, Serialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum HelperCommand<'a> {
    Props {
        properties: &'a BTreeMap<String, ScenePropertyValue>,
    },
    General {
        fps: u16,
    },
    Pause {
        paused: bool,
    },
    AudioCfg {
        muted: bool,
        volume: f32,
    },
    Fit {
        fit: VideoFitMode,
    },
    AudioFft {
        bins: Vec<f32>,
    },
    Cursor {
        u: f32,
        v: f32,
    },
    Quit,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum HelperEvent {
    Ready,
    NeedsAudio { value: bool },
    NeedsPointer { value: bool },
    Error { message: String },
}

#[derive(Debug, Default)]
struct SharedHelperFlags {
    ready: AtomicBool,
    needs_audio: AtomicBool,
    needs_pointer: AtomicBool,
}

/// Manages an on-demand `vitrail-web-helper` child process bound to a single output.
///
/// Zero WebKitGTK/GTK4 code is linked into `vitraild`: this process is spawned ONLY when
/// `WallpaperSpec::Web` is active on an output and terminated immediately on switch/suspend/exit.
pub struct WebHelperController {
    output_name: String,
    root_path: PathBuf,
    entry_html: PathBuf,
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    flags: Arc<SharedHelperFlags>,
    last_paused: bool,
    last_muted: bool,
    last_volume: f32,
    last_fit: VideoFitMode,
    last_props: BTreeMap<String, ScenePropertyValue>,
    last_fps_hint: u16,
    last_cursor_sent: [f32; 2],
    last_audio_nonzero: bool,
}

impl WebHelperController {
    pub fn spawn(
        output_name: &str,
        origin: [i32; 2],
        logical_size: [u32; 2],
        spec: &WallpaperSpec,
        fps_hint: u16,
        initially_paused: bool,
    ) -> Result<Self> {
        let WallpaperSpec::Web {
            path,
            entry_html,
            fit,
            properties,
            muted,
            volume,
        } = spec
        else {
            anyhow::bail!("WebHelperController requires WallpaperSpec::Web");
        };

        let helper_bin = resolve_helper_binary();
        let mut cmd = Command::new(&helper_bin);
        // Background layer-shell wallpapers have KeyboardInteractivity::None and do not
        // use input methods; disabling GTK IM modules avoids cross-version NixOS
        // libim-ibus.so recursion crashes in GTK 4.24+.
        cmd.env("GTK_IM_MODULE", "none")
            .env_remove("GTK_PATH")
            .env_remove("GTK_EXE_PREFIX")
            .arg("--root")
            .arg(path)
            .arg("--entry")
            .arg(entry_html)
            .arg("--output")
            .arg(output_name)
            .arg("--x")
            .arg(origin[0].to_string())
            .arg("--y")
            .arg(origin[1].to_string())
            .arg("--width")
            .arg(logical_size[0].max(1).to_string())
            .arg("--height")
            .arg(logical_size[1].max(1).to_string())
            .arg("--fit")
            .arg(fit.to_string())
            .arg("--volume")
            .arg(format!("{:.4}", volume.clamp(0.0, 1.0)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        if *muted {
            cmd.arg("--muted");
        }

        let mut child = cmd.spawn().with_context(|| {
            format!(
                "spawning on-demand web helper '{}' for output {output_name}",
                helper_bin.display()
            )
        })?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let flags = Arc::new(SharedHelperFlags::default());

        if let Some(out_pipe) = stdout {
            let flags_bg = Arc::clone(&flags);
            let out_name = output_name.to_string();
            let _ = std::thread::Builder::new()
                .name(format!("vitrail-web-ev-{out_name}"))
                .spawn(move || {
                    let mut reader = BufReader::new(out_pipe);
                    let mut line = String::new();
                    loop {
                        line.clear();
                        match reader.read_line(&mut line) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {
                                let trimmed = line.trim();
                                if trimmed.is_empty() {
                                    continue;
                                }
                                match serde_json::from_str::<HelperEvent>(trimmed) {
                                    Ok(HelperEvent::Ready) => {
                                        flags_bg.ready.store(true, Ordering::Release);
                                        debug!(output = %out_name, "web helper reported ready");
                                    }
                                    Ok(HelperEvent::NeedsAudio { value }) => {
                                        flags_bg.needs_audio.store(value, Ordering::Release);
                                        info!(
                                            output = %out_name,
                                            needs_audio = value,
                                            "web wallpaper audio listener state changed"
                                        );
                                    }
                                    Ok(HelperEvent::NeedsPointer { value }) => {
                                        flags_bg.needs_pointer.store(value, Ordering::Release);
                                    }
                                    Ok(HelperEvent::Error { message }) => {
                                        warn!(output = %out_name, %message, "web helper error");
                                    }
                                    Err(_) => {}
                                }
                            }
                        }
                    }
                });
        }

        info!(
            output = %output_name,
            root = %path.display(),
            entry = %entry_html.display(),
            "spawned on-demand vitrail-web-helper"
        );

        let mut ctrl = Self {
            output_name: output_name.to_string(),
            root_path: path.clone(),
            entry_html: entry_html.clone(),
            child: Some(child),
            stdin,
            flags,
            last_paused: initially_paused,
            last_muted: *muted,
            last_volume: volume.clamp(0.0, 1.0),
            last_fit: *fit,
            last_props: properties.clone(),
            last_fps_hint: fps_hint,
            last_cursor_sent: [0.5, 0.5],
            last_audio_nonzero: false,
        };

        ctrl.send_command(&HelperCommand::General { fps: fps_hint });
        if !properties.is_empty() {
            ctrl.send_command(&HelperCommand::Props { properties });
        }
        if initially_paused {
            ctrl.send_command(&HelperCommand::Pause { paused: true });
        }

        Ok(ctrl)
    }

    pub fn matches_source(&self, spec: &WallpaperSpec) -> bool {
        matches!(
            spec,
            WallpaperSpec::Web { path, entry_html, .. }
            if *path == self.root_path && *entry_html == self.entry_html
        )
    }

    pub fn apply_spec(&mut self, spec: &WallpaperSpec) {
        let WallpaperSpec::Web {
            fit,
            properties,
            muted,
            volume,
            ..
        } = spec
        else {
            return;
        };

        if *fit != self.last_fit {
            self.last_fit = *fit;
            self.send_command(&HelperCommand::Fit { fit: *fit });
        }

        let clamped_vol = volume.clamp(0.0, 1.0);
        if *muted != self.last_muted || (clamped_vol - self.last_volume).abs() > 0.002 {
            self.last_muted = *muted;
            self.last_volume = clamped_vol;
            self.send_command(&HelperCommand::AudioCfg {
                muted: self.last_muted,
                volume: self.last_volume,
            });
        }

        if *properties != self.last_props {
            self.last_props = properties.clone();
            self.send_command(&HelperCommand::Props { properties });
        }
    }

    pub fn set_paused(&mut self, paused: bool) {
        if self.last_paused != paused {
            self.last_paused = paused;
            self.send_command(&HelperCommand::Pause { paused });
        }
    }

    pub fn set_fps_hint(&mut self, fps: u16) {
        if self.last_fps_hint != fps {
            self.last_fps_hint = fps;
            self.send_command(&HelperCommand::General { fps });
        }
    }

    pub fn needs_audio(&self) -> bool {
        self.flags.needs_audio.load(Ordering::Acquire)
    }

    pub fn needs_pointer(&self) -> bool {
        self.flags.needs_pointer.load(Ordering::Acquire)
    }

    /// Reaps the helper child process if it exited unexpectedly, preventing `<defunct>` zombies.
    pub fn check_exited(&mut self) {
        if let Some(child) = self.child.as_mut()
            && let Ok(Some(status)) = child.try_wait()
        {
            warn!(
                output = %self.output_name,
                %status,
                "vitrail-web-helper exited unexpectedly"
            );
            self.child = None;
            self.stdin = None;
        }
    }

    pub fn send_audio_spectrum(&mut self, frame: &AudioSpectrumFrame) {
        let nonzero = frame
            .left64
            .iter()
            .chain(frame.right64.iter())
            .any(|&v| v > 0.0015);
        if !nonzero && !self.last_audio_nonzero {
            return;
        }
        self.last_audio_nonzero = nonzero;
        let mut bins = Vec::with_capacity(128);
        bins.extend_from_slice(&frame.left64);
        bins.extend_from_slice(&frame.right64);
        self.send_command(&HelperCommand::AudioFft { bins });
    }

    pub fn send_cursor(&mut self, uv: [f32; 2]) {
        if (uv[0] - self.last_cursor_sent[0]).abs() > 0.004
            || (uv[1] - self.last_cursor_sent[1]).abs() > 0.004
        {
            self.last_cursor_sent = uv;
            self.send_command(&HelperCommand::Cursor { u: uv[0], v: uv[1] });
        }
    }

    pub fn stop(&mut self) {
        if self.child.is_none() {
            return;
        }
        self.send_command(&HelperCommand::Quit);
        self.stdin = None;

        if let Some(mut child) = self.child.take() {
            let deadline = Instant::now() + Duration::from_millis(150);
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                }
            }
            info!(output = %self.output_name, "terminated on-demand vitrail-web-helper");
        }
    }

    fn send_command(&mut self, cmd: &HelperCommand<'_>) {
        let Some(stdin) = self.stdin.as_mut() else {
            return;
        };
        if let Ok(line) = serde_json::to_string(cmd)
            && (writeln!(stdin, "{line}").is_err() || stdin.flush().is_err())
        {
            debug!(output = %self.output_name, "web helper stdin closed");
            self.stdin = None;
        }
    }
}

impl Drop for WebHelperController {
    fn drop(&mut self) {
        self.stop();
    }
}

fn resolve_helper_binary() -> PathBuf {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join("vitrail-web-helper");
        if sibling.is_file() {
            return sibling;
        }
    }
    Path::new("vitrail-web-helper").to_path_buf()
}
