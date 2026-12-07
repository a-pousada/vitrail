<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/brand/vitrail-banner-dark.svg" />
  <source media="(prefers-color-scheme: light)" srcset="assets/brand/vitrail-banner-light.svg" />
  <img alt="Vitrail — Native Rust Live Wallpaper Engine for Wayland & Linux" src="assets/brand/vitrail-banner-dark.svg" width="100%" />
</picture>

<br />

[![Rust 2024](https://img.shields.io/badge/Rust-2024%20Edition-f97316?style=flat-square&logo=rust&logoColor=white)](Cargo.toml)
[![wgpu 30](https://img.shields.io/badge/GPU-wgpu%2030%20%C2%B7%20Vulkan-6e9bff?style=flat-square&logo=vulkan&logoColor=white)](crates/vitrail-render)
[![Wayland + X11](https://img.shields.io/badge/Display-Wayland%20Layer--Shell%20%2B%20X11-f2c45a?style=flat-square&logo=wayland&logoColor=090a0e)](crates/vitrail-platform)
[![Nix Flake](https://img.shields.io/badge/Nix-Flake%20%2B%20Home%20Manager-a887e6?style=flat-square&logo=nixos&logoColor=white)](flake.nix)
[![License: AGPL-3.0](https://img.shields.io/badge/License-AGPL--3.0--or--later-34d399?style=flat-square)](LICENSE)

**A clean-room, GPU-native live wallpaper engine for Wayland and Linux written in Rust.**  
*Render 2D Wallpaper Engine scenes, hardware-accelerated videos, interactive web wallpapers, and procedural shaders across multi-monitor setups — with zero idle GPU waste.*

[Features](#features) · [Architecture](#architecture) · [Installation](#installation) · [Quick Start](#quick-start) · [Compositors](#compositor--backend-support) · [Documentation](#documentation) · [Visual Identity](#visual-identity)

</div>

---

## Features

| Category | Capabilities |
| :--- | :--- |
| **2D Scene Engine (Clean-Room)** | Native `PKGV0001..0024`, `TEXV`/`TEXI`/`TEXB`/`TEXS` (LZ4, BC1/2/3, FreeImage, MP4-in-TEX), `MDLV`/`MDLS`/`MDAT`/`MDLA` skeletal puppets & bone attachments, multi-pass/multi-FBO effects (`naga 30` GLSL→WGSL with BLAKE3 cache), CPU+GPU particles, timeline animations, 2D `cosmic-text` layers, sandboxed `rquickjs` SceneScript, multi-track scene audio, and demand-driven PipeWire `@DEFAULT_MONITOR@` FFT audio reactivity. |
| **Hardware Video Wallpapers** | Zero-stutter `.mp4`/`.webm`/`.mkv` playback via FFmpeg 9 with Vulkan Video / CUDA / VA-API hardware decode + software fallback, seamless EOF looping, shared multi-monitor `SharedVideoPool`, and PipeWire audio output. |
| **Isolated Web Wallpapers** | On-demand `vitrail-web-helper` (WebKitGTK) subprocess that spawns **only** when a web wallpaper is assigned — zero WebKit RAM/VRAM overhead when running Scene, Video, or Procedural wallpapers. |
| **Native Steam Workshop** | Local Steam `libraryfolders.vdf` discovery, SQLite WAL catalog with 3-tier thumbnail cache, and built-in `steamroom` QR / credentials / Steam Guard auth with keyring (`oo7`) and Workshop `431960` browsing & downloading. |
| **Zero-Idle Power Policy** | Independent per-monitor VSync (`60Hz` + `180Hz` mixed refresh rates), automatic pause on fullscreen/maximized windows, occupied-workspace FPS throttling, `systemd-logind` lock & suspend GPU drain/resume, and shared multi-monitor GPU texture caching to prevent VRAM OOM. |
| **GPUI Desktop App (`vitrail`)** | Three-zone obsidian dark-glass desktop UI built with `gpui-kit` and Lucide vector iconography — proportional monitor mini-map, virtualized 16:9 gallery, live property Inspector, Workshop browser, keyboard shortcuts (`?`), and real-time daemon diagnostics. Closing the UI leaves `vitraild` running while freeing 100% of UI memory. |

---

## Architecture

Vitrail strictly separates the lightweight background renderer (`vitraild`), the interactive GPUI manager (`vitrail`), the scriptable CLI (`vitrailctl`), and the on-demand WebKit helper (`vitrail-web-helper`):

```mermaid
flowchart LR
    UI["vitrail (GPUI App)"] -- "Unix Socket IPC" --> DAEMON["vitraild (Background Daemon)"]
    CLI["vitrailctl (CLI)"] -- "Unix Socket IPC" --> DAEMON
    DAEMON --> PLAT["vitrail-platform<br/>Wayland Layer-Shell / X11<br/>Hyprland · Sway · Niri · logind"]
    DAEMON --> RENDER["vitrail-render<br/>wgpu 30 · Scene · Video · Procedural<br/>Shared VRAM Cache · PipeWire FFT"]
    DAEMON -. "On-Demand" .-> WEB["vitrail-web-helper<br/>Isolated WebKitGTK"]
    RENDER --> FORMAT["vitrail-format + vitrail-shader<br/>PKG/TEX/MDL/Scene · Naga GLSL→WGSL"]
    UI --> STEAM["vitrail-steam + vitrail-catalog<br/>Steamroom · Keyring · SQLite WAL"]
```

### Workspace Layout (11 Crates)

| Crate | Responsibility |
| :--- | :--- |
| [`vitrail-proto`](crates/vitrail-proto) | Shared IPC framing, `WallpaperSpec` (`Scene`, `Video`, `Web`, `Procedural`), `OutputPowerPolicy`, atomic `active.toml` |
| [`vitrail-platform`](crates/vitrail-platform) | Wayland `zwlr_layer_shell_v1` + `wp_fractional_scale_v1` + `wp_viewporter`, X11 RandR/EWMH fallback, Hyprland/Sway/Niri observers, `logind` suspend/lock gate |
| [`vitrail-format`](crates/vitrail-format) | Clean-room parsers for `PKG`, `TEX`/`TEXS`, `MDL` (`MDLV`/`MDLS`/`MDAT`/`MDLA`), `scene.json`, particles, and 3-layer `SceneVfs` |
| [`vitrail-shader`](crates/vitrail-shader) | Wallpaper Engine GLSL preprocessor, AGPL-3.0 stdlib, Vulkan GLSL 450 rewriter, typed Naga IR HLSL normalizer, WGSL emitter & BLAKE3 disk cache |
| [`vitrail-render`](crates/vitrail-render) | `wgpu 30` renderer, shared `Weak<SharedGpuTexture>` multi-monitor VRAM cache, Scene/Puppet/Particle/Text/SceneScript runtime, FFmpeg video & PipeWire audio/FFT |
| [`vitrail-steam`](crates/vitrail-steam) | Local Steam library discovery + `network`-gated `steamroom` auth, `oo7` Secret Service keyring, and dual-path Workshop downloader |
| [`vitrail-catalog`](crates/vitrail-catalog) | SQLite WAL catalog (`catalog.db`) with 3-tier static JPEG / hover GIF thumbnail pipeline and dominant-color extraction |
| [`vitrail-daemon`](crates/vitrail-daemon) | `vitraild` — headless `calloop` event loop, multi-monitor surface manager, IPC server, and power-policy scheduler |
| [`vitrail-web-helper`](crates/vitrail-web-helper) | `vitrail-web-helper` — isolated WebKitGTK process for HTML/JS/CSS web wallpapers |
| [`vitrail-cli`](crates/vitrail-cli) | `vitrailctl` — full CLI controller, Steam Workshop commands, and offline `compat-scan` scorecard |
| [`vitrail-ui`](crates/vitrail-ui) | `vitrail` — native GPUI desktop interface for managing monitors, local library, Workshop downloads, and live scene properties |

---

## Installation

### Nix Flake (Recommended)

Run or build directly with Nix:

```bash
# Build all binaries (vitrail, vitraild, vitrailctl, vitrail-web-helper)
nix build github:a-pousada/vitrail

# Or run the flake directly
nix run github:a-pousada/vitrail
```

### NixOS / Home Manager Module

Vitrail ships a declarative Home Manager module (`homeManagerModules.default`) that installs all binaries, generates `~/.config/vitrail/active.toml`, and manages `vitraild.service`:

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

### Building from Source

Inside the Nix development shell (provides Rust toolchain, `mold`, Vulkan/Wayland/FFmpeg/PipeWire/WebKitGTK headers):

```bash
git clone https://github.com/a-pousada/vitrail.git
cd vitrail
nix develop

cargo build --release
cargo test --workspace
```

**Native Linux (Arch / CachyOS, Fedora, Debian / Ubuntu):** if `gtk4-layer-shell-0` or `webkitgtk-6.0` development headers are not installed on your host, build and test the core workspace excluding `vitrail-web-helper`:

```bash
cargo build --release --workspace --exclude vitrail-web-helper
cargo test --workspace --exclude vitrail-web-helper
```

---

## Quick Start

Start the background daemon and launch the desktop UI:

```bash
# 1. Start the headless wallpaper daemon
vitraild &

# 2. Open the GPUI desktop manager (can be closed at any time without stopping vitraild)
vitrail
```

### Controlling Vitrail via `vitrailctl`

```bash
# Inspect monitors, refresh rates, FPS, power policy, and active render path
vitrailctl status

# Apply a 2D Scene wallpaper across all outputs (or a specific output like DP-3)
vitrailctl set --output all --scene /path/to/workshop/item
vitrailctl set --output DP-3 --scene /path/to/workshop/item --fit cover --align-x 0.5 --align-y 0.35 --fps-limit 60

# Apply a hardware-decoded video or interactive web wallpaper
vitrailctl set --output DP-1 --video /path/to/loop.mp4 --muted true
vitrailctl set --output DP-3 --web /path/to/web-wallpaper

# Apply directly by Steam Workshop ID from the local catalog
vitrailctl apply 3341577331 --output all

# Remove Vitrail's surface from a monitor (useful with `vitraild --on-demand`)
vitrailctl clear --output DP-1

# Configure power-saving rules
vitrailctl rules --pause-fullscreen true --pause-maximize true --throttle-occupied-fps 15

# Run offline shader/asset compatibility diagnostics across your Workshop scenes
vitrailctl compat-scan --dir /path/to/workshop/content/431960 --json
```

---

## Compositor & Backend Support

| Environment | Surface Protocol | Smart Pause / Workspace Tracking | Cursor Parallax |
| :--- | :--- | :--- | :--- |
| **Hyprland** (`0.56+` / `0.57+`) | `zwlr_layer_shell_v1` | Native IPC (`socket2`) fullscreen, maximize & occupied | Native IPC |
| **Sway** | `zwlr_layer_shell_v1` | Native i3/Sway IPC | Supported |
| **Niri** | `zwlr_layer_shell_v1` | Native Niri IPC | Supported |
| **Other wlroots Compositors** | `zwlr_layer_shell_v1` | `zwlr_foreign_toplevel_management_v1` | Wayland surface |
| **X11 (Fallback)** | RandR + EWMH desktop window | `_NET_WM_STATE` fullscreen & visibility | X11 pointer query |

---

## Documentation

- [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) — Process topology, 11-crate layering, runtime pipelines, invariants, and codebase navigation map.
- [`docs/adr/`](docs/adr/README.md) — Architecture Decision Records (IPC separation, clean-room AGPL-3.0, Naga shader pipeline, GPUI, Web helper, HDR/VRAM guards, SceneScript sandbox).
- [`specs/README.md`](specs/README.md) — Clean-room format, shader dialect, Steam Workshop, and compositor specifications.
- [`CONTRIBUTING.md`](CONTRIBUTING.md) — Development setup (Nix and native Linux), clean-room rules, `compat-scan` regression workflow, and PR checklist.
- [`SECURITY.md`](SECURITY.md) — Vulnerability disclosure policy and threat model across parsers, SceneScript, IPC, and Steam credentials.
- [`AGENTS.md`](AGENTS.md) — Engineering boundaries, Design System rules, and pre-commit verification for contributors and AI agents.

---

## Visual Identity

<p align="center">
  <img src="assets/brand/vitrail-icon.svg" alt="Vitrail App Icon" width="96" />
  &nbsp;&nbsp;&nbsp;
  <img src="assets/brand/vitrail-mark.svg" alt="Vitrail Prism Mark" width="96" />
  &nbsp;&nbsp;&nbsp;
  <img src="assets/brand/vitrail-mono.svg" alt="Vitrail Monochrome Mark" width="96" />
</p>

Vitrail's visual identity is built around the **Cathedral Glass Prism V** — four `60°` faceted glass shards refracting Cobalt (`#6E9BFF`) · Gold (`#F2C45A`) · Ruby (`#F06A7E`) · Amethyst (`#A887E6`) over obsidian surfaces (`#090A0E` / `#0E1016`).

- [`docs/BRAND.md`](docs/BRAND.md) — Brand specification, logo anatomy, clear-space rules, and SVG assets.
- [`docs/DESIGN_SYSTEM.md`](docs/DESIGN_SYSTEM.md) — Complete UI Design System, color tokens, Lucide icon map, and primitive catalog.
- [`AGENTS.md`](AGENTS.md) — Engineering and Design System rules for AI agents and contributors.

---

## License & Clean-Room Notice

Vitrail is free software licensed under the **GNU Affero General Public License v3.0 or later ([`LICENSE`](LICENSE))**.

All file format parsers (`vitrail-format`), shader preprocessors/rewriters (`vitrail-shader`), and runtime components (`vitrail-render`) are original clean-room Rust implementations. This repository contains **zero** proprietary Wallpaper Engine binaries, shaders, textures, or Workshop assets; users supply their own legally owned assets locally at runtime.
