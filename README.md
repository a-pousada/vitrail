<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/brand/vitrail-banner-dark.png" />
  <source media="(prefers-color-scheme: light)" srcset="assets/brand/vitrail-banner-light.png" />
  <img alt="Vitrail — Native Rust Live Wallpaper Engine for Wayland and Linux" src="assets/brand/vitrail-banner-dark.png" width="100%" />
</picture>

<br />

[![CI](https://img.shields.io/github/actions/workflow/status/a-pousada/vitrail/ci.yml?branch=main&style=flat-square&label=CI&labelColor=09090b&color=18181b)](https://github.com/a-pousada/vitrail/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/a-pousada/vitrail?include_prereleases&style=flat-square&label=Release&labelColor=09090b&color=1d4ed8)](https://github.com/a-pousada/vitrail/releases)
[![Rust 2024](https://img.shields.io/badge/Rust-2024%20Edition-18181b?style=flat-square&labelColor=09090b&logo=rust&logoColor=f4f4f5)](Cargo.toml)
[![License: AGPL-3.0-or-later](https://img.shields.io/badge/License-AGPL--3.0--or--later-18181b?style=flat-square&labelColor=09090b)](LICENSE)

**A clean-room, GPU-native live wallpaper engine for Wayland and Linux written in Rust.**

[Overview](#overview) · [Interface](#interface) · [Quick Start](#quick-start) · [Installation](#installation) · [Quality Profiles](#quality-profiles) · [Compositors](#compositor-support) · [Architecture](#architecture) · [License](#license)

</div>

---

## Overview

Vitrail runs Wallpaper Engine 2D/3D scenes, hardware-decoded videos, interactive web wallpapers, and procedural shaders natively on Wayland (`zwlr_layer_shell_v1`) and X11.

- **Clean-room Wallpaper Engine runtime:** Native parsers for `PKGV0001..0024`, `TEXV`/`TEXI`/`TEXB`/`TEXS` (LZ4, BC1–BC7, FreeImage, MP4-in-TEX), `MDLV`/`MDLS`/`MDAT`/`MDLA` skeletal puppets and bone attachments, multi-pass/multi-FBO effects compiled via `naga 30` (GLSL to WGSL with BLAKE3 disk cache), CPU+GPU particles, timeline animations, 2D `cosmic-text` layers, sandboxed `rquickjs` SceneScript, multi-track scene audio, and demand-driven PipeWire `@DEFAULT_MONITOR@` FFT audio reactivity.
- **Zero-copy Vulkan Video playback:** Shares the `wgpu` Vulkan device with FFmpeg (`AVVulkanDeviceContext`) on FFmpeg 7.1+ to decode and blit 4K 60 FPS video directly on the GPU, with automatic fallback to standard Vulkan, CUDA, VA-API, or software decoding.
- **GPU BC3 compression and VRAM management:** Compresses large uncompressed RGBA8 scene textures to BC3 on the GPU via WGSL compute shader with a 512 MiB BLAKE3 LRU disk cache, shares textures and compiled pipelines across monitors, and optionally unloads GPU VRAM when covered by fullscreen windows.
- **GPU transitions, per-wallpaper persistence, and Matugen sync:** Includes 10 clean-room GPU transition shaders (`vitrail-prism`, `crossfade`, `wipe`, `ripple`, `ink-draw`, `spinning-slats`, `tile-relay`, `glitch`, `sand-flow`, `random`), sparse per-wallpaper overrides and named property presets in `wallpapers.toml`, and asynchronous Matugen v2/v4 palette sync with custom shell hooks.
- **Isolated Web wallpapers:** Spawns `vitrail-web-helper` (WebKitGTK) on demand only when a web wallpaper is assigned, keeping `vitraild` at 0 MB WebKit overhead otherwise.
- **Native Steam Workshop integration:** Discovers local Steam libraries (`libraryfolders.vdf`), indexes wallpapers in SQLite WAL with a 3-tier thumbnail cache, and supports native QR, credentials, and Steam Guard authentication (`oo7` Secret Service keyring) for browsing and downloading Workshop `431960` items.
- **Isolated daemon, GPUI app, and CLI:** `vitraild` runs lightweight in the background; `vitrail` (GPUI) frees 100% of its memory when closed; `vitrailctl` exposes full scriptable control over Unix socket IPC.

---

## Interface

The desktop manager (`vitrail`, built with `gpui-kit`) follows a **Grisaille & Refraction + Swiss Brutalism** design system: pure obsidian surfaces (`#09090B`), `1px` lead-came borders (`#222228`), dry rectangular geometry, monospace technical telemetry, and selective Chartres cobalt (`#2563EB` / `#3B82F6`) and amber (`#D97706` / `#F59E0B`) accents so moving wallpaper artwork stays completely unobstructed.

<!--
Showcase screenshots can be captured on Wayland with `./scripts/capture-ui.sh library`
and `./scripts/capture-ui.sh inspector`, then embedded here once saved under `assets/brand/`:

<p align="center">
  <img src="assets/brand/vitrail-ui-library.png" alt="Vitrail Library Contact Sheet and Displays Dock" width="100%" />
</p>
<p align="center">
  <img src="assets/brand/vitrail-ui-inspector.png" alt="Vitrail Right Inspector with Live Properties" width="100%" />
</p>
-->

| Workspace / Panel | Capabilities |
| :--- | :--- |
| **`Library` & `Favorites`** | Contact-sheet `16:9` grid (`S · M · L` density) with unobstructed thumbnails and opaque `#111114` metadata footers, unified top bar (`ALL \| SCENES \| VIDEOS \| WEB`), instant search (`/`), Steam tag/resolution/orientation filter drawer, and compact multi-monitor `DISPLAYS` dock. |
| **`Inspector`** | Flush right panel with `1px` Cobalt-to-Amber specular hairline, `16:9` hero preview, full-width Apply CTA, and two dedicated tabs: **`DISPLAY`** (`Fit`, `Quality` override, master audio, tags) and **`PROPERTIES · N`** (live property search, named presets, cobalt toggles, thin `2px` sliders, square color swatches). |
| **`Workshop`** | Native Steam Workshop `431960` browser with QR / credentials / Steam Guard sign-in (`oo7` keyring), faceted tag filters, pagination, pre-download details inspector, and direct `Get & Apply`. |
| **`Rules`** | Live global quality presets, Hyprland/compositor fullscreen & maximize auto-pause, occupied-workspace FPS throttling, GPU transition configuration with instant preview, asynchronous Matugen theme sync, and built-in procedural shaders. |
| **`Playlists`** | Per-monitor tag-filtered playlists with interval rotation, shuffle/sequential playback, and synchronized multi-monitor switching. |

<details>
<summary>Keyboard Shortcuts</summary>

| Key | Action |
| :--- | :--- |
| `1` – `5` | Switch between `Library`, `Favorites`, `Workshop`, `Rules`, and `Playlists` |
| `/` | Focus search bar |
| `Arrow Keys` | Navigate contact-sheet wallpaper grid |
| `Enter` | Apply selected wallpaper to active target |
| `Space` | Toggle non-destructive Instant Live Preview |
| `F` | Toggle favorite on inspected wallpaper |
| `I` | Toggle right Inspector panel |
| `[` / `B` | Collapse or expand left sidebar |
| `D` | Collapse or expand bottom `DISPLAYS` bar |
| `P` | Pause or resume all wallpapers globally |
| `?` | Open keyboard shortcuts reference |
| `Esc` | Close modal, blur search, or revert live preview |

</details>

---

## Quick Start

Start the background daemon (or enable `vitraild.service`) and open the desktop manager:

```bash
vitraild &
vitrail
```

### Controlling Vitrail via `vitrailctl`

```bash
# Inspect monitors, refresh rates, active FPS, quality profile, transitions, and video backend
vitrailctl status

# Apply a 2D/3D Scene, Video, or Web wallpaper
vitrailctl set --output all --scene /path/to/workshop/item
vitrailctl set --output DP-3 --scene /path/to/workshop/item --fit cover --align-x 0.5 --align-y 0.35 --fps-limit 60
vitrailctl set --output DP-1 --video /path/to/loop.mp4 --muted true
vitrailctl set --output DP-3 --web /path/to/web-wallpaper

# Apply directly by Steam Workshop ID (with optional one-shot GPU transition)
vitrailctl apply 3341577331 --output all --transition vitrail-prism --duration 850

# Span a single video or scene across all connected monitors
vitrailctl span /path/to/ultrawide-loop.mp4 --fit cover

# Remove Vitrail's layer-shell surface from an output (useful with `vitraild --on-demand`)
vitrailctl clear --output DP-1

# Switch global wallpaper quality profile in real time (no daemon restart)
vitrailctl quality balanced
vitrailctl quality eco --free-vram-fullscreen true --free-vram-delay 5
vitrailctl quality high --fps-cap 120

# Override quality preset for a single monitor or persist per-wallpaper preferences (wallpapers.toml)
vitrailctl set --output DP-1 --quality eco
vitrailctl prefs list
vitrailctl prefs set 3341577331 --muted true --quality balanced

# Configure or preview GPU wallpaper transitions
vitrailctl transition set vitrail-prism --duration 900 --easing ease-out-cubic --origin cursor
vitrailctl transition preview --kind ripple

# Configure automatic pause, power rules, and Matugen palette sync
vitrailctl rules --pause-fullscreen true --pause-maximize true --throttle-occupied-fps 15 --pause-on-battery true
vitrailctl matugen set --mode dark --scheme scheme-tonal-spot
vitrailctl matugen run

# Manage playlists, Steam Workshop, and offline shader compatibility diagnostics
vitrailctl playlist list
vitrailctl steam status
vitrailctl compat-scan --dir /path/to/workshop/content/431960 --json
```

---

## Installation

> [!NOTE]
> All distribution packages bundle the complete runtime (`vitraild`, `vitrail`, `vitrailctl`, systemd user unit, desktop entry, and hicolor icons) so IPC protocol versions always stay in sync.

### NixOS & Nix Flakes

Pre-built binaries are served from Cachix (`vitrail.cachix.org`):

```nix
# /etc/nixos/configuration.nix (or flake nixConfig)
nix.settings = {
  extra-substituters = [ "https://vitrail.cachix.org" ];
  extra-trusted-public-keys = [
    "vitrail.cachix.org-1:uRUKhVSpnBR0igdbR9MSzrBqFE2+qwwfbMNAOfLSIFo="
  ];
};
```

Install or run directly with flakes:

```bash
# Install full package (vitrail, vitraild, vitrailctl, vitrail-web-helper, desktop entry, icons, systemd unit)
nix profile install github:a-pousada/vitrail

# Run once without installing
nix run github:a-pousada/vitrail

# Headless daemon + CLI only (no GPUI or WebKitGTK in runtime closure)
nix build github:a-pousada/vitrail#vitrail-daemon
```

#### Home Manager Module

```nix
# flake.nix
{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    vitrail.url = "github:a-pousada/vitrail";
  };
}
```

```nix
# home.nix
{ inputs, ... }:
{
  imports = [ inputs.vitrail.homeManagerModules.default ];

  services.vitrail = {
    enable = true;
    # Optional: only bind layer-shell surfaces to explicitly assigned monitors
    extraArgs = [ "--on-demand" ];
  };
}
```

### Arch Linux / CachyOS

Download the pre-built Arch tarball from [GitHub Releases](https://github.com/a-pousada/vitrail/releases) or build a local pacman package using the templates in [`packaging/aur/`](packaging/aur/):

```bash
git clone https://github.com/a-pousada/vitrail.git
cd vitrail/packaging/aur/vitrail
makepkg -si
```

> [!TIP]
> To build `vitrail-web-helper` alongside the core binaries on Arch, install `gtk4-layer-shell` and `webkitgtk-6.0` before running `makepkg`.

### Debian 13 (Trixie) & Ubuntu 24.04 LTS

Download the `.deb` matching your distribution from [GitHub Releases](https://github.com/a-pousada/vitrail/releases):

```bash
# Ubuntu 24.04 LTS
sudo apt install ./vitrail_*_ubuntu24.04_amd64.deb

# Debian 13 (Trixie)
sudo apt install ./vitrail_*_debian13_amd64.deb
```

> [!NOTE]
> Debian 13 builds against `libavcodec61` with Vulkan Video zero-copy enabled; Ubuntu 24.04 builds against `libavcodec60` with standard HW/SW decode fallback.

### Fedora 42+

Download the `.rpm` from [GitHub Releases](https://github.com/a-pousada/vitrail/releases). It works with both stock Fedora `ffmpeg-free` and RPM Fusion `ffmpeg-libs`:

```bash
sudo dnf install ./vitrail-*.fc42.x86_64.rpm
```

### Enabling the Background Service (`systemd --user`)

After installing via `.deb`, `.rpm`, Arch package, or `nix profile`:

```bash
systemctl --user daemon-reload
systemctl --user enable --now vitraild.service
```

### Building from Source

Vitrail uses Rust **Edition 2024** (Rust 1.85+ via `rustup` or Nix) and FFmpeg **5.1–9.0** (`7.1+` recommended for Vulkan Video zero-copy).

With Nix (`nix develop` provides the pinned toolchain, `mold`, Vulkan/Wayland/FFmpeg/PipeWire/WebKitGTK headers, and `cargo-deny`):

```bash
git clone https://github.com/a-pousada/vitrail.git
cd vitrail
nix develop

cargo build --release
cargo test --workspace
```

<details>
<summary>Native Linux Build Dependencies (Arch, Debian/Ubuntu, Fedora)</summary>

**Arch Linux / CachyOS**

```bash
sudo pacman -S --needed base-devel clang cmake pkgconf rust \
  ffmpeg fontconfig freetype2 libpulse libx11 libxcb libxcursor libxi \
  libxkbcommon libxkbcommon-x11 sqlite vulkan-headers vulkan-icd-loader wayland
```

**Debian 13 / Ubuntu 24.04**

```bash
sudo apt-get install -y build-essential clang cmake pkg-config libclang-dev \
  libavcodec-dev libavformat-dev libavutil-dev libswscale-dev libswresample-dev \
  libfontconfig1-dev libfreetype-dev libgl-dev libpulse-dev libsqlite3-dev \
  libvulkan-dev libwayland-dev libx11-dev libxcb1-dev libxcursor-dev \
  libxi-dev libxkbcommon-dev libxkbcommon-x11-dev
```

**Fedora 42+**

```bash
sudo dnf install -y gcc gcc-c++ clang clang-devel cmake pkgconf-pkg-config \
  ffmpeg-free-devel fontconfig-devel freetype-devel mesa-libGL-devel \
  pulseaudio-libs-devel sqlite-devel vulkan-headers vulkan-loader-devel \
  wayland-devel libX11-devel libxcb-devel libXcursor-devel libXi-devel \
  libxkbcommon-devel libxkbcommon-x11-devel
```

Compile the core binaries (excluding `vitrail-web-helper` when `gtk4-layer-shell-0` / `webkitgtk-6.0` headers are not installed):

```bash
cargo build --release --bin vitrail --bin vitraild --bin vitrailctl
cargo test --workspace --exclude vitrail-web-helper
```

</details>

<details>
<summary>Manual System Installation (`install -Dm755`)</summary>

```bash
sudo install -Dm755 target/release/vitrail /usr/local/bin/vitrail
sudo install -Dm755 target/release/vitraild /usr/local/bin/vitraild
sudo install -Dm755 target/release/vitrailctl /usr/local/bin/vitrailctl
sudo install -Dm644 packaging/desktop/vitrail.desktop /usr/local/share/applications/vitrail.desktop
sudo install -Dm644 packaging/icons/vitrail.svg /usr/local/share/icons/hicolor/scalable/apps/vitrail.svg
sudo install -Dm644 packaging/icons/vitrail-symbolic.svg /usr/local/share/icons/hicolor/symbolic/apps/vitrail-symbolic.svg
sudo install -Dm644 packaging/icons/vitrail-128.png /usr/local/share/icons/hicolor/128x128/apps/vitrail.png
sudo install -Dm644 packaging/icons/vitrail-256.png /usr/local/share/icons/hicolor/256x256/apps/vitrail.png
install -Dm644 packaging/systemd/vitraild.service ~/.config/systemd/user/vitraild.service
sed -i 's|/usr/bin/vitraild|/usr/local/bin/vitraild|' ~/.config/systemd/user/vitraild.service
```

</details>

---

## Quality Profiles

Vitrail exposes live quality profiles via `vitrailctl quality` and the **Rules** tab in the UI, with optional per-output and per-wallpaper overrides:

| Preset | FBO Resolution | Max Texture | FPS Cap | Bloom / HDR | Fullscreen VRAM Unload |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **`eco`** | 0.75x monitor | 1024 px | 30 FPS | Off (`Rgba8Unorm`) | Enabled (5 s) |
| **`balanced`** *(default)* | 1.0x monitor | 2048 px | 60 FPS | Quarter-res (`Rgba8Unorm`) | Enabled (10 s) |
| **`high`** | 1.0x monitor | 4096 px | Native | Half-res (`Rgba16Float`) | Optional |
| **`ultra`** | Native scene ortho | 8192 px | Native | Half-res (`Rgba16Float`) | Optional |

> [!TIP]
> Individual knobs (`--match-monitor`, `--fbo-scale`, `--effect-scale`, `--max-texture-dim`, `--mipmaps`, `--fps-cap`, `--hdr-fp16`, `--bloom-tier`, `--particle-density`, `--free-vram-fullscreen`, `--free-vram-delay`) can also be tuned directly in `custom` mode.

---

## Compositor Support

| Environment | Surface Protocol | Smart Pause / Workspace Tracking | Cursor Parallax |
| :--- | :--- | :--- | :--- |
| **Hyprland** (`0.56+` / `0.57+`) | `zwlr_layer_shell_v1` | Native IPC (`socket2`): fullscreen, maximize, occupied | Native IPC |
| **Sway** | `zwlr_layer_shell_v1` | Native i3/Sway IPC | Supported |
| **Niri** | `zwlr_layer_shell_v1` | Native Niri IPC | Supported |
| **Other wlroots compositors** | `zwlr_layer_shell_v1` | `zwlr_foreign_toplevel_management_v1` | Wayland surface |
| **X11 (Fallback)** | RandR + EWMH desktop window | `_NET_WM_STATE` fullscreen & visibility | X11 pointer query |

---

## Architecture

Vitrail keeps the background renderer, interactive desktop UI, CLI, and WebKit helper strictly isolated:

```mermaid
flowchart LR
    UI["vitrail (GPUI App)"] -- "Unix Socket IPC" --> DAEMON["vitraild (Background Daemon)"]
    CLI["vitrailctl (CLI)"] -- "Unix Socket IPC" --> DAEMON
    DAEMON --> PLAT["vitrail-platform<br/>Wayland Layer-Shell / X11<br/>Hyprland · Sway · Niri · logind"]
    DAEMON --> RENDER["vitrail-render<br/>wgpu 30 · Scene · Video · Procedural<br/>Vulkan Zero-Copy · BC3 Cache · PipeWire FFT"]
    DAEMON -. "On-Demand" .-> WEB["vitrail-web-helper<br/>Isolated WebKitGTK"]
    RENDER --> FORMAT["vitrail-format + vitrail-shader<br/>PKG/TEX/MDL/Scene · Naga GLSL to WGSL"]
    UI --> STEAM["vitrail-steam + vitrail-catalog<br/>Steamroom · Keyring · SQLite WAL"]
```

### Runtime Paths

| Purpose | Path |
| :--- | :--- |
| Active configuration, transitions, Matugen & rules | `~/.config/vitrail/active.toml` |
| Per-wallpaper preferences & named property presets | `~/.config/vitrail/wallpapers.toml` |
| Daemon IPC Unix socket | `$XDG_RUNTIME_DIR/vitrail.sock` |
| Local SQLite catalog & thumbnails | `$XDG_CACHE_HOME/vitrail/` |
| Compiled WGSL shaders & BC3 texture cache | `$XDG_CACHE_HOME/vitrail/{shaders,bc3}/` |
| Managed Workshop downloads | `$XDG_DATA_HOME/vitrail/workshop/content/431960/` |

### Documentation

| Document | Scope |
| :--- | :--- |
| [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) | Crate boundaries, runtime pipelines, and codebase navigation map |
| [`docs/adr/`](docs/adr/README.md) | Architecture Decision Records |
| [`docs/DESIGN_SYSTEM.md`](docs/DESIGN_SYSTEM.md) | Grisaille & Refraction GPUI token specification, scales, and primitives |
| [`docs/BRAND.md`](docs/BRAND.md) | Logo geometry, icon system, color tokens, and asset regeneration |
| [`specs/README.md`](specs/README.md) | Clean-room format, shader dialect, Steam Workshop, and compositor specifications |
| [`CONTRIBUTING.md`](CONTRIBUTING.md) | Development workflow, clean-room rules, `compat-scan` regression workflow, and PR checklist |
| [`SECURITY.md`](SECURITY.md) | Vulnerability disclosure policy and threat model |

---

## License

Vitrail is licensed under the **GNU Affero General Public License v3.0 or later** ([`LICENSE`](LICENSE)). All format parsers and shader compatibility layers are clean-room implementations written from specification.
