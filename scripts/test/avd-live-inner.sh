#!/bin/bash
# Inside the nxtest-avd-live container (see avd-live.sh): drives `neximus --avd …` through the whole AVD flow with a
# real headless emulator. Prints PASS/FAIL/SKIP per step and exits non-zero when a step failed.
set -u
export HOME=/tmp/h XDG_CACHE_HOME=/tmp/h/.cache XDG_STATE_HOME=/tmp/h/.local/state
export ANDROID_HOME=/opt/android-sdk ANDROID_SDK_ROOT=/opt/android-sdk
export ANDROID_USER_HOME=/tmp/h/.android ANDROID_EMULATOR_HOME=/tmp/h/.android ANDROID_AVD_HOME=/tmp/h/.android/avd
export ANDROID_ADB_SERVER_PORT=5137
unset DISPLAY WAYLAND_DISPLAY
mkdir -p "$ANDROID_AVD_HOME" "$XDG_CACHE_HOME" "$XDG_STATE_HOME"
OUT=/out
PASS=0 FAIL=0 SKIP=0
nx() { "$NX_LOADER" --library-path /nxlib /nx/neximus --avd "$@"; }
# json FILE PYTHON-EXPR: evaluates the expression on the JSON in FILE (as `j`), prints it
json() { python3 -c "import json,sys; j=json.load(open(sys.argv[1])); print($2)" "$1"; }
ok() { echo "PASS  $1"; PASS=$((PASS + 1)); }
bad() { echo "FAIL  $1"; FAIL=$((FAIL + 1)); [ -n "${2:-}" ] && sed 's/^/      /' "$2" | tail -n 15; }
skip() { echo "SKIP  $1"; SKIP=$((SKIP + 1)); }
# step NAME PYTHON-CONDITION ARGS…: runs `neximus --avd ARGS…`, then checks the condition on its JSON output
step() {
    local name=$1 cond=$2
    shift 2
    local f="$OUT/$(echo "$name" | tr -c 'A-Za-z0-9\n' '_').json"
    if nx "$@" >"$f" 2>"$f.err" && [ "$(json "$f" "bool($cond)" 2>>"$f.err")" = True ]; then ok "$name"; else bad "$name" "$f.err"; cat "$f" | head -c 600 | sed 's/^/      /'; echo; fi
}
# refused NAME PATTERN ARGS…: `neximus --avd ARGS…` must fail with PATTERN in its message
refused() {
    local name=$1 pat=$2
    shift 2
    local f="$OUT/$(echo "$name" | tr -c 'A-Za-z0-9\n' '_').err"
    if nx "$@" >/dev/null 2>"$f"; then bad "$name (it was not refused)"; elif grep -q "$pat" "$f"; then ok "$name"; else bad "$name" "$f"; fi
}
AVD=nxlive
PKG='system-images;android-36;default;x86_64'

# The image's emulator was unzipped, not installed by sdkmanager: without emulator/package.xml avdmanager refuses to
# create AVDs ("emulator" package must be installed). This container's SDK is a throwaway copy: describe it there.
if [ ! -e /opt/android-sdk/emulator/package.xml ]; then
    rev=$(sed -n 's/^Pkg.Revision=//p' /opt/android-sdk/emulator/source.properties | tr -d '\r')
    IFS=. read -r ma mi mc <<<"${rev:-35.0.0}"
    printf '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n<ns2:repository xmlns:ns2="http://schemas.android.com/repository/android/common/02" xmlns:ns5="http://schemas.android.com/repository/android/generic/02"><localPackage path="emulator" obsolete="false"><type-details xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="ns5:genericDetailsType"/><revision><major>%s</major><minor>%s</minor><micro>%s</micro></revision><display-name>Android Emulator</display-name></localPackage></ns2:repository>\n' "${ma:-35}" "${mi:-0}" "${mc:-0}" >/opt/android-sdk/emulator/package.xml
fi

