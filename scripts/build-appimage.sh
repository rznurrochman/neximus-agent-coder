#!/usr/bin/env bash
# Builds dist/neximus-<version>-x86_64.AppImage: the release binary (Raven linked in), ui/, shell/ and the icon.
# An AppImage (type 2) is the AppImage runtime followed by a squashfs of the AppDir. The runtime and mksquashfs come
# from appimagetool when it is installed, else from a small container (packaging/appimage/Dockerfile, with docker),
# else from electron-builder's cache (the tools that built the Electron app).
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
[ -f target/raven/libraven.a ] || bash scripts/build-raven.sh
cargo build --release
# where cargo writes (.cargo/config.toml puts it on the Linux file system, not on the NTFS disk of the project)
TARGET="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
[ -n "$TARGET" ] || TARGET="$ROOT/target"
# built on a Linux file system: the project may sit on NTFS, where file modes cannot be set
BUILD="${XDG_CACHE_HOME:-$HOME/.cache}/neximus-build"
APPDIR="$BUILD/AppDir"
rm -rf "$APPDIR"
mkdir -p "$APPDIR/usr/bin" "$APPDIR/usr/share/neximus" "$APPDIR/usr/share/applications" "$APPDIR/usr/share/icons/hicolor/512x512/apps"
install -m 755 "$TARGET/release/neximus" "$APPDIR/usr/bin/neximus"
# the guard's small root helper (copied to /usr/local/libexec by Monitor > Guard > Install)
install -m 755 "$TARGET/release/neximus-guard-helper" "$APPDIR/usr/bin/neximus-guard-helper"
cp -r ui shell "$APPDIR/usr/share/neximus/"
# the installer, for Settings › Version › Update now (src/update.rs copies it out and runs it on the new AppImage)
install -m 755 scripts/install.sh "$APPDIR/usr/share/neximus/install.sh"
# the web UI: the API that Settings > Phone serves to paired phones finds it at ../share/neximus/web
cp -r web "$APPDIR/usr/share/neximus/"
find "$APPDIR/usr/share/neximus/web" \( -name '*.orig' -o -name '*.rej' -o -name '*~' \) -delete
chmod -R u=rwX,go=rX "$APPDIR/usr/share/neximus"
# the version in the .desktop file: scripts/install.sh reads it without starting the AppImage
{ cat packaging/neximus.desktop; echo "X-AppImage-Version=$VERSION"; } > "$APPDIR/neximus.desktop"
chmod 644 "$APPDIR/neximus.desktop"
install -m 644 "$APPDIR/neximus.desktop" "$APPDIR/usr/share/applications/neximus.desktop"
install -m 644 packaging/neximus.png "$APPDIR/neximus.png"
install -m 644 packaging/neximus.png "$APPDIR/usr/share/icons/hicolor/512x512/apps/neximus.png"
ln -sf neximus.png "$APPDIR/.DirIcon"
cat > "$APPDIR/AppRun" <<'RUN'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
exec "$HERE/usr/bin/neximus" "$@"
RUN
chmod 755 "$APPDIR/AppRun"
mkdir -p dist
OUT="$ROOT/dist/neximus-$VERSION-x86_64.AppImage"
# written next to the target, then renamed over it: a running copy of the AppImage keeps its old file
NEW="$OUT.new"
rm -f "$NEW"
if command -v appimagetool >/dev/null 2>&1; then
  ARCH=x86_64 appimagetool "$APPDIR" "$NEW"
elif ! ls -d "$HOME"/.cache/electron-builder/appimage-*/appimage-*/ >/dev/null 2>&1 && command -v docker >/dev/null 2>&1; then
  # neither tool here: mksquashfs and the AppImage runtime from a small container (packaging/appimage/Dockerfile)
  docker build -q -t neximus-appimage-tools "$ROOT/packaging/appimage" >/dev/null
  rm -f "$BUILD/neximus.squashfs" "$BUILD/neximus.AppImage"
  docker run --rm --user "$(id -u):$(id -g)" -v "$BUILD:/build" neximus-appimage-tools sh -c \
    'mksquashfs /build/AppDir /build/neximus.squashfs -root-owned -noappend -comp gzip -quiet && cat /usr/local/bin/runtime-x86_64 /build/neximus.squashfs > /build/neximus.AppImage'
  chmod 755 "$BUILD/neximus.AppImage"
  cp "$BUILD/neximus.AppImage" "$NEW"
else
  TOOLS="$(ls -d "$HOME"/.cache/electron-builder/appimage-*/appimage-*/ 2>/dev/null | head -1)"
  [ -n "$TOOLS" ] || { echo "No appimagetool, no mksquashfs container (docker) and no electron-builder AppImage tools found." >&2; exit 1; }
  SQUASH="$BUILD/neximus.squashfs"
  rm -f "$SQUASH"
  "$TOOLS/linux-x64/mksquashfs" "$APPDIR" "$SQUASH" -root-owned -noappend -comp gzip -quiet
  cat "$TOOLS/runtime-x64" "$SQUASH" > "$BUILD/neximus.AppImage"
  chmod 755 "$BUILD/neximus.AppImage"
  cp "$BUILD/neximus.AppImage" "$NEW"
fi
chmod 755 "$NEW"
mv -f "$NEW" "$OUT"
echo "AppImage: $OUT ($(du -h "$OUT" | cut -f1))"
