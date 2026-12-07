# Vitrail Design System Specification

> **Design Language:** *Lead-Came Obsidian & Refracted Light*  
> **Implementation Crate:** [`crates/vitrail-ui`](../crates/vitrail-ui) (`gpui-kit 0.12.0` + Lucide SVG assets)

Vitrail is a live wallpaper engine. Its interface exists to frame, inspect, and control luminous moving artwork without ever competing with it. Like leaded stained glass (*vitrail*), the UI acts as dark structural lead-came and obsidian glass holding the user's light.

---

## 1. Core Principles

1. **The 88 / 10 / 2 Color Rule:**
   - **88% Obsidian & Smoked Glass:** Layered neutral surfaces (`#090A0E` to `#232836`) create depth without visual noise.
   - **10% Structural Chrome:** Typography, monochrome Lucide icons, and `1px` lead-came hairline borders (`rgba(255,255,255,0.06..0.24)`).
   - **2% Refracted Cathedral Glass:** Chromatic color appears strictly with semantic meaning — media type badges, keyboard focus rings, Live Preview indicators, semantic status, and subtle ambient glow behind the Inspector hero.
2. **Zero Emojis — 100% Vector Iconography:**
   - Unicode emojis are forbidden in UI, CLI, documentation, and comments.
   - All iconography uses crisp Lucide vector SVGs (`gpui_kit::assets::IconName as LucideIcon`) sized via `theme::ICON_*` constants.
3. **Immediate, Reversible Interactivity:**
   - Single-click inspects; double-click or `Enter` applies; `Space` toggles non-destructive **Live Preview** with an explicit `NoticeBanner` offering one-click Apply or Revert (`Esc`).
4. **Keyboard-First, Pointer-Fluid:**
   - Every core action has a discoverable keyboard shortcut (`1–4`, `/`, Arrows, `Space`, `Enter`, `F`, `I`, `P`, `Esc`, `?`) documented in the built-in Shortcuts Modal.
5. **Contrast & Restraint:**
   - All legible text maintains WCAG AA (`>= 4.5:1`) contrast against its surface. Depth comes from surface luminance steps and specular top borders rather than muddy drop shadows.

---

## 2. Color System (`crates/vitrail-ui/src/theme.rs`)

### 2.1 Obsidian Surfaces & Lead-Came Borders

| Token (`theme.rs`) | Hex / RGBA | Contrast vs `bg_canvas` | Role |
| :--- | :--- | :--- | :--- |
| `bg_canvas()` | `#090A0E` | — | Root window canvas, segmented control tracks |
| `bg_rail()` | `#0E1016` | — | Left navigation sidebar (Zone A) |
| `bg_inspector()` | `#12151CF5` (`96%`) | — | Floating right Inspector panel (Zone C) |
| `bg_popover()` | `#151822FA` (`98%`) | — | Popovers, dropdowns, shortcuts modal |
| `bg_elevated()` | `#1A1E28` | — | Cards, secondary buttons, section containers |
| `bg_hover()` | `#232836` | — | Hover state for elevated surfaces |
| `bg_active()` | `#2C3242` | — | Active/pressed surface state |
| `bg_input()` | `#141720E6` (`90%`) | — | Search and text input fields |
| `border_subtle()` | `rgba(255,255,255,0.06)` | — | Structural dividers, resting card borders |
| `border_medium()` | `rgba(255,255,255,0.11)` | — | Standard input and container borders |
| `border_strong()` | `rgba(255,255,255,0.18)` | — | Hover borders and popover outlines |
| `border_specular()` | `rgba(255,255,255,0.24)` | — | Specular glass highlight edges |

### 2.2 Typography & Neutral CTAs

| Token (`theme.rs`) | Hex | Contrast vs `bg_canvas` | Contrast vs `bg_elevated` | Role |
| :--- | :--- | :--- | :--- | :--- |
| `text_primary()` | `#F2F4F8` | **18.0:1** (AAA) | **15.1:1** (AAA) | Headings, active labels, primary values |
| `text_secondary()` | `#949CAD` | **7.1:1** (AAA) | **6.0:1** (AA+) | Subtitles, metadata, inactive nav items |
| `text_muted()` | `#7A8294` | **5.1:1** (AA) | **4.5:1** (AA) | Hints, keycaps, section headers |
| `cta_primary_bg()` | `#F4F6FA` | **18.3:1** | — | Primary pill CTA background |
| `cta_primary_text()` | `#090A0E` | **18.3:1** | — | Primary pill CTA foreground |

### 2.3 Cathedral Glass Accents (Contextual Media & Focus)

| Token (`theme.rs`) | Hex | Contrast vs `bg_canvas` | Contextual Meaning |
| :--- | :--- | :--- | :--- |
| `accent_cobalt()` | `#6E9BFF` | **7.3:1** | **2D Scene** media badge, keyboard focus ring, **Live Preview** border/banner |
| `accent_ruby()` | `#F06A7E` | **6.6:1** | **Video** media badge |
| `accent_gold()` | `#F2C45A` | **12.0:1** | **Web** media badge, crown highlight |
| `accent_amethyst()` | `#A887E6` | **6.8:1** | **Procedural** shader media badge & studio accent |

