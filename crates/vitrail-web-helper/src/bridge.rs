use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use vitrail_proto::{ScenePropertyValue, VideoFitMode};

/// JSON-lines commands sent from `vitraild` to `vitrail-web-helper` over `stdin`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum HelperCommand {
    Props {
        properties: BTreeMap<String, ScenePropertyValue>,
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

/// JSON-lines events emitted from `vitrail-web-helper` to `vitraild` over `stdout`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum HelperEvent {
    Ready,
    NeedsAudio { value: bool },
    NeedsPointer { value: bool },
    Error { message: String },
}

/// Formats Vitrail `ScenePropertyValue`s into Wallpaper Engine's exact Web API JSON shape:
/// `{ "<key>": { "value": <bool | number | string | "r g b"> } }`.
pub fn format_user_properties_json(props: &BTreeMap<String, ScenePropertyValue>) -> Value {
    let mut root = Map::with_capacity(props.len());
    for (key, val) in props {
        let js_val = match val {
            ScenePropertyValue::Bool(b) => Value::Bool(*b),
            ScenePropertyValue::Float(f) => Value::from(*f),
            ScenePropertyValue::String(s) => Value::String(s.clone()),
            ScenePropertyValue::Color([r, g, b]) => Value::String(format!(
                "{:.4} {:.4} {:.4}",
                r.clamp(0.0, 1.0),
                g.clamp(0.0, 1.0),
                b.clamp(0.0, 1.0)
            )),
        };
        let mut entry = Map::new();
        entry.insert("value".to_string(), js_val);
        root.insert(key.clone(), Value::Object(entry));
    }
    Value::Object(root)
}

/// Generates a safe JS invocation calling `window.__vitrailApplyProperties(...)`.
pub fn build_apply_properties_js(props: &BTreeMap<String, ScenePropertyValue>) -> String {
    let payload = format_user_properties_json(props);
    format!(
        "window.__vitrailApplyProperties && window.__vitrailApplyProperties({});",
        payload
    )
}

pub fn build_apply_general_js(fps: u16) -> String {
    let fps_val = if fps == 0 { 60 } else { fps };
    format!(
        "window.__vitrailApplyGeneral && window.__vitrailApplyGeneral({{\"fps\":{fps_val},\"language\":\"en-us\"}});"
    )
}

pub fn build_set_paused_js(paused: bool) -> String {
    format!("window.__vitrailSetPaused && window.__vitrailSetPaused({paused});")
}

pub fn build_set_audio_js(muted: bool, volume: f32) -> String {
    let v = volume.clamp(0.0, 1.0);
    format!("window.__vitrailSetAudio && window.__vitrailSetAudio({muted}, {v:.4});")
}

pub fn build_set_fit_js(fit: VideoFitMode) -> String {
    format!(
        "window.__vitrailSetFit && window.__vitrailSetFit(\"{}\");",
        fit
    )
}

pub fn build_push_audio_fft_js(bins: &[f32]) -> String {
    let mut buf = String::with_capacity(bins.len() * 7 + 64);
    buf.push_str("window.__vitrailPushAudio && window.__vitrailPushAudio([");
    for (idx, val) in bins.iter().take(128).enumerate() {
        if idx > 0 {
            buf.push(',');
        }
        let clamped = if val.is_finite() {
            val.clamp(0.0, 2.0)
        } else {
            0.0
        };
        use std::fmt::Write as _;
        let _ = write!(buf, "{clamped:.4}");
    }
    buf.push_str("]);");
    buf
}

pub fn build_set_cursor_js(u: f32, v: f32) -> String {
    let cu = u.clamp(0.0, 1.0);
    let cv = v.clamp(0.0, 1.0);
    format!("window.__vitrailSetCursor && window.__vitrailSetCursor({cu:.4}, {cv:.4});")
}

