# Vitrail Architecture

This document is the high-level technical map for Vitrail. It is structured to give contributors and AI agents an accurate view of process boundaries, crate layering, runtime pipelines, and key invariants without requiring exploratory searches across the codebase.

---

## 1. Process Topology

Vitrail splits background rendering, interactive desktop management, CLI scripting, and web wallpaper execution into four distinct processes:

```mermaid
flowchart LR
    UI["vitrail (GPUI App)"] -- "Unix Socket IPC (vitrail-proto)" --> DAEMON["vitraild (Background Daemon)"]
    CLI["vitrailctl (CLI)"] -- "Unix Socket IPC (vitrail-proto)" --> DAEMON
    DAEMON --> PLAT["vitrail-platform<br/>Wayland Layer-Shell / X11<br/>Hyprland / Sway / Niri / logind"]
    DAEMON --> RENDER["vitrail-render<br/>wgpu 30 / Scene / Video / Procedural<br/>Shared VRAM Cache / PipeWire FFT"]
    DAEMON -. "On-Demand Subprocess" .-> WEB["vitrail-web-helper<br/>Isolated WebKitGTK 6.0"]
    RENDER --> FORMAT["vitrail-format + vitrail-shader<br/>PKG / TEX / MDL / Scene / Naga WGSL"]
    UI --> STEAM["vitrail-steam + vitrail-catalog<br/>Steamroom / Keyring / SQLite WAL"]
```

- **`vitraild` (`vitrail-daemon`):** Long-lived headless `calloop` daemon. Owns display surfaces, `wgpu` rendering, FFmpeg video pools, PipeWire audio/FFT, power policies, and `active.toml` persistence.
- **`vitrail` (`vitrail-ui`):** Native GPUI desktop manager. Communicates with `vitraild` strictly via Unix socket IPC (`$XDG_RUNTIME_DIR/vitrail/daemon.sock`). Closing the UI frees 100% of UI memory while `vitraild` keeps rendering.
- **`vitrailctl` (`vitrail-cli`):** Scriptable CLI over the same IPC socket, plus offline Steam Workshop commands and `compat-scan`.
- **`vitrail-web-helper`:** Standalone WebKitGTK 6.0 subprocess spawned only when a Web wallpaper is assigned to an output.

---

## 2. Workspace Layering (11 Crates) and Hard Boundaries

| Layer | Crates | Role |
| :--- | :--- | :--- |
| **Layer 0: Protocol** | [`vitrail-proto`](../crates/vitrail-proto) | Length-prefixed IPC framing (`MAX_FRAME_BYTES = 4 MiB`), `WallpaperSpec`, `OutputPowerPolicy`, `PauseRules`, atomic `active.toml` state. |
| **Layer 1: Formats & Shaders** | [`vitrail-format`](../crates/vitrail-format), [`vitrail-shader`](../crates/vitrail-shader) | Clean-room parsers (`PKG`, `TEX`/`TEXS`, `MDL`, `scene.json`, particles, `SceneVfs`) and GLSL-to-WGSL compiler (`naga 30` + BLAKE3 cache). |
| **Layer 2: Runtime & Data** | [`vitrail-platform`](../crates/vitrail-platform), [`vitrail-render`](../crates/vitrail-render), [`vitrail-steam`](../crates/vitrail-steam), [`vitrail-catalog`](../crates/vitrail-catalog) | Display/compositor backends, `wgpu 30` renderer, Steam CM/CDN + `oo7` keyring, SQLite WAL catalog + 3-tier thumbnails. |
| **Layer 3: Binaries** | [`vitrail-daemon`](../crates/vitrail-daemon), [`vitrail-web-helper`](../crates/vitrail-web-helper), [`vitrail-cli`](../crates/vitrail-cli), [`vitrail-ui`](../crates/vitrail-ui) | Executable entrypoints composing Layers 0–2. |

### Architectural Invariants (Do Not Violate)

