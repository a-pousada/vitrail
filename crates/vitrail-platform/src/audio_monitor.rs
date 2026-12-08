use crate::PlatformEvent;
use libpulse_binding as pulse;
use pulse::callbacks::ListResult;
use pulse::context::{Context, FlagSet as ContextFlagSet, State as ContextState};
use pulse::mainloop::standard::{IterateResult, Mainloop};
use pulse::proplist::Proplist;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};
use tracing::{debug, warn};

/// Spawns a lightweight background observer that watches PulseAudio/PipeWire `sink-input`
/// streams and emits `PlatformEvent::ExternalAudioActiveChanged(bool)` whenever an external
/// uncorked audio stream starts or stops.
pub fn spawn_audio_activity_monitor(tx: calloop::channel::Sender<PlatformEvent>) {
    let _ = std::thread::Builder::new()
        .name("vitrail-audio-watch".to_string())
        .spawn(move || {
            let Some(mut mainloop) = Mainloop::new() else {
                debug!("PulseAudio mainloop unavailable; pause_on_audio disabled");
                return;
            };
            let Some(mut proplist) = Proplist::new() else {
                debug!("PulseAudio proplist unavailable; pause_on_audio disabled");
                return;
            };
            let _ = proplist.set_str(
                pulse::proplist::properties::APPLICATION_NAME,
                "vitrail-audio-watch",
            );
            let Some(mut context) =
                Context::new_with_proplist(&mainloop, "vitrail-audio-watch", &proplist)
            else {
                debug!("PulseAudio context unavailable; pause_on_audio disabled");
                return;
            };

            if context
                .connect(None, ContextFlagSet::NOFAIL, None)
                .is_err()
            {
                debug!("PulseAudio connect failed; pause_on_audio disabled");
                return;
            }

            loop {
                match mainloop.iterate(true) {
                    IterateResult::Success(_) => {}
                    IterateResult::Quit(_) | IterateResult::Err(_) => return,
                }
                match context.get_state() {
                    ContextState::Ready => break,
                    ContextState::Failed | ContextState::Terminated => {
                        debug!("PulseAudio context terminated before ready");
                        return;
                    }
                    _ => {}
                }
            }

            let own_pid = std::process::id().to_string();
            let last_sent: Rc<RefCell<Option<bool>>> = Rc::new(RefCell::new(None));
            let mut last_poll = Instant::now() - Duration::from_secs(2);

            loop {
                if last_poll.elapsed() >= Duration::from_millis(750) {
                    last_poll = Instant::now();
                    let found_external = Rc::new(RefCell::new(false));
                    let found_clone = Rc::clone(&found_external);
                    let pid_clone = own_pid.clone();
                    let op = context.introspect().get_sink_input_info_list(move |res| {
                        if let ListResult::Item(info) = res {
                            if info.corked {
                                return;
                            }
                            let is_self_pid = info
                                .proplist
                                .get_str(pulse::proplist::properties::APPLICATION_PROCESS_ID)
                                .is_some_and(|p| p == pid_clone);
                            let is_vitrail_name = info
                                .proplist
                                .get_str(pulse::proplist::properties::APPLICATION_NAME)
                                .is_some_and(|n| n.to_ascii_lowercase().contains("vitrail"));
                            if !is_self_pid && !is_vitrail_name {
                                *found_clone.borrow_mut() = true;
                            }
                        } else if matches!(res, ListResult::End | ListResult::Error) {
                            // Handled after operation completes below.
                        }
                    });

                    while op.get_state() == pulse::operation::State::Running {
                        match mainloop.iterate(true) {
                            IterateResult::Success(_) => {}
                            IterateResult::Quit(_) | IterateResult::Err(_) => return,
                        }
                    }

                    let active = *found_external.borrow();
                    let mut guard = last_sent.borrow_mut();
                    if *guard != Some(active) {
                        *guard = Some(active);
                        if tx
                            .send(PlatformEvent::ExternalAudioActiveChanged(active))
                            .is_err()
                        {
                            return;
                        }
                    }
                }

                match context.get_state() {
                    ContextState::Failed | ContextState::Terminated => {
                        warn!("PulseAudio audio monitor disconnected");
                        return;
                    }
                    _ => {}
                }
                std::thread::sleep(Duration::from_millis(150));
            }
        });
}
