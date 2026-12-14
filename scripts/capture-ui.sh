#!/usr/bin/env bash
# Captures clean window-exact screenshots of the running `vitrail` GPUI app
# into `assets/brand/` for README documentation.
#
# Supports Hyprland (automatic window bounding box via `hyprctl`), Sway (`swaymsg`),
# or interactive region selection via `slurp`.
#
# Usage:
#   ./scripts/capture-ui.sh library    # Saves assets/brand/vitrail-ui-library.png
#   ./scripts/capture-ui.sh inspector  # Saves assets/brand/vitrail-ui-inspector.png
#   ./scripts/capture-ui.sh custom <filename.png>
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="$ROOT/assets/brand"
MODE="${1:-}"

case "$MODE" in
  library)
    OUT_FILE="$OUT_DIR/vitrail-ui-library.png"
    ;;
  inspector)
    OUT_FILE="$OUT_DIR/vitrail-ui-inspector.png"
    ;;
  rules)
    OUT_FILE="$OUT_DIR/vitrail-ui-rules.png"
    ;;
  custom)
    if [[ -z "${2:-}" ]]; then
      echo "Usage: $0 custom <filename.png>" >&2
      exit 2
    fi
    OUT_FILE="$OUT_DIR/$2"
    ;;
  *)
    echo "Usage: $0 <library|inspector|rules|custom filename.png>" >&2
    echo "Tip: open vitrail first, switch to the desired view/tab, then run this script." >&2
    exit 1
    ;;
esac

command -v grim >/dev/null || { echo "Error: grim is required on Wayland." >&2; exit 1; }

GEOM=""
if command -v hyprctl >/dev/null && command -v jq >/dev/null && [[ -n "${HYPRLAND_INSTANCE_SIGNATURE:-}" ]]; then
  GEOM="$(hyprctl clients -j | jq -r '
    [.[] | select((.class == "vitrail" or .initialClass == "vitrail") and .mapped == true)]
    | .[0]
    | if . then "\(.at[0]),\(.at[1]) \(.size[0])x\(.size[1])" else "" end
  ' 2>/dev/null || true)"
fi

if [[ -z "$GEOM" ]] && command -v slurp >/dev/null; then
  echo "==> Vitrail window not auto-detected; select the window region with slurp..."
  GEOM="$(slurp)"
fi

if [[ -z "$GEOM" ]]; then
  echo "Error: could not determine capture region (open vitrail on Hyprland or install slurp)." >&2
  exit 1
fi

echo "==> Capturing $GEOM -> $OUT_FILE"
grim -g "$GEOM" "$OUT_FILE"

if command -v magick >/dev/null; then
  magick "$OUT_FILE" -alpha off -colorspace sRGB -strip "PNG24:$OUT_FILE"
  magick identify -format "==> Saved %f (%wx%h, %[type], %b)\n" "$OUT_FILE"
else
  ls -lh "$OUT_FILE"
fi
