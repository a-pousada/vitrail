# ADR-0004: Native GPUI Desktop Interface and Strict VRAM Budget

- **Status:** Accepted
- **Date:** 2026-12-07

## Context

A desktop wallpaper manager displays large image/GIF/video thumbnail grids alongside live property controls. Using Electron, Tauri, or an embedded browser view duplicates a full Chromium/WebKit compositor in RAM/VRAM on top of the active `wgpu` wallpaper daemon.

## Decision

`crates/vitrail-ui` builds the desktop interface (`vitrail`) natively in Rust using `gpui-kit 0.12.0` (`gpui-pre` on `wgpu 30`) under the *Cathedral Glass* design system (`docs/DESIGN_SYSTEM.md`, `docs/BRAND.md`):

- Visual tokens, spacing, typography, and Lucide vector iconography are centralized in `crates/vitrail-ui/src/theme.rs` and `components/primitives/mod.rs` (zero hardcoded colors, zero Unicode emojis).
- `crates/vitrail-catalog` backs the virtualized 16:9 gallery with SQLite WAL (`catalog.db`) and a 3-tier thumbnail pipeline (static JPEG + on-demand hover GIF).

## Consequences

- **Low memory & native frame pacing:** GPU-accelerated UI without browser engine bloat.
- **Strict styling governance:** Contributors must reuse `theme.rs` tokens and `primitives/` widgets rather than inline `rgb()`/`rgba()` literals (`AGENTS.md`).