/// Preloaded Wallpaper Engine Web API compatibility bridge injected at
/// `WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_START`.
pub const WE_PRELOAD_JS: &str = r#"
(function () {
  if (window.__vitrailBridgeInstalled) return;
  window.__vitrailBridgeInstalled = true;

  function postHost(obj) {
    try {
      if (window.webkit && window.webkit.messageHandlers && window.webkit.messageHandlers.vitrailHost) {
        window.webkit.messageHandlers.vitrailHost.postMessage(JSON.stringify(obj));
      }
    } catch (_) {}
  }

  const state = {
    listener: null,
    userProps: {},
    generalProps: { fps: 60, language: "en-us" },
    paused: false,
    muted: false,
    volume: 1.0,
    fit: "cover",
    audioCallback: null,
    pointerNotified: false,
    pendingRaf: [],
    audioContexts: new Set(),
    detachedMedia: new Set(),
  };

  function invokeListener(fnName, arg) {
    const l = state.listener;
    if (l && typeof l[fnName] === "function") {
      try {
        l[fnName](arg);
      } catch (_) {}
    }
  }

  function replayToListener() {
    invokeListener("applyGeneralProperties", Object.assign({}, state.generalProps));
    if (Object.keys(state.userProps).length > 0) {
      invokeListener("applyUserProperties", Object.assign({}, state.userProps));
    }
    invokeListener("setPaused", state.paused);
  }

  const initialListener = window.wallpaperPropertyListener || null;
  if (initialListener && typeof initialListener === "object") {
    state.listener = initialListener;
  }

  try {
    Object.defineProperty(window, "wallpaperPropertyListener", {
      configurable: true,
      enumerable: true,
      get: function () {
        return state.listener;
      },
      set: function (val) {
        state.listener = val;
        if (val && typeof val === "object") {
          Promise.resolve().then(replayToListener);
        }
      },
    });
  } catch (_) {}

  window.wallpaperRegisterAudioListener = function (callback) {
    state.audioCallback = typeof callback === "function" ? callback : null;
    postHost({ event: "needs_audio", value: Boolean(state.audioCallback) });
  };

  // Pause-aware requestAnimationFrame gate to drop GPU/CPU usage when paused.
  const nativeRaf = window.requestAnimationFrame.bind(window);
  const nativeCancelRaf = window.cancelAnimationFrame.bind(window);
  let nextSyntheticId = 1;
  const cancelledSynthetic = new Set();

  window.requestAnimationFrame = function (cb) {
    if (!state.paused) {
      return nativeRaf(cb);
    }
    const id = -(nextSyntheticId++);
    state.pendingRaf.push({ id, cb });
    return id;
  };

  window.cancelAnimationFrame = function (id) {
    if (id < 0) {
      cancelledSynthetic.add(id);
    } else {
      nativeCancelRaf(id);
    }
  };

  function flushPendingRaf() {
    const queued = state.pendingRaf.splice(0, state.pendingRaf.length);
    for (const item of queued) {
      if (!cancelledSynthetic.has(item.id)) {
        nativeRaf(item.cb);
      } else {
        cancelledSynthetic.delete(item.id);
      }
    }
  }

  // Track WebAudio AudioContexts for pause/resume & mute.
  const OrigAudioCtx = window.AudioContext || window.webkitAudioContext;
  if (OrigAudioCtx) {
    const WrappedAudioCtx = function (...args) {
      const ctx = new OrigAudioCtx(...args);
      state.audioContexts.add(ctx);
      if (state.paused && typeof ctx.suspend === "function") {
        ctx.suspend().catch(function () {});
      }
      return ctx;
    };
    WrappedAudioCtx.prototype = OrigAudioCtx.prototype;
    if (window.AudioContext) window.AudioContext = WrappedAudioCtx;
    if (window.webkitAudioContext) window.webkitAudioContext = WrappedAudioCtx;
  }

  // Track detached HTMLMediaElements (e.g. `new Audio()`) created outside the DOM.
  function trackMediaElement(el) {
    if (!el) return;
    if (typeof WeakRef === "function") {
      if (!el.__vitrailTracked) {
        el.__vitrailTracked = true;
        state.detachedMedia.add(new WeakRef(el));
      }
    }
    try {
      if (state.muted || state.paused) {
        el.muted = true;
      }
    } catch (_) {}
  }

  if (typeof HTMLMediaElement === "function" && HTMLMediaElement.prototype.play) {
    const origPlay = HTMLMediaElement.prototype.play;
    HTMLMediaElement.prototype.play = function (...args) {
      trackMediaElement(this);
      if (state.paused) {
        this.__vitrailWasPlaying = true;
        return Promise.resolve();
      }
      return origPlay.apply(this, args);
    };
  }

  function collectAllMediaElements() {
    const out = new Set();
    try {
      for (const el of document.querySelectorAll("audio, video")) {
        out.add(el);
      }
    } catch (_) {}
    for (const ref of state.detachedMedia) {
      const el = ref.deref();
      if (el) {
        out.add(el);
      } else {
        state.detachedMedia.delete(ref);
      }
    }
    return out;
  }

  function syncMediaElements() {
    const effMuted = state.muted || state.paused;
    const effVol = Math.max(0, Math.min(1, state.volume));
    try {
      for (const el of collectAllMediaElements()) {
        el.muted = effMuted;
        if (effVol < 0.999) {
          if (el.__vitrailOrigVolume === undefined) {
            el.__vitrailOrigVolume = typeof el.volume === "number" ? el.volume : 1.0;
          }
          el.volume = Math.max(0, Math.min(1, el.__vitrailOrigVolume * effVol));
        } else if (el.__vitrailOrigVolume !== undefined) {
          el.volume = Math.max(0, Math.min(1, el.__vitrailOrigVolume));
          delete el.__vitrailOrigVolume;
        }
        if (state.paused) {
          if (!el.paused) {
            el.__vitrailWasPlaying = true;
            el.pause();
          }
        } else if (el.__vitrailWasPlaying) {
          el.__vitrailWasPlaying = false;
          el.play().catch(function () {});
        }
      }
    } catch (_) {}

    for (const ctx of state.audioContexts) {
      try {
        if (state.paused) {
          ctx.suspend().catch(function () {});
        } else {
          ctx.resume().catch(function () {});
        }
      } catch (_) {}
    }
  }

  // Hook EventTarget.addEventListener to report pointer interest on demand.
  const origAddEventListener = EventTarget.prototype.addEventListener;
  EventTarget.prototype.addEventListener = function (type, listener, options) {
    if (
      !state.pointerNotified &&
      (type === "mousemove" || type === "pointermove")
    ) {
      state.pointerNotified = true;
      postHost({ event: "needs_pointer", value: true });
    }
    return origAddEventListener.call(this, type, listener, options);
  };

  function ensureBaseStyle() {
    if (document.getElementById("__vitrail-base-style")) return;
    const style = document.createElement("style");
    style.id = "__vitrail-base-style";
    style.textContent =
      "html, body { margin: 0 !important; padding: 0 !important; width: 100%; height: 100%; overflow: hidden !important; background-color: #0A0B0E; }\n" +
      "html[data-vitrail-fit='cover'] video, html[data-vitrail-fit='cover'] img { object-fit: cover; }\n" +
      "html[data-vitrail-fit='contain'] video, html[data-vitrail-fit='contain'] img { object-fit: contain; }\n" +
      "html[data-vitrail-fit='stretch'] video, html[data-vitrail-fit='stretch'] img { object-fit: fill; }\n";
    (document.head || document.documentElement).appendChild(style);
  }

  document.addEventListener("DOMContentLoaded", function () {
    ensureBaseStyle();
    document.documentElement.setAttribute("data-vitrail-fit", state.fit);
    syncMediaElements();
    if (state.listener) replayToListener();
  });

  window.__vitrailApplyProperties = function (props) {
    if (!props || typeof props !== "object") return;
    Object.assign(state.userProps, props);
    invokeListener("applyUserProperties", props);
  };

  window.__vitrailApplyGeneral = function (general) {
    if (!general || typeof general !== "object") return;
    Object.assign(state.generalProps, general);
    invokeListener("applyGeneralProperties", Object.assign({}, state.generalProps));
  };

  window.__vitrailSetPaused = function (paused) {
    const next = Boolean(paused);
    if (state.paused === next) return;
    state.paused = next;
    invokeListener("setPaused", next);
    syncMediaElements();
    if (!next) flushPendingRaf();
  };

  window.__vitrailSetAudio = function (muted, volume) {
    state.muted = Boolean(muted);
    if (typeof volume === "number" && isFinite(volume)) {
      state.volume = Math.max(0, Math.min(1, volume));
    }
    syncMediaElements();
  };

  window.__vitrailSetFit = function (fit) {
    state.fit = String(fit || "cover");
    if (document.documentElement) {
      document.documentElement.setAttribute("data-vitrail-fit", state.fit);
    }
  };

  window.__vitrailPushAudio = function (bins) {
    if (state.paused || typeof state.audioCallback !== "function") return;
    try {
      state.audioCallback(bins);
    } catch (_) {}
  };

  window.__vitrailSetCursor = function (u, v) {
    if (state.paused) return;
    const x = Math.round(u * window.innerWidth);
    const y = Math.round(v * window.innerHeight);
    try {
      const mouseEv = new MouseEvent("mousemove", {
        bubbles: true,
        cancelable: false,
        clientX: x,
        clientY: y,
        screenX: x,
        screenY: y,
      });
      window.dispatchEvent(mouseEv);
      document.dispatchEvent(mouseEv);
      if (typeof PointerEvent === "function") {
        const ptrEv = new PointerEvent("pointermove", {
          bubbles: true,
          cancelable: false,
          clientX: x,
          clientY: y,
          pointerType: "mouse",
        });
        window.dispatchEvent(ptrEv);
      }
    } catch (_) {}
  };
})();
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_user_properties_matches_we_web_schema() {
        let mut props = BTreeMap::new();
        props.insert(
            "schemecolor".into(),
            ScenePropertyValue::Color([1.0, 0.5, 0.0]),
        );
        props.insert("enable_clock".into(), ScenePropertyValue::Bool(true));
        props.insert("speed".into(), ScenePropertyValue::Float(1.25));
        props.insert("title".into(), ScenePropertyValue::String("Vitrail".into()));

        let json = format_user_properties_json(&props);
        assert_eq!(json["schemecolor"]["value"], "1.0000 0.5000 0.0000");
        assert_eq!(json["enable_clock"]["value"], true);
        assert!((json["speed"]["value"].as_f64().unwrap() - 1.25).abs() < 1e-4);
        assert_eq!(json["title"]["value"], "Vitrail");
    }

    #[test]
    fn helper_command_and_event_json_roundtrip() {
        let cmd = HelperCommand::AudioCfg {
            muted: false,
            volume: 0.8,
        };
        let raw = serde_json::to_string(&cmd).unwrap();
        let parsed: HelperCommand = serde_json::from_str(&raw).unwrap();
        assert!(matches!(
            parsed,
            HelperCommand::AudioCfg { muted: false, .. }
        ));

        let evt = HelperEvent::NeedsAudio { value: true };
        let raw_evt = serde_json::to_string(&evt).unwrap();
        let parsed_evt: HelperEvent = serde_json::from_str(&raw_evt).unwrap();
        assert!(matches!(
            parsed_evt,
            HelperEvent::NeedsAudio { value: true }
        ));
    }
}
