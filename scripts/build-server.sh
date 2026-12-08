#!/usr/bin/env bash
# Builds the web version's package for a Linux server: dist/neximus-server-<version>-x86_64.tar.gz with
#   bin/neximus                    the release binary (the same program as the desktop app, run as `neximus --serve`)
#   share/neximus/{ui,web,shell}   the app's files and the web UI
#   share/neximus/android          the phone app (neximus.apk + neximus.apk.json), when
#                                  dist/neximus-android-<version>.apk was built (scripts/build-android.sh)
#   install.sh                     installs or updates it on the server (see packaging/server/install.sh)
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
# Built in an Ubuntu 22.04 container (glibc 2.35) so that it runs on the usual servers; --host builds it here instead
# (it then needs this machine's glibc or newer on the server).
if [ "${1:-}" = "--host" ]; then
  [ -f target/raven/libraven.a ] || bash scripts/build-raven.sh
  cargo build --release
  TARGET="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
  [ -n "$TARGET" ] || TARGET="$ROOT/target"
else
  command -v docker >/dev/null 2>&1 || { echo "Docker is needed (or build with --host)." >&2; exit 1; }
  docker build -q -t neximus-server-build -f packaging/server/Dockerfile.build packaging/server >/dev/null
  TARGET="${XDG_CACHE_HOME:-$HOME/.cache}/neximus-build/server-target"
  mkdir -p "$TARGET" "${XDG_CACHE_HOME:-$HOME/.cache}/neximus-build/server-cargo"
  # the sources read-only; the build output, Raven built for that glibc and the crates cache on this machine
  docker run --rm --user "$(id -u):$(id -g)" \
    -v "$ROOT:/src:ro" -v "$TARGET:/target" -v "${XDG_CACHE_HOME:-$HOME/.cache}/neximus-build/server-cargo:/cargo-home" \
    -e CARGO_HOME=/cargo-home -e CARGO_TARGET_DIR=/target -e RAVEN_LIB_DIR=/target/raven -e RUSTFLAGS=" " \
    -e CARGO_BUILD_JOBS="${JOBS:-4}" -e HOME=/tmp -w /src neximus-server-build bash -c '
      set -e
      cp -rn /opt/cargo/bin /cargo-home/ 2>/dev/null || true
      export PATH=/opt/cargo/bin:$PATH
      # (built again when the vendored Raven changed: an old library lacks the functions the app now calls)
      if [ ! -f /target/raven/libraven.a ] || [ -n "$(find vendor/raven/src vendor/raven/include -newer /target/raven/libraven.a -print -quit)" ]; then
        cmake -S vendor/raven -B /target/raven-build -G Ninja -DCMAKE_BUILD_TYPE=Release \
          -DRAVEN_BUILD_SHARED=OFF -DRAVEN_BUILD_EXAMPLES=OFF -DRAVEN_BUILD_TESTS=OFF -DRAVEN_BUILD_TOOLS=OFF \
          -DRAVEN_BUILD_WEB_EXAMPLE=OFF -DRAVEN_WAYLAND=ON -DFETCHCONTENT_SOURCE_DIR_RAVEN_VULKAN_HEADERS=/src/vendor/vulkan-headers
        cmake --build /target/raven-build --parallel ${CARGO_BUILD_JOBS}
        mkdir -p /target/raven && cp /target/raven-build/libraven.a /target/raven/
      fi
      cargo build --release --locked --config "build.target-dir=\"/target\""
      echo "glibc needed: $(objdump -T /target/release/neximus | grep -o "GLIBC_[0-9.]*" | sort -uV | tail -1)"
    '
fi
[ -f web/vendor/xterm/lib/xterm.mjs ] || bash scripts/web-assets.sh
STAGE="${XDG_CACHE_HOME:-$HOME/.cache}/neximus-build/server/neximus-server-$VERSION"
rm -rf "$STAGE"
mkdir -p "$STAGE/bin" "$STAGE/share/neximus"
install -m 755 "$TARGET/release/neximus" "$STAGE/bin/neximus"
cp -r ui web shell "$STAGE/share/neximus/"
# the Android app of the same version, offered by the web Settings and /api/meta
APK="dist/neximus-android-$VERSION.apk"
if [ -f "$APK" ]; then
  [ -f "$APK.json" ] || { echo "$APK.json is missing (scripts/build-android.sh writes both)." >&2; exit 1; }
  mkdir -p "$STAGE/share/neximus/android"
  install -m 644 "$APK" "$STAGE/share/neximus/android/neximus.apk"
  install -m 644 "$APK.json" "$STAGE/share/neximus/android/neximus.apk.json"
  echo "Android app: $APK"
else
  echo "No $APK: the package has no Android app (scripts/build-android.sh builds it)."
fi
install -m 755 packaging/server/install.sh "$STAGE/install.sh"
printf '%s\n' "$VERSION" > "$STAGE/VERSION"
chmod -R u=rwX,go=rX "$STAGE/share"
mkdir -p dist
OUT="$ROOT/dist/neximus-server-$VERSION-x86_64.tar.gz"
tar -C "$(dirname "$STAGE")" -czf "$OUT.new" "$(basename "$STAGE")"
mv -f "$OUT.new" "$OUT"
echo "Server package: $OUT ($(du -h "$OUT" | cut -f1))"
echo "On the server:  tar -xzf $(basename "$OUT") && sudo bash neximus-server-$VERSION/install.sh"
