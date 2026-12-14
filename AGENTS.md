# AGENTS.md — Vitrail Engineering & Design System Guide

This repository uses a strict separation between background rendering, platform integration, asset parsing, and the GPUI desktop manager. All human contributors and AI agents must follow these rules without exception.

---

## 1. Workspace Architecture (11 Crates)

| Crate | Responsibility |
| :--- | :--- |
| `vitrail-proto` | Shared IPC framing, `WallpaperSpec`, `OutputPowerPolicy`, `PauseRules`, atomic `active.toml`. |
| `vitrail-platform` | Wayland Layer-Shell, X11 RandR/EWMH fallback, Hyprland/Sway/Niri IPC observers, `logind` suspend/lock gate. |
| `vitrail-format` | Clean-room parsers for `PKG`, `TEX`/`TEXS`, `MDL`, `scene.json`, particles, and `SceneVfs`. |
| `vitrail-shader` | Wallpaper Engine GLSL preprocessor, AGPL-3.0 stdlib, Vulkan GLSL 450 rewriter, Naga HLSL normalizer, WGSL emitter. |
| `vitrail-render` | `wgpu 30` renderer, shared VRAM cache, Scene/Puppet/Particle/Text/SceneScript runtime, FFmpeg video, PipeWire FFT. |
| `vitrail-steam` | Local Steam library discovery, `steamroom` auth, `oo7` Secret Service keyring, Workshop downloader. |
| `vitrail-catalog` | SQLite WAL catalog (`catalog.db`), 3-tier thumbnail pipeline, dominant-color extraction. |
| `vitrail-daemon` | `vitraild` — headless `calloop` event loop, multi-monitor surface manager, IPC server, power-policy scheduler. |
| `vitrail-web-helper` | Isolated WebKitGTK process for HTML/JS/CSS web wallpapers. |
| `vitrail-cli` | `vitrailctl` — CLI controller, Steam Workshop commands, offline `compat-scan`. |
| `vitrail-ui` | `vitrail` — native GPUI desktop interface (`gpui-kit 0.12.0`). |

**Boundary Rules:**
- **UI Isolation (`vitrail-ui`):** Never leak rendering, FFmpeg, or Wayland protocol details into `vitrail-ui`. The UI communicates with `vitraild` exclusively via `vitrail-proto` over the Unix socket (`ipc_client.rs`).
- **Renderer Isolation (`vitrail-render`):** Keep `vitrail-render` free of D-Bus (`zbus`) and compositor IPC; `vitrail-platform` / `vitrail-daemon` inject external events into `SceneWallpaper` / `SceneScriptEngine`.
- **Zero Idle WebKit (`vitrail-daemon`):** Never link WebKitGTK/GTK4 into `vitraild`; delegate web outputs to `vitrail-web-helper` via `web_host.rs`.
- **Shader Cache Invariant (`vitrail-shader`):** Bump `COMPILER_CACHE_VERSION` in `crates/vitrail-shader/src/cache.rs` whenever preprocessing, stdlib, rewrite rules, or Naga fixups alter emitted WGSL.
- **Clean-Room & License Gate:** Implement `vitrail-format` and `vitrail-shader` strictly from `specs/` (`AGPL-3.0-or-later`); never copy `GPL-2.0-only` code and validate with `cargo deny check`.

### Fast Codebase Navigation Map

| Subsystem | Key Files |
| :--- | :--- |
| IPC & config | `crates/vitrail-proto/src/{lib,ipc,config}.rs` |
| Display & compositors | `crates/vitrail-platform/src/{wayland,compositor,hyprland,sway,niri,x11,logind}.rs` |
| Format parsers & VFS | `crates/vitrail-format/src/{pkg,tex,mdl,scene,particle,properties,vfs}.rs` |
| Shader compiler & cache | `crates/vitrail-shader/src/{preprocess,stdlib,rewrite,naga_fixup,cache,lib}.rs` |
| Scene, text & SceneScript | `crates/vitrail-render/src/{scene,gpu,text,particles,scenescript,video}.rs` |
| Daemon & web host | `crates/vitrail-daemon/src/{main,web_host}.rs` |
| UI tokens & primitives | `crates/vitrail-ui/src/{theme,app,ipc_client,workshop_view,rules_view}.rs`, `components/` |

---

## 2. Inviolable Design System Rules (`vitrail-ui` & Docs)

All UI work must follow [`docs/DESIGN_SYSTEM.md`](docs/DESIGN_SYSTEM.md) and [`docs/BRAND.md`](docs/BRAND.md).

### 2.1 Zero Emojis — 100% Vector Iconography
- **NEVER** use Unicode emojis anywhere in this repository: UI strings, CLI output, `README.md`, `docs/*.md`, code comments, docstrings, or commit messages.
- **ALWAYS** use Lucide vector icons via `theme::lucide(LucideIcon::*, theme::ICON_*, color)` in `vitrail-ui`, or clean text / vector SVG badges in Markdown.
- Never substitute ASCII/Unicode symbols like `✓` or `✗` for UI icons when `LucideIcon::Check` or `LucideIcon::X` is available.

### 2.2 Zero Hardcoded Colors or Magic Dimensions
- **NEVER** write `rgb(...)`, `rgba(...)`, or `hsla(...)` literals outside `crates/vitrail-ui/src/theme.rs`.
- **NEVER** invent ad-hoc font sizes, icon sizes, spacing values, or border radii outside the constants in `theme.rs`:
  - Icons: `ICON_XS` (12), `ICON_SM` (14), `ICON_MD` (16), `ICON_LG` (20), `ICON_XL` (28)
  - Typography: `FONT_CAPTION` (11), `FONT_BODY_SM` (12), `FONT_BODY` (13), `FONT_TITLE_SM` (15), `FONT_TITLE_LG` (18)
  - Spacing: `SPACE_1` (4), `SPACE_2` (8), `SPACE_3` (12), `SPACE_4` (16), `SPACE_5` (20), `SPACE_6` (24)
  - Radii: `RADIUS_MICRO` (1), `RADIUS_XS` (2), `RADIUS_SM` (3), `RADIUS_MD` (4), `RADIUS_CARD` (5), `RADIUS_INSPECTOR` (6)