1. **UI Isolation (`vitrail-ui`):** Never import `wgpu`, FFmpeg, Wayland/X11 protocols, or `vitrail-render` into `vitrail-ui`. All daemon control and telemetry flow through `vitrail-proto` (`ipc_client.rs`).
2. **Renderer Isolation (`vitrail-render`):** Keep `vitrail-render` free of D-Bus (`zbus`) and compositor-specific IPC. External events (pointer clicks, future MPRIS updates) enter from `vitrail-platform` / `vitrail-daemon` via explicit methods on `WallpaperInstance` / `SceneWallpaper` / `SceneScriptEngine`.
3. **Zero Idle WebKit (`vitrail-daemon`):** Never link `webkitgtk` or `gtk4` into `vitraild`. Web wallpapers are delegated out-of-process via `web_host.rs`.
4. **Shader Cache Versioning (`vitrail-shader`):** Any change to `preprocess.rs`, `stdlib.rs`, `rewrite.rs`, or `naga_fixup.rs` that alters emitted WGSL must bump `COMPILER_CACHE_VERSION` in `crates/vitrail-shader/src/cache.rs` (currently `"vitrail-shader-v9"`).
5. **Clean-Room & License Gate:** `crates/vitrail-format` and `crates/vitrail-shader` are clean-room `AGPL-3.0-or-later` implementations derived from `specs/`. Never copy `GPL-2.0-only` code; validate dependencies with `deny.toml`.

---

## 3. Core Runtime Pipelines

### 3.1 2D Scene Pipeline (`vitrail-format` -> `vitrail-shader` -> `vitrail-render`)

```mermaid
flowchart LR
    VFS["SceneVfs<br/>PKG + Dir + Assets"] --> PARSE["Parsers<br/>scene.json / TEX / MDL / Particles"]
    PARSE --> SHADER["vitrail-shader<br/>Preprocess -> Stdlib -> GLSL 450<br/>-> Naga HLSL Fixup -> WGSL + BLAKE3"]
    PARSE --> TEXUP["Texture Upload<br/>SharedGpuTexture Cache<br/>Cap 4096px / Flush 64 MiB"]
    SHADER --> PASS["Scene Render<br/>FBO Cap 3840px / Mipmaps<br/>Optional Rgba16Float HDR + Bloom<br/>Isolated composelayer FBOs"]
    TEXUP --> PASS
    PASS --> BLIT["scene_blit.wgsl<br/>Cover/Contain + align_x/align_y"]
```

- **Texture & VRAM Safety:** Uploaded RGBA8 textures are clamped to `MAX_UPLOAD_RGBA8_DIM = 4096` (bounded by `device.limits().max_texture_dimension_2d`), staged in batches flushed every `TEXTURE_UPLOAD_FLUSH_BYTES = 64 MiB`, wrapped in `wgpu` `OutOfMemory` error scopes, and deduplicated across monitors via `Weak<SharedGpuTexture>` in `gpu.rs`.
- **Effect & Compose Sharpness:** Effect FBOs scale up to `MAX_EFFECT_FBO_DIM = 3840`. Contiguous `TEX` mipmap chains are uploaded when `mip_level_count > 1`. Scenes with `bloom` enabled (or `VITRAIL_HDR_FBO=1`) allocate `Rgba16Float` FBOs and run a quarter-res separable 2D bloom pass before tone-mapped blit. `composelayer` (`copybackground: false`) groups render into isolated transparent offscreen FBOs (`__vitrail_compose_<idx>`) before compositing.
- **Dynamic Scene Features:** `cosmic-text` 2D text layers (`96.0 / 72.0` pt-to-px scale, alignment pivot, attached effects), `MDLV`/`MDLS`/`MDLA` puppet skinning + `MDAT` bone attachments, CPU+GPU particles, timeline animations, PipeWire `@DEFAULT_MONITOR@` FFT (`rustfft`), and sandboxed `rquickjs` `SceneScript` (`32 MiB` heap, `512 KiB` stack, `15 ms` call timeout, `64 KiB` `localStorage`, max 32 timers / 16 fires per frame).

### 3.2 Video, Web, and Control Loops

