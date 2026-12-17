//! The shell side of the installers. Every generated script starts with PRELUDE (helpers, the dry run, the shell
//! profile block); the installers of runtimes resolve the latest LTS / stable at run time from the official source,
//! install into the home folder without sudo, and call nx_profile so that the user's shells find them.
//!
//! Places (documented choices): JDK ~/.local/share/java/<temurin-N> (+ `current`), Android SDK ~/Android/Sdk (or
//! $ANDROID_HOME), Flutter ~/.local/share/flutter, .NET ~/.dotnet, Go ~/.local/share/go, Node.js through fnm in
//! ~/.local/share/fnm, Rust through rustup in ~/.cargo + ~/.rustup, netcoredbg ~/.local/share/netcoredbg.
//!
//! `NEXIMUS_DEPS_DRY_RUN=1` makes every step print the downloads and commands it would run (small version lookups
//! still run) and write nothing.
use super::super::distro::Distro;

/// The block that `nx_profile` keeps in ~/.profile (and ~/.bash_profile, ~/.bash_login, ~/.zprofile when used).
/// POSIX sh: dash reads ~/.profile on Debian. Only folders that exist are added, so one block serves every item.
pub const PROFILE_BLOCK: &str = r#"# >>> neximus deps >>>
# Added by Neximus (Help > Dependencies) for what it installs in your home folder; Neximus rewrites this block.
if [ -d "$HOME/.local/share/java/current" ]; then export JAVA_HOME="$HOME/.local/share/java/current"; fi
if [ -z "${ANDROID_HOME:-}" ] && [ -d "$HOME/Android/Sdk" ]; then export ANDROID_HOME="$HOME/Android/Sdk"; fi
if [ -n "${ANDROID_HOME:-}" ]; then export ANDROID_SDK_ROOT="$ANDROID_HOME"; fi
if [ -d "$HOME/.dotnet" ]; then export DOTNET_ROOT="$HOME/.dotnet"; fi
if [ -d "$HOME/.local/share/fnm" ]; then export FNM_DIR="$HOME/.local/share/fnm"; fi
for nx_d in "$HOME/.local/bin" "$HOME/.cargo/bin" "$HOME/go/bin" "$HOME/.local/share/go/bin" "$HOME/.dotnet/tools" "$HOME/.dotnet" "$HOME/.local/share/flutter/bin" "${ANDROID_HOME:-$HOME/Android/Sdk}/emulator" "${ANDROID_HOME:-$HOME/Android/Sdk}/platform-tools" "${ANDROID_HOME:-$HOME/Android/Sdk}/cmdline-tools/latest/bin" "$HOME/.local/share/java/current/bin" "$HOME/.local/share/fnm" "$HOME/.local/share/fnm/aliases/default/bin"; do
  case ":$PATH:" in *":$nx_d:"*) ;; *) if [ -d "$nx_d" ]; then PATH="$nx_d:$PATH"; fi ;; esac
done
unset nx_d
export PATH
# <<< neximus deps <<<"#;

/// The same for fish (~/.config/fish/conf.d/neximus-deps.fish, written whole).
pub const FISH_FILE: &str = r#"# Added by Neximus (Help > Dependencies) for what it installs in your home folder; Neximus rewrites this file.
if test -d $HOME/.local/share/java/current; set -gx JAVA_HOME $HOME/.local/share/java/current; end
if not set -q ANDROID_HOME; and test -d $HOME/Android/Sdk; set -gx ANDROID_HOME $HOME/Android/Sdk; end
if set -q ANDROID_HOME; set -gx ANDROID_SDK_ROOT $ANDROID_HOME; end
if test -d $HOME/.dotnet; set -gx DOTNET_ROOT $HOME/.dotnet; end
if test -d $HOME/.local/share/fnm; set -gx FNM_DIR $HOME/.local/share/fnm; end
set -l nx_sdk $HOME/Android/Sdk
if set -q ANDROID_HOME; set nx_sdk $ANDROID_HOME; end
for nx_d in $HOME/.local/bin $HOME/.cargo/bin $HOME/go/bin $HOME/.local/share/go/bin $HOME/.dotnet/tools $HOME/.dotnet $HOME/.local/share/flutter/bin $nx_sdk/emulator $nx_sdk/platform-tools $nx_sdk/cmdline-tools/latest/bin $HOME/.local/share/java/current/bin $HOME/.local/share/fnm $HOME/.local/share/fnm/aliases/default/bin
    if test -d $nx_d; and not contains -- $nx_d $PATH
        set -gx PATH $nx_d $PATH
    end
end"#;