### 2.3 The 88 / 10 / 2 Color Rule (*Grisaille & Refraction + Swiss Brutalism*)
- **88%** Pure Zinc / Obsidian neutral surfaces (`bg_canvas` `#09090B`, `bg_rail` `#0D0D10`, `bg_inspector` `#0F0F12`, `bg_card_footer` `#111114`, `bg_elevated` `#16161A`).
- **10%** Neutral typography, monospace telemetry (`theme::mono_font`), monochrome Lucide icons, and `1px` structural lead borders (`border_subtle` `#222228`, `border_medium` `#27272A`, `border_strong` `#3F3F46`).
- **2%** Selective Refraction chromatic accents: Chartres Cobalt (`accent_cobalt` `#3B82F6`, `accent_cobalt_fill` `#2563EB`) and Cathedral Amber (`accent_gold` `#F59E0B`, `accent_amber_fill` `#D97706`) plus semantic error/favorite statuses (`status_err`, `favorite_heart`). Mint-green (`#34D399`) and pill buttons (`rounded_full` on CTAs/chips/switches) are retired.
- **Never** paint large backgrounds or cards with saturated brand colors; keep grid thumbnails unobstructed with opaque `#111114` footers and reserve chromatic accents for active/focus/preview indicators, ON switches, and the `1px` Cobalt-to-Amber specular top hairline (`specular_top_line`).

### 2.4 Mandatory Primitive Reuse
Always compose UI from `crates/vitrail-ui/src/components/primitives/` instead of duplicating inline `div()` styling:
- `VitrailButton` (dry `3px` corners; `Primary` inverted `#F4F4F5`/`#09090B`, `Secondary`, `Ghost`, `Danger`, `Accent`; `Sm`, `Md`, `Lg`)
- `IconButton` (square `3px` corners; requires `tooltip`)
- `segmented_control` (rectangular `3px` track + inverted `#F4F4F5`/`#09090B` active segment)
- `VitrailSwitch` (`30×16px`, `3px` radius; `#2563EB` cobalt ON, `#16161A` + `#27272A` OFF)
- `VitrailSlider` (`2px` `#27272A` track, `#F4F4F5` fill, `6×14px` vertical rectangular thumb)
- `section_header` (uppercase overline + optional icon, rectangular `2px` count, and right action)
- `notice_banner` (`Info`, `Success`, `Warning`, `Error`, `Preview`)
- `empty_state` (square `4px` icon frame + title + description + CTA actions)
- `keycap` / `keycap_mono` (rectangular `2px` keyboard shortcut cap)
- `status_indicator` (semantic status dot + label)

### 2.5 Accessibility & Interactivity Contract
- **Contrast:** All readable text must meet WCAG AA (`>= 4.5:1`). Never use a muted text token darker than `theme::text_muted()` (`#7E7E8A`).
- **Tooltips:** Every icon-only button (`IconButton`) and terse control must provide a clear tooltip (including its keyboard shortcut when one exists, e.g. `"Instant Live Preview (Space)"`).
- **Disabled States:** Every disableable control must implement real disabled styling (`opacity(0.42)`, `cursor_not_allowed()`) and ignore click handlers when disabled.
- **Keyboard Focus:** Keep `theme.focus_ring = true` with `accent_cobalt()` ring so keyboard navigation stays visible.

---

## 3. Pre-Commit Verification Checklist

Before finishing any UI or documentation change, run:

```bash
# 1. Compile and test workspace (inside nix develop)
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# 1b. Non-Nix Linux hosts without gtk4-layer-shell-0 / webkitgtk-6.0
cargo clippy --workspace --exclude vitrail-web-helper --all-targets -- -D warnings
cargo test --workspace --exclude vitrail-web-helper

# 2. Zero-Emoji check (must return 0 matches)
grep -rnP '[\x{1F300}-\x{1FAFF}\x{2600}-\x{27BF}\x{2B00}-\x{2BFF}\x{1F000}-\x{1F2FF}]' \
  README.md AGENTS.md CONTRIBUTING.md SECURITY.md docs/ specs/ crates/vitrail-ui/

# 3. Zero-hardcoded-colors check outside theme.rs (must return 0 matches)
grep -rnE '\b(rgb|rgba|hsla)\s*\(' crates/vitrail-ui/src/ | grep -v 'theme.rs'
```

---

## 4. Reference Documents

- [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) — Process topology, crate layering, runtime pipelines, and navigation map.
- [`docs/adr/`](docs/adr/README.md) — Architecture Decision Records.
- [`CONTRIBUTING.md`](CONTRIBUTING.md) and [`SECURITY.md`](SECURITY.md) — Contribution workflow, `compat-scan`, and security boundaries.
- [`docs/DESIGN_SYSTEM.md`](docs/DESIGN_SYSTEM.md) — Complete Design System specification, token tables, contrast matrix, and component catalog.
- [`docs/BRAND.md`](docs/BRAND.md) — Cathedral Glass visual identity, logo anatomy, clear-space rules, and SVG assets.
- [`specs/`](specs/README.md) — Clean-room format, shader, Workshop, and compositor specifications.
