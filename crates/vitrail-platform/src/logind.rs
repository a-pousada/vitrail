use crate::{PlatformEvent, SleepDrainGate};
use std::time::Duration;
use tracing::{info, warn};
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::OwnedFd;

fn acquire_sleep_inhibitor(manager: &Proxy<'_>) -> Option<OwnedFd> {
    match manager.call::<_, _, OwnedFd>(
        "Inhibit",
        &(
            "sleep",
            "Vitrail",
            "Drain Vulkan surfaces and video queues before system suspend",
            "delay",
        ),
    ) {
        Ok(fd) => Some(fd),
        Err(err) => {
            warn!(%err, "failed to acquire systemd-logind delay sleep inhibitor");
            None
        }
    }
}

/// Spawns lightweight blocking D-Bus listeners for `org.freedesktop.login1`
/// (`PrepareForSleep` with a `delay` inhibitor FD + session `Lock`/`Unlock`).
/// Degrades gracefully if system D-Bus or logind is unavailable.
pub fn spawn_logind_observers(tx: calloop::channel::Sender<PlatformEvent>) {
    let tx_sleep = tx.clone();
    let _ = std::thread::Builder::new()
        .name("vitrail-logind-sleep".to_string())
        .spawn(move || {
            let conn = match Connection::system() {
                Ok(c) => c,
                Err(err) => {
                    warn!(%err, "system D-Bus unavailable; suspend recovery disabled");
                    return;
                }
            };

            let manager = match Proxy::new(
                &conn,
                "org.freedesktop.login1",
                "/org/freedesktop/login1",
                "org.freedesktop.login1.Manager",
            ) {
                Ok(p) => p,
                Err(err) => {
                    warn!(%err, "failed to bind org.freedesktop.login1.Manager");
                    return;
                }
            };

            let mut inhibitor = acquire_sleep_inhibitor(&manager);
            let signals = match manager.receive_signal("PrepareForSleep") {
                Ok(s) => s,
                Err(err) => {
                    warn!(%err, "failed to subscribe to PrepareForSleep");
                    drop(inhibitor);
                    return;
                }
            };

            info!("subscribed to systemd-logind PrepareForSleep with delay inhibitor");
            for msg in signals {
                let Ok(going_to_sleep) = msg.body().deserialize::<bool>() else {
                    continue;
                };
                if going_to_sleep {
                    info!("received PrepareForSleep(true); draining GPU surfaces");
                    let gate = SleepDrainGate::new();
                    if tx_sleep
                        .send(PlatformEvent::PrepareForSleep(gate.clone()))
                        .is_err()
                    {
                        drop(inhibitor);
                        return;
                    }
                    let drained = gate.wait_timeout(Duration::from_secs(3));
                    if !drained {
                        warn!("timed out waiting for GPU drain before sleep; releasing inhibitor");
                    }
                    // Drop the delay inhibitor FD so systemd can proceed with suspend cleanly.
                    drop(inhibitor.take());
                } else {
                    info!("received PrepareForSleep(false); resuming surfaces");
                    inhibitor = acquire_sleep_inhibitor(&manager);
                    if tx_sleep.send(PlatformEvent::ResumeFromSleep).is_err() {
                        drop(inhibitor);
                        return;
                    }
                }
            }
            drop(inhibitor);
        });

    let _ = std::thread::Builder::new()
        .name("vitrail-logind-lock".to_string())
        .spawn(move || {
            let conn = match Connection::system() {
                Ok(c) => c,
                Err(_) => return,
            };

            let session = match Proxy::new(
                &conn,
                "org.freedesktop.login1",
                "/org/freedesktop/login1/session/auto",
                "org.freedesktop.login1.Session",
            ) {
                Ok(p) => p,
                Err(err) => {
                    warn!(%err, "failed to bind logind session proxy");
                    return;
                }
            };

            if let Ok(locked) = session.get_property::<bool>("LockedHint")
                && locked
            {
                let _ = tx.send(PlatformEvent::SessionLockChanged(true));
            }

            let Ok(iter) = session.receive_all_signals() else {
                return;
            };
            info!("subscribed to systemd-logind session Lock/Unlock signals");
            for msg in iter {
                let header = msg.header();
                let Some(member) = header.member() else {
                    continue;
                };
                let locked = match member.as_str() {
                    "Lock" => Some(true),
                    "Unlock" => Some(false),
                    _ => None,
                };
                if let Some(state) = locked
                    && tx.send(PlatformEvent::SessionLockChanged(state)).is_err()
                {
                    return;
                }
            }
        });
}
