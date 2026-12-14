# Vitrail Brand & Visual Identity

**Vitrail** (French for *stained glass*) is a native Rust live wallpaper engine for Wayland and Linux. Its visual identity combines **Grisaille & Refraction** with **Swiss Brutalism**: dark obsidian stone, matte lead-came geometry, precise Gothic rose tracery, and selective light refracted in Chartres cobalt blue and cathedral amber.

For the complete UI component specification, spacing/typography scales, and interactive rules, see [`docs/DESIGN_SYSTEM.md`](DESIGN_SYSTEM.md) and [`AGENTS.md`](../AGENTS.md).

---

## 1. Logo System

<p align="center">
  <img src="../assets/brand/vitrail-icon.svg" alt="Vitrail App Icon (Subtle Refraction)" width="144" />
  &nbsp;&nbsp;&nbsp;&nbsp;
  <img src="../assets/brand/vitrail-mark-dark.svg" alt="Vitrail Pure Wireframe Mark (Dark)" width="144" />
  &nbsp;&nbsp;&nbsp;&nbsp;
  <img src="../assets/brand/vitrail-mark-light.svg" alt="Vitrail Pure Wireframe Mark (Light)" width="144" />
</p>

| Asset | File | Use Case |
| :--- | :--- | :--- |
| **App Icon (Scalable)** | [`packaging/icons/vitrail.svg`](../packaging/icons/vitrail.svg) / [`assets/brand/vitrail-icon.svg`](../assets/brand/vitrail-icon.svg) | Desktop launcher (`.desktop`), application dock, packaging, avatars (`256×256` viewBox) |
| **App Icon (Raster)** | [`packaging/icons/vitrail-128.png`](../packaging/icons/vitrail-128.png), [`packaging/icons/vitrail-256.png`](../packaging/icons/vitrail-256.png) | Hicolor PNG icons and X11 `_NET_WM_ICON` window icon |
| **Symbolic Icon** | [`packaging/icons/vitrail-symbolic.svg`](../packaging/icons/vitrail-symbolic.svg) | Tray, Waybar, GNOME symbolic slot (`16×16` pixel-grid optimized, `currentColor`) |
| **Transparent Color Mark** | [`assets/brand/vitrail-mark.svg`](../assets/brand/vitrail-mark.svg) / [`assets/brand/vitrail-mark-128.png`](../assets/brand/vitrail-mark-128.png) | Transparent `02 · Subtle Refraction` mark embedded in `vitrail-ui` sidebar |
| **Pure Wireframe (Dark)** | [`assets/brand/vitrail-mark-dark.svg`](../assets/brand/vitrail-mark-dark.svg) | Monochrome dark-surface emblem (`#F2F2F2` V + `#52525B` / `#3F3F46` rosette) |
| **Pure Wireframe (Light)** | [`assets/brand/vitrail-mark-light.svg`](../assets/brand/vitrail-mark-light.svg) | Monochrome light-surface emblem (`#09090B` V + `#71717A` / `#A1A1AA` rosette) |
| **Scalable Symbolic Mark** | [`assets/brand/vitrail-mono.svg`](../assets/brand/vitrail-mono.svg) | Scalable `currentColor` monochrome mark for docs and high-DPI layouts |
| **Hero Banner (Dark)** | [`assets/brand/vitrail-banner-dark.png`](../assets/brand/vitrail-banner-dark.png) | GitHub README dark mode, release headers (`2560×720`, opaque RGB PNG) |
| **Hero Banner (Light)** | [`assets/brand/vitrail-banner-light.png`](../assets/brand/vitrail-banner-light.png) | GitHub README light mode, light documentation sites (`2560×720`, opaque RGB PNG) |

### Anatomy & Geometry

