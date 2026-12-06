# Vitrail Clean-Room Specifications (`specs/`)

This directory holds clean-room technical specifications produced with **REA (Reverse Engineer Anything)** evidence against legitimate local installations of Wallpaper Engine.

## Clean-Room & AGPL-3.0 Rules
1. **No proprietary code or assets in Git:** Never commit decompiled C/C++ pseudocode, unpacked `.pkg`/`.tex` workshop files, or original Wallpaper Engine shader includes (`common.h`, `common_blending.h`, etc.).
2. **Evidence Separation:** Every specification document must explicitly separate:
   - **Observations** (binary offsets, magic headers, schema fields, observed runtime behavior with REA Evidence IDs)
   - **Inferences** (hypothesized semantics pending verification)
   - **Unknowns** (unobserved flags, legacy versions, or open edge cases)
3. **Implementation Boundary:** `crates/vitrail-format` and `crates/vitrail-shader` must be implemented strictly from specifications in `specs/` and validated using synthetic AGPL-3.0 fixtures plus local-only `vitrailctl compat-scan` reports.

## Milestone Architectural Decisions Log
- **Milestone 1 (Foundation):** Stateless `vitraild` daemon + `vitrailctl` CLI + `vitrail` GPUI (`gpui-kit 0.12.0` / `gpui-pre 0.3.15` on `wgpu 30`) UI; Wayland `zwlr_layer_shell_v1` + `wp_fractional_scale_v1` + `wp_viewporter`; `HyprlandObserver` with demand-driven cursor tracking (`j/cursorpos` queried only when `needs_pointer == true && Active && !direct_wayland_pointer`); `systemd-logind` delay sleep inhibitor + session lock pause.
- **Milestone 2 (Video Pipeline):** Native `FFmpeg` (`ffmpeg-next` / `ffmpeg-the-third` verified against pinned `nixpkgs` FFmpeg). Baseline presentation via **`wgpu` minimal NV12/P010 YUV shader** (`VideoPresentationPath::WgpuBaseline`) for guaranteed cross-GPU reliability (including NVIDIA), with zero-3D **`zwp_linux_dmabuf_v1` + `wp_viewporter` + `wp_linux_drm_syncobj_v1`** as a progressive fast-path that falls back automatically to `wgpu` on DRM format modifier incompatibility.
- **Milestone 3 (Formats & 2D Scenes):** `specs/pkgv.md`, `specs/texv.md`, `specs/scene-schema.md`, `specs/shader-dialect.md`.
- **Milestone 4 (Steam Workshop under AGPL-3.0):** `specs/steam-workshop.md` — Native Rust Steam CM/CDN client (`steamroom 0.3.0` + `steamroom-client 0.3.0`, QR/Credentials/Steam Guard auth, `oo7 0.6` Secret Service keyring). Supports **both** SteamPipe UGC manifests (`hcontent_file` on Depot `431960`, incl. `VSZa` Zstd chunks) **and** legacy direct HTTP `file_url` / `Cloud.GetFileDetails` downloads for older Workshop items, installing into Vitrail's managed Workshop root (`~/.local/share/vitrail/workshop/content/431960`) without touching Steam's ACF files.
- **Milestone 5 (Dynamic Scenes):** `specs/milestone5-dynamic-scenes.md` — Sandboxed QuickJS `SceneScript` runtime (`rquickjs 0.15.0`), textureless `solidlayer`/`"flat"` rendering, full CPU+GPU particle systems (`particles/*.json`, `sprite`/`spritetrail`/`rope`/`ropetrail`, `locktopointer`, audio gating), `MDLV`/`MDLS`/`MDLA` puppet warp skeletal skinning, and demand-driven `@DEFAULT_MONITOR@` PipeWire/PulseAudio FFT audio reactivity (`rustfft 6.4`).
- **Milestone 6 (Web Helper & Multi-Compositor / X11):** `specs/milestone6-web-and-compositors.md` — Standalone on-demand `vitrail-web-helper` (WebKitGTK 6.0 + `gtk4-layer-shell` + ephemeral sandboxed `127.0.0.1` HTTP Range server + `wallpaperPropertyListener` / `wallpaperRegisterAudioListener` JS bridge with 0 MB idle WebKit linkage in `vitraild`), plus multi-compositor pause/policy backends (`Sway`/`i3` IPC, `Niri` JSON IPC, Wayland `zwlr_foreign_toplevel_management_v1` for KDE Plasma/COSMIC/wlroots, and `x11rb` X11 RandR + EWMH `_NET_WM_WINDOW_TYPE_DESKTOP` fallback).
