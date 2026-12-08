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
# SDKMANAGER SDK: accepts every SDK license
nx_sdk_accept() {{
  if [ -n "$NX_DRY" ]; then nx_show "yes | sdkmanager --licenses"; return 0; fi
  {{ yes 2>/dev/null || true; }} | "$1" --sdk_root="$2" --licenses >/dev/null
  echo "SDK licenses accepted."
}}
# SDKMANAGER SDK REGEX: the newest package path of `sdkmanager --list` that matches (the list is read once)
nx_sdk_pick() {{
  if [ ! -s "$NX_TMP/sdk-list" ] && [ -x "$1" ]; then
    "$1" --sdk_root="$2" --list 2>/dev/null | awk -F'|' '{{gsub(/[ \t]/, "", $1); print $1}}' > "$NX_TMP/sdk-list" || true
  fi
  if [ ! -s "$NX_TMP/sdk-list" ]; then
    if [ -n "$NX_DRY" ]; then printf '%s' "<newest $3>"; fi
    return 0
  fi
  grep -E "$3" "$NX_TMP/sdk-list" | sort -uV | tail -n 1 || true
}}"#,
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
        "Android command-line tools, platform-tools, the latest build-tools, platform and NDK (sdkmanager) into ~/Android/Sdk, licenses accepted",
        r#"sdk="${ANDROID_HOME:-$HOME/Android/Sdk}"
sm="$sdk/cmdline-tools/latest/bin/sdkmanager"
if [ -z "$NX_DRY" ] && ! command -v java >/dev/null 2>&1; then echo "Java was not found: install the JDK (Temurin) first."; return 1; fi
if [ ! -x "$sm" ]; then
  zip=$(nx_get https://dl.google.com/android/repository/repository2-3.xml | grep -o 'commandlinetools-linux-[0-9]*_latest\.zip' | sort -t- -k3 -n | tail -n 1 || true)
  if [ -z "$zip" ]; then zip=commandlinetools-linux-13114758_latest.zip; echo "Could not read the newest command-line tools from Google: using $zip."; fi
  nx_fetch "https://dl.google.com/android/repository/$zip" "$NX_TMP/cmdline-tools.zip"
  nx_run rm -rf "$NX_TMP/ct" "$sdk/cmdline-tools/latest"
  nx_run mkdir -p "$sdk/cmdline-tools"
  nx_run unzip -q "$NX_TMP/cmdline-tools.zip" -d "$NX_TMP/ct"
  nx_run mv "$NX_TMP/ct/cmdline-tools" "$sdk/cmdline-tools/latest"
fi
nx_sdk_accept "$sm" "$sdk"
bt=$(nx_sdk_pick "$sm" "$sdk" '^build-tools;[0-9]+\.[0-9]+\.[0-9]+$')
pf=$(nx_sdk_pick "$sm" "$sdk" '^platforms;android-[0-9]+(\.[0-9]+)?$')
ndk=$(nx_sdk_pick "$sm" "$sdk" '^ndk;[0-9]+\.[0-9]+\.[0-9]+$')
if [ -z "$bt" ] || [ -z "$pf" ] || [ -z "$ndk" ]; then echo "Could not list the SDK packages (sdkmanager --list)."; return 1; fi
echo "Latest stable: $bt, $pf, $ndk"
nx_run "$sm" --sdk_root="$sdk" --install platform-tools "$bt" "$pf" "$ndk"
nx_profile"#,
    )
}

pub fn android_emulator(_: &Distro, _: &[String]) -> Option<(String, String)> {
    some(
        "The Android emulator, the latest x86_64 Google APIs system image (sdkmanager) and one AVD (avdmanager)",
        r#"sdk="${ANDROID_HOME:-$HOME/Android/Sdk}"
sm="$sdk/cmdline-tools/latest/bin/sdkmanager"
am="$sdk/cmdline-tools/latest/bin/avdmanager"
if [ "$(uname -m)" != x86_64 ]; then echo "The system image chosen here is x86_64; this machine is $(uname -m)."; return 1; fi
if [ -z "$NX_DRY" ] && [ ! -x "$sm" ]; then echo "The Android SDK command-line tools were not found in $sdk."; return 1; fi
img=$(nx_sdk_pick "$sm" "$sdk" '^system-images;android-[0-9]+;google_apis;x86_64$')
if [ -z "$img" ]; then echo "No x86_64 Google APIs system image was listed."; return 1; fi
nx_sdk_accept "$sm" "$sdk"
nx_run "$sm" --sdk_root="$sdk" --install emulator "$img"
api=$(printf '%s' "$img" | sed -n 's/^system-images;android-\([0-9]*\);.*/\1/p')
avd="neximus_api${api:-latest}"
if [ -n "$NX_DRY" ]; then
  nx_show "avdmanager create avd -n $avd -k '$img' -d pixel_7"
else
  echo no | "$am" create avd -n "$avd" -k "$img" -d pixel_7 --force || echo no | "$am" create avd -n "$avd" -k "$img" --force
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