Helper functions `theme::media_accent(kind)`, `theme::tint_bg(color)` (`14%` alpha), and `theme::tint_border(color)` (`32%` alpha) ensure chromatic badges stay crisp and low-glare over any wallpaper thumbnail.

### 2.4 Semantic Statuses

| Token (`theme.rs`) | Hex | Contrast vs `bg_canvas` | Strict Meaning |
| :--- | :--- | :--- | :--- |
| `status_ok()` | `#34D399` | **10.2:1** | Daemon connected, output Active, Applied badge, active switches |
| `status_warn()` | `#F59E0B` | **9.2:1** | Output Throttled / Suspended, non-fatal warnings |
| `status_err()` | `#F87171` | **7.1:1** | Daemon offline, network/query errors, destructive actions |
| `status_preview()` | `#6E9BFF` | **7.3:1** | Temporary Live Preview active |
| `favorite_heart()` | `#FB7185` | **7.5:1** | Favorited wallpaper indicator |

---

## 3. Scales: Typography, Icons, Spacing & Radii

### 3.1 Typography Scale
- **UI Font:** System sans (`Inter` preferred).
- **Numeric / Telemetry Rule:** FPS, refresh rate (`Hz`), resolutions (`2560×1440`), percentages, and keycaps use concise formatting without jitter.

| Constant (`theme.rs`) | Size | Weight | Role |
| :--- | :--- | :--- | :--- |
| `FONT_CAPTION` | `11.0 px` | Medium / Semibold | `SectionHeader` overlines, `MediaBadge`, `Keycap`, card metadata |
| `FONT_BODY_SM` | `12.0 px` | Regular / Medium | Dense controls, property labels, buttons, popovers |
| `FONT_BODY` | `13.0 px` | Regular / Medium | Sidebar navigation, notices, body copy |
| `FONT_TITLE_SM` | `15.0 px` | Semibold | Inspector wallpaper title, section card titles, empty state titles |
| `FONT_TITLE_LG` | `18.0 px` | Bold | Brand wordmark, top-level view headings (`Workshop`, `Rules`) |

### 3.2 Icon Size Scale

| Constant (`theme.rs`) | Size | Role |
| :--- | :--- | :--- |
| `ICON_XS` | `12.0 px` | `MediaBadge`, filter pills, sort icon, keycaps, inline indicators |
| `ICON_SM` | `14.0 px` | Topbar inputs, `IconButton` (28px), `VitrailButton`, card favorite heart |
| `ICON_MD` | `16.0 px` | Sidebar navigation, primary CTAs, `SectionHeader` icons |
| `ICON_LG` | `20.0 px` | Sidebar brand mark, `NoticeBanner` icon |
| `ICON_XL` | `28.0 px` | `EmptyState` medallion icon |

### 3.3 Spacing & Radii

- **Spacing (4px grid):** `SPACE_1` (4), `SPACE_2` (8), `SPACE_3` (12), `SPACE_4` (16), `SPACE_5` (20), `SPACE_6` (24).
- **Radii:** `RADIUS_XS` (4px, keycaps), `RADIUS_SM` (6px, small buttons & menu items), `RADIUS_MD` (10px, inputs, nav items, banners), `RADIUS_CARD` (12px, 16:9 gallery cards), `RADIUS_INSPECTOR` (16px, floating Inspector & modals).

---

## 4. Semantic Lucide Icon Map

| Concept | `LucideIcon` Variant | Usage |
| :--- | :--- | :--- |
| Library / All | `LayoutGrid` | Sidebar Library, Topbar `All` filter |
| Favorites | `Heart` | Sidebar Favorites, Card/Inspector toggle |
| Workshop | `Compass` | Sidebar Workshop |
| Rules & Studio | `SlidersHorizontal` | Sidebar Rules |
| 2D Scene | `Layers` | `MediaBadge`, filter pill, Inspector |
| Video | `Film` | `MediaBadge`, filter pill, Inspector |
| Web | `Globe` | `MediaBadge`, filter pill, Inspector |
| Procedural | `Gem` | `MediaBadge`, Rules Studio |
| Apply / Applied | `Check` / `CircleCheck` | Primary CTA, active card badge |
| Live Preview | `Eye` / `EyeOff` | Live Preview button, Mature blur toggle |
| Clear Output | `MonitorOff` | Clear monitor assignment (`--on-demand`) |
| Pause / Resume | `Pause` / `Play` | Global daemon pause toggle |
| Reset / Rescan | `RotateCcw` / `RefreshCw` | Property reset, Steam library rescan |
| Download / Progress | `Download` / `LoaderCircle` | Workshop download actions |
| Audio Mute / Unmute | `Volume2` / `VolumeX` | Video & Scene audio toggles |
| Info / Warn / Error | `Info` / `TriangleAlert` / `CircleX` | `NoticeBanner` & diagnostics |
| Shortcuts Help | `Keyboard` | Shortcuts modal trigger (`?`) |
| Inspector Panel | `PanelRightClose` / `PanelRightOpen` | Topbar collapse/expand |
| Steam Auth Methods | `QrCode` / `KeyRound` / `FolderSearch` | Workshop auth tabs |

