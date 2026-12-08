use crate::PlatformEvent;
use std::collections::HashMap;
use std::time::Duration;
use tracing::debug;
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::OwnedValue;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MprisSnapshot {
    pub enabled: bool,
    /// `0` = stopped, `1` = playing, `2` = paused (matching Wallpaper Engine `engine.PLAYBACK_*`).
    pub playback_state: u32,
    pub title: String,
    pub artist: String,
    pub album_title: String,
    pub album_artist: String,
    pub genres: String,
    pub content_type: String,
    pub art_url: String,
}

fn value_as_string(v: &OwnedValue) -> Option<String> {
    <&str>::try_from(v).ok().map(ToString::to_string)
}

fn value_as_string_list(v: &OwnedValue) -> Option<String> {
    let arr: Vec<String> = Vec::<String>::try_from(v.clone()).ok()?;
    let joined = arr
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
    if joined.is_empty() {
        None
    } else {
        Some(joined)
    }
}

fn query_player_snapshot(conn: &Connection, bus_name: &str) -> Option<MprisSnapshot> {
    let proxy = Proxy::new(
        conn,
        bus_name,
        "/org/mpris/MediaPlayer2",
        "org.mpris.MediaPlayer2.Player",
    )
    .ok()?;
    let status: String = proxy.get_property("PlaybackStatus").ok()?;
    let playback_state = match status.as_str() {
        "Playing" => 1,
        "Paused" => 2,
        _ => 0,
    };
    let meta: HashMap<String, OwnedValue> = proxy.get_property("Metadata").unwrap_or_default();
    let title = meta
        .get("xesam:title")
        .and_then(value_as_string)
        .unwrap_or_default();
    let artist = meta
        .get("xesam:artist")
        .and_then(value_as_string_list)
        .or_else(|| meta.get("xesam:artist").and_then(value_as_string))
        .unwrap_or_default();
    let album_title = meta
        .get("xesam:album")
        .and_then(value_as_string)
        .unwrap_or_default();
    let album_artist = meta
        .get("xesam:albumArtist")
        .and_then(value_as_string_list)
        .or_else(|| meta.get("xesam:albumArtist").and_then(value_as_string))
        .unwrap_or_default();
    let genres = meta
        .get("xesam:genre")
        .and_then(value_as_string_list)
        .unwrap_or_default();
    let art_url = meta
        .get("mpris:artUrl")
        .and_then(value_as_string)
        .unwrap_or_default();
    let content_type = if meta.contains_key("xesam:album") || !artist.is_empty() {
        "music".to_string()
    } else {
        "video".to_string()
    };

    Some(MprisSnapshot {
        enabled: true,
        playback_state,
        title,
        artist,
        album_title,
        album_artist,
        genres,
        content_type,
        art_url,
    })
}

fn poll_best_player(conn: &Connection) -> MprisSnapshot {
    let Ok(dbus) = zbus::blocking::fdo::DBusProxy::new(conn) else {
        return MprisSnapshot::default();
    };
    let Ok(names) = dbus.list_names() else {
        return MprisSnapshot::default();
    };
    let mut best: Option<MprisSnapshot> = None;
    for name in names {
        let s = name.as_str();
        if !s.starts_with("org.mpris.MediaPlayer2.") {
            continue;
        }
        if let Some(snap) = query_player_snapshot(conn, s) {
            if snap.playback_state == 1 {
                return snap;
            }
            if best
                .as_ref()
                .is_none_or(|cur| snap.playback_state > cur.playback_state)
            {
                best = Some(snap);
            }
        }
    }
    best.unwrap_or_default()
}

/// Spawns a lightweight background observer polling `org.mpris.MediaPlayer2.*` over the
/// session D-Bus and emitting `PlatformEvent::MprisChanged` when media playback/metadata changes.
pub fn spawn_mpris_observer(tx: calloop::channel::Sender<PlatformEvent>) {
    let _ = std::thread::Builder::new()
        .name("vitrail-mpris-watch".to_string())
        .spawn(move || {
            let Ok(conn) = Connection::session() else {
                debug!("session D-Bus unavailable; MPRIS observer disabled");
                return;
            };
            let mut last = MprisSnapshot::default();
            loop {
                let current = poll_best_player(&conn);
                if current != last {
                    last = current.clone();
                    if tx.send(PlatformEvent::MprisChanged(current)).is_err() {
                        return;
                    }
                }
                std::thread::sleep(Duration::from_millis(1500));
            }
        });
}
