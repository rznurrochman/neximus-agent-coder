#!/usr/bin/env bash
# Installs the build tools of native code system-wide with sudo, from the distro's packages: a C / C++ compiler and
# make, CMake, Ninja and pkg-config (what scripts/build-raven.sh needs), Clang with --clang.
#
#   scripts/install-build-tools.sh            gcc / g++ / make, cmake, ninja, pkg-config
#   scripts/install-build-tools.sh --clang    the same and clang
#   scripts/install-build-tools.sh --dry-run  only print the command
#
# The same items are in Neximus: Help > Dependencies > Build tools (preset "Build tools").
# Arch / Manjaro (pacman), Debian / Ubuntu (apt), Fedora / RHEL (dnf), openSUSE (zypper).
set -euo pipefail
CLANG=0 DRY=0
for a in "$@"; do
  case "$a" in
    --clang) CLANG=1 ;;
    --dry-run) DRY=1 ;;
    -h|--help) sed -n '2,10p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "Unknown option: $a (see --help)" >&2; exit 2 ;;
  esac
done

if command -v pacman >/dev/null 2>&1; then
  pkgs="base-devel cmake ninja pkgconf"; [ "$CLANG" = 1 ] && pkgs="$pkgs clang"
  cmd=(pacman -S --needed --noconfirm $pkgs)
elif command -v apt-get >/dev/null 2>&1; then
  pkgs="build-essential cmake ninja-build pkg-config"; [ "$CLANG" = 1 ] && pkgs="$pkgs clang"
  cmd=(sh -c "apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y $pkgs")
elif command -v dnf >/dev/null 2>&1; then
  pkgs="gcc gcc-c++ make cmake ninja-build pkgconf-pkg-config"; [ "$CLANG" = 1 ] && pkgs="$pkgs clang"
  cmd=(dnf install -y $pkgs)
elif command -v zypper >/dev/null 2>&1; then
  pkgs="gcc gcc-c++ make cmake ninja pkgconf-pkg-config"; [ "$CLANG" = 1 ] && pkgs="$pkgs clang"
  cmd=(zypper --non-interactive install $pkgs)
else
  echo "No known package manager (pacman, apt-get, dnf, zypper): install a C compiler, make, cmake, ninja and pkg-config yourself." >&2
  exit 1
fi

SUDO=()
[ "$(id -u)" -ne 0 ] && SUDO=(sudo)
echo "==> ${SUDO[*]:+${SUDO[*]} }${cmd[*]}"
[ "$DRY" = 1 ] && exit 0
"${SUDO[@]}" "${cmd[@]}"

echo "==> installed:"
for t in cc make cmake ninja pkg-config clang; do
  if command -v "$t" >/dev/null 2>&1; then printf '   %-10s %s\n' "$t" "$("$t" --version 2>/dev/null | head -n 1)"; fi
done
# (pipx copies in ~/.local/bin come first in PATH: scripts/build-raven.sh puts ~/.local/bin in front)
for t in cmake ninja; do
  if [ -x "$HOME/.local/bin/$t" ] && [ "$(command -v "$t")" = "$HOME/.local/bin/$t" ]; then
    echo "   note: $HOME/.local/bin/$t (pipx) is found before the system's; remove it with: pipx uninstall $t"
  fi
done
