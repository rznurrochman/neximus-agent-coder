// The native Android app (docs/mobile-port.md): the desktop program as libneximus.so in a NativeActivity, plus the
// phone's own parts (QR scanner, notifications, app lock, share, deep links). Built by scripts/build-mobile.sh.
rootProject.name = "neximus-mobile"
include(":app")
