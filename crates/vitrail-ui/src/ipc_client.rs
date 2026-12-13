use std::collections::BTreeMap;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;
use vitrail_proto::{
    DaemonEvent, DaemonStatus, Request, Response, WallpaperPrefs, default_socket_path, read_frame,
    send_request, write_frame,
};

#[derive(Debug, Clone)]
pub enum DaemonFeedMessage {
    Connected(Box<DaemonStatus>),
    WallpaperPrefsSnapshot(BTreeMap<String, WallpaperPrefs>),
    WallpaperPrefsUpdated {
        key: String,
        prefs: Option<WallpaperPrefs>,
    },
    Disconnected(String),
}

pub fn send_command_async(socket: PathBuf, req: Request) {
    std::thread::spawn(move || {
        if let Err(err) = send_request(&socket, &req) {
            tracing::warn!(%err, ?req, "failed to send IPC request to vitraild");
        }
    });
}

/// Spawns `vitraild` detached from the UI process so closing `vitrail` leaves
/// the background renderer running while freeing 100% of UI RAM/VRAM.
pub fn spawn_daemon_process() -> std::io::Result<()> {
    let exe = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("vitraild")))
        .filter(|p| p.exists())
        .unwrap_or_else(|| PathBuf::from("vitraild"));

    Command::new(exe)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(())
}

/// Starts a background thread that maintains a streaming `SubscribeEvents` connection
/// to `vitraild` and forwards `DaemonStatus` updates through a `smol::channel`.
pub fn start_event_stream(
    socket_path: Option<PathBuf>,
) -> smol::channel::Receiver<DaemonFeedMessage> {
    let (tx, rx) = smol::channel::bounded(16);
    let socket = socket_path.unwrap_or_else(default_socket_path);

    std::thread::Builder::new()
        .name("vitrail-ui-ipc".to_string())
        .spawn(move || {
            loop {
                // Fetch initial wallpaper preferences snapshot BEFORE opening the streaming
                // SubscribeEvents socket so we never hold an idle accepted UnixStream while
                // vitraild synchronously waits in `read_frame`.
                if let Ok(Response::AllWallpaperPrefs(map)) =
                    send_request(&socket, &Request::GetAllWallpaperPrefs)
                    && tx
                        .send_blocking(DaemonFeedMessage::WallpaperPrefsSnapshot(map))
                        .is_err()
                {
                    return;
                }
                match UnixStream::connect(&socket) {
                    Ok(mut stream) => {
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                        if let Err(err) = write_frame(&mut stream, &Request::SubscribeEvents) {
                            let _ = tx.send_blocking(DaemonFeedMessage::Disconnected(format!(
                                "IPC subscribe failed: {err}"
                            )));
                            std::thread::sleep(Duration::from_secs(1));
                            continue;
                        }
                        let _ = stream.set_read_timeout(None);

                        loop {
                            match read_frame::<_, Response>(&mut stream) {
                                Ok(Response::Event(DaemonEvent::StatusUpdated(status))) => {
                                    if tx
                                        .send_blocking(DaemonFeedMessage::Connected(Box::new(
                                            status,
                                        )))
                                        .is_err()
                                    {
                                        return;
                                    }
                                }
                                Ok(Response::Event(DaemonEvent::WallpaperPrefsUpdated {
                                    key,
                                    prefs,
                                })) => {
                                    if tx
                                        .send_blocking(DaemonFeedMessage::WallpaperPrefsUpdated {
                                            key,
                                            prefs,
                                        })
                                        .is_err()
                                    {
                                        return;
                                    }
                                }
                                Ok(Response::Status(status)) => {
                                    if tx
                                        .send_blocking(DaemonFeedMessage::Connected(Box::new(
                                            status,
                                        )))
                                        .is_err()
                                    {
                                        return;
                                    }
                                }
                                Ok(_) => {}
                                Err(err) => {
                                    if tx
                                        .send_blocking(DaemonFeedMessage::Disconnected(format!(
                                            "Daemon connection closed: {err}"
                                        )))
                                        .is_err()
                                    {
                                        return;
                                    }
                                    break;
                                }
                            }
                        }
                    }
                    Err(err) => {
                        if tx
                            .send_blocking(DaemonFeedMessage::Disconnected(format!(
                                "vitraild offline ({err})"
                            )))
                            .is_err()
                        {
                            return;
                        }
                    }
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        })
        .expect("spawn vitrail-ui-ipc thread");

    rx
}
