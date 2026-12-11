#!/bin/sh
set -eu

if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database -q /usr/share/applications || true
fi

if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
fi

cat <<'EOF'
Vitrail installed.
To enable the background wallpaper daemon for your user session:
  systemctl --user daemon-reload
  systemctl --user enable --now vitraild.service
EOF
