# Milestone 6 Clean-Room Specification: Web Wallpapers & Multi-Compositor / X11 Support

This document records Vitrail's clean-room specification for Milestone 6:
1. On-demand Web wallpaper execution (`vitrail-web-helper`) implementing the Wallpaper Engine Web JavaScript API with zero idle overhead in `vitraild`.
2. Multi-compositor power/pause policies across Wayland (`Hyprland`, `Sway`, `Niri`, `KDE Plasma`, `COSMIC`, and generic `zwlr_layer_shell_v1` compositors) plus an `X11` fallback (`RandR` + EWMH `_NET_WM_WINDOW_TYPE_DESKTOP`).

---

## 1. Web Wallpapers (`WallpaperSpec::Web`)

### Observations
- **Manifest (`project.json`):** Web wallpapers declare `"type": "web"` (case-insensitive) and `"file": "<relative.html>"` (commonly `"index.html"`, or custom names such as `"bb.html"`). User-customizable properties live under `general.properties` using the exact same property schema as 2D Scene wallpapers (`bool`, `slider`, `combo`, `color`, `text`).
- **Property Listener API:** Web wallpapers assign an object to `window.wallpaperPropertyListener` with optional callbacks:
  - `applyUserProperties(properties)`: receives a dictionary mapping property keys to `{ value: ... }`, where:
    - boolean properties pass JS `boolean`,
    - slider properties pass JS `number`,
    - combo/text properties pass JS `string`,
    - color properties pass space-separated normalized `0..1` RGB strings (`"r g b"`).
  - `applyGeneralProperties(properties)`: receives runtime hints such as `{ fps: <number>, language: "en-us" }`.
  - `setPaused(isPaused)`: receives JS `boolean` when the wallpaper is paused/resumed by compositor rules or manual override.
- **Late Binding Behavior:** Bundled React/Vite/Spine Web wallpapers frequently assign `window.wallpaperPropertyListener` asynchronously after initial DOM/script execution. Preloaded host bridges must intercept property assignment (e.g. `Object.defineProperty`) and replay cached general/user properties and pause state when the listener is attached.
- **Audio Visualizer API:** Audio-reactive Web wallpapers invoke `window.wallpaperRegisterAudioListener(callback)`. The host invokes `callback(audioArray)` with a 128-element array of normalized floating-point magnitudes: indices `0..64` represent the left stereo channel (64 frequency bands) and indices `64..128` represent the right stereo channel (64 frequency bands).
- **Local Asset Origin Requirements:** Real Web wallpapers fetch relative JSON, Spine `.atlas`/`.skel`, WASM, ES modules, and HTML5 audio/video (`.flac`, `.mp3`, `.ogg`, `.mp4`, `.webm`) via `fetch()`/`XMLHttpRequest` and `<audio>`/`<video>` tags. Modern Web engines block `fetch()` over `file://` due to CORS restrictions and issue HTTP `Range: bytes=...` requests for streaming media playback.

### Inferences
- Serving the wallpaper's canonicalized `root_dir` via a per-helper ephemeral `127.0.0.1:0` loopback HTTP server with strict canonical path containment (`starts_with(&canonical_root)`) and `HTTP 206 Partial Content` `Range` support satisfies CORS, ES modules, `localStorage` origin isolation, and GStreamer media seeking without exposing files outside the wallpaper directory.
- Running WebKitGTK 6.0 + `gtk4-layer-shell` inside an out-of-process `vitrail-web-helper` binary spawned strictly on demand ensures `vitraild` and `vitrail` never link or load GTK4/WebKitGTK libraries when running Procedural, Video, or 2D Scene wallpapers (0 MB idle Web RAM/VRAM).
- Privacy-first audio capture is preserved by gating `vitraild`'s `@DEFAULT_MONITOR@` `DemandAudioMonitor` strictly behind an explicit `needs_audio` event emitted by `vitrail-web-helper` only when a page calls `window.wallpaperRegisterAudioListener(cb)`.

### Unknowns
- Wallpaper Engine proprietary extensions outside standard HTML5/WebGL/WebAudio (e.g. `window.wallpaperRequestRandomFileForProperty` for directory-picker properties) are not yet exercised by local test fixtures and remain future enhancements.
- Some WebKitGTK builds on certain GPU/driver combinations may prefer `WEBKIT_DISABLE_DMABUF_RENDERER=1`; Vitrail leaves WebKit environment overrides respected rather than hardcoding driver-specific workarounds.

---

## 2. Multi-Compositor Policy & X11 Fallback

### Observations
- **Hyprland:** Exposes `HYPRLAND_INSTANCE_SIGNATURE` command socket (`.socket.sock`) and event socket (`.socket2.sock`) for `j/monitors`, `j/workspaces`, `j/clients`, `j/cursorpos`, and event-driven updates.
- **Sway & i3:** Expose `SWAYSOCK` (Wayland) or `I3SOCK` (X11) using the binary `i3-ipc` framing (`"i3-ipc"` magic + `u32` payload length + `u32` type + JSON payload) supporting `GET_VERSION (7)`, `GET_OUTPUTS (3)`, `GET_TREE (4)`, and event-driven `SUBSCRIBE (2)` for `["workspace","window","output"]`.
- **Niri:** Exposes `NIRI_SOCKET` with newline-delimited JSON requests (`"Version"`, `"Outputs"`, `"Workspaces"`, `"Windows"`, `"EventStream"`) reporting active workspaces, outputs, and window layouts.
- **KDE Plasma, COSMIC, River, Labwc, Wayfire:** Support `zwlr_layer_shell_v1` for background surfaces and `zwlr_foreign_toplevel_management_v1` for event-driven tracking of per-output fullscreen, maximized, and minimized toplevel windows without compositor-specific IPC sockets.
- **X11 Sessions (i3, Xfce, KDE X11, GNOME Xorg, AwesomeWM, bspwm) & XWayland fallback:** Expose `DISPLAY` with RandR monitor geometry, EWMH `_NET_WM_WINDOW_TYPE_DESKTOP` + `_NET_WM_STATE_{BELOW,STICKY,SKIP_TASKBAR,SKIP_PAGER}` desktop background windows, `_NET_CLIENT_LIST` + `_NET_WM_STATE_{FULLSCREEN,MAXIMIZED_HORZ,MAXIMIZED_VERT,HIDDEN}` window inspection, and `QueryPointer` cursor lookup.

### Inferences
- `vitraild` should prioritize native Wayland `zwlr_layer_shell_v1` first and automatically fall back to the `x11rb` XCB + RandR desktop window backend whenever Wayland or `zwlr_layer_shell_v1` is unavailable and `DISPLAY` is set.
- Compositor policy discovery should follow deterministic specificity: Hyprland IPC -> Sway/i3 IPC -> Niri IPC -> Wayland `zwlr_foreign_toplevel_management_v1` -> X11 EWMH `_NET_CLIENT_LIST`.

### Unknowns
- GNOME Mutter on Wayland intentionally omits `zwlr_layer_shell_v1`; XWayland desktop windows cannot be guaranteed to stack beneath native Mutter Wayland windows across all GNOME versions, so X11 fallback on GNOME Wayland is logged with a diagnostic warning while pure X11 sessions (including GNOME on Xorg) remain fully supported.
