# Vitrail Design System Specification

> **Design Language:** *Grisaille & Refraction + Swiss Brutalism*  
> **Implementation Crate:** [`crates/vitrail-ui`](../crates/vitrail-ui) (`gpui-kit 0.12.0` + Lucide SVG assets)

Vitrail is a live wallpaper engine. Its interface exists to frame, inspect, and control luminous moving artwork without ever competing with it. Like grisaille stained glass (*vitrail*), the UI uses pure dark obsidian stone, matte lead-came `1px` borders, dry architectural geometry, and selective light refracted in Chartres cobalt and cathedral amber.

---

## 1. Core Principles

1. **The 88 / 10 / 2 Color Rule (*Grisaille & Refraction*):**
   - **88% Pure Zinc / Obsidian Surfaces:** Neutral dark surfaces (`#09090B` to `#27272A`, zero blue cast) keep moving wallpaper artwork completely unobstructed.
   - **10% Structural Chrome:** Crisp typography, monospace technical telemetry (`JetBrains Mono`), monochrome Lucide icons, and `1px` structural lead borders (`#222228` resting, `#3F3F46` focus/hover).
   - **2% Selective Refraction:** Chromatic color appears strictly with semantic meaning — Chartres Cobalt (`#2563EB` / `#3B82F6`) for active card borders, active sidebar indicator, Inspector tab underline, `ACTIVE` labels, and ON toggles; Cathedral Amber (`#D97706` / `#F59E0B`) for warnings, overrides, and the `1px` Inspector specular top line (`Cobalt -> Amber`). Mint-green is retired.
2. **Dry Swiss Brutalist Geometry (Zero Pill Buttons):**
   - Buttons, segmented controls, inputs, switches, and filter chips use crisp rectangular radii (`1px`–`6px`), never `rounded_full` pills.
   - Primary CTAs (`APPLY TO ALL MONITORS`, active `ALL` segment, `ALL MONITORS` dock button) use high-contrast inverted ink (`#F4F4F5` surface / `#09090B` text).
3. **Contact-Sheet Grid (Zero Clutter Over Artwork):**
   - Every wallpaper card splits cleanly into an unobstructed `16:9` thumbnail on top and an opaque `#111114` 2-line metadata footer below (`Title` + monospace `SCENE · 2.4 MB` / `ACTIVE`), guaranteeing contrast even on pure-white wallpapers.
4. **Zero Emojis — 100% Vector Iconography:**
   - Unicode emojis are forbidden in UI, CLI, documentation, and comments.
   - All iconography uses crisp Lucide vector SVGs (`gpui_kit::assets::IconName as LucideIcon`) sized via `theme::ICON_*` constants.
5. **Contrast & Keyboard-First Interactivity:**
   - All readable text meets WCAG AA (`>= 4.5:1`) on `#09090B` and `#111114`.
   - Single-click inspects; double-click or `Enter` applies; `Space` toggles non-destructive **Live Preview**; `Esc` reverts or closes modals.

---

## 2. Color System (`crates/vitrail-ui/src/theme.rs`)

### 2.1 Pure Zinc / Obsidian Surfaces & Lead Borders

| Token (`theme.rs`) | Hex / RGBA | Role |
| :--- | :--- | :--- |
| `bg_canvas()` | `#09090B` | Root window canvas and top bar |
| `bg_rail()` | `#0D0D10` | Left navigation sidebar (*Lead Rail*) and bottom `DISPLAYS` bar |
| `bg_inspector()` | `#0F0F12` | Flush right Inspector panel |
| `bg_card_footer()` | `#111114` | Opaque 2-line metadata footer on contact-sheet grid cards |
| `bg_input()` | `#141418` | Search and text input fields |
| `bg_popover()` | `#141418FA` (`98%`) | Popovers, dropdowns, shortcuts modal |
| `bg_elevated()` | `#16161A` | Secondary buttons, segmented tracks, active sidebar item, OFF switches |
| `bg_hover()` | `#1E1E24` | Hover state for elevated surfaces |
| `bg_active()` | `#27272A` | Pressed / active neutral surface |
| `border_subtle()` | `#222228` | `1px` structural lead borders, dividers, resting card borders |
| `border_medium()` | `#27272A` | Input, slider track, OFF switch, and container borders |
| `border_strong()` | `#3F3F46` | Hover/focus borders and popover outlines |
| `selection_ring()` | `#F4F4F5` | Inspected card focus border & active color swatch outline |

### 2.2 Typography & Inverted Monochrome CTAs

