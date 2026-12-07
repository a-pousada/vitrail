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

**Boundary Rule:** Never leak rendering, FFmpeg, or Wayland protocol details into `vitrail-ui`. The UI communicates with `vitraild` exclusively via `vitrail-proto` over the Unix socket (`ipc_client.rs`).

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
  - Radii: `RADIUS_XS` (4), `RADIUS_SM` (6), `RADIUS_MD` (10), `RADIUS_CARD` (12), `RADIUS_INSPECTOR` (16)

### 2.3 The 88 / 10 / 2 Color Rule (*Lead-Came Obsidian & Refracted Light*)
- **88%** Obsidian & smoked-glass neutral surfaces (`bg_canvas`, `bg_rail`, `bg_inspector`, `bg_elevated`).
- **10%** Neutral typography, monochrome Lucide icons, and hairline lead-came borders (`border_subtle`, `border_medium`, `border_strong`).
- **2%** Cathedral Glass chromatic accents (`accent_cobalt`, `accent_gold`, `accent_ruby`, `accent_amethyst`) and semantic statuses (`status_ok`, `status_warn`, `status_err`, `status_preview`, `favorite_heart`).
- **Never** paint large backgrounds or cards with saturated brand colors; reserve chromatic accents for media-type badges, active/focus/preview indicators, and the subtle `1px` specular refraction rim or thumbnail ambient glow.

### 2.4 Mandatory Primitive Reuse
Always compose UI from `crates/vitrail-ui/src/components/primitives/` instead of duplicating inline `div()` styling:
- `VitrailButton` (`Primary`, `Secondary`, `Ghost`, `Danger`, `Accent`; `Sm`, `Md`, `Lg`)
- `IconButton` (requires `tooltip`)
- `SegmentedControl` (pill track + active pill)
- `MediaBadge` (Scene / Video / Web / Procedural with semantic Cathedral Glass tint)
- `SectionHeader` (uppercase overline + optional icon, count, and right action)
- `NoticeBanner` (`Info`, `Success`, `Warning`, `Error`, `Preview`)
- `EmptyState` (icon medallion + title + description + CTA actions)
- `Keycap` (keyboard shortcut cap)
- `StatusIndicator` (semantic status dot + label)

### 2.5 Accessibility & Interactivity Contract
- **Contrast:** All readable text must meet WCAG AA (`>= 4.5:1`). Never use a muted text token darker than `theme::text_muted()` (`#7A8294`).
- **Tooltips:** Every icon-only button (`IconButton`) and terse control must provide a clear tooltip (including its keyboard shortcut when one exists, e.g. `"Instant Live Preview (Space)"`).
- **Disabled States:** Every disableable control must implement real disabled styling (`opacity(0.42)`, `cursor_not_allowed()`) and ignore click handlers when disabled.
- **Keyboard Focus:** Keep `theme.focus_ring = true` with `accent_cobalt()` ring so keyboard navigation stays visible.

---

## 3. Pre-Commit Verification Checklist

Before finishing any UI or documentation change, run:

```bash
# 1. Compile and test workspace
cargo check --workspace
cargo test -p vitrail-ui
cargo clippy -p vitrail-ui --all-targets

# 2. Zero-Emoji check (must return 0 matches)
grep -rnP '[\x{1F300}-\x{1FAFF}\x{2600}-\x{27BF}\x{2B00}-\x{2BFF}\x{1F000}-\x{1F2FF}]' \
  README.md AGENTS.md docs/ crates/vitrail-ui/

# 3. Zero-hardcoded-colors check outside theme.rs (must return 0 matches)
grep -rnE '\b(rgb|rgba|hsla)\s*\(' crates/vitrail-ui/src/ | grep -v 'theme.rs'
```

---

## 4. Reference Documents

- [`docs/DESIGN_SYSTEM.md`](docs/DESIGN_SYSTEM.md) — Complete Design System specification, token tables, contrast matrix, and component catalog.
- [`docs/BRAND.md`](docs/BRAND.md) — Cathedral Glass visual identity, logo anatomy, clear-space rules, and SVG assets.
- [`specs/`](specs/README.md) — Clean-room format, shader, Workshop, and compositor specifications.