- **Gothic Octagram (*Ad Quadratum*):** An 8-pointed star formed by an exact diamond (`R = 106`) and upright square (`150×150`) centered at `(128, 128)` inside a `256×256` viewBox, interlaced with 8-fold symmetric pointed Gothic lancets and two concentric rose rings.
- **Hollow Double-Stroke `V`:** A single closed 6-vertex contour (`M 36 54 L 78 54 L 128 152 L 178 54 L 220 54 L 128 234 Z`) with sharp mitered joins, anchoring its outer apex directly on the lower diamond vertex `(128, 234)`.
- **Selective Refraction (`02 · Subtle Refraction`):** Strictly two internal lancet panes clipped inside the hollow `V` arms glow with radial Chartres Cobalt (`#2563EB` / `#1D4ED8`) on the left and Cathedral Amber (`#F59E0B` / `#D97706`) on the right. No rainbow gradients or glossy squircle plates.
- **Cross-Theme Contrast (`vitrail.svg`):** The matte `#09090B` obsidian backing is confined strictly to the octagram crest and V casing, keeping the exterior canvas transparent while guaranteeing sharp contrast on both light and dark Linux launchers.
- **Small-Size Symbolic Variant (`vitrail-symbolic.svg`):** Hand-tuned in `viewBox="0 0 16 16"` with a simplified diamond frame, cleft lancet, and bold `1.35px` hollow `V` using `currentColor` (`#bebebe` default) so `16px` and `24px` renders stay crisp without blurring.

### Clear Space & Minimum Sizes

- **Minimum clear space:** Keep at least **8.5%** of the mark's width free on all sides (baked into all `256×256` assets).
- **Minimum display sizes:**
  - App Icon (`vitrail.svg`): `24×24 px`
  - Transparent Mark (`vitrail-mark.svg`, `vitrail-mark-dark.svg`, `vitrail-mark-light.svg`): `20×20 px`
  - Symbolic Icon (`vitrail-symbolic.svg`): `16×16 px`

---

## 2. Color Palette (*Grisaille & Refraction*)

### Stone & Lead-Came Neutrals

| Token | Hex | Role |
| :--- | :--- | :--- |
| **Obsidian Stone** | `#09090B` | Dark banner canvas, architectural crest backing, light-mode foreground V |
| **Matte Zinc** | `#18181B` | Elevated neutral badges and secondary dark surfaces |
| **Lead-Came Dark** | `#3F3F46` | Secondary Gothic rosette tracery (dark theme) |
| **Lead-Came Slate** | `#52525B` | Primary octagram wireframe (dark theme), light-mode metadata copy |
| **Stone Muted** | `#71717A` | Primary octagram wireframe (light theme), dark-mode eyebrow & specs |
| **Limestone Hairline** | `#A1A1AA` | Secondary Gothic rosette tracery (light theme) |
| **Ice White** | `#F2F2F2` / `#F4F4F5` | Foreground double-stroke V and dark-mode primary typography |
| **Alabaster Paper** | `#F8F8F9` | Light banner canvas |

### Selective Refraction Accents

| Token | Hex | Role |
| :--- | :--- | :--- |
| **Chartres Cobalt** | `#1D4ED8` / `#2563EB` (highlight `#93C5FD`) | Left refracted V petal, left rose beam, subtle brand accent |
| **Cathedral Amber** | `#D97706` / `#F59E0B` (highlight `#FDE68A`) | Right refracted V petal, right rose beam, warm specular highlight |

> Note: Runtime GPUI desktop UI tokens live in [`crates/vitrail-ui/src/theme.rs`](../crates/vitrail-ui/src/theme.rs) and are documented in [`docs/DESIGN_SYSTEM.md`](DESIGN_SYSTEM.md).

---

## 3. Typography

- **Primary Technical & Brand Display:** `JetBrains Mono` (fallback: `ui-monospace, monospace`)
  - Hero wordmark (`vitrail`): **SemiBold (600)** with tight tracking
  - Eyebrow, subtitle, specs, CLI, shaders: **Regular (400)**
- **UI Body Sans (`vitrail-ui`):** `Inter` (fallback stack: `-apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif`)

---

## 4. Usage & Regeneration

Icons and banners can be regenerated deterministically via [`scripts/gen-brand.sh`](../scripts/gen-brand.sh) using `resvg` and ImageMagick 7:

```bash
# Re-rasterize PNG icons from canonical SVGs
./scripts/gen-brand.sh --icons-only
```

| Do | Don't |
| :--- | :--- |
| Use `packaging/icons/vitrail.svg` (and its PNG exports) for desktop launchers, docks, and packaging. | Wrap the mark inside a glossy macOS-style squircle or apply rainbow gradients. |
| Use `vitrail-symbolic.svg` (`16×16`, `currentColor`) for tray, Waybar, and monochrome slots. | Use Unicode emojis in UI, CLI, README, or docs — always use Lucide vector icons or clean typography. |
| Pair dark/light opaque PNG banners via `<picture>` `prefers-color-scheme` in Markdown. | Use raw SVGs with unembedded system fonts for GitHub README hero banners. |