- **Video (`vitrail-render/src/video.rs`):** FFmpeg 9 (`ffmpeg-the-third`) decodes `.mp4`/`.webm`/`.mkv` using Vulkan Video / CUDA / VA-API with automatic software fallback, sharing decoded streams via `SharedVideoPool`. Frames upload to `wgpu` and present through `video_yuv.wgsl` (NV12/P010) with `align_x`/`align_y` framing and PipeWire audio output.
- **Web (`vitrail-daemon/src/web_host.rs` + `vitrail-web-helper`):** Spawns `vitrail-web-helper` per active web output, serving local assets over an ephemeral sandboxed `127.0.0.1` HTTP Range server with a JS bridge for user properties and audio reactivity.
- **Daemon & Power Policy (`vitrail-daemon/src/main.rs` + `vitrail-platform`):** A `calloop` event loop manages independent per-monitor VSync (`OutputRenderBackend::{Wgpu, Web}`), `--on-demand` output binding and `ClearOutput`, compositor observers (`Hyprland`, `Sway`, `Niri`, `zwlr_foreign_toplevel_management_v1`, `x11rb` X11 fallback), and `systemd-logind` lock/suspend GPU drain/resume.

---

## 4. Codebase Navigation Map

Use this index to jump straight to the relevant file before searching:

| Subsystem | Primary Files | Key Symbols / Responsibilities |
| :--- | :--- | :--- |
| **IPC & Config** | `crates/vitrail-proto/src/{lib,ipc,config}.rs` | `WallpaperSpec`, `Request`/`Response`, `MAX_FRAME_BYTES`, `daemon.sock`, `active.toml` |
| **Display & Compositors** | `crates/vitrail-platform/src/{wayland,compositor,hyprland,sway,niri,x11,logind}.rs` | `DisplayBackend`, `OutputKey`, `WaylandEvent::PointerClick`, `HyprlandObserver`, `logind` |
| **PKG / TEX / MDL / Scene** | `crates/vitrail-format/src/{pkg,tex,mdl,scene,particle,properties,vfs}.rs` | `PkgArchive`, `TexFile`, `MdlMesh`, `SceneVfs`, `ProjectJson` |
| **Shader Compiler** | `crates/vitrail-shader/src/{preprocess,stdlib,rewrite,naga_fixup,cache,lib}.rs` | `COMPILER_CACHE_VERSION`, `normalize_hlsl_ir`, varying `@location` matching, `common_*.h` |
| **2D Scene Renderer** | `crates/vitrail-render/src/{scene,gpu,text,particles,procedural,audio_fft,scene_audio}.rs` | `SceneWallpaper`, `SharedGpuTexture`, `MAX_EFFECT_FBO_DIM`, `MAX_UPLOAD_RGBA8_DIM`, `TextRasterizer` |
| **SceneScript Runtime** | `crates/vitrail-render/src/scenescript.rs` | `SceneScriptEngine`, `MAX_MEMORY_BYTES`, `CALL_TIMEOUT_NANOS`, `createLayer`, `notify_cursor_click` |
| **Video & Blit Shaders** | `crates/vitrail-render/src/video.rs`, `crates/vitrail-render/src/shaders/{scene_blit,video_yuv}.wgsl` | `VideoWallpaper`, `SharedVideoPool`, `align_x`/`align_y`, `fs_bloom_extract`/`fs_bloom_blur` |
| **Daemon & Web Host** | `crates/vitrail-daemon/src/{main,web_host}.rs` | `calloop` loop, `OutputRenderBackend`, `--on-demand`, `WebHost` |
| **Steam & Catalog** | `crates/vitrail-steam/src/{auth,keyring_store,workshop,vdf}.rs`, `crates/vitrail-catalog/src/{lib,thumbs}.rs` | `WorkshopQuery`, `oo7` keyring, `catalog.db`, 3-tier thumbnails |
| **CLI & Compat Scan** | `crates/vitrail-cli/src/{main,compat,steam_cmd}.rs` | `vitrailctl`, `compat-scan`, `--align-x`/`--align-y` |
| **GPUI Desktop UI** | `crates/vitrail-ui/src/{theme,app,ipc_client,workshop_view,rules_view}.rs` | Cathedral Glass tokens, `components/primitives/`, `display_dock.rs`, `filter_drawer.rs` |

---

## 5. Related Documentation

- [Architecture Decision Records (`docs/adr/`)](adr/README.md)
- [Clean-Room Specifications (`specs/`)](../specs/README.md)
- [Design System (`docs/DESIGN_SYSTEM.md`)](DESIGN_SYSTEM.md) and [Brand Guide (`docs/BRAND.md`)](BRAND.md)
- [Contributing Guide (`CONTRIBUTING.md`)](../CONTRIBUTING.md) and [Security Policy (`SECURITY.md`)](../SECURITY.md)
