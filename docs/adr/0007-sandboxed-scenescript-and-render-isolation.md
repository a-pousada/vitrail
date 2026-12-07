# ADR-0007: Sandboxed SceneScript Runtime and D-Bus-Free Render Crate

- **Status:** Accepted
- **Date:** 2026-12-07

## Context

Interactive Wallpaper Engine scenes embed JavaScript (`SceneScript`) reacting to cursor clicks, timers, `localStorage`, color schemes, and media playback (MPRIS). Executing untrusted Workshop JavaScript inside `vitraild` requires strict resource bounds, while coupling `vitrail-render` directly to D-Bus (`zbus`) or compositor protocols would break crate layering and complicate headless testing.

## Decision

`crates/vitrail-render/src/scenescript.rs` runs SceneScript inside a hardened `rquickjs` sandbox while keeping `vitrail-render` free of D-Bus and compositor IPC:

- **Resource caps:** `MAX_MEMORY_BYTES = 32 MiB`, `MAX_STACK_BYTES = 512 KiB`, `CALL_TIMEOUT_NANOS = 15 ms` per untrusted invocation, capped frame-ticked timers (32 max, 16 fires/frame), and a 64 KiB in-memory `localStorage` quota with zero filesystem, network, or environment access.
- **Event injection boundary:** `vitrail-platform` captures input/system events (such as `WaylandEvent::PointerClick`) and `vitrail-daemon` forwards them to `WallpaperInstance` / `SceneWallpaper` / `SceneScriptEngine` (`notify_cursor_click`, `notify_media_playback`, `notify_media_status`, `notify_media_properties`). Future MPRIS integration (`zbus`) belongs in `vitrail-platform` or `vitrail-daemon`, never `vitrail-render`.

## Consequences

- **Safe untrusted scripting:** Infinite loops or memory-bomb scripts are terminated cleanly without stalling `vitraild` or crashing the GPU thread.
- **Testable renderer:** `vitrail-render` unit tests run offline without D-Bus or Wayland compositors.
