# Vitrail Brand & Visual Identity

**Vitrail** (French for *stained glass*) is a native Rust live wallpaper engine for Wayland and Linux. Its visual identity translates the craft of stained glass into modern GPU-native desktop software: luminous Cathedral Glass prisms suspended on deep obsidian glass.

For the complete UI component specification, spacing/typography scales, and interactive rules, see [`docs/DESIGN_SYSTEM.md`](DESIGN_SYSTEM.md) and [`AGENTS.md`](../AGENTS.md).

---

## 1. Logo System

<p align="center">
  <img src="../assets/brand/vitrail-icon.svg" alt="Vitrail App Icon" width="144" />
  &nbsp;&nbsp;&nbsp;&nbsp;
  <img src="../assets/brand/vitrail-mark.svg" alt="Vitrail Color Mark" width="144" />
  &nbsp;&nbsp;&nbsp;&nbsp;
  <img src="../assets/brand/vitrail-mono.svg" alt="Vitrail Monochrome Mark" width="144" />
</p>

| Asset | File | Use Case |
| :--- | :--- | :--- |
| **App Icon** | [`assets/brand/vitrail-icon.svg`](../assets/brand/vitrail-icon.svg) | Desktop launcher (`.desktop`), application dock, packaging, avatars |
| **Color Mark** | [`assets/brand/vitrail-mark.svg`](../assets/brand/vitrail-mark.svg) | Transparent prism **V** for dark or light headers, slides, and docs |
| **Monochrome Mark** | [`assets/brand/vitrail-mono.svg`](../assets/brand/vitrail-mono.svg) | Sidebar header (`vitrail-ui`), tray icons, CLI docs, favicons (`16px–24px`) |
| **Hero Banner (Dark)** | [`assets/brand/vitrail-banner-dark.svg`](../assets/brand/vitrail-banner-dark.svg) | GitHub README dark mode, release headers (`1200×320`) |
| **Hero Banner (Light)** | [`assets/brand/vitrail-banner-light.svg`](../assets/brand/vitrail-banner-light.svg) | GitHub README light mode, light documentation sites (`1200×320`) |

### Anatomy & Geometry

- **Monogram + Metaphor:** Four glass shards compose an unmistakable geometric **`V`** while evoking light refracting through leaded glass (*vitrail*).
- **60° Isometric Facet Grid:** Both wings and the lower crystal follow exact `60°` / `-60°` angles with uniform `12px` lead-came negative-space channels (`512×512` viewBox).
- **Crown Prism:** The upper kite facet uses a `45°` upper bevel transitioning into `60°` lower edges, anchoring optical weight at the top of the `V` with luminous Cathedral Gold specular light.
- **Optical Small-Size Variant (`vitrail-mono.svg`):** Widens the lead-came channels to `18px` (`~0.75px` at `20px` UI size) and steps opacity across `1.00 / 0.90 / 0.78 / 0.64` so all four shards stay cleanly separated at `16px–24px`.

### Clear Space & Minimum Sizes

- **Minimum clear space:** Keep at least **12.5%** of the mark's width free on all sides (already baked into `vitrail-mark.svg` and `vitrail-icon.svg`).
- **Minimum display sizes:**
  - App Icon (`vitrail-icon.svg`): `24×24 px`
  - Color Mark (`vitrail-mark.svg`): `20×20 px`
  - Monochrome Mark (`vitrail-mono.svg`): `16×16 px`

---

## 2. Color Palette (*Cathedral Glass*)

All brand tokens are synchronized directly with the GPUI desktop theme in [`crates/vitrail-ui/src/theme.rs`](../crates/vitrail-ui/src/theme.rs).

### Obsidian Surfaces

| Token | Hex | Role |
| :--- | :--- | :--- |
| **Canvas Obsidian** | `#090A0E` | Primary app canvas & dark banner base |
| **Rail Deep** | `#0E1016` | Sidebar rail & icon midtone |
| **Inspector Glass** | `#12151C` | Floating translucent panels (`96%` alpha) |
| **Elevated Slate** | `#1A1E28` | Cards, controls, icon top highlight |
| **Hover Slate** | `#232836` | Interactive hover surface |

### Cathedral Glass Spectrum (Brand & Media Accents)

| Token | Hex | Role |
| :--- | :--- | :--- |
| **Cathedral Cobalt** | `#6E9BFF` (shard `#7FA8FF` → `#3F6FDB` → `#1C3D8F`) | Left wing, 2D Scene badge, focus ring, Live Preview, `AMBIENT_FALLBACK_RGB` |
| **Crown Gold** | `#F2C45A` (shard `#FFF6DA` → `#F2C45A` → `#B07A1A`) | Upper crown kite, Web wallpaper badge |
| **Cathedral Ruby** | `#F06A7E` (shard `#FF7F8F` → `#D23452` → `#8E1430`) | Right wing, Video wallpaper badge |
| **Murrey Amethyst** | `#A887E6` (shard `#C3A6F2` → `#8456C2` → `#4A2370`) | Lower crystal, Procedural shader badge |

### Typography & Semantic Status

| Token | Hex | Role |
| :--- | :--- | :--- |
| **Text Primary** | `#F2F4F8` | Headings, labels, high-contrast UI copy |
| **Text Secondary** | `#949CAD` | Descriptions, metadata, subtitles |
| **Text Muted** | `#7A8294` | Hints, keycaps, section headers (WCAG AA `>= 4.5:1`) |
| **Active / OK** | `#34D399` | Active output status, zero-idle badges, Applied state |
| **Warning / Throttled** | `#F59E0B` | Throttled FPS or partial shader fallback |
| **Error / Offline** | `#F87171` | Daemon offline or validation errors |

---

## 3. Typography

- **Wordmark & UI Sans:** `Inter` (fallback stack: `-apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif`)
  - Wordmark weight: **Bold (700)** with tight tracking (`-0.03em`)
  - Subtitles & body: **Regular (400)** / **Medium (500)**
- **Technical / CLI / Shaders:** `JetBrains Mono` (fallback: `ui-monospace, monospace`)

---

## 4. Usage & Zero-Emoji Guidelines

| Do | Don't |
| :--- | :--- |
| Use `vitrail-icon.svg` on dark, light, or photo backgrounds (the squircle guarantees contrast). | Stretch, skew, rotate, or alter the `60°` angles between shards. |
| Use `vitrail-mono.svg` with `currentColor` at `16px–24px` in UI chrome and monochrome docs. | Use Unicode emojis in UI, CLI, README, or docs — always use Lucide vector icons or clean typography. |
| Pair dark/light banners via `<picture>` `prefers-color-scheme` in Markdown. | Recolor individual shards outside the Cathedral Glass spectrum (Cobalt, Gold, Ruby, Amethyst). |