/// The helpers every script starts with (bash). Nothing here asks for sudo by itself.
pub fn prelude() -> String {
    format!(
        r#"# shellcheck disable=SC2317,SC2016,SC1091
# (steps are called indirectly; single-quoted commands are shown as they are; /etc/os-release is the machine's)
set -o pipefail
NX_DRY=${{NEXIMUS_DEPS_DRY_RUN:-}}
if [ "$NX_DRY" = 0 ]; then NX_DRY=; fi
NX_TMP=$(mktemp -d "${{TMPDIR:-/tmp}}/neximus-deps.XXXXXX") || exit 1
NX_BG=
nx_cleanup() {{ if [ -n "$NX_BG" ]; then kill "$NX_BG" 2>/dev/null; fi; rm -rf "$NX_TMP"; }}
trap nx_cleanup EXIT
if [ -n "$NX_DRY" ]; then printf '\033[33mDry run (NEXIMUS_DEPS_DRY_RUN): nothing is downloaded or installed.\033[0m\n'; fi
nx_show() {{ printf '\033[90m  [dry run] %s\033[0m\n' "$*"; }}
# runs a command, or prints it in a dry run
nx_run() {{ if [ -n "$NX_DRY" ]; then nx_show "$*"; else "$@"; fi; }}
# downloads URL to FILE (a dry run prints the URL)
nx_fetch() {{
  if [ -n "$NX_DRY" ]; then nx_show "download $1"; return 0; fi
  echo "Downloading $1"
  curl -fL --retry 3 --connect-timeout 20 --progress-bar -o "$2" "$1"
}}
# small lookups (versions, indexes): they run in a dry run too
nx_get() {{ curl -fsSL --retry 2 --connect-timeout 20 "$1"; }}
nx_cpu() {{ case "$(uname -m)" in x86_64|amd64) echo x64 ;; aarch64|arm64) echo arm64 ;; *) uname -m ;; esac; }}
nx_apt_update() {{
  if [ -e "$NX_TMP/apt-updated" ]; then return 0; fi
  nx_run sudo apt-get update && touch "$NX_TMP/apt-updated"
}}
NX_BLOCK=$(cat <<'NXBLOCK'
{block}
NXBLOCK
)
NX_FISH=$(cat <<'NXFISH'
{fish}
NXFISH
)
# the PATH and variables of the block, for the steps that follow
nx_env() {{ eval "$NX_BLOCK"; }}
# replaces the neximus block of FILE (or appends it): running it twice changes nothing
nx_block_into() {{
  local f=$1 tmp
  if [ ! -e "$f" ]; then : > "$f"; fi
  tmp=$(mktemp) || return 1
  awk -v b='# >>> neximus deps >>>' -v e='# <<< neximus deps <<<' '$0==b{{s=1;next}} $0==e{{s=0;next}} !s' "$f" > "$tmp" || {{ rm -f "$tmp"; return 1; }}
  {{ cat "$tmp"; printf '%s\n' "$NX_BLOCK"; }} > "$f"
  rm -f "$tmp"
}}
# the block in the profiles of the user's shells (bash, sh, zsh, fish)
nx_profile() {{
  local f fishdir
  if [ -n "$NX_DRY" ]; then nx_show "update the '# >>> neximus deps >>>' block in ~/.profile (and zsh / fish when used)"; return 0; fi
  nx_block_into "$HOME/.profile"
  for f in "$HOME/.bash_profile" "$HOME/.bash_login"; do
    if [ -f "$f" ]; then nx_block_into "$f"; fi
  done
  if command -v zsh >/dev/null 2>&1 || [ -f "$HOME/.zshrc" ]; then nx_block_into "${{ZDOTDIR:-$HOME}}/.zprofile"; fi
  fishdir="${{XDG_CONFIG_HOME:-$HOME/.config}}/fish"
  if command -v fish >/dev/null 2>&1 || [ -d "$fishdir" ]; then
    mkdir -p "$fishdir/conf.d"
    printf '%s\n' "$NX_FISH" > "$fishdir/conf.d/neximus-deps.fish"
  fi
  touch "$NX_TMP/profile-changed"
  nx_env
}}
# the latest stable PHP (major.minor) from php.net
nx_php_latest() {{ nx_get 'https://www.php.net/releases/?json' | grep -o '"version": *"[0-9]*\.[0-9]*\.[0-9]*"' | grep -o '[0-9]*\.[0-9]*\.[0-9]*' | sort -V | tail -n 1 | cut -d. -f1,2 || true; }}
# PHP-BINARY KEY:MODULE[,MODULE]...: each key needs one of its modules in `php -m`
nx_php_check() {{
  local php=$1 mods miss="" spec key m ok
  shift
  if [ -n "$NX_DRY" ]; then nx_show "$php -m (expects: $*)"; return 0; fi
  mods=" $("$php" -m 2>/dev/null | tr '[:upper:]' '[:lower:]' | tr -d ' \r' | tr '\n' ' ') "
  echo "Extensions ($php -m):"
  for spec in "$@"; do
    key=${{spec%%:*}}
    ok=""
    for m in $(printf '%s' "${{spec#*:}}" | tr ',' ' '); do
      case "$mods" in *" $m "*) ok=1 ;; esac
    done
    if [ -n "$ok" ]; then printf '  \033[32m✓\033[0m %s\n' "$key"; else printf '  \033[31m✗\033[0m %s\n' "$key"; miss="$miss $key"; fi
  done
  if [ -n "$miss" ]; then echo "Not loaded:$miss"; return 1; fi
}}
# Arch: enables MODULE... that are installed but commented out (/etc/php/conf.d/20-neximus-MODULE.ini)
nx_php_enable() {{
  local extdir m line
  if [ -n "$NX_DRY" ]; then nx_show "enable in /etc/php/conf.d: $*"; return 0; fi
  extdir=$(php -r 'echo ini_get("extension_dir");' 2>/dev/null || true)
  for m in "$@"; do
    if [ ! -f "$extdir/$m.so" ]; then continue; fi
    if grep -rqsE "^[[:space:]]*(zend_)?extension[[:space:]]*=[[:space:]]*\"?$m(\.so)?\"?[[:space:]]*$" /etc/php/php.ini /etc/php/conf.d/; then continue; fi
    case $m in opcache|xdebug) line="zend_extension=$m" ;; *) line="extension=$m" ;; esac
    echo "Enabling $m in /etc/php/conf.d/20-neximus-$m.ini"
    echo "$line" | sudo tee "/etc/php/conf.d/20-neximus-$m.ini" >/dev/null
  done
}}
# SDKMANAGER SDK: accepts every SDK license (command-line tools 24+ need none: their sdkmanager, a wrapper of
# `android sdk`, only warns that --licenses is no longer needed)
#
# The SDK tool (TOOL below) is sdkmanager while the command-line tools ship one, else the Android CLI (`android sdk`)
# that replaces it: command-line tools 24 already make sdkmanager a deprecated wrapper of it.
# SDK: the path of sdkmanager, else of android, in the command-line tools of SDK (nothing when neither is there)
nx_sdk_tool() {{
  local t
  for t in "$1/cmdline-tools/latest/bin/sdkmanager" "$1/cmdline-tools/latest/bin/android"; do
    if [ -x "$t" ]; then printf '%s' "$t"; return 0; fi
  done
}}
# TOOL SDK PACKAGE...: installs (or updates) the packages
nx_sdk_install() {{
  local tool=$1 sdk=$2
  shift 2
  case "$(basename "$tool")" in
    android) nx_run "$tool" --sdk="$sdk" sdk install $(printf '%s\n' "$@" | tr ';' '/') ;;
    *) nx_run "$tool" --sdk_root="$sdk" --install "$@" ;;
  esac
}}
nx_sdk_accept() {{
  case "$(basename "$1")" in android) return 0 ;; esac
  if [ -n "$NX_DRY" ]; then nx_show "yes | sdkmanager --licenses"; return 0; fi
  if {{ yes 2>/dev/null || true; }} | "$1" --sdk_root="$2" --licenses >/dev/null 2>&1; then
    echo "SDK licenses accepted."
  else
    echo "sdkmanager --licenses did not finish; the installs below say so if a license is still missing."
  fi
}}
# TOOL SDK REGEX: the newest stable package path of `sdkmanager --list` (`android sdk list --all`) that matches (the
# list is read once).
# Two formats: the old sdkmanager prints `build-tools;36.0.0 | 36.0.0 | Description`, the one of command-line tools
# 24+ (a wrapper of `android sdk`) `build-tools/36.0.0   36.0.0   Description`; a REGEX matches both with [;/]. The
# path is kept as listed (each sdkmanager installs its own form); nx_sdk_semi gives avdmanager its `;` form. A
# pre-release is left out by its version column too, since an NDK release candidate keeps a plain path
# (ndk/30.0.16138531, version 30.0.16138531-rc.3; the old format: `27.0.11718014 rc1`).
nx_sdk_pick() {{
  if [ ! -s "$NX_TMP/sdk-list" ] && [ -x "$1" ]; then
    {{ case "$(basename "$1")" in android) "$1" --sdk="$2" sdk list --all ;; *) "$1" --sdk_root="$2" --list ;; esac; }} 2>/dev/null | awk '
      $1 !~ /^[a-z][a-z0-9_-]*([;\/][^ \t|]+)?$/ {{ next }}
      {{ v = ($2 == "|") ? $3 " " $4 : $2 }}
      tolower(v) ~ /(rc|alpha|beta|preview|canary)/ {{ next }}
      {{ print $1 }}' > "$NX_TMP/sdk-list" || true
  fi
  if [ ! -s "$NX_TMP/sdk-list" ]; then
    if [ -n "$NX_DRY" ]; then printf '%s' "<newest $3>"; fi
    return 0
  fi
  grep -E "$3" "$NX_TMP/sdk-list" | sort -uV | tail -n 1 || true
}}
# PACKAGE: its `;` form (system-images;android-36;google_apis;x86_64), the one avdmanager takes
nx_sdk_semi() {{ printf '%s' "$1" | tr '/' ';'; }}"#,
        block = PROFILE_BLOCK,
        fish = FISH_FILE
    )
}