step "detect: tools, Java and KVM found" "j['ok_for']['create'] and j['ok_for']['run'] and j['ok_for']['images'] and not j['display'] and j['host_abi']=='x86_64'" detect
step "images: the installed image" "any(i['pkg']=='$PKG' and i['installed'] for i in j)" images
step "devices: avdmanager's profiles" "len(j)>40 and any(d['id']=='pixel_7' and d['category']=='phone' for d in j)" devices
step "list: empty at first" "j==[]" list
if [ -n "${NX_LIVE_LIST:-}" ]; then
    step "available: sdkmanager --list" "len(j)>50 and any(i['pkg']=='$PKG' and i['installed'] for i in j)" available --refresh
else
    skip "available: sdkmanager --list (network; NX_LIVE_LIST=1)"
fi
step "create $AVD" "j['name']=='$AVD' and j['ram_mb']==2048 and j['storage_mb']==4096 and j['broken'] is None and j['image_pkg']=='$PKG'" \
    create "{\"name\":\"$AVD\",\"device_id\":\"pixel_7\",\"image_pkg\":\"$PKG\",\"hw\":{\"ram_mb\":2048,\"storage_mb\":4096,\"sdcard_mb\":64,\"gpu\":\"swiftshader_indirect\",\"keyboard\":true,\"frame\":false}}"
grep -E '^(hw.ramSize|disk.dataPartition.size|hw.gpu.mode|hw.keyboard|sdcard.size)=' "$ANDROID_AVD_HOME/$AVD.avd/config.ini" > "$OUT/config-keys.txt"
step "edit: RAM 2560 MB, SD card 128 MB (mksdcard)" "j['ram_mb']==2560 and j['sdcard_mb']==128" \
    edit "$AVD" '{"ram_mb":2560,"storage_mb":4096,"sdcard_mb":128,"gpu":"swiftshader_indirect","keyboard":true,"frame":false}'
step "duplicate" "j['name']=='nxlive_copy'" duplicate "$AVD" nxlive_copy
step "rename the copy" "j['name']=='nxlive_moved'" rename nxlive_copy nxlive_moved
step "delete the copy" "j['ok']" delete nxlive_moved
step "list: one AVD" "[a['name'] for a in j]==['$AVD']" list