| Token (`theme.rs`) | Hex | Contrast vs `#09090B` | Contrast vs `#111114` | Role |
| :--- | :--- | :--- | :--- | :--- |
| `text_primary()` | `#F4F4F5` | **18.1:1** (AAA) | **17.1:1** (AAA) | Headings, card titles, active labels, slider values |
| `text_secondary()` | `#A1A1AA` | **7.8:1** (AAA) | **7.4:1** (AAA) | Property labels, descriptions, inactive nav items |
| `text_muted()` | `#7E7E8A` | **5.0:1** (AA) | **4.7:1** (AA) | Monospace metadata (`SCENE · 2.4 MB`, `211 ITEMS`), overlines, keycaps |
| `cta_primary_bg()` | `#F4F4F5` | **18.1:1** | — | Inverted primary CTA, active segmented pill, `ALL MONITORS` |
| `cta_primary_text()` | `#09090B` | **18.1:1** | — | Inverted CTA foreground text |

### 2.3 Selective Refraction Accents & Semantic Statuses

| Token (`theme.rs`) | Hex | Role |
| :--- | :--- | :--- |
| `accent_cobalt()` | `#3B82F6` | Active card border, sidebar `2px` left bar, Inspector tab underline, `ACTIVE` label, `status_ok()` |
| `accent_cobalt_fill()` | `#2563EB` | ON toggle switches (`VitrailSwitch`), left stop of `specular_top_line()` |
| `accent_gold()` | `#F59E0B` | Warnings (`status_warn()`), quality overrides, Live Preview tag |
| `accent_amber_fill()` | `#D97706` | Right stop of `specular_top_line()` (`Cobalt #2563EB -> Amber #D97706`) |
| `status_err()` | `#EF4444` | Daemon offline, validation/network errors, destructive actions |
| `favorite_heart()` | `#F43F5E` | Pinned favorite indicator |

---

## 3. Scales: Typography, Icons, Spacing & Radii

### 3.1 Typography Scale
- **UI Sans:** System sans (`Inter` preferred) for navigation labels, wallpaper titles, and descriptions.
- **Technical Monospace (`theme::mono_font(cx)`):** Prefers `JetBrains Mono` (automatic fallback via `gpui-component`) for wordmark/version, `SCENE · 2.4 MB`, `211 ITEMS`, `DP-1 · 144Hz · Active`, `DISPLAY | PROPERTIES · N` tabs, slider numeric readouts, and `/` keycap.

| Constant (`theme.rs`) | Size | Role |
| :--- | :--- | :--- |
| `FONT_CAPTION` | `11.0 px` | Monospace metadata, overlines, keycaps, segmented tabs, numeric readouts |
| `FONT_BODY_SM` | `12.0 px` | Card titles, property labels, compact controls, buttons |
| `FONT_BODY` | `13.0 px` | Sidebar navigation, notices, body copy |
| `FONT_TITLE_SM` | `15.0 px` | Sidebar wordmark, Inspector title, section card titles |
| `FONT_TITLE_LG` | `18.0 px` | Top-level view headings (`Workshop`, `Rules`, `Playlists`) |

### 3.2 Icon Size Scale

| Constant (`theme.rs`) | Size | Role |
| :--- | :--- | :--- |
| `ICON_XS` | `12.0 px` | Inline actions, hover card controls, Inspector preview icons, sort chevron |
| `ICON_SM` | `14.0 px` | Sidebar nav, top bar inputs, `IconButton` (28px), `VitrailButton` |
| `ICON_MD` | `16.0 px` | Primary action icons, modal headers |
| `ICON_LG` | `20.0 px` | Notice icons, placeholder thumbnails |
| `ICON_XL` | `28.0 px` | `EmptyState` frame icon |

### 3.3 Spacing & Dry Radii

- **Spacing (4px grid):** `SPACE_1` (4), `SPACE_2` (8), `SPACE_3` (12), `SPACE_4` (16), `SPACE_5` (20), `SPACE_6` (24).
- **Radii:** `RADIUS_MICRO` (1px — slider track & vertical thumb), `RADIUS_XS` (2px — color swatches, keycaps, micro badges, active segments), `RADIUS_SM` (3px — buttons, inputs, segmented tracks, switches, nav items), `RADIUS_MD` (4px — popovers, preview frames, monitor chips), `RADIUS_CARD` (5px — contact-sheet grid cards, settings cards), `RADIUS_INSPECTOR` (6px — modals/dialogs).

---

## 4. Primitives Catalog (`components/primitives/mod.rs`)