/// A whole script for one item: the prelude, then its body in a function run with `set -e`.
pub fn standalone(body: &str) -> String {
    format!("{}\nnx_main() {{\n{body}\n}}\n( set -e; nx_env; nx_main )", prelude())
}

fn some(shown: &str, body: &str) -> Option<(String, String)> {
    Some((shown.to_string(), body.to_string()))
}

pub fn java(_: &Distro, _: &[String]) -> Option<(String, String)> {
    some(
        "Eclipse Temurin JDK, the latest LTS (api.adoptium.net) into ~/.local/share/java; JAVA_HOME + PATH in ~/.profile",
        r#"case "$(nx_cpu)" in x64) a=x64 ;; arm64) a=aarch64 ;; *) echo "Temurin: no build for this CPU ($(uname -m))."; return 1 ;; esac
lts=$(nx_get https://api.adoptium.net/v3/info/available_releases | tr -d ' \n' | grep -o '"most_recent_lts":[0-9]*' | grep -o '[0-9]*$' || true)
if [ -z "$lts" ]; then echo "Could not read the current LTS from api.adoptium.net."; return 1; fi
echo "Eclipse Temurin: the current LTS is $lts."
dir="$HOME/.local/share/java"
nx_fetch "https://api.adoptium.net/v3/binary/latest/$lts/ga/linux/$a/jdk/hotspot/normal/eclipse" "$NX_TMP/temurin.tar.gz"
nx_run rm -rf "$dir/temurin-$lts.part"
nx_run mkdir -p "$dir/temurin-$lts.part"
nx_run tar -xzf "$NX_TMP/temurin.tar.gz" -C "$dir/temurin-$lts.part" --strip-components=1
nx_run rm -rf "$dir/temurin-$lts"
nx_run mv "$dir/temurin-$lts.part" "$dir/temurin-$lts"
nx_run ln -sfn "temurin-$lts" "$dir/current"
nx_profile
if [ -z "$NX_DRY" ]; then "$dir/current/bin/java" -version; fi"#,
    )
}

pub fn android_sdk(_: &Distro, _: &[String]) -> Option<(String, String)> {
    some(
        "Android command-line tools, platform-tools, the latest build-tools, platform and NDK (sdkmanager, or the Android CLI `android sdk` that replaces it) into ~/Android/Sdk, licenses accepted",
        r#"sdk="${ANDROID_HOME:-$HOME/Android/Sdk}"
if [ -z "$NX_DRY" ] && ! command -v java >/dev/null 2>&1; then echo "Java was not found: install the JDK (Temurin) first."; return 1; fi
sm=$(nx_sdk_tool "$sdk")
if [ -z "$sm" ]; then
  zip=$(nx_get https://dl.google.com/android/repository/repository2-3.xml | grep -o 'commandlinetools-linux-[0-9]*_latest\.zip' | sort -t- -k3 -n | tail -n 1 || true)
  if [ -z "$zip" ]; then zip=commandlinetools-linux-13114758_latest.zip; echo "Could not read the newest command-line tools from Google: using $zip."; fi
  nx_fetch "https://dl.google.com/android/repository/$zip" "$NX_TMP/cmdline-tools.zip"
  nx_run rm -rf "$NX_TMP/ct" "$sdk/cmdline-tools/latest"
  nx_run mkdir -p "$sdk/cmdline-tools"
  nx_run unzip -q "$NX_TMP/cmdline-tools.zip" -d "$NX_TMP/ct"
  nx_run mv "$NX_TMP/ct/cmdline-tools" "$sdk/cmdline-tools/latest"
  sm=$(nx_sdk_tool "$sdk")
  # (a dry run unpacks nothing)
  if [ -z "$sm" ]; then sm="$sdk/cmdline-tools/latest/bin/sdkmanager"; fi
  if [ -z "$NX_DRY" ] && [ ! -x "$sm" ]; then echo "The command-line tools have neither sdkmanager nor android."; return 1; fi
fi
echo "SDK tool: $sm"
nx_sdk_accept "$sm" "$sdk"
bt=$(nx_sdk_pick "$sm" "$sdk" '^build-tools[;/][0-9]+\.[0-9]+\.[0-9]+$')
pf=$(nx_sdk_pick "$sm" "$sdk" '^platforms[;/]android-[0-9]+(\.[0-9]+)?$')
ndk=$(nx_sdk_pick "$sm" "$sdk" '^ndk[;/][0-9]+\.[0-9]+\.[0-9]+$')
if [ -z "$bt" ] || [ -z "$pf" ] || [ -z "$ndk" ]; then echo "Could not list the SDK packages ($(basename "$sm") list)."; return 1; fi
echo "Latest stable: $bt, $pf, $ndk"
nx_sdk_install "$sm" "$sdk" platform-tools "$bt" "$pf" "$ndk"
nx_profile"#,
    )
}

pub fn android_emulator(_: &Distro, _: &[String]) -> Option<(String, String)> {
    some(
        "The Android emulator, the latest x86_64 Google APIs system image (sdkmanager or `android sdk`) and one AVD (avdmanager, or `android emulator create`)",
        r#"sdk="${ANDROID_HOME:-$HOME/Android/Sdk}"
sm=$(nx_sdk_tool "$sdk")
am="$sdk/cmdline-tools/latest/bin/avdmanager"
if [ "$(uname -m)" != x86_64 ]; then echo "The system image chosen here is x86_64; this machine is $(uname -m)."; return 1; fi
if [ -z "$NX_DRY" ] && [ -z "$sm" ]; then echo "The Android SDK command-line tools were not found in $sdk."; return 1; fi
if [ -z "$sm" ]; then sm="$sdk/cmdline-tools/latest/bin/sdkmanager"; fi
img=$(nx_sdk_pick "$sm" "$sdk" '^system-images[;/]android-[0-9]+[;/]google_apis[;/]x86_64$')
if [ -z "$img" ]; then echo "No x86_64 Google APIs system image was listed."; return 1; fi
nx_sdk_accept "$sm" "$sdk"
nx_sdk_install "$sm" "$sdk" emulator "$img"
img_semi=$(nx_sdk_semi "$img")
api=$(printf '%s' "$img_semi" | sed -n 's/^system-images;android-\([0-9]*\);.*/\1/p')
avd="neximus_api${api:-latest}"
if [ -n "$NX_DRY" ]; then
  nx_show "avdmanager create avd -n $avd -k '$img_semi' -d pixel_7"
elif [ -x "$am" ]; then
  echo no | "$am" create avd -n "$avd" -k "$img_semi" -d pixel_7 --force || echo no | "$am" create avd -n "$avd" -k "$img_semi" --force
else
  # (command-line tools without avdmanager: the Android CLI picks the image of its phone profile and names the AVD)
  "$sdk/cmdline-tools/latest/bin/android" --sdk="$sdk" emulator create phone
  avd=$(ls "${ANDROID_AVD_HOME:-$HOME/.android/avd}" 2>/dev/null | sed -n 's/\.ini$//p' | tail -n 1)
fi
if [ -r /dev/kvm ] && [ -w /dev/kvm ]; then
  echo "KVM is usable: the emulator runs accelerated."
else
  echo "Note: /dev/kvm is not usable yet (log out and in after joining the kvm group, or enable virtualization in the BIOS / UEFI)."
fi
nx_profile
echo "Start it with: emulator -avd $avd""#,
    )
}

pub fn flutter(_: &Distro, _: &[String]) -> Option<(String, String)> {
    some(
        "Flutter stable, the official tarball (releases_linux.json, sha256 checked) into ~/.local/share/flutter; flutter config --android-sdk; flutter doctor",
        r#"dir="$HOME/.local/share/flutter"
sdk="${ANDROID_HOME:-$HOME/Android/Sdk}"
if [ -x "$dir/bin/flutter" ]; then
  echo "Flutter is already in $dir: upgrading it on the stable channel."
  nx_run "$dir/bin/flutter" channel stable
  nx_run "$dir/bin/flutter" upgrade
else
  if [ "$(uname -m)" != x86_64 ]; then echo "The official Flutter tarball is for x86_64 Linux; on $(uname -m) clone https://github.com/flutter/flutter (branch stable) instead."; return 1; fi
  json=$(nx_get https://storage.googleapis.com/flutter_infra_release/releases/releases_linux.json | tr -d '\n' || true)
  hash=$(printf '%s' "$json" | grep -o '"current_release": *{[^}]*}' | grep -o '"stable": *"[0-9a-f]*"' | grep -o '[0-9a-f]\{40\}' || true)
  rel=$(printf '%s' "$json" | grep -o "\"hash\": *\"$hash\"[^}]*" | head -n 1 || true)
  archive=$(printf '%s' "$rel" | grep -o '"archive": *"[^"]*"' | cut -d'"' -f4 || true)
  sum=$(printf '%s' "$rel" | grep -o '"sha256": *"[0-9a-f]*"' | cut -d'"' -f4 || true)
  if [ -z "$hash" ] || [ -z "$archive" ]; then echo "Could not read the current stable release from releases_linux.json."; return 1; fi
  echo "Flutter stable: $archive"
  nx_fetch "https://storage.googleapis.com/flutter_infra_release/releases/$archive" "$NX_TMP/flutter.tar.xz"
  if [ -z "$NX_DRY" ] && [ -n "$sum" ]; then echo "$sum  $NX_TMP/flutter.tar.xz" | sha256sum -c -; fi
  nx_run mkdir -p "$HOME/.local/share"
  nx_run tar -xJf "$NX_TMP/flutter.tar.xz" -C "$HOME/.local/share"
fi
nx_profile
nx_run "$dir/bin/flutter" config --no-analytics
nx_run "$dir/bin/flutter" config --android-sdk "$sdk"
if [ -n "$NX_DRY" ]; then
  nx_show "flutter doctor"
else
  "$dir/bin/flutter" doctor || echo "flutter doctor reported problems above (the Linux desktop toolchain is only needed for Linux apps)."
fi"#,
    )
}

/// The Windows prefix that runs programs (WINEPREFIX's default) and the one that builds .exe files (kept apart: a
/// build never changes the programs' prefix).
pub const WINE_BUILD_PREFIX: &str = "~/.wine-build";
/// The Python for Windows installed in the build prefix: the last 3.12 release with a Windows installer, which runs
/// in Wine (PY_VERSION=3.x.y in the environment overrides it, in the installer and in build-exe).
pub const WINE_PYTHON: &str = "3.12.10";

/// The `build-exe` command (~/.local/bin/build-exe): a Python script to a Windows .exe with PyInstaller in Wine.
const BUILD_EXE: &str = r#"#!/usr/bin/env bash
# Build .exe Windows dari skrip Python memakai PyInstaller di dalam Wine (dipasang oleh Neximus: Help > Dependencies >
# Build tools > Build .exe dari Python).
#
# Pakai:  build-exe skrip.py [opsi PyInstaller tambahan...]
# Contoh: build-exe app.py
#         build-exe app.py --noconsole --icon=ikon.ico --name=AplikasiSaya
#         build-exe app.py --onedir          (folder, bukan satu file)
#
# - Kalau ada requirements.txt di folder skrip, dependensinya dipasang dulu (versi Windows) di dalam Wine.
# - Hasil: <folder skrip>/dist-windows/<nama>.exe
# Variabel: PY_VERSION (default @PY@), BUILD_PREFIX (default ~/.wine-build)
set -euo pipefail

PY_VERSION="${PY_VERSION:-@PY@}"
export WINEPREFIX="${BUILD_PREFIX:-$HOME/.wine-build}"
export WINEDEBUG=-all

die() { printf '\033[1;31m ✗ %s\033[0m\n' "$*" >&2; exit 1; }

[[ $# -ge 1 ]] || { sed -n '2,14p' "$0" | sed 's/^# \{0,1\}//'; exit 1; }
SRC="$(realpath "$1")"; shift
[[ -f "$SRC" && "$SRC" == *.py ]] || die "File .py tidak ditemukan: $SRC"

PY_SHORT="$(echo "$PY_VERSION" | awk -F. '{print $1$2}')"
PY="C:\\users\\$USER\\AppData\\Local\\Programs\\Python\\Python$PY_SHORT\\python.exe"
[[ -f "$WINEPREFIX/drive_c/users/$USER/AppData/Local/Programs/Python/Python$PY_SHORT/python.exe" ]] \
    || die "Python Windows belum terpasang di $WINEPREFIX. Pasang dari Neximus: Help > Dependencies > Build .exe dari Python."

PROJ="$(dirname "$SRC")"
cd "$PROJ"

# Opsi default --onefile, kecuali user minta --onedir
MODE=(--onefile)
for a in "$@"; do [[ "$a" == "--onedir" || "$a" == "-D" ]] && MODE=(); done

if [[ -f requirements.txt ]]; then
    printf '\033[1;34m==>\033[0m Pasang requirements.txt (versi Windows)\n'
    wine "$PY" -m pip install --disable-pip-version-check -r requirements.txt
fi

printf '\033[1;34m==>\033[0m Build %s\n' "$(basename "$SRC")"
wine "$PY" -m PyInstaller --noconfirm --clean "${MODE[@]}" \
    --distpath dist-windows --workpath build-windows/work --specpath build-windows \
    "$(winepath -w "$SRC")" "$@"
wineserver --wait

printf '\n\033[1;32mSelesai.\033[0m Hasil di: %s/dist-windows/\n' "$PROJ"
ls -lh dist-windows/
"#;

/// The text of build-exe, with the default Python version in place.
pub fn build_exe_script() -> String {
    BUILD_EXE.replace("@PY@", WINE_PYTHON)
}

/// Wine from the distro's packages (Arch: from [multilib], checked first), with Wine Mono (.NET), Wine Gecko (the
/// HTML engine) and winetricks where the distro packages them; then the programs' prefix ~/.wine, and with the
/// `corefonts` option the Microsoft core fonts in it.
pub fn wine(d: &Distro, opts: &[String]) -> Option<(String, String)> {
    use super::super::distro::Family;
    let (shown, install) = match d.family {
        Family::Arch => (
            "wine, wine-mono, wine-gecko, winetricks (pacman, [multilib])",
            r#"if ! grep -q '^\[multilib\]' /etc/pacman.conf; then
  echo "Wine comes from the [multilib] repository, which is not enabled in /etc/pacman.conf."
  echo "Uncomment the two lines [multilib] and Include = /etc/pacman.d/mirrorlist there, run 'sudo pacman -Sy', then install again."
  return 1
fi
nx_run sudo pacman -S --needed --noconfirm wine wine-mono wine-gecko winetricks"#,
        ),
        Family::Debian => (
            "wine, wine64, winetricks (apt; Wine Mono / Gecko are downloaded by Wine when a program needs them)",
            r#"nx_apt_update
nx_run sudo DEBIAN_FRONTEND=noninteractive apt-get install -y wine wine64 winetricks"#,
        ),
        Family::Fedora => ("wine (with wine-mono and wine-gecko), winetricks (dnf)", "nx_run sudo dnf install -y wine winetricks"),
        Family::Suse => ("wine, wine-mono, wine-gecko, winetricks (zypper)", "nx_run sudo zypper --non-interactive install wine wine-mono wine-gecko winetricks"),
        Family::Unknown => return None,
    };
    let fonts = opts.iter().any(|o| o == "corefonts");
    let mut body = format!(
        r#"if [ "$(id -u)" = 0 ]; then echo "Run this as your own user, not as root: the Wine prefix belongs to you."; return 1; fi
{install}
export WINEDEBUG=-all
prefix="${{WINEPREFIX:-$HOME/.wine}}"
echo "The prefix for Windows programs: $prefix"
nx_run env WINEPREFIX="$prefix" wineboot --init
nx_run env WINEPREFIX="$prefix" wineserver --wait"#
    );
    if fonts {
        body += r#"
echo "Microsoft core fonts (corefonts) in $prefix"
nx_run env WINEPREFIX="$prefix" winetricks -q corefonts"#;
    }
    body += r#"
if [ -z "$NX_DRY" ]; then wine --version; fi
echo "Run a Windows program: wine /path/to/program.exe   Settings: winecfg   Components: winetricks (e.g. winetricks vcrun2022)""#;
    Some((format!("{shown}; the prefix ~/.wine{}", if fonts { " with the Microsoft core fonts" } else { "" }), body))
}

/// Python for Windows and PyInstaller in their own Wine prefix (~/.wine-build), and the `build-exe` command in
/// ~/.local/bin. No sudo: everything is in the home folder.
pub fn wine_pyinstaller(_: &Distro, _: &[String]) -> Option<(String, String)> {
    let body = format!(
        r#"if [ "$(id -u)" = 0 ]; then echo "Run this as your own user, not as root: the Wine prefix belongs to you."; return 1; fi
if [ -z "$NX_DRY" ] && ! command -v wine >/dev/null 2>&1; then echo "Wine was not found: install Wine first."; return 1; fi
export WINEDEBUG=-all
py="${{PY_VERSION:-{py}}}"
short=$(printf '%s' "$py" | awk -F. '{{print $1$2}}')
prefix="${{BUILD_PREFIX:-$HOME/.wine-build}}"
user="${{USER:-$(id -un)}}"
py_win="C:\\users\\$user\\AppData\\Local\\Programs\\Python\\Python$short\\python.exe"
py_unix="$prefix/drive_c/users/$user/AppData/Local/Programs/Python/Python$short/python.exe"
echo "The build prefix: $prefix (Python $py for Windows)"
nx_run env WINEPREFIX="$prefix" wineboot --init
nx_run env WINEPREFIX="$prefix" wineserver --wait
if [ -f "$py_unix" ]; then
  echo "Python $py (Windows) is already in the prefix."
else
  cache="${{XDG_CACHE_HOME:-$HOME/.cache}}/neximus/wine"
  installer="$cache/python-$py-amd64.exe"
  nx_run mkdir -p "$cache"
  if [ ! -f "$installer" ]; then
    nx_fetch "https://www.python.org/ftp/python/$py/python-$py-amd64.exe" "$installer.part"
    nx_run mv "$installer.part" "$installer"
  fi
  echo "Installing Python $py in Wine (quietly, a minute or two)"
  nx_run env WINEPREFIX="$prefix" wine "$installer" /quiet InstallAllUsers=0 PrependPath=1 Include_test=0 Include_doc=0 Include_launcher=0 Shortcuts=0
  nx_run env WINEPREFIX="$prefix" wineserver --wait
  if [ -z "$NX_DRY" ] && [ ! -f "$py_unix" ]; then echo "Python did not install into $py_unix."; return 1; fi
fi
echo "pip and PyInstaller in Wine"
nx_run env WINEPREFIX="$prefix" wine "$py_win" -m pip install --upgrade --disable-pip-version-check pip pyinstaller
if [ -z "$NX_DRY" ]; then echo "PyInstaller $(WINEPREFIX="$prefix" wine "$py_win" -m PyInstaller --version 2>/dev/null | tr -d '\r')"; fi
# build-exe: copied, not linked (a project on NTFS / exFAT keeps no execute bit)
if [ -n "$NX_DRY" ]; then
  nx_show "write ~/.local/bin/build-exe"
else
  mkdir -p "$HOME/.local/bin"
  cat > "$HOME/.local/bin/build-exe.new" <<'NXBUILDEXE'
{script}NXBUILDEXE
  chmod 755 "$HOME/.local/bin/build-exe.new"
  mv -f "$HOME/.local/bin/build-exe.new" "$HOME/.local/bin/build-exe"
fi
nx_profile
echo "Build a Windows .exe: build-exe script.py [PyInstaller options]  (the .exe lands in dist-windows/ beside the script)""#,
        py = WINE_PYTHON,
        script = build_exe_script(),
    );
    Some((format!("Python {WINE_PYTHON} for Windows (python.org) and PyInstaller (pip) in the Wine prefix {WINE_BUILD_PREFIX}; the build-exe command in ~/.local/bin"), body))
}

pub fn dotnet(_: &Distro, _: &[String]) -> Option<(String, String)> {
    some(
        ".NET SDK: the LTS and the latest STS side by side (dotnet-install.sh --channel LTS / STS; an STS older than the LTS is skipped) into ~/.dotnet; DOTNET_ROOT + PATH in ~/.profile",
        r#"dir="$HOME/.dotnet"
if [ -n "$NX_DRY" ]; then
  if nx_get https://dot.net/v1/dotnet-install.sh > "$NX_TMP/dotnet-install.sh" 2>/dev/null; then
    for ch in LTS STS; do bash "$NX_TMP/dotnet-install.sh" --channel "$ch" --install-dir "$dir" --no-path --dry-run 2>&1 | grep -iE 'version|payload|url' | head -n 4 || true; done
  fi
  nx_show "bash dotnet-install.sh --channel LTS --install-dir ~/.dotnet --no-path"
  nx_show "bash dotnet-install.sh --channel STS --install-dir ~/.dotnet --no-path"
else
  nx_fetch https://dot.net/v1/dotnet-install.sh "$NX_TMP/dotnet-install.sh"
  # the version a channel resolves to (dotnet-install --dry-run prints a repeatable --version)
  nx_dotnet_v() { bash "$NX_TMP/dotnet-install.sh" --channel "$1" --install-dir "$dir" --no-path --dry-run 2>&1 | sed -n 's/.*--version "\([0-9][0-9.]*\)".*/\1/p' | head -n 1 || true; }
  lts=$(nx_dotnet_v LTS)
  sts=$(nx_dotnet_v STS)
  echo ".NET: LTS ${lts:-?}, latest STS ${sts:-?}"
  bash "$NX_TMP/dotnet-install.sh" --channel LTS --install-dir "$dir" --no-path
  if [ -n "$lts" ] && [ -n "$sts" ] && [ "${sts%%.*}" -lt "${lts%%.*}" ]; then
    echo "The latest STS (${sts%%.*}) is older than the LTS (${lts%%.*}): the LTS is the newest release, the STS is skipped."
  else
    bash "$NX_TMP/dotnet-install.sh" --channel STS --install-dir "$dir" --no-path
  fi
fi
nx_profile
if [ -z "$NX_DRY" ]; then "$dir/dotnet" --list-sdks; fi"#,
    )
}

pub fn csharp_ls(_: &Distro, _: &[String]) -> Option<(String, String)> {
    some(
        "dotnet tool install -g csharp-ls (into ~/.dotnet/tools)",
        r#"dn=$(command -v dotnet || echo "$HOME/.dotnet/dotnet")
if [ -z "$NX_DRY" ] && [ ! -x "$dn" ]; then echo ".NET was not found: install the .NET SDK first."; return 1; fi
if [ -n "$NX_DRY" ]; then
  nx_show "dotnet tool install -g csharp-ls"
else
  "$dn" tool install -g csharp-ls || "$dn" tool update -g csharp-ls
fi
nx_profile"#,
    )
}

pub fn netcoredbg(_: &Distro, _: &[String]) -> Option<(String, String)> {
    some(
        "netcoredbg, the latest release of Samsung/netcoredbg, into ~/.local/share/netcoredbg (~/.local/bin/netcoredbg)",
        r#"case "$(nx_cpu)" in x64) a=amd64 ;; arm64) a=arm64 ;; *) echo "netcoredbg: no build for $(uname -m)."; return 1 ;; esac
dir="$HOME/.local/share/netcoredbg"
nx_fetch "https://github.com/Samsung/netcoredbg/releases/latest/download/netcoredbg-linux-$a.tar.gz" "$NX_TMP/netcoredbg.tar.gz"
nx_run rm -rf "$dir"
nx_run mkdir -p "$HOME/.local/share" "$HOME/.local/bin"
nx_run tar -xzf "$NX_TMP/netcoredbg.tar.gz" -C "$HOME/.local/share"
nx_run ln -sfn "$dir/netcoredbg" "$HOME/.local/bin/netcoredbg"
nx_profile"#,
    )
}

pub fn go(_: &Distro, _: &[String]) -> Option<(String, String)> {
    some(
        "Go, the latest stable (go.dev/VERSION) into ~/.local/share/go; PATH in ~/.profile",
        r#"case "$(nx_cpu)" in x64) a=amd64 ;; arm64) a=arm64 ;; *) echo "Go: no build for $(uname -m) here."; return 1 ;; esac
v=$(nx_get 'https://go.dev/VERSION?m=text' | head -n 1 || true)
case "$v" in go1.*) ;; *) echo "Could not read the latest Go version from go.dev."; return 1 ;; esac
echo "Go: the latest stable is $v."
dir="$HOME/.local/share/go"
nx_fetch "https://go.dev/dl/$v.linux-$a.tar.gz" "$NX_TMP/go.tar.gz"
nx_run rm -rf "$dir"
nx_run mkdir -p "$HOME/.local/share"
nx_run tar -xzf "$NX_TMP/go.tar.gz" -C "$HOME/.local/share"
nx_profile
if [ -z "$NX_DRY" ]; then "$dir/bin/go" version; fi"#,
    )
}

pub fn rust(_: &Distro, _: &[String]) -> Option<(String, String)> {
    some(
        "rustup (sh.rustup.rs) with the stable toolchain into ~/.cargo and ~/.rustup; PATH in ~/.profile",
        r#"if command -v rustup >/dev/null 2>&1; then
  nx_run rustup update stable
else
  nx_fetch https://sh.rustup.rs "$NX_TMP/rustup-init.sh"
  nx_run env RUSTUP_INIT_SKIP_PATH_CHECK=yes sh "$NX_TMP/rustup-init.sh" -y --no-modify-path --default-toolchain stable
fi
nx_profile
if [ -z "$NX_DRY" ]; then "$HOME/.cargo/bin/cargo" --version; fi"#,
    )
}

pub fn node(_: &Distro, _: &[String]) -> Option<(String, String)> {
    some(
        "fnm (github.com/Schniz/fnm) into ~/.local/share/fnm, then the latest Node.js LTS (nodejs.org) as the default",
        r#"export FNM_DIR="$HOME/.local/share/fnm"
fnm=$(command -v fnm || true)
if [ -z "$fnm" ]; then
  case "$(uname -m)" in x86_64|amd64) z="fnm-linux.zip" ;; aarch64|arm64) z="fnm-arm64.zip" ;; armv7l) z="fnm-arm32.zip" ;; *) echo "fnm: no build for $(uname -m)."; return 1 ;; esac
  nx_fetch "https://github.com/Schniz/fnm/releases/latest/download/$z" "$NX_TMP/fnm.zip"
  nx_run mkdir -p "$FNM_DIR"
  nx_run unzip -o -q "$NX_TMP/fnm.zip" -d "$FNM_DIR"
  nx_run chmod +x "$FNM_DIR/fnm"
  fnm="$FNM_DIR/fnm"
fi
lts=$(nx_get https://nodejs.org/dist/index.json | tr '{' '\n' | grep -v '"lts":false' | grep -o '"version":"v[0-9.]*"' | head -n 1 | cut -d'"' -f4 || true)
if [ -z "$lts" ]; then echo "Could not read the current LTS from nodejs.org."; return 1; fi
echo "Node.js: the current LTS is $lts."
nx_run "$fnm" install "$lts"
nx_run "$fnm" default "$lts"
nx_profile
if [ -z "$NX_DRY" ]; then
  printf 'node '; "$FNM_DIR/aliases/default/bin/node" --version
  printf 'npm '; "$FNM_DIR/aliases/default/bin/npm" --version
fi"#,
    )
}

pub fn php(distro: &Distro, opts: &[String]) -> Option<(String, String)> {
    super::php::body(distro, opts)
}
