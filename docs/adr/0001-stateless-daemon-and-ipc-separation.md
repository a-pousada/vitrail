# ADR-0001: Stateless Daemon and IPC Separation

- **Status:** Accepted
- **Date:** 2026-12-07

## Context

A live wallpaper engine runs continuously in the background while desktop management (browsing local catalogs, querying Steam Workshop, inspecting properties) happens intermittently. Coupling the GPU render loop with UI toolkits, SQLite catalog queries, or Steam networking inside a single process wastes memory at idle and risks crashing active wallpaper surfaces when UI or network operations fail.

## Decision

Vitrail separates the background renderer (`vitraild` in `crates/vitrail-daemon`) from the desktop UI (`vitrail` in `crates/vitrail-ui`) and CLI (`vitrailctl` in `crates/vitrail-cli`):

- `vitraild` owns `wgpu` surfaces, Wayland/X11 integration, FFmpeg pools, PipeWire audio/FFT, and power policies.
- `vitrail` and `vitrailctl` communicate with `vitraild` exclusively over a length-prefixed Unix domain socket (`$XDG_RUNTIME_DIR/vitrail/daemon.sock`) defined in `crates/vitrail-proto`.
- Active per-output assignments and power rules persist atomically via `active.toml` (`crates/vitrail-proto/src/config.rs`), allowing `vitraild` to start and restore wallpapers without launching the UI.

## Consequences

- **Zero idle UI memory:** Closing `vitrail` frees 100% of GPUI/catalog/thumbnail memory while `vitraild` continues rendering.
- **Scriptability:** `vitrailctl` and external desktop scripts (e.g. Hyprland/Sway keybinds) share the exact same IPC contract as the GUI.
- **Hard boundary:** `vitrail-ui` must never import `vitrail-render`, `wgpu`, or compositor crates (`AGENTS.md`).
