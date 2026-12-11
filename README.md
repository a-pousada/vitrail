<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/brand/vitrail-banner-dark.svg" />
  <source media="(prefers-color-scheme: light)" srcset="assets/brand/vitrail-banner-light.svg" />
  <img alt="Vitrail — Native Rust Live Wallpaper Engine for Wayland and Linux" src="assets/brand/vitrail-banner-dark.svg" width="100%" />
</picture>

<br />

[![CI](https://github.com/a-pousada/vitrail/actions/workflows/ci.yml/badge.svg)](https://github.com/a-pousada/vitrail/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/a-pousada/vitrail?include_prereleases&style=flat-square)](https://github.com/a-pousada/vitrail/releases)
[![Rust 2024](https://img.shields.io/badge/Rust-2024%20Edition-f97316?style=flat-square&logo=rust&logoColor=white)](Cargo.toml)
[![License: AGPL-3.0-or-later](https://img.shields.io/badge/License-AGPL--3.0--or--later-34d399?style=flat-square)](LICENSE)

**A clean-room, GPU-native live wallpaper engine for Wayland and Linux written in Rust.**

[Installation](#installation) · [Building from Source](#building-from-source) · [Quick Start](#quick-start) · [Quality Profiles](#quality-profiles) · [Compositors](#compositor-support) · [Architecture](#architecture)

</div>

---

## Overview

Vitrail runs Wallpaper Engine 2D/3D scenes, hardware-decoded videos, interactive web wallpapers, and procedural shaders natively on Wayland (`zwlr_layer_shell_v1`) and X11.

- **Clean-room Wallpaper Engine runtime:** Native parsers for `PKGV0001..0024`, `TEXV`/`TEXI`/`TEXB`/`TEXS` (LZ4, BC1–BC7, FreeImage, MP4-in-TEX), `MDLV`/`MDLS`/`MDAT`/`MDLA` skeletal puppets and bone attachments, multi-pass/multi-FBO effects compiled via `naga 30` (GLSL to WGSL with BLAKE3 disk cache), CPU+GPU particles, timeline animations, 2D `cosmic-text` layers, sandboxed `rquickjs` SceneScript, multi-track scene audio, and demand-driven PipeWire `@DEFAULT_MONITOR@` FFT audio reactivity.
- **Zero-copy Vulkan Video playback:** Shares the `wgpu` Vulkan device with FFmpeg (`AVVulkanDeviceContext`) on FFmpeg 7.1+ to decode and blit 4K 60 FPS video directly on the GPU, with automatic fallback to standard Vulkan / CUDA / VA-API / software decoding.
- **GPU BC3 compression and VRAM control:** Compresses large uncompressed RGBA8 scene textures to BC3 on the GPU via WGSL compute shader with a 512 MiB BLAKE3 LRU disk cache, shares textures and compiled pipelines across monitors, and optionally unloads GPU VRAM when covered by fullscreen windows.
- **Isolated Web wallpapers:** Spawns `vitrail-web-helper` (WebKitGTK) on demand only when a web wallpaper is assigned, keeping `vitraild` at 0 MB WebKit overhead otherwise.
- **Native Steam Workshop integration:** Discovers local Steam libraries (`libraryfolders.vdf`), indexes wallpapers in SQLite WAL with a 3-tier thumbnail cache, and supports native QR / credentials / Steam Guard authentication (`oo7` Secret Service keyring) for browsing and downloading Workshop `431960` items.
- **Separated daemon, CLI, and UI:** `vitraild` stays lightweight in the background; `vitrail` (GPUI) frees 100% of its memory when closed; `vitrailctl` exposes full scriptable control over Unix socket IPC.

---

## Installation

All packages bundle the complete runtime (`vitraild`, `vitrail`, `vitrailctl`, systemd user unit, desktop entry, and hicolor icons) so IPC versions always stay in sync.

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
# Build from source release tag with makepkg
git clone https://github.com/a-pousada/vitrail.git
cd vitrail/packaging/aur/vitrail
makepkg -si
```

> To build `vitrail-web-helper` alongside the core binaries on Arch, install `gtk4-layer-shell` and `webkitgtk-6.0` before running `makepkg`.

### Debian 13 (Trixie) & Ubuntu 24.04 LTS

Download the `.deb` matching your distribution from [GitHub Releases](https://github.com/a-pousada/vitrail/releases) (Debian 13 uses `libavcodec61` with Vulkan Video zero-copy enabled; Ubuntu 24.04 uses `libavcodec60` with standard HW/SW decode fallback):

```bash
# Ubuntu 24.04 LTS
sudo apt install ./vitrail_*_ubuntu24.04_amd64.deb

# Debian 13 (Trixie)
sudo apt install ./vitrail_*_debian13_amd64.deb
```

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

---

## Building from Source

Vitrail uses Rust **Edition 2024** (requires Rust 1.85+ via `rustup` or Nix) and FFmpeg **5.1–9.0** (`7.1+` recommended for Vulkan Video zero-copy).

### With Nix (`nix develop`)

Provides the exact pinned toolchain, `mold`, Vulkan/Wayland/FFmpeg/PipeWire/WebKitGTK headers, and `cargo-deny`:

```bash
git clone https://github.com/a-pousada/vitrail.git
cd vitrail
nix develop

cargo build --release
cargo test --workspace
```

### Native Linux Dependencies

Install system build headers for your distribution:

<details>
<summary>Arch Linux / CachyOS</summary>

```bash
sudo pacman -S --needed base-devel clang cmake pkgconf rust \
  ffmpeg fontconfig freetype2 libpulse libx11 libxcb libxcursor libxi \
  libxkbcommon libxkbcommon-x11 sqlite vulkan-headers vulkan-icd-loader wayland
```

</details>

<details>
<summary>Debian 13 / Ubuntu 24.04</summary>

```bash
sudo apt-get install -y build-essential clang cmake pkg-config libclang-dev \
  libavcodec-dev libavformat-dev libavutil-dev libswscale-dev libswresample-dev \
  libfontconfig1-dev libfreetype-dev libgl-dev libpulse-dev libsqlite3-dev \
  libvulkan-dev libwayland-dev libx11-dev libxcb1-dev libxcursor-dev \
  libxi-dev libxkbcommon-dev libxkbcommon-x11-dev
```

</details>

<details>
<summary>Fedora 42+</summary>

```bash
sudo dnf install -y gcc gcc-c++ clang clang-devel cmake pkgconf-pkg-config \
  ffmpeg-free-devel fontconfig-devel freetype-devel mesa-libGL-devel \
  pulseaudio-libs-devel sqlite-devel vulkan-headers vulkan-loader-devel \
  wayland-devel libX11-devel libxcb-devel libXcursor-devel libXi-devel \
  libxkbcommon-devel libxkbcommon-x11-devel
```

</details>

Compile the core binaries (excluding `vitrail-web-helper` if `gtk4-layer-shell-0` / `webkitgtk-6.0` headers are not installed):

```bash
cargo build --release --bin vitrail --bin vitraild --bin vitrailctl
cargo test --workspace --exclude vitrail-web-helper
```

Install binaries, desktop entry, icons, and systemd unit manually (optional):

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

---

## Quick Start

Start the daemon (or enable `vitraild.service`) and open the desktop app:

```bash
vitraild &
vitrail
```

### Controlling Vitrail via `vitrailctl`

```bash
# Inspect monitors, refresh rates, active FPS, quality profile, and video backend
vitrailctl status

# Apply a 2D/3D Scene, Video, or Web wallpaper
vitrailctl set --output all --scene /path/to/workshop/item
vitrailctl set --output DP-3 --scene /path/to/workshop/item --fit cover --align-x 0.5 --align-y 0.35 --fps-limit 60
vitrailctl set --output DP-1 --video /path/to/loop.mp4 --muted true
vitrailctl set --output DP-3 --web /path/to/web-wallpaper

# Apply directly by Steam Workshop ID from the local catalog
vitrailctl apply 3341577331 --output all

# Remove Vitrail's layer-shell surface from an output (useful with `vitraild --on-demand`)
vitrailctl clear --output DP-1

# Switch global wallpaper quality profile in real time (no daemon restart)
vitrailctl quality balanced
vitrailctl quality eco --free-vram-fullscreen true --free-vram-delay 5
vitrailctl quality high --fps-cap 120

# Override quality preset for a single monitor
vitrailctl set --output DP-1 --quality eco

# Configure automatic pause and power rules
vitrailctl rules --pause-fullscreen true --pause-maximize true --throttle-occupied-fps 15 --pause-on-battery true

# Manage playlists and Steam Workshop
vitrailctl playlist list
vitrailctl steam status

# Run offline shader and asset compatibility diagnostics
vitrailctl compat-scan --dir /path/to/workshop/content/431960 --json
```

---

## Quality Profiles

Vitrail exposes live quality profiles via `vitrailctl quality` and the **Rules** tab in the UI, with optional per-output overrides:

| Preset | FBO Resolution | Max Texture | FPS Cap | Bloom / HDR | Fullscreen VRAM Unload |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **`eco`** | 0.75x monitor | 1024 px | 30 FPS | Off (`Rgba8Unorm`) | Enabled (5 s) |
| **`balanced`** *(default)* | 1.0x monitor | 2048 px | 60 FPS | Quarter-res (`Rgba8Unorm`) | Enabled (10 s) |
| **`high`** | 1.0x monitor | 4096 px | Native | Half-res (`Rgba16Float`) | Optional |
| **`ultra`** | Native scene ortho | 8192 px | Native | Half-res (`Rgba16Float`) | Optional |

Individual knobs (`--match-monitor`, `--fbo-scale`, `--effect-scale`, `--max-texture-dim`, `--mipmaps`, `--fps-cap`, `--hdr-fp16`, `--bloom-tier`, `--particle-density`, `--free-vram-fullscreen`, `--free-vram-delay`) can also be tuned directly in `custom` mode.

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
| Active configuration & quality/power rules | `~/.config/vitrail/active.toml` |
| Daemon IPC Unix socket | `$XDG_RUNTIME_DIR/vitrail.sock` |
| Local SQLite catalog & thumbnails | `$XDG_CACHE_HOME/vitrail/` |
| Compiled WGSL shaders & BC3 texture cache | `$XDG_CACHE_HOME/vitrail/{shaders,bc3}/` |
| Managed Workshop downloads | `$XDG_DATA_HOME/vitrail/workshop/content/431960/` |

### Documentation

- [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) — Crate boundaries, runtime pipelines, and codebase navigation map.
- [`docs/adr/`](docs/adr/README.md) — Architecture Decision Records.
- [`specs/README.md`](specs/README.md) — Clean-room format, shader dialect, Steam Workshop, and compositor specifications.
- [`CONTRIBUTING.md`](CONTRIBUTING.md) — Development workflow, clean-room rules, `compat-scan` regression workflow, and PR checklist.
- [`SECURITY.md`](SECURITY.md) — Vulnerability disclosure policy and threat model.

---

## License

Vitrail is licensed under the **GNU Affero General Public License v3.0 or later** ([`LICENSE`](LICENSE)). All format parsers and shader compatibility layers are clean-room implementations written from specification.