---

## 5. Primitives Catalog (`components/primitives/mod.rs`)

| Primitive | Purpose | Key Props / Variants |
| :--- | :--- | :--- |
| `VitrailButton` | Standard clickable pill/button | `ButtonVariant::{Primary, Secondary, Ghost, Danger, Accent}`, `ButtonSize::{Sm, Md, Lg}`, `icon`, `disabled`, `tooltip` |
| `IconButton` | Square/circular icon-only action | `id`, `icon`, `tooltip` (required), `active`, `disabled`, `accent_color`, `size` |
| `SegmentedControl` | Mutually exclusive pill selector | Generic options with optional `LucideIcon`, `bg_canvas` track + `bg_elevated` active pill |
| `MediaBadge` | Media-type pill (`Scene`, `Video`, `Web`, `Procedural`) | Uses `theme::media_accent` + `ICON_XS` Lucide icon |
| `SectionHeader` | Consistent uppercase section divider | Optional leading icon, count badge, right action slot |
| `NoticeBanner` | Inline feedback or Live Preview bar | `NoticeTone::{Info, Success, Warning, Error, Preview}`, optional actions, dismissible |
| `EmptyState` | Centered zero-data / offline state | `ICON_XL` medallion, title, description, optional CTA buttons |
| `Keycap` | Keyboard shortcut indicator | Compact `RADIUS_XS` key cap |
| `StatusIndicator` | Semantic dot + text label | Used in sidebar footer, monitor tiles, diagnostics |

---

## 6. Interactive States Contract

Every interactive element must explicitly handle:
1. **Default:** Resting surface + `border_subtle` / `border_medium`.
2. **Hover:** `bg_hover` + `text_primary` + `border_strong`.
3. **Active (Pressed):** `bg_active`.
4. **Selected:** `1.5px` `selection_ring` (cards/monitors) or `2.5px` `accent_cobalt` left rail bar (sidebar).
5. **Focus-Visible:** `theme.focus_ring = true` (`accent_cobalt` at `65%` opacity).
6. **Disabled:** `opacity(0.42)`, `cursor_not_allowed()`, click handler suppressed.

---

## 7. Keyboard Shortcuts

| Key | Scope | Action |
| :--- | :--- | :--- |
| `1` – `4` | Global | Switch tabs (`Library`, `Favorites`, `Workshop`, `Rules`) |
| `/` | Library / Workshop | Focus search input |
| `Arrow Keys` | Library / Favorites | Navigate 16:9 grid |
| `Space` | Library / Favorites | Toggle Instant Live Preview |
| `Enter` | Library / Favorites | Apply selected wallpaper to target |
| `F` | Library / Favorites | Toggle Favorite on inspected wallpaper |
| `I` | Library / Favorites | Toggle right Inspector panel |
| `[` / `B` | Global | Collapse or expand left sidebar |
| `D` | Global | Collapse or expand bottom Display Dock |
| `P` | Global | Toggle global daemon Pause/Resume |
| `?` | Global | Open / close Keyboard Shortcuts modal |
| `Esc` | Global | Close modal -> blur input -> revert Live Preview |

---

## 7. Interactive Navigation & Display Surfaces

- **Full-Color Brand Mark:** `theme::brand_logo_color` embeds the 128px rasterized Cathedral Glass mark (`assets/brand/vitrail-mark-128.png`) so the four stained-glass gradients remain intact in GPUI.
- **Collapsible Sidebar (`220px` <-> `64px`):** Toggled via `PanelLeftClose` / `PanelLeftOpen` or `[` / `B`; collapsed mode centers icons with tooltips and stacks footer controls vertically.
- **Bottom Display Dock (`components/display_dock.rs`):** Expanded by default along the bottom of the center column with proportional monitor silhouettes (`112px`–`192px` wide), active wallpaper previews, semantic policy dots, and per-output `ClearOutput`. Collapses to a `38px` inline pill bar (`D`).
- **Faceted Filter Drawer (`components/filter_drawer.rs`):** Shared across Library and Workshop with Age Rating (`All`, `Everyone`, `Questionable`, `Mature`), Resolution/Layout, and Steam AppID 431960 Genre/Feature facets, plus removable active filter chips.
- **Workshop Pagination & Pre-Download Inspector:** Sliding numbered page window (`1 ... cur ... total`) with direct `Go to` page input, plus right-side Workshop Inspector (`render_workshop_inspector`) for inspecting descriptions, tags, and size before downloading.
