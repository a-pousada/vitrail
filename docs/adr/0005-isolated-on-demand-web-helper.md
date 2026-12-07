# ADR-0005: Isolated On-Demand Web Helper Process

- **Status:** Accepted
- **Date:** 2026-12-07

## Context

Web wallpapers require a full HTML/CSS/JS engine (WebKitGTK 6.0 + `gtk4-layer-shell`). Linking WebKitGTK directly into `vitraild` would bloat the daemon's RSS, pull GTK/WebKit dependencies into every headless build, and risk destabilizing 2D Scene or Video outputs if a web wallpaper leaks memory or crashes.

## Decision

Web wallpapers execute in an isolated subprocess (`crates/vitrail-web-helper`) managed by `crates/vitrail-daemon/src/web_host.rs` (see `specs/milestone6-web-and-compositors.md`):

- `vitraild` spawns `vitrail-web-helper` **only** when at least one monitor is assigned `WallpaperSpec::Web` (`OutputRenderBackend::Web`).
- Local wallpaper files are served over an ephemeral sandboxed `127.0.0.1` HTTP Range server with a JS property/audio bridge.
- Core workspace builds and tests can exclude `vitrail-web-helper` (`--exclude vitrail-web-helper`) on hosts without `webkitgtk-6.0` / `gtk4-layer-shell-0`.

## Consequences

- **Zero idle WebKit overhead:** Running Scene, Video, or Procedural wallpapers incurs 0 MB of WebKit RAM/VRAM.
- **Fault isolation:** Crashes or memory growth inside a web wallpaper are contained to its helper process.
- **Packaging note:** Full Nix builds (`nix build`) include `vitrail-web-helper`; native distro builds without WebKitGTK 6.0 headers compile the core workspace via `--exclude vitrail-web-helper`.
