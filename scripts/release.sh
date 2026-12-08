#!/usr/bin/env bash
# Publishes the built files of one version as a GitHub release of rznurrochman/neximus-agent-coder: the AppImage, the
# Android APK, the server package and SHA256SUMS (the in-app updaters refuse a download it does not list).
#
#   scripts/release.sh                 the version of Cargo.toml, notes from docs/releases/<version>.md
#   scripts/release.sh --dry-run       only check the files and print what would be done
#
# Needs: the files in dist/ (scripts/build-appimage.sh, scripts/build-flutter.sh with PROFILE=release,
# scripts/build-server.sh) and the gh CLI logged in with access to the repository.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
REPO="rznurrochman/neximus-agent-coder"
DRY=0
[ "${1:-}" = "--dry-run" ] && DRY=1
V="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
APP="dist/neximus-$V-x86_64.AppImage"
APK="dist/neximus-android-$V.apk"
SRV="dist/neximus-server-$V-x86_64.tar.gz"
NOTES="docs/releases/$V.md"
for f in "$APP" "$APK" "$SRV" "$NOTES"; do
  [ -f "$f" ] || { echo "Missing: $f" >&2; exit 1; }
done
( cd dist && sha256sum "$(basename "$APP")" "$(basename "$APK")" "$(basename "$SRV")" > SHA256SUMS )
echo "Release v$V:"
cat dist/SHA256SUMS
if [ "$DRY" = 1 ]; then
  echo "(dry run: nothing published)"
  exit 0
fi
gh release view "v$V" --repo "$REPO" >/dev/null 2>&1 && { echo "v$V is already released." >&2; exit 1; }
gh release create "v$V" --repo "$REPO" --title "Neximus Agent Coder $V" --notes-file "$NOTES" \
  "$APP" "$APK" "$SRV" dist/SHA256SUMS
echo "Published: https://github.com/$REPO/releases/tag/v$V"
