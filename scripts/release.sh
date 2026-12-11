#!/usr/bin/env bash
set -euo pipefail

# Bump Vitrail version across Cargo.toml (which Nix reads automatically), Cargo.lock,
# and AUR PKGBUILD templates, with optional git commit + annotated tag.
#
# Usage:
#   ./scripts/release.sh 0.2.0
#   ./scripts/release.sh 0.2.0 --tag

if [[ $# -lt 1 || $# -gt 2 ]]; then
  echo "Usage: $0 <version> [--tag]" >&2
  echo "Example: $0 0.2.0 --tag" >&2
  exit 1
fi

VERSION="$1"
DO_TAG="false"
if [[ "${2:-}" == "--tag" ]]; then
  DO_TAG="true"
elif [[ -n "${2:-}" ]]; then
  echo "Unknown flag: $2" >&2
  exit 1
fi

if [[ ! "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+([.-][0-9A-Za-z.]+)?$ ]]; then
  echo "Error: invalid semver version '$VERSION' (expected e.g. 0.2.0)" >&2
  exit 1
fi

REPO_ROOT="$(git rev-parse --show-toplevel)"
cd "$REPO_ROOT"

if [[ -n "$(git status --porcelain)" ]]; then
  echo "Error: working tree is not clean. Commit or stash changes before releasing." >&2
  exit 1
fi

if git rev-parse "v${VERSION}" >/dev/null 2>&1; then
  echo "Error: tag v${VERSION} already exists." >&2
  exit 1
fi

echo "==> Updating Cargo.toml workspace version to ${VERSION} (Nix reads this directly)"
sed -i -E "0,/^version = \"[^\"]+\"/s//version = \"${VERSION}\"/" Cargo.toml

echo "==> Updating AUR PKGBUILD templates to ${VERSION}"
for pkgbuild in packaging/aur/vitrail/PKGBUILD packaging/aur/vitrail-bin/PKGBUILD; do
  sed -i -E "s/^pkgver=.*/pkgver=${VERSION}/" "$pkgbuild"
  sed -i -E "s/^pkgrel=.*/pkgrel=1/" "$pkgbuild"
done

if command -v cargo >/dev/null 2>&1; then
  echo "==> Syncing Cargo.lock workspace version"
  cargo metadata --format-version=1 --no-deps >/dev/null
else
  echo "Warning: cargo not in PATH; run 'nix develop -c cargo metadata --format-version=1 --no-deps >/dev/null' to sync Cargo.lock" >&2
fi

echo "==> Diff summary:"
git diff --stat

if [[ "$DO_TAG" == "true" ]]; then
  git add Cargo.toml Cargo.lock packaging/aur/vitrail/PKGBUILD packaging/aur/vitrail-bin/PKGBUILD
  git commit -m "chore(release): prepare v${VERSION}"
  git tag -a "v${VERSION}" -m "Vitrail v${VERSION}"
  echo "==> Created commit and annotated tag v${VERSION}."
  echo "    Review and push with: git push origin main --follow-tags"
else
  echo "==> Version files updated to ${VERSION} (not committed)."
  echo "    Review changes, then run:"
  echo "      git add Cargo.toml Cargo.lock packaging/aur/*/PKGBUILD"
  echo "      git commit -m \"chore(release): prepare v${VERSION}\""
  echo "      git tag -a \"v${VERSION}\" -m \"Vitrail v${VERSION}\""
  echo "      git push origin main --follow-tags"
fi
