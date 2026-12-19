#!/bin/sh
# Neximus for Android, the Flutter app (mobile/flutter, docs/flutter-app.md): a debug APK for the emulator, or a
# release signed with the key of the current app (so that it updates the installed 0.4.x app in place).
#
#   scripts/build-flutter.sh                   debug, x86_64 (the emulator)
#                                              → ~/.cache/neximus-build/flutter/neximus-flutter-debug.apk
#   PROFILE=release scripts/build-flutter.sh   release, arm64-v8a, signed
#                                              → dist/neximus-android-<version>.apk + .json {version, versionCode, size, sha256}
#   PROFILE=release ABI=x86_64 scripts/build-flutter.sh
#                                              release for the emulator (tests of the update from 0.4.x)
#                                              → ~/.cache/neximus-build/flutter/neximus-flutter-release-x86_64.apk
#
# Best run isolated (a small env script of your own): a copy of the Flutter SDK (FLUTTER_ROOT), a test HOME
# and PUB_CACHE (never the user's), Gradle's cache in ~/.cache/neximus-build/android-gradle (shared with
# build-mobile.sh), the Android SDK (ANDROID_HOME) only read: the app uses the NDK and platform installed there.
# The version is pubspec.yaml's (0.5.0+5000 → 0.5.0, versionCode 5000).
set -eu
ROOT=$(cd "$(dirname "$0")/.." && pwd)
APP=$ROOT/mobile/flutter
PROFILE=${PROFILE:-debug}
case $PROFILE in
  debug | dev) PROFILE=debug ;;
  release) ;;
  *) echo "PROFILE: debug (default) or release" >&2; exit 2 ;;
esac

