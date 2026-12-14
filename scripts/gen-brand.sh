#!/usr/bin/env bash
# Regenerates Vitrail raster icons from canonical SVGs and composes the
# 2560x720 100% opaque RGB Retina README banners.
#
# Dependencies: resvg, magick (ImageMagick 7), JetBrains Mono font (via fontconfig).
# Usage:
#   ./scripts/gen-brand.sh                  # Regenerate icons (and banners if ref JPEGs exist)
#   ./scripts/gen-brand.sh --icons-only     # Regenerate PNG icons from canonical SVGs only
#   ./scripts/gen-brand.sh --dark-art <img1> --light-art <img2>
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ICONS_ONLY=0
DARK_ART="$ROOT/assets/brand/ref-banner-dark.jpeg"
LIGHT_ART="$ROOT/assets/brand/ref-banner-light.jpeg"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --icons-only) ICONS_ONLY=1; shift ;;
    --dark-art)   DARK_ART="$2"; shift 2 ;;
    --light-art)  LIGHT_ART="$2"; shift 2 ;;
    *) echo "Unknown argument: $1" >&2; exit 2 ;;
  esac
done

command -v resvg >/dev/null || { echo "Error: resvg is required" >&2; exit 1; }
command -v magick >/dev/null || { echo "Error: magick (ImageMagick 7) is required" >&2; exit 1; }

echo "==> Rasterizing canonical SVG icons..."
resvg -w 256 -h 256 "$ROOT/packaging/icons/vitrail.svg" "$ROOT/packaging/icons/vitrail-256.png"
resvg -w 128 -h 128 "$ROOT/packaging/icons/vitrail.svg" "$ROOT/packaging/icons/vitrail-128.png"
resvg -w 128 -h 128 "$ROOT/assets/brand/vitrail-mark.svg" "$ROOT/assets/brand/vitrail-mark-128.png"

if [[ "$ICONS_ONLY" -eq 1 ]]; then
  echo "==> Icons regenerated."
  exit 0
fi

if [[ ! -f "$DARK_ART" || ! -f "$LIGHT_ART" ]]; then
  echo "==> Reference banner art not present; skipping banner composition (icons updated)."
  exit 0
fi

# Locate JetBrains Mono Regular and SemiBold/Bold fonts deterministically
FONT_REG="$(fc-list : file | grep -E 'JetBrainsMono(NL)?(NerdFontMono)?-Regular\.ttf' | head -n1 | cut -d: -f1 || true)"
FONT_BOLD="$(fc-list : file | grep -E 'JetBrainsMono(NL)?(NerdFontMono)?-(SemiBold|Bold)\.ttf' | head -n1 | cut -d: -f1 || true)"
FONT_FAMILY="JetBrainsMonoNL Nerd Font Mono"
if [[ -z "$FONT_REG" || -z "$FONT_BOLD" ]]; then
  FONT_REG="$(fc-list : file | grep -iE 'RobotoMono-Regular\.ttf|DejaVuSansMono\.ttf' | head -n1 | cut -d: -f1)"
  FONT_BOLD="$(fc-list : file | grep -iE 'RobotoMono-Bold\.ttf|DejaVuSansMono-Bold\.ttf' | head -n1 | cut -d: -f1)"
  FONT_FAMILY="monospace"
else
  FONT_FAMILY="$(fc-query --format='%{family[0]}' "$FONT_REG")"
fi

TMPDIR="$(mktemp -d)"
trap 'rm -rf "$TMPDIR"' EXIT