| Primitive | Purpose | Key Details |
| :--- | :--- | :--- |
| `VitrailButton` | Rectangular action button (`3px` radius) | `Primary` (inverted `#F4F4F5`/`#09090B`), `Secondary`, `Ghost`, `Danger`, `Accent`; `Sm`/`Md`/`Lg`; optional `.mono()` |
| `IconButton` | Square icon-only action (`3px` radius) | Mandatory `tooltip`, explicit disabled state, optional `frosted()` overlay style |
| `segmented_control` | Rectangular segmented selector (`3px` track, `2px` active) | Inverted `#F4F4F5`/`#09090B` active segment |
| `VitrailSwitch` | Dry rectangular toggle (`30×16px`, `3px` radius) | Cobalt `#2563EB` ON, `#16161A` + `1px #27272A` OFF, `12×12px` (`2px` radius) `#F4F4F5` thumb |
| `VitrailSlider` | Precision horizontal slider | `2px` `#27272A` track, `#F4F4F5` fill, `6×14px` (`1px` radius) vertical rectangular thumb |
| `section_header` | Uppercase section divider | Optional leading icon, rectangular `2px` count badge, right action slot |
| `notice_banner` | Inline feedback or Live Preview bar | `Info`, `Success`, `Warning`, `Error`, `Preview`, optional actions and dismiss |
| `empty_state` | Centered zero-data / offline state | `52×52px` square `4px` frame + title + description + CTA |
| `keycap` / `keycap_mono` | Keyboard shortcut cap (`2px` radius) | Monospace shortcut cap (`/`, `Esc`, `Space`) |
| `status_indicator` | Semantic dot + label | Used in diagnostics and Workshop account badge |

---

## 5. Interactive States & Structural Layout

1. **Flush Architectural Panes:** Sidebar (`212px` / `60px`), unified `48px` top bar, compact `DISPLAYS` bottom bar (`~54px` expanded / `36px` collapsed), and flush `336px` Right Inspector are separated by `1px #222228` structural lead borders.
2. **Inspector `DISPLAY | PROPERTIES · N` Tabs:**
   - Top `1px` specular refraction hairline (`#2563EB -> #D97706`).
   - Fixed compact header (16:9 preview with discreet frosted actions, truncated title, monospace metadata, full-width inverted CTA / dark `● APPLIED` button).
   - 2-tab switcher (`DISPLAY` | `PROPERTIES · N`) with `2px` cobalt bottom indicator; when `N == 0`, enforces `DISPLAY` and disables the `PROPERTIES` tab.
   - `PROPERTIES · N` includes a single-line horizontal toolbar (`Filter properties...` + `+ PRESET` + `RESET`) above an independently scrollable control list (toggles, thin sliders, `16×16px` square color swatches).
3. **Brand Mark:** `theme::brand_logo_color` embeds the 128px rasterized Grisaille & Refraction mark (`assets/brand/vitrail-mark-128.png`) beside the lowercase monospace `vitrail` wordmark and package version.
4. **Interactive States:**
   - **Default:** Resting surface + `border_subtle` (`#222228`).
   - **Hover:** `bg_hover` (`#1E1E24`) + `text_primary` + `border_strong` (`#3F3F46`).
   - **Active / Applied:** `1px` `accent_cobalt` (`#3B82F6`) card border + `ACTIVE` monospace label; `2px` cobalt left bar on active sidebar item.
   - **Inspected (not active):** `1px` `selection_ring` (`#F4F4F5`) card border.
   - **Focus-Visible:** `theme.focus_ring = true` (`accent_cobalt` at `70%` opacity).
   - **Disabled:** `opacity(0.42)`, `cursor_not_allowed()`, click handlers suppressed.

---

## 6. Keyboard Shortcuts

| Key | Scope | Action |
| :--- | :--- | :--- |
| `1` – `5` | Global | Switch tabs (`Library`, `Favorites`, `Workshop`, `Rules`, `Playlists`) |
| `/` | Library / Workshop | Focus search input |
| `Arrow Keys` | Library / Favorites | Navigate contact-sheet grid |
| `Space` | Library / Favorites | Toggle Instant Live Preview |
| `Enter` | Library / Favorites | Apply selected wallpaper to target |
| `F` | Library / Favorites | Toggle Favorite on inspected wallpaper |
| `I` | Library / Favorites | Toggle right Inspector panel |
| `[` / `B` | Global | Collapse or expand left sidebar |
| `D` | Global | Collapse or expand bottom Display Bar |
| `P` | Global | Toggle global daemon Pause/Resume |
| `?` | Global | Open / close Keyboard Shortcuts modal |
| `Esc` | Global | Close modal -> blur input -> revert Live Preview |