# what is read from the real home before HOME is swapped for the test one
REAL_HOME=$HOME
SDK=${ANDROID_HOME:-$REAL_HOME/Android/Sdk}
BT=$(ls -d "$SDK"/build-tools/* | sort -V | tail -1)
JAVA_HOME=${JAVA_HOME:-$(dirname "$(dirname "$(readlink -f "$(command -v javac)")")")}
KEYDIR=$REAL_HOME/.config/neximus-android
W=$REAL_HOME/.cache/neximus-build/flutter
T=${NX_FLUTTER_TEST:-$REAL_HOME/.cache/nx-ports/flutter-test}

export FLUTTER_ROOT=${FLUTTER_ROOT:-$REAL_HOME/.cache/nx-ports/flutter-sdk}
export HOME=$T/home PUB_CACHE=$T/pub-cache XDG_CONFIG_HOME=$T/home/.config
export ANDROID_HOME=$SDK ANDROID_SDK_ROOT=$SDK
export GRADLE_USER_HOME=$REAL_HOME/.cache/neximus-build/android-gradle
export FLUTTER_SUPPRESS_ANALYTICS=true DART_SUPPRESS_ANALYTICS=true CI=true
export JAVA_HOME
export PATH="$FLUTTER_ROOT/bin:$JAVA_HOME/bin:$PATH"
# (this may run inside a Neximus agent: its variables must not reach the build)
unset APPIMAGE APPDIR NEXIMUS_BIN NEXIMUS_AGENT_ID NEXIMUS_AGENT_NAME NEXIMUS_AGENT_COLOR NEXIMUS_VAULT_SOCK NEXIMUS_VAULT_TOKEN NEXIMUS_GUARD_JOBS
mkdir -p "$HOME" "$PUB_CACHE" "$GRADLE_USER_HOME" "$W"

VERSION=$(sed -n 's/^version: *\([0-9][0-9.]*\)+\([0-9]*\).*/\1/p' "$APP/pubspec.yaml" | head -1)
CODE=$(sed -n 's/^version: *\([0-9][0-9.]*\)+\([0-9]*\).*/\2/p' "$APP/pubspec.yaml" | head -1)
[ -n "$VERSION" ] && [ -n "$CODE" ] || { echo "pubspec.yaml: no version like 0.5.0+5000" >&2; exit 1; }

# the Help menu's tutorials: the desktop's pages (ui/help), bundled as assets
rm -rf "$APP/assets/help"
mkdir -p "$APP/assets/help"
cp -r "$ROOT/ui/help/en" "$ROOT/ui/help/id" "$APP/assets/help/"
# the pet's drawing, the same as on the desktop
mkdir -p "$APP/assets/pet"
cp "$ROOT/ui/pet/pet.json" "$APP/assets/pet/"

cd "$APP"
flutter pub get
OUT_DIR=$APP/build/app/outputs
if [ "$PROFILE" = debug ]; then
  flutter build apk --debug --target-platform android-x64
  APK=$OUT_DIR/flutter-apk/app-debug.apk
  [ -f "$APK" ] || APK=$(ls -t "$OUT_DIR"/apk/debug/*.apk | head -1)
  cp "$APK" "$W/neximus-flutter-debug.apk"
  echo "APK: $W/neximus-flutter-debug.apk ($VERSION, $CODE)"
  exit 0
fi

ABI=${ABI:-arm64-v8a}
case $ABI in
  arm64-v8a) TP=android-arm64 ;;
  x86_64) TP=android-x64 ;;
  *) echo "ABI: arm64-v8a (default) or x86_64" >&2; exit 2 ;;
esac
# (the Dart symbols go to a file of their own, out of the APK: kept with the build to read a crash's stack)
NX_ABI=$ABI flutter build apk --release --target-platform $TP --split-debug-info="$W/symbols-$VERSION-$ABI"
APK=$OUT_DIR/flutter-apk/app-release.apk
[ -f "$APK" ] || APK=$(ls -t "$OUT_DIR"/apk/release/*.apk | head -1)

# signed with the key of the current app (~/.config/neximus-android): the password is read from its file into a
# private temporary one (umask 077), never put on a command line
[ -f "$KEYDIR/keystore.properties" ] || { echo "no release key ($KEYDIR): build the Tauri APK once (scripts/build-android.sh) to make it" >&2; exit 1; }
if [ "$ABI" = arm64-v8a ]; then OUT="$ROOT/dist/neximus-android-$VERSION.apk"; else OUT="$W/neximus-flutter-release-$ABI.apk"; fi
mkdir -p "$(dirname "$OUT")"
rm -f "$OUT" "$OUT.idsig"
TMPS=$(mktemp -d)
trap 'rm -rf "$TMPS"' EXIT
(umask 077; sed -n "s/^storePassword=//p" "$KEYDIR/keystore.properties" | tr -d "\n" >"$TMPS/pass")
# (the key's own password: the store's when the file has none)
(umask 077; sed -n "s/^keyPassword=//p" "$KEYDIR/keystore.properties" | tr -d "\n" >"$TMPS/keypass"; [ -s "$TMPS/keypass" ] || cp "$TMPS/pass" "$TMPS/keypass")
STORE=$(sed -n 's/^storeFile=//p' "$KEYDIR/keystore.properties" | head -1)
case $STORE in
  "") STORE=$KEYDIR/release.jks ;;
  /*) ;;
  *) STORE=$KEYDIR/$STORE ;;
esac
[ -f "$STORE" ] || STORE=$KEYDIR/release.jks
"$BT/zipalign" -f -P 16 4 "$APK" "$TMPS/aligned.apk"
"$BT/apksigner" sign --ks "$STORE" --ks-key-alias "$(sed -n 's/^keyAlias=//p' "$KEYDIR/keystore.properties")" \
  --ks-pass "file:$TMPS/pass" --key-pass "file:$TMPS/keypass" --v1-signing-enabled true --v2-signing-enabled true --v3-signing-enabled true \
  --out "$OUT" "$TMPS/aligned.apk"
rm -f "$TMPS/pass" "$TMPS/keypass" "$OUT.idsig"
"$BT/apksigner" verify "$OUT"
SIZE=$(stat -c %s "$OUT")
SHA=$(sha256sum "$OUT" | cut -d' ' -f1)
printf '{"version": "%s", "versionCode": %s, "size": %s, "sha256": "%s"}\n' "$VERSION" "$CODE" "$SIZE" "$SHA" >"$OUT.json"
echo "APK: $OUT"
