#!/usr/bin/env bash
# Builds the signed Android app (android/, Tauri 2) in the Docker image `neximus-android-build`
# (packaging/android/Dockerfile.build): nothing Android is needed on this machine.
#
#   scripts/build-android.sh            arm64-v8a + x86_64 (phones, and emulators)
#
# Writes dist/neximus-android-<version>.apk and dist/neximus-android-<version>.apk.json ({version, versionCode,
# size, sha256}); scripts/build-server.sh puts both into the server package.
#
# - The version is the main crate's (Cargo.toml); versionCode = major*1000000 + minor*1000 + patch.
# - The web UI is bundled: web/ is copied to android/dist/app/ next to the connect page (android/frontend/), and
#   Tauri embeds android/dist into the app; the local proxy serves app/* (android/src-tauri/src/proxy.rs).
# - The release key lives OUTSIDE the repo, in ~/.config/neximus-android/release.jks, with its random password in
#   keystore.properties (mode 600). It is made on the first build: keep it, an app signed with another key cannot
#   update the installed one.
# - Caches: ~/.cache/neximus-build/android-cargo (crates, target) and android-gradle. The container is limited to
#   7 GB and 6 CPUs, cargo to 3 jobs and Gradle to 2 workers with a 2 GB heap (the machine has 15 GB).
#
#   scripts/build-android.sh --host     the same, without Docker: with the tools of this machine (rustup with the
#                                       Android targets, cargo-tauri 2, a JDK, an Android SDK with an NDK). The SDK is
#                                       only read (ANDROID_HOME, default ~/Android/Sdk; the newest NDK under ndk/ unless
#                                       NDK_HOME is set); Gradle may not download SDK parts. Caches: android-host-target
#                                       and android-gradle under ~/.cache/neximus-build; run in a 7 GB user scope.
set -euo pipefail

HOST=0
[ "${1:-}" = "--host" ] && HOST=1

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
IMAGE="${NEXIMUS_ANDROID_IMAGE:-neximus-android-build}"
KEYDIR="$HOME/.config/neximus-android"
CACHE="$HOME/.cache/neximus-build"
APP="$ROOT/android"

