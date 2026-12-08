#!/bin/sh
# The native Android app: the desktop program (src/, Raven UI) built for Android as a NativeActivity library, in an
# APK made by hand (no Gradle): Raven for the ABI (CMake + NDK), the Rust library (mobile/build.rs: the C entry and
# ui/ packed in), Raven's Java text view (javac + d8), aapt2, zipalign, apksigner.
#
#   scripts/build-mobile.sh [x86_64|arm64-v8a]   (default x86_64: the emulator)   PROFILE=release for a release
#   CHECK_ONLY=1 scripts/build-mobile.sh           only the type check of the library
#
# Everything it builds is under ~/.cache/neximus-build/mobile (the SDK in ANDROID_HOME is only read).
set -eu
ROOT=$(cd "$(dirname "$0")/.." && pwd)
ABI=${1:-x86_64}
PROFILE=${PROFILE:-dev}
SDK=${ANDROID_HOME:-$HOME/Android/Sdk}
NDK=${ANDROID_NDK:-$(ls -d "$SDK"/ndk/* | sort -V | tail -1)}
BT=$(ls -d "$SDK"/build-tools/* | sort -V | tail -1)
JAR=$(ls -d "$SDK"/platforms/android-* | sort -t- -k2 -n | tail -1)/android.jar
API=29
W=$HOME/.cache/neximus-build/mobile
case $ABI in
  x86_64) TRIPLE=x86_64-linux-android; RTARGET=x86_64-linux-android ;;
  arm64-v8a) TRIPLE=aarch64-linux-android; RTARGET=aarch64-linux-android ;;
  *) echo "ABI: x86_64 or arm64-v8a" >&2; exit 2 ;;
esac
TC=$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)
mkdir -p "$W"

# 1. Raven for the ABI
cmake -S "$ROOT/vendor/raven" -B "$W/raven-$ABI" -G Ninja \
  -DCMAKE_TOOLCHAIN_FILE="$NDK/build/cmake/android.toolchain.cmake" \
  -DANDROID_ABI=$ABI -DANDROID_PLATFORM=android-$API \
  -DRAVEN_BUILD_EXAMPLES=OFF -DRAVEN_BUILD_TESTS=OFF -DRAVEN_BUILD_TOOLS=OFF -DRAVEN_BUILD_WEB=OFF -DRAVEN_BUILD_SHARED=OFF \
  -DCMAKE_BUILD_TYPE=Release >/dev/null
cmake --build "$W/raven-$ABI" -j3

# 2. the package of the library: the root's dependencies (one list, no copy to keep in step), src/main.rs as root
PKG=$W/pkg
mkdir -p "$PKG"
{
  echo '# written by scripts/build-mobile.sh from Cargo.toml: do not edit'
  echo '[package]'
  echo 'name = "neximus-mobile"'
  echo "version = \"$VERSION\""
  echo 'edition = "2021"'
  echo 'publish = false'
  echo "build = \"$ROOT/mobile/build.rs\""
  echo '[lib]'
  echo 'name = "neximus"'
  echo "path = \"$ROOT/src/main.rs\""
  echo 'crate-type = ["cdylib"]'
  echo '[build-dependencies]'
  echo 'cc = "1"'
  sed -n '/^\[dependencies\]/,/^\[profile/p' "$ROOT/Cargo.toml" | sed '$d' | sed "s#path = \"vendor/#path = \"$ROOT/vendor/#"
  sed -n '/^\[profile/,$p' "$ROOT/Cargo.toml"
} > "$PKG/Cargo.toml"
cp "$ROOT/Cargo.lock" "$PKG/Cargo.lock"
UPPER=$(echo "$RTARGET" | tr 'a-z-' 'A-Z_')
LOWER=$(echo "$RTARGET" | tr '-' '_')
env "CC_$LOWER=$TC/$TRIPLE$API-clang" "CXX_$LOWER=$TC/$TRIPLE$API-clang++" "AR_$LOWER=$TC/llvm-ar" "RANLIB_$LOWER=$TC/llvm-ranlib" \
  "CARGO_TARGET_${UPPER}_LINKER=$TC/$TRIPLE$API-clang" \
  CARGO_TARGET_DIR="$W/target" RAVEN_LIB_DIR="$W/raven-$ABI" RAVEN_STATIC=1 ANDROID_NDK="$NDK" NEXIMUS_ROOT="$ROOT" \
  CARGO_PROFILE_RELEASE_OPT_LEVEL=s \
  cargo "$([ "${CHECK_ONLY:-}" = 1 ] && echo check || echo build)" -j3 --manifest-path "$PKG/Cargo.toml" --lib --target "$RTARGET" --profile "$PROFILE"
# (a release is optimised for size, opt-level "s": the phone downloads and holds the whole desktop program; the
#  desktop's own release keeps opt-level 3)
# (CHECK_ONLY=1: the type check of the Android library only, no APK)
[ "${CHECK_ONLY:-}" = 1 ] && exit 0
DIR=$([ "$PROFILE" = dev ] && echo debug || echo "$PROFILE")
SO=$W/target/$RTARGET/$DIR/libneximus.so

# 3. the APK, by Gradle (mobile/android): the library in jniLibs, the app's Kotlin (scanner, notifications, lock),
#    Raven's text view. PROFILE=release: minified and signed with the key of the Tauri app (~/.config/neximus-android),
#    so that it updates it. The Gradle cache is the Tauri build's (~/.cache/neximus-build/android-gradle).
JNI=$W/jniLibs-$ABI
rm -rf "$JNI" && mkdir -p "$JNI/$ABI"
cp "$SO" "$JNI/$ABI/libneximus.so"
[ "$PROFILE" = dev ] || "$TC/llvm-strip" --strip-unneeded "$JNI/$ABI/libneximus.so"
CODE=$(echo "$VERSION" | awk -F. '{ print $1 * 1000000 + $2 * 1000 + $3 }')
CODE=${VERSION_CODE:-$CODE}
JAVA_HOME=${JAVA_HOME:-$(dirname "$(dirname "$(readlink -f "$(command -v javac)")")")}
export JAVA_HOME ANDROID_HOME="$SDK" GRADLE_USER_HOME="$HOME/.cache/neximus-build/android-gradle"
# the Tauri app's Kotlin without its plugin glue (NeximusPlugin.kt: Tauri's API)
PSRC=$W/plugin-src
rm -rf "$PSRC" && mkdir -p "$PSRC"
cp -r "$ROOT/android/plugin/android/src/main/java/." "$PSRC/"
find "$PSRC" -name NeximusPlugin.kt -delete
# (its resources are the app's here: R is id.neximus.agentcoder.R, not the library's)
for f in $(grep -rl '\bR\.' "$PSRC" || true); do
  sed -i 's/^import org.json.JSONObject$/import org.json.JSONObject\nimport id.neximus.agentcoder.R/' "$f"
  grep -q '^import id.neximus.agentcoder.R$' "$f" || sed -i '0,/^import /s//import id.neximus.agentcoder.R\nimport /' "$f"
done
GP="-Pnx.version=$VERSION -Pnx.versionCode=$CODE -Pnx.abi=$ABI -Pnx.jniLibs=$JNI -Pnx.pluginSrc=$PSRC"
TASK=assembleDebug
[ "$PROFILE" = dev ] || TASK=assembleRelease
(cd "$ROOT/mobile/android" && sh ./gradlew --no-daemon -q $GP "$TASK")
OUTDIR=$ROOT/mobile/android/app/build/outputs/apk/$([ "$PROFILE" = dev ] && echo debug || echo release)
APK=$(ls -t "$OUTDIR"/*.apk | head -1)
if [ "$PROFILE" = dev ]; then
  cp "$APK" "$W/neximus-mobile-$ABI.apk"
  echo "APK: $W/neximus-mobile-$ABI.apk"
  exit 0
fi
# a release: aligned and signed with the Tauri app's key (~/.config/neximus-android), so that it updates it; the
# password is read from its file into a private temporary one, never put on a command line
KEYDIR="$HOME/.config/neximus-android"
[ -f "$KEYDIR/keystore.properties" ] || { echo "no release key ($KEYDIR): build the Tauri APK once (scripts/build-android.sh) to make it" >&2; exit 1; }
OUT="$ROOT/dist/neximus-android-$VERSION.apk"
mkdir -p "$ROOT/dist"
rm -f "$OUT" "$OUT.idsig"
TMPS=$(mktemp -d)
trap 'rm -rf "$TMPS"' EXIT
(umask 077; sed -n "s/^storePassword=//p" "$KEYDIR/keystore.properties" | tr -d "\n" >"$TMPS/pass")
"$BT/zipalign" -f -P 16 4 "$APK" "$TMPS/aligned.apk"
PATH="$JAVA_HOME/bin:$PATH" "$BT/apksigner" sign --ks "$KEYDIR/release.jks" --ks-key-alias "$(sed -n 's/^keyAlias=//p' "$KEYDIR/keystore.properties")" \
  --ks-pass "file:$TMPS/pass" --v1-signing-enabled true --v2-signing-enabled true --v3-signing-enabled true \
  --out "$OUT" "$TMPS/aligned.apk"
rm -f "$TMPS/pass" "$OUT.idsig"
PATH="$JAVA_HOME/bin:$PATH" "$BT/apksigner" verify "$OUT"
SIZE=$(stat -c %s "$OUT")
SHA=$(sha256sum "$OUT" | cut -d' ' -f1)
printf '{"version": "%s", "versionCode": %s, "size": %s, "sha256": "%s"}\n' "$VERSION" "$CODE" "$SIZE" "$SHA" >"$OUT.json"
echo "APK: $OUT"