render_banner() {
  local mode="$1"       # dark | light
  local src_art="$2"
  local out_png="$3"
  local bg_hex="$4"
  local fg_eyebrow="$5"
  local fg_title="$6"
  local fg_sub="$7"
  local fg_specs="$8"
  local mark_svg="$9"

  echo "==> Composing ${mode} banner -> ${out_png}..."

  # 1. Prepare right-side rose window art at exact 2560x720
  local art_2560="$TMPDIR/art-${mode}.png"
  if [[ "$mode" == "dark" ]]; then
    magick "$src_art" -resize 2560x720^ -gravity east -extent 2560x720 "$art_2560"
  else
    # Source light reference is 4096x1024 (2880x720 at height 720); crop 2560x720+235+0
    # so the Gothic rose center aligns horizontally with the dark banner (x ~ 1980).
    magick "$src_art" -filter Lanczos -resize x720 -crop 2560x720+235+0 +repage "$art_2560"
  fi

  # 2. Build a smooth sigmoidal-feathered mask:
  #    x = 0..1395   -> black (100% solid background color, well past any source text)
  #    x = 1395..1505 -> smooth sigmoidal feather (110px transition, zero vertical seam)
  #    x = 1505..2560 -> white (100% rose window art)
  local mask_png="$TMPDIR/mask-${mode}.png"
  magick -size 720x110 gradient:black-white -rotate -90 -sigmoidal-contrast 4,50% "$TMPDIR/grad-${mode}.png"
  magick -size 2560x720 xc:black \
    "$TMPDIR/grad-${mode}.png" -geometry +1395+0 -composite \
    -fill white -draw "rectangle 1505,0 2560,720" \
    -colorspace Gray "$mask_png"

  # 3. Blend solid matte background with right-side rose window seamlessly
  local base_png="$TMPDIR/base-${mode}.png"
  magick -size 2560x720 "xc:${bg_hex}" \
    "$art_2560" "$mask_png" -compose Over -composite \
    "$base_png"

  # 4. Rasterize the vector emblem mark at crisp 216x216
  local mark_png="$TMPDIR/mark-${mode}.png"
  resvg -w 216 -h 216 "$mark_svg" "$mark_png"

  # 5. Build crisp vector typography overlay SVG and rasterize at exact 2560x720 via resvg
  local text_svg="$TMPDIR/text-${mode}.svg"
  local text_png="$TMPDIR/text-${mode}.png"
  cat > "$text_svg" <<EOF
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 2560 720" width="2560" height="720">
  <g font-family="${FONT_FAMILY}, monospace" text-rendering="geometricPrecision">
    <text x="380" y="206" font-size="30" font-weight="400" letter-spacing="1.2" fill="${fg_eyebrow}">a-pousada · wayland</text>
    <text x="376" y="340" font-size="116" font-weight="600" letter-spacing="-2.5" fill="${fg_title}">vitrail</text>
    <text x="380" y="416" font-size="30" font-weight="400" letter-spacing="-0.2" fill="${fg_sub}">Native Rust Live Wallpaper Engine for Wayland &amp; Linux</text>
    <text x="380" y="534" font-size="25" font-weight="400" letter-spacing="0.4" fill="${fg_specs}">Rust 2024 · Layer-Shell · Vulkan Zero-Copy · AGPL-3.0</text>
  </g>
</svg>
EOF

  resvg --use-font-file "$FONT_REG" --use-font-file "$FONT_BOLD" -w 2560 -h 720 "$text_svg" "$text_png"

  # 6. Composite vector emblem + vector typography over seamless base and write 100% opaque RGB PNG
  magick "$base_png" \
    "$mark_png" -geometry +126+166 -composite \
    "$text_png" -geometry +0+0 -composite \
    -alpha off -colorspace sRGB -strip "PNG24:${out_png}"
}

render_banner "dark" "$DARK_ART" "$ROOT/assets/brand/vitrail-banner-dark.png" \
  "#09090B" "#71717A" "#F4F4F5" "#D4D4D8" "#71717A" "$ROOT/assets/brand/vitrail-mark-dark.svg"

render_banner "light" "$LIGHT_ART" "$ROOT/assets/brand/vitrail-banner-light.png" \
  "#F8F8F9" "#52525B" "#09090B" "#27272A" "#52525B" "$ROOT/assets/brand/vitrail-mark-light.svg"

echo "==> Brand assets generated successfully."
