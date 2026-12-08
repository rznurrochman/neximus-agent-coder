#!/bin/sh
# Live test of the AVD Manager's backend (WP-V1, src/vms/avd/) with a real emulator, in the container image
# neximus-android-emu (SDK at /opt/android-sdk with emulator, platform-tools, cmdline-tools, build-tools and
# system-images;android-36;default;x86_64; Java on PATH). Nothing of the host's SDK or AVDs is used or touched: the
# container has its own SDK, and HOME / ANDROID_AVD_HOME / the adb server port (5137) are its own.
#
#   scripts/test/avd-live.sh [path/to/release/neximus]      (default: $CARGO_TARGET_DIR or target, release/neximus)
#   KEEP=1 keeps the container (nxtest-avd-live) afterwards; NX_LIVE_LIST=1 also runs `sdkmanager --list` (network)
#
# The release binary is mounted read-only and driven through its development command line (`neximus --avd …`, see
# src/vms/avd/cli.rs) by avd-live-inner.sh. The binary may need a newer glibc than the image has, so it runs through
# the host's dynamic loader and its own libraries, copied to a temp folder and mounted read-only at /nxlib; the SDK
# tools it starts use the container's libraries. One emulator, at most 6 GB of memory; the container is removed at
# the end (also on failure or Ctrl-C).
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
BIN=${1:-${CARGO_TARGET_DIR:-$ROOT/target}/release/neximus}
IMG=neximus-android-emu:latest
NAME=nxtest-avd-live
[ -x "$BIN" ] || { echo "No release binary at $BIN (cargo build --release first)."; exit 2; }
[ -e /dev/kvm ] || { echo "/dev/kvm is missing: the emulator needs KVM."; exit 2; }
docker image inspect "$IMG" >/dev/null 2>&1 || { echo "The image $IMG is not there."; exit 2; }

WORK=$(mktemp -d "${TMPDIR:-/tmp}/nx-avd-live.XXXXXX")
mkdir -p "$WORK/lib" "$WORK/out"
# the binary's shared libraries and the loader, from the host
ldd "$BIN" | awk '/=> \//{print $3} /^\t\/[^ ]*ld-linux/{print $1}' | while read -r lib; do cp -L "$lib" "$WORK/lib/"; done
LOADER=$(cd "$WORK/lib" && ls ld-linux-*.so.* | head -n1)

cleanup() {
    if [ "${KEEP:-}" != 1 ]; then docker rm -f "$NAME" >/dev/null 2>&1 || true; fi
    rm -rf "$WORK/lib"
    echo "Output (screenshot, logs): $WORK/out"
}
trap cleanup EXIT INT TERM
docker rm -f "$NAME" >/dev/null 2>&1 || true
docker run --rm --name "$NAME" --device /dev/kvm --memory 6g --memory-swap 6g \
    -v "$BIN:/nx/neximus:ro" -v "$WORK/lib:/nxlib:ro" -v "$HERE/avd-live-inner.sh:/inner.sh:ro" -v "$WORK/out:/out" \
    -e NX_LOADER="/nxlib/$LOADER" -e NX_LIVE_LIST="${NX_LIVE_LIST:-}" \
    "$IMG" bash /inner.sh