VERSION="$(sed -n 's/^version *= *"\([^"]*\)".*/\1/p' "$ROOT/Cargo.toml" | head -1)"
[ -n "$VERSION" ] || { echo "build-android: no version in Cargo.toml" >&2; exit 1; }
IFS=. read -r MAJ MIN PAT <<<"${VERSION%%-*}"
VERSION_CODE=$((MAJ * 1000000 + MIN * 1000 + PAT))

if [ "$HOST" = 1 ]; then
  export ANDROID_HOME="${ANDROID_HOME:-$HOME/Android/Sdk}"
  export ANDROID_SDK_ROOT="$ANDROID_HOME"
  [ -d "$ANDROID_HOME/platforms" ] || { echo "build-android: no Android SDK in $ANDROID_HOME" >&2; exit 1; }
  if [ -z "${NDK_HOME:-}" ]; then
    NDK_HOME="$(ls -d "$ANDROID_HOME"/ndk/*/ 2>/dev/null | sort -V | tail -1)"
    NDK_HOME="${NDK_HOME%/}"
  fi
  [ -n "$NDK_HOME" ] && [ -d "$NDK_HOME/toolchains" ] || { echo "build-android: no NDK under $ANDROID_HOME/ndk" >&2; exit 1; }
  export NDK_HOME
  if [ -z "${JAVA_HOME:-}" ]; then
    JAVA_HOME="$(dirname "$(dirname "$(readlink -f "$(command -v javac)")")")"
  fi
  export JAVA_HOME
  BT_HOST="$(ls -d "$ANDROID_HOME"/build-tools/*/ 2>/dev/null | sort -V | tail -1)"
  BT_HOST="${BT_HOST%/}"
  [ -x "$BT_HOST/apksigner" ] || { echo "build-android: no build-tools with apksigner in $ANDROID_HOME" >&2; exit 1; }
  cargo tauri --version >/dev/null 2>&1 || { echo "build-android: cargo-tauri is missing (cargo install tauri-cli --version '^2' --locked)" >&2; exit 1; }
  for t in aarch64-linux-android x86_64-linux-android; do
    rustup target list --installed | grep -qx "$t" || { echo "build-android: rustup target add $t" >&2; exit 1; }
  done
  echo "build-android: host build: SDK $ANDROID_HOME, NDK $NDK_HOME, JDK $JAVA_HOME, build-tools $BT_HOST"
else
  docker image inspect "$IMAGE" >/dev/null 2>&1 || {
    echo "build-android: the image $IMAGE is missing; build it with:" >&2
    echo "  docker build -t $IMAGE -f packaging/android/Dockerfile.build packaging/android" >&2
    echo "  (or build without Docker: scripts/build-android.sh --host)" >&2
    exit 1
  }
fi

# Runs a command on this machine, in a 7 GB user scope, with the build caches (the --host build).
on_host() {
  local scope=()
  # (Gradle's Rust task runs `tauri`, the npm CLI's name in the image: here it is cargo-tauri)
  mkdir -p "$CACHE/android-host-bin"
  printf '#!/bin/sh\nexec cargo tauri "$@"\n' >"$CACHE/android-host-bin/tauri"
  chmod 755 "$CACHE/android-host-bin/tauri"
  systemd-run --user --scope -q -p MemoryMax=7G -p MemorySwapMax=0 true 2>/dev/null &&
    scope=(systemd-run --user --scope -q -p MemoryMax=7G -p MemorySwapMax=0 --)
  env PATH="$CACHE/android-host-bin:$PATH" CARGO_TARGET_DIR="$CACHE/android-host-target" CARGO_BUILD_JOBS=3 \
    GRADLE_USER_HOME="$CACHE/android-gradle" \
    GRADLE_OPTS="-Xmx512m -Dorg.gradle.daemon=false -Dorg.gradle.project.android.builder.sdkDownload=false" \
    "${scope[@]}" "$@"
}

mkdir -p "$CACHE/android-cargo/home" "$CACHE/android-cargo/target" "$CACHE/android-gradle" "$ROOT/dist"

# Runs a command in the build image, as this user, with the repo at /src.
in_image() {
  docker run --rm --memory=7g --memory-swap=7g --cpus=6 --network=bridge \
    -u "$(id -u):$(id -g)" -e HOME=/tmp/home \
    -e CARGO_HOME=/cache/cargo/home -e CARGO_TARGET_DIR=/cache/cargo/target -e CARGO_BUILD_JOBS=3 \
    -e RUSTUP_HOME=/opt/rustup -e GRADLE_USER_HOME=/cache/gradle \
    -e GRADLE_OPTS="-Xmx512m -Dorg.gradle.daemon=false" \
    -v "$ROOT:/src" -v "$CACHE/android-cargo:/cache/cargo" -v "$CACHE/android-gradle:/cache/gradle" \
    "$@"
}

# ---- the version of the app = the main crate's ----
sed -i "0,/^version *= *\".*\"/s//version = \"$VERSION\"/" "$APP/src-tauri/Cargo.toml" "$APP/plugin/Cargo.toml"
# (Tauri writes the Android versionName/versionCode from these, into gen/android/app/tauri.properties)
sed -i -e "s/^  \"version\": \"[^\"]*\"/  \"version\": \"$VERSION\"/" -e "s/\"versionCode\": [0-9]*/\"versionCode\": $VERSION_CODE/" "$APP/src-tauri/tauri.conf.json"

# ---- the bundled frontend: the connect page + the web UI ----
rm -rf "$APP/dist"
mkdir -p "$APP/dist/app"
cp -a "$APP/frontend/." "$APP/dist/"
cp -a "$ROOT/web/." "$APP/dist/app/"
find "$APP/dist/app" \( -name '*.orig' -o -name '*.rej' -o -name '*~' \) -delete

# ---- the release key (once) ----
if [ ! -f "$KEYDIR/release.jks" ]; then
  echo "build-android: making the release key in $KEYDIR (keep it: updates need it)"
  mkdir -p "$KEYDIR"
  chmod 700 "$KEYDIR"
  PASS="$(head -c 32 /dev/urandom | base64 | tr -d '/+=' | head -c 32)"
  umask 077
  printf 'storePassword=%s\nkeyPassword=%s\nkeyAlias=neximus\nstoreFile=%s\n' "$PASS" "$PASS" "$KEYDIR/release.jks" >"$KEYDIR/keystore.properties"
  printf '%s' "$PASS" >"$KEYDIR/.pass"
  if [ "$HOST" = 1 ]; then
    "$JAVA_HOME/bin/keytool" -genkeypair -keystore "$KEYDIR/release.jks" -storetype PKCS12 -alias neximus -keyalg RSA \
      -keysize 4096 -validity 10000 -dname "CN=Neximus, O=Neximus" -storepass:file "$KEYDIR/.pass" \
      -keypass:file "$KEYDIR/.pass" >/dev/null
  else
  docker run --rm -u "$(id -u):$(id -g)" -e HOME=/tmp/home -v "$KEYDIR:/keys" "$IMAGE" \
    keytool -genkeypair -keystore /keys/release.jks -storetype PKCS12 -alias neximus -keyalg RSA -keysize 4096 \
      -validity 10000 -dname "CN=Neximus, O=Neximus" -storepass:file /keys/.pass -keypass:file /keys/.pass >/dev/null
  fi
  rm -f "$KEYDIR/.pass"
  chmod 600 "$KEYDIR/release.jks" "$KEYDIR/keystore.properties"
  umask 022
fi

# ---- the Android project (made once by `tauri android init`, then kept in the repo) ----
if [ ! -f "$APP/src-tauri/gen/android/app/build.gradle.kts" ]; then
  if [ "$HOST" = 1 ]; then
    (cd "$APP/src-tauri" && on_host cargo tauri android init --ci --skip-targets-install)
  else
    in_image -w /src/android/src-tauri "$IMAGE" tauri android init --ci --skip-targets-install
  fi
fi

# ---- build: Rust for both ABIs, then Gradle (unsigned release APK) ----
BUILD_START="$(date +%s)"
if [ "$HOST" = 1 ]; then
  (cd "$APP/src-tauri" && on_host cargo tauri android build --ci --apk --target aarch64 --target x86_64)
else
in_image -w /src/android/src-tauri "$IMAGE" bash -c '
  set -e
  tauri android build --ci --apk --target aarch64 --target x86_64
'
fi

UNSIGNED="$(ls -t "$APP"/src-tauri/gen/android/app/build/outputs/apk/universal/release/*.apk | head -1)"
[ -f "$UNSIGNED" ] || { echo "build-android: no APK came out" >&2; exit 1; }
[ "$(stat -c %Y "$UNSIGNED")" -ge "$BUILD_START" ] || { echo "build-android: $UNSIGNED is from an older build" >&2; exit 1; }
OUT="$ROOT/dist/neximus-android-$VERSION.apk"
rm -f "$OUT" "$OUT.idsig"

# ---- align and sign (the key is mounted read-only; its password is read there, never passed on a command line) ----
REL_UNSIGNED="${UNSIGNED#"$ROOT"/}"
if [ "$HOST" = 1 ]; then
  TMPS="$(mktemp -d)"
  trap 'rm -rf "$TMPS"' EXIT
  (umask 077; sed -n "s/^storePassword=//p" "$KEYDIR/keystore.properties" | tr -d "\n" >"$TMPS/pass")
  "$BT_HOST/zipalign" -f -P 16 4 "$UNSIGNED" "$TMPS/aligned.apk"
  PATH="$JAVA_HOME/bin:$PATH" "$BT_HOST/apksigner" sign --ks "$KEYDIR/release.jks" --ks-key-alias neximus \
    --ks-pass "file:$TMPS/pass" --v1-signing-enabled true --v2-signing-enabled true --v3-signing-enabled true \
    --out "$OUT" "$TMPS/aligned.apk"
  rm -f "$TMPS/pass"
  PATH="$JAVA_HOME/bin:$PATH" "$BT_HOST/apksigner" verify "$OUT"
else
docker run --rm -u "$(id -u):$(id -g)" -e HOME=/tmp/home \
  -v "$ROOT:/src" -v "$KEYDIR:/keys:ro" -w /src "$IMAGE" bash -c '
  set -e
  BT=/opt/android-sdk/build-tools/35.0.0
  sed -n "s/^storePassword=//p" /keys/keystore.properties | tr -d "\n" >/tmp/pass
  $BT/zipalign -f -P 16 4 "'"$REL_UNSIGNED"'" /tmp/aligned.apk
  $BT/apksigner sign --ks /keys/release.jks --ks-key-alias neximus --ks-pass file:/tmp/pass \
    --v1-signing-enabled true --v2-signing-enabled true --v3-signing-enabled true \
    --out "dist/neximus-android-'"$VERSION"'.apk" /tmp/aligned.apk
  rm -f /tmp/pass
  $BT/apksigner verify "dist/neximus-android-'"$VERSION"'.apk"
'
fi
rm -f "$OUT.idsig"

SIZE="$(stat -c %s "$OUT")"
SHA="$(sha256sum "$OUT" | cut -d' ' -f1)"
printf '{"version": "%s", "versionCode": %s, "size": %s, "sha256": "%s"}\n' "$VERSION" "$VERSION_CODE" "$SIZE" "$SHA" >"$OUT.json"
echo "$OUT"