# a tiny APK made here (no code, signed with a throwaway key) for the install step
BT=$(ls -d /opt/android-sdk/build-tools/* 2>/dev/null | sort -V | tail -n1)
PLAT=$(ls -d /opt/android-sdk/platforms/android-* 2>/dev/null | sort -V | tail -n1)
APK=""
if [ -n "$BT" ] && [ -n "$PLAT" ]; then
    mkdir -p /tmp/apk && cd /tmp/apk &&
        printf '<manifest xmlns:android="http://schemas.android.com/apk/res/android" package="com.neximus.livetest" android:versionCode="1" android:versionName="1">\n  <uses-sdk android:minSdkVersion="21" android:targetSdkVersion="35"/>\n  <application android:label="NxLive" android:hasCode="false"/>\n</manifest>\n' >AndroidManifest.xml &&
        "$BT/aapt2" link -o unsigned.apk --manifest AndroidManifest.xml -I "$PLAT/android.jar" >"$OUT/apk-build.txt" 2>&1 &&
        "$BT/zipalign" -f 4 unsigned.apk aligned.apk >>"$OUT/apk-build.txt" 2>&1 &&
        keytool -genkeypair -keystore k.jks -storepass android -keypass android -alias k -keyalg RSA -keysize 2048 -validity 1000 -dname CN=nx >>"$OUT/apk-build.txt" 2>&1 &&
        "$BT/apksigner" sign --ks k.jks --ks-pass pass:android --out tiny.apk aligned.apk >>"$OUT/apk-build.txt" 2>&1 &&
        APK=/tmp/apk/tiny.apk
    cd /
fi

refused "a window without a display is refused" "headless" start "$AVD" '{}'
step "start headless" "j['avd']=='$AVD' and j['serial'].startswith('emulator-') and j['headless'] is True" start "$AVD" '{"headless":true,"no_boot_anim":true}'
SERIAL=$(json "$OUT/start_headless.json" "j['serial']" 2>/dev/null)
if [ -z "$SERIAL" ]; then
    echo "The emulator did not start: the device steps are left out."
    echo "passed $PASS, failed $FAIL, skipped $SKIP"
    exit 1
fi
refused "start again is refused" "already running" start "$AVD" '{"headless":true}'
step "running: the emulator, its AVD" "any(r['serial']=='$SERIAL' and r['avd']=='$AVD' and r['kind']=='emulator' for r in j)" running
step "wait-boot (up to 10 min)" "j['ok']" wait-boot "$SERIAL" 600
step "running: booted" "any(r['serial']=='$SERIAL' and r['booted'] and r['state']=='device' and r['pid'] for r in j)" running
step "overview: the AVD with its serial" "j['avds'][0]['running_serial']=='$SERIAL' and j['avds'][0]['pid']" overview
step "screenshot" "j['bytes']>1000" screenshot "$SERIAL" "$OUT/screen.png"
head -c 8 "$OUT/screen.png" | od -An -c | grep -q 'P   N   G' && ok "screenshot is a PNG" || bad "screenshot is a PNG"
step "key HOME" "j['ok']" key "$SERIAL" KEYCODE_HOME
step "tap" "j['ok']" tap "$SERIAL" 540 1200
step "text with spaces and quotes" "j['ok']" text "$SERIAL" "it's a test"
step "logcat (3 s)" "len(j)>0 and any(l['level'] for l in j)" logcat "$SERIAL" 3
step "logcat errors only" "all(l['level'] in ('','E','F') for l in j)" logcat "$SERIAL" 2 E
step "shell argv" "j[1:]==['-s','$SERIAL','shell']" shell-argv "$SERIAL"
if [ -n "$APK" ]; then
    step "install the tiny APK" "j['result']=='Success'" apk "$SERIAL" "$APK"
    if /opt/android-sdk/platform-tools/adb -s "$SERIAL" shell pm list packages com.neximus.livetest | grep -q com.neximus.livetest; then ok "the package is on the device"; else bad "the package is on the device"; fi
else
    skip "install an APK (no build-tools/platform to make one)"
fi
step "snapshot save" "j['ok']" snapshot-save "$SERIAL" nxsnap
step "snapshot list" "any(s['name']=='nxsnap' for s in j)" snapshots "$SERIAL"
step "snapshot load" "j['ok']" snapshot-load "$SERIAL" nxsnap
step "list: the snapshot on disk" "'nxsnap' in j[0]['snapshots']" list
step "snapshot delete" "j['ok']" snapshot-delete "$SERIAL" nxsnap
refused "wipe while running is refused" "is running" wipe "$AVD"
refused "edit while running is refused" "is running" edit "$AVD" '{"ram_mb":2048,"storage_mb":4096,"sdcard_mb":128,"gpu":"auto"}'
step "stop" "j['ok']" stop "$SERIAL"
step "running: gone" "not any(r['serial']=='$SERIAL' for r in j)" running
if grep -l -- "-avd" /proc/[0-9]*/cmdline 2>/dev/null | xargs -r grep -l "$AVD" 2>/dev/null | grep -q .; then bad "no emulator process left"; else ok "no emulator process left"; fi
step "log tail" "'emulator' in j['log']" log "$AVD" 20
cp "$XDG_STATE_HOME/neximus/avd/$AVD.log" "$OUT/emulator.log" 2>/dev/null || true
step "wipe" "j['ok']" wipe "$AVD"
step "delete" "j['ok']" delete "$AVD"
step "list: empty again" "j==[]" list

echo "passed $PASS, failed $FAIL, skipped $SKIP"
[ "$FAIL" = 0 ]
