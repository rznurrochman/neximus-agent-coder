#!/usr/bin/env bash
# Installs or updates Neximus Agent Coder for this user (no sudo), from a local AppImage.
#
#   scripts/install.sh                     the newest dist/neximus-*-x86_64.AppImage
#   scripts/install.sh path/to/neximus.AppImage
#
# Options:
#   --no-launch       do not open Neximus when done
#   --no-backup       skip the data backup (not recommended)
#   --restart-daemon  also stop the terminal daemon (stops every running agent; use it when an update says so)
#   --dry-run         only print what would be done
#   -h, --help
#
# What it does:
#   1. checks the AppImage (a Neximus 0.3+ AppImage; its version comes from its .desktop file)
#   2. quits a running Neximus cleanly: the new app with `neximus --quit` (agents keep running in the terminal
#      daemon), the old Electron app with SIGTERM
#   3. backs up ~/.local/share/neximus to ~/DATA/Backups/neximus-data-<old>-to-<new>-<time>.tar.zst
#   4. checks that the new version reads that data (headless start and secrets on a copy, never on the real data)
#   5. replaces ~/.local/bin/neximus.AppImage (the previous version is removed, with the old *.AppImage.bak copies)
#   6. installs the menu entry, the icon and the `neximus` command
#   7. opens the new version again when it was running (or always, unless --no-launch)
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN="$HOME/.local/bin"
TARGET="$BIN/neximus.AppImage"
DATA="${XDG_DATA_HOME:-$HOME/.local/share}/neximus"
APPS="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
ICONS="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/512x512/apps"
BACKUPS="${NEXIMUS_BACKUPS:-$HOME/DATA/Backups}"

LAUNCH=1 BACKUP=1 RESTART_DAEMON=0 DRY=0 SRC=""
for a in "$@"; do
  case "$a" in
    --no-launch) LAUNCH=0 ;;
    --no-backup) BACKUP=0 ;;
    --restart-daemon) RESTART_DAEMON=1 ;;
    --dry-run) DRY=1 ;;
    -h|--help) sed -n '2,23p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    -*) echo "Unknown option: $a (see --help)" >&2; exit 2 ;;
    *) SRC="$a" ;;
  esac
done

c_ok=$'\e[32m' c_warn=$'\e[33m' c_bad=$'\e[31m' c_dim=$'\e[2m' c_off=$'\e[0m'
[ -t 1 ] || { c_ok="" c_warn="" c_bad="" c_dim="" c_off=""; }
step() { printf '%s==>%s %s\n' "$c_ok" "$c_off" "$*"; }
warn() { printf '%s!%s %s\n' "$c_warn" "$c_off" "$*"; }
die() { printf '%sx%s %s\n' "$c_bad" "$c_off" "$*" >&2; exit 1; }
run() { if [ "$DRY" = 1 ]; then printf '%s  (dry-run) %s%s\n' "$c_dim" "$*" "$c_off"; else "$@"; fi; }

# niri: offers to bind the command palette (asked first). niri accepts one `binds` node per file, so the bind goes
# into its own file, neximus.kdl beside config.kdl, with an `include "neximus.kdl"` line (niri 25.11+); an older niri
# gets the line inside the `binds { }` of config.kdl. The first of Mod+N, Mod+Shift+N, Mod+Alt+N, Mod+Ctrl+N that no
# config file binds is used (niri itself takes a key bound twice in two files without a word). The result is checked
# with `niri validate` on a copy first; config.kdl is backed up beside it; niri reloads its config by itself.
niri_hotkey() {
  [ -n "${NIRI_SOCKET:-}" ] && command -v niri >/dev/null 2>&1 || return 0
  local cfg dir exe key k ver yy mm tmp answer stamp mode
  cfg="${NIRI_CONFIG:-${XDG_CONFIG_HOME:-$HOME/.config}/niri/config.kdl}"
  dir=$(dirname "$cfg")
  [ -f "$cfg" ] || return 0
  if grep -RqsE -- 'spawn[^;]*neximus[^;]*"--palette"' "$dir"; then return 0; fi
  exe="$BIN/neximus"
  key=""
  # (the first word of every line of every file: the keys niri binds, compared without case)
  local bound
  bound=$(grep -RhoE '^[[:space:]]*[A-Za-z0-9_+]+' "$dir" 2>/dev/null | tr -d ' \t' | tr '[:upper:]' '[:lower:]')
  for k in Mod+N Mod+Shift+N Mod+Alt+N Mod+Ctrl+N; do
    if ! printf '%s\n' "$bound" | grep -qxF -e "$(printf '%s' "$k" | tr '[:upper:]' '[:lower:]')" -e "$(printf '%s' "${k/Mod/Super}" | tr '[:upper:]' '[:lower:]')"; then key=$k; break; fi
  done
  if [ -z "$key" ]; then
    printf '   global hotkey: add to your niri binds  %s<KEY> { spawn "%s" "--palette"; }%s\n' "$c_dim" "$exe" "$c_off"
    return 0
  fi
  ver=$(niri --version 2>/dev/null | grep -oE '[0-9]+\.[0-9]+' | head -n 1)
  yy=${ver%%.*} mm=${ver#*.}
  mode=insert
  if [ -n "$ver" ] && { [ "${yy:-0}" -gt 25 ] || { [ "${yy:-0}" -eq 25 ] && [ "${mm#0}" -ge 11 ]; }; }; then mode=include; fi
  if [ "$mode" = insert ] && ! grep -qE '^binds[[:space:]]*\{' "$cfg"; then
    printf '   global hotkey: add to the binds of your niri config  %s%s { spawn "%s" "--palette"; }%s\n' "$c_dim" "$key" "$exe" "$c_off"
    return 0
  fi
  if [ "$DRY" = 1 ]; then
    printf '%s  (dry-run) niri: bind %s to %s --palette (%s)%s\n' "$c_dim" "$key" "$exe" "$( [ $mode = include ] && echo "$dir/neximus.kdl + include" || echo "in $cfg")" "$c_off"
    return 0
  fi
  if ! { : </dev/tty; } 2>/dev/null; then
    printf '   global hotkey: add to your niri binds  %s%s { spawn "%s" "--palette"; }%s\n' "$c_dim" "$key" "$exe" "$c_off"
    return 0
  fi
  printf '   niri: bind %s to the command palette (%s)? [Y/n] ' "$key" "$( [ $mode = include ] && echo "writes $dir/neximus.kdl and one include line in config.kdl" || echo "adds one line to config.kdl" )"
  read -r answer </dev/tty || answer=n
  case "$answer" in ''|y|Y|yes|Yes|ya|Ya) ;; *) printf '   skipped: see Help > A global hotkey\n'; return 0 ;; esac
  local line="    $key hotkey-overlay-title=\"Neximus: command palette\" { spawn \"$exe\" \"--palette\"; }"
  tmp="$dir/.config.kdl.neximus-$$"
  if [ "$mode" = include ]; then
    printf '// Neximus Agent Coder: the command palette (written by its installer; delete this file and the include line\n// in config.kdl to remove it)\nbinds {\n%s\n}\n' "$line" > "$dir/.neximus.kdl.new-$$"
    { cat "$cfg"; printf '\n// Neximus Agent Coder: the command palette hotkey\ninclude "neximus.kdl"\n'; } > "$tmp"
    # (validated with the new file in place under its real name, the include resolves beside the copy)
    [ -e "$dir/neximus.kdl" ] && mv "$dir/neximus.kdl" "$dir/.neximus.kdl.old-$$"
    mv "$dir/.neximus.kdl.new-$$" "$dir/neximus.kdl"
  else
    awk -v l="$line" '{ print } !done && /^binds[[:space:]]*\{/ { print l; done=1 }' "$cfg" > "$tmp"
  fi
  if niri validate -c "$tmp" >/dev/null 2>&1; then
    stamp=$(date +%Y%m%d-%H%M%S)
    cp -p "$cfg" "$cfg.bak-neximus-$stamp"
    cat "$tmp" > "$cfg"
    rm -f "$tmp" "$dir/.neximus.kdl.old-$$"
    printf '   niri: %s opens the command palette (config backup: %s)\n' "$key" "$cfg.bak-neximus-$stamp"
  else
    rm -f "$tmp"
    if [ "$mode" = include ]; then
      rm -f "$dir/neximus.kdl"
      [ -e "$dir/.neximus.kdl.old-$$" ] && mv "$dir/.neximus.kdl.old-$$" "$dir/neximus.kdl"
    fi
    warn "niri: the config did not validate with the bind; nothing changed. Add it yourself: $key { spawn \"$exe\" \"--palette\"; }"
  fi
}

# --- 1. the AppImage -------------------------------------------------------------------------------------------
if [ -z "$SRC" ]; then
  SRC="$(ls -t "$ROOT"/dist/neximus-*-x86_64.AppImage 2>/dev/null | head -1 || true)"
  [ -n "$SRC" ] || die "No AppImage in $ROOT/dist. Build one with scripts/build-appimage.sh, or give its path."
fi
SRC="$(readlink -f "$SRC")"
[ -f "$SRC" ] || die "Not found: $SRC"
[ "$SRC" != "$(readlink -f "$TARGET" 2>/dev/null || true)" ] || die "$SRC is already the installed file."
head -c 4 "$SRC" | grep -q $'\x7fELF' || die "$SRC is not an AppImage (no ELF header)."
[ -x "$SRC" ] || chmod +x "$SRC" 2>/dev/null || true
# a disk that keeps no file modes (NTFS, exFAT, some mounts: the project's dist/ on NTFS) leaves it not executable:
# it is read from a copy on the Linux file system instead (it could not be extracted, and nothing said why)
if [ ! -x "$SRC" ]; then
  SRC_COPY="$(mktemp -d "${TMPDIR:-/tmp}/neximus-src.XXXXXX")"
  cp "$SRC" "$SRC_COPY/neximus.AppImage"
  chmod +x "$SRC_COPY/neximus.AppImage"
  printf '   %s is on a disk without file modes: installing from a copy%s\n' "$SRC" ""
  SRC="$SRC_COPY/neximus.AppImage"
  trap 'rm -rf "$SRC_COPY"' EXIT
fi

# What an AppImage is, read from its files (it is never started for this: an old one would open a window):
# prints "<kind> <version> <quit>", kind native (0.3+) or electron (0.2.x), quit 1 when it knows `--quit`.
appimage_info() {
  local f="$1" d kind=unknown ver="" quit=0
  d="$(mktemp -d "${TMPDIR:-/tmp}/neximus-info.XXXXXX")"
  ( cd "$d" && timeout 60 "$f" --appimage-extract '*.desktop' >/dev/null 2>&1 && timeout 60 "$f" --appimage-extract 'usr/bin/neximus' >/dev/null 2>&1 ) || true
  if [ -f "$d/squashfs-root/usr/bin/neximus" ]; then
    kind=native
    grep -aqF 'no running Neximus to quit' "$d/squashfs-root/usr/bin/neximus" && quit=1
  elif ls "$d"/squashfs-root/*.desktop >/dev/null 2>&1; then
    kind=electron
  fi
  ver="$(sed -n 's/^X-AppImage-Version=//p' "$d"/squashfs-root/*.desktop 2>/dev/null | head -1)"
  [ -n "$ver" ] || ver="$(basename "$f" | sed -n 's/^neximus-\([0-9][^-]*\)-.*/\1/p')"
  rm -rf "$d"
  echo "$kind ${ver:-?} $quit"
}

read -r NEW_KIND NEW_VERSION NEW_QUIT < <(appimage_info "$SRC")
[ "$NEW_KIND" = native ] || die "$SRC is not a Neximus 0.3+ AppImage (found: $NEW_KIND)."
OLD_KIND=none OLD_VERSION=none OLD_QUIT=0
[ -f "$TARGET" ] && read -r OLD_KIND OLD_VERSION OLD_QUIT < <(appimage_info "$TARGET")
OLD_LABEL="$OLD_VERSION"; [ "$OLD_KIND" = electron ] && OLD_LABEL="$OLD_VERSION (Electron)"
step "Neximus $OLD_LABEL -> $NEW_VERSION"
printf '   from %s\n   to   %s\n' "$SRC" "$TARGET"

# --- 2. quit what runs -----------------------------------------------------------------------------------------
# The app processes (not the terminal daemon, the guard helper or a scheduled SQL job), new and old version.
app_pids() {
  local p cmd exe
  for p in /proc/[0-9]*; do
    p="${p#/proc/}"
    [ "$p" = "$$" ] && continue
    cmd="$( { tr '\0' ' ' <"/proc/$p/cmdline"; } 2>/dev/null || true)"
    [ -n "$cmd" ] || continue
    exe="$(readlink "/proc/$p/exe" 2>/dev/null || true)"
    case "$cmd" in *--pty-daemon*|*--guard-helper*|*--sql-job*|*install.sh*) continue ;; esac
    case "$exe" in
      */usr/bin/neximus|*/.mount_neximu*/neximus|*/.mount_Neximu*/neximus) echo "$p" ;;
      # the AppImage runtime of a running copy (its first word is the AppImage itself)
      *) case "${cmd%% *}" in *neximus*.AppImage) echo "$p" ;; esac ;;
    esac
  done
}
daemon_pids() {
  local p
  for p in /proc/[0-9]*; do
    p="${p#/proc/}"
    { tr '\0' ' ' <"/proc/$p/cmdline"; } 2>/dev/null | grep -q -- 'neximus.* --pty-daemon' && echo "$p"
  done
  return 0
}

# test hooks: list what would be quit, or leave running programs alone (installing into a scratch HOME)
if [ -n "${NEXIMUS_INSTALL_LIST:-}" ]; then echo "app: $(app_pids | tr '\n' ' ')"; echo "daemon: $(daemon_pids | tr '\n' ' ')"; exit 0; fi
WAS_RUNNING=0
PIDS=""
[ -n "${NEXIMUS_INSTALL_SKIP_PROCS:-}" ] || PIDS="$(app_pids | sort -u | tr '\n' ' ')"
if [ -n "${PIDS// /}" ]; then
  WAS_RUNNING=1
  step "Quitting the running Neximus (PID $PIDS)"
  if [ "$DRY" = 0 ]; then
    # the new version quits as its Quit button does; agents keep running in the daemon
    # (only an AppImage that knows --quit is asked: an older one would start a second window instead)
    if [ "$NEW_QUIT" = 1 ]; then timeout 10 "$SRC" --quit >/dev/null 2>&1 </dev/null || true
    elif [ "$OLD_QUIT" = 1 ]; then timeout 10 "$TARGET" --quit >/dev/null 2>&1 </dev/null || true; fi
    for _ in $(seq 1 20); do [ -z "$(app_pids)" ] && break; sleep 0.5; done
    # the old Electron app (or a new one that did not answer): SIGTERM, which closes it cleanly
    LEFT="$(app_pids | tr '\n' ' ')"
    if [ -n "${LEFT// /}" ]; then
      kill -TERM $LEFT 2>/dev/null || true
      for _ in $(seq 1 20); do [ -z "$(app_pids)" ] && break; sleep 0.5; done
    fi
    LEFT="$(app_pids | tr '\n' ' ')"
    [ -z "${LEFT// /}" ] || die "Neximus (PID $LEFT) did not quit. Close it yourself, then run this again."
  fi
fi
DAEMONS=""
[ -n "${NEXIMUS_INSTALL_SKIP_PROCS:-}" ] || DAEMONS="$(daemon_pids | tr '\n' ' ')"
if [ "$RESTART_DAEMON" = 1 ] && [ -n "${DAEMONS// /}" ]; then
  warn "Stopping the terminal daemon (PID $DAEMONS): every running agent stops."
  run kill -TERM $DAEMONS
elif [ -n "${DAEMONS// /}" ]; then
  printf '   the terminal daemon keeps running (PID %s): your agents stay alive\n' "$DAEMONS"
fi

# --- 3. back up the data ---------------------------------------------------------------------------------------
STAMP="$(date +%Y%m%d-%H%M%S)"
SNAP=""
if [ -d "$DATA" ]; then
  # a consistent snapshot first (the SQLite files are copied with .backup, so a write in progress cannot tear them)
  # on disk, not in /tmp (often RAM): the data can be hundreds of MB
  mkdir -p "${XDG_CACHE_HOME:-$HOME/.cache}"
  SNAP="$(mktemp -d "${XDG_CACHE_HOME:-$HOME/.cache}/neximus-install.XXXXXX")"
  trap 'rm -rf "$SNAP" ${SRC_COPY:+"$SRC_COPY"}' EXIT
  step "Taking a snapshot of $DATA ($(du -sh "$DATA" | cut -f1))"
  if [ "$DRY" = 0 ]; then
    mkdir -p "$SNAP/neximus"
    tar -C "$DATA" --exclude='*.db' --exclude='*.db-wal' --exclude='*.db-shm' -cf - . | tar -C "$SNAP/neximus" -xf -
    while IFS= read -r db; do
      rel="${db#"$DATA"/}"
      mkdir -p "$SNAP/neximus/$(dirname "$rel")"
      if command -v sqlite3 >/dev/null; then
        sqlite3 "$db" ".backup '$SNAP/neximus/$rel'" || cp "$db" "$SNAP/neximus/$rel"
      else
        cp "$db" "$SNAP/neximus/$rel"
        for x in -wal -shm; do [ -f "$db$x" ] && cp "$db$x" "$SNAP/neximus/$rel$x"; done
      fi
    done < <(find "$DATA" -name '*.db' -type f)
  fi
  if [ "$BACKUP" = 1 ]; then
    mkdir -p "$BACKUPS" 2>/dev/null || BACKUPS="$HOME/.local/share/neximus-backups"
    OUT="$BACKUPS/neximus-data-${OLD_VERSION%% *}-to-$NEW_VERSION-$STAMP.tar.zst"
    step "Backing up the data to $OUT"
    if [ "$DRY" = 0 ]; then
      mkdir -p "$BACKUPS"
      if command -v zstd >/dev/null; then
        tar -C "$SNAP" -cf - neximus | zstd -q -T0 -10 -o "$OUT"
      else
        OUT="${OUT%.zst}.gz"
        tar -C "$SNAP" -czf "$OUT" neximus
      fi
      printf '   %s\n' "$(du -h "$OUT" | cut -f1) written"
    fi
  else
    warn "No backup (--no-backup)."
  fi
else
  printf '   no data yet in %s: a first install\n' "$DATA"
fi

# --- 4. the new version reads the data -------------------------------------------------------------------------
if [ -n "$SNAP" ] && [ "$DRY" = 0 ]; then
  step "Checking that Neximus $NEW_VERSION reads the data (on a copy)"
  # on the snapshot itself (already in the backup, thrown away after): never on the real data
  CHECK="$SNAP/neximus"
  if out="$(NEXIMUS_DATA="$CHECK/state.json" timeout 60 "$SRC" --test 2>&1)" && grep -q "agents, ok" <<<"$out"; then
    printf '   %s\n' "$(grep -m1 'agents, ok' <<<"$out" | sed 's/^neximus: //')"
  else
    printf '%s\n' "$out" | tail -5 >&2
    die "The new version could not open the data. Nothing was replaced; your data is unchanged."
  fi
  sec="$(NEXIMUS_DATA="$CHECK/state.json" timeout 60 "$SRC" --check-secrets 2>&1 | grep -m1 '^secrets:' || true)"
  [ -n "$sec" ] && printf '   %s\n' "$sec"
  case "$sec" in *", 0 not"*|"") ;; *) warn "Some secrets did not open with the new version (see above). They are kept as they are." ;; esac
fi

# --- 5. replace the AppImage -----------------------------------------------------------------------------------
step "Installing $TARGET"
run mkdir -p "$BIN"
# written next to the target, then renamed over it: a copy still running keeps its old file
run cp "$SRC" "$TARGET.new"
run chmod 755 "$TARGET.new"
run mv -f "$TARGET.new" "$TARGET"
OLD_BAKS="$(ls "$BIN"/neximus*.AppImage.bak "$BIN"/neximus*.AppImage.old 2>/dev/null || true)"
if [ -n "$OLD_BAKS" ]; then
  step "Removing old copies"
  while IFS= read -r f; do printf '   %s (%s)\n' "$f" "$(du -h "$f" | cut -f1)"; run rm -f -- "$f"; done <<<"$OLD_BAKS"
fi

# --- 6. menu entry, icon, command ------------------------------------------------------------------------------
step "Menu entry, icon and the neximus command"
run mkdir -p "$APPS" "$ICONS"
if [ "$DRY" = 0 ]; then
  ICON_SRC="$ROOT/packaging/neximus.png"
  if [ ! -f "$ICON_SRC" ]; then
    # outside the project: take the icon from the AppImage itself
    (cd "$SNAP" 2>/dev/null || cd "$(mktemp -d)"; "$TARGET" --appimage-extract neximus.png >/dev/null 2>&1 && ICON_SRC="$PWD/squashfs-root/neximus.png"; cp -L "$ICON_SRC" "$ICONS/neximus.png" 2>/dev/null) || true
  else
    install -m 644 "$ICON_SRC" "$ICONS/neximus.png"
  fi
  cat >"$APPS/neximus.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Neximus Agent Coder
Comment=Dashboard for AI coding agents, servers and databases
Exec=$TARGET %U
Icon=neximus
Terminal=false
Categories=Development;
StartupWMClass=neximus
Actions=palette;

[Desktop Action palette]
Name=Command palette
Exec=$TARGET --palette
EOF
  chmod 644 "$APPS/neximus.desktop"
  ln -sfn neximus.AppImage "$BIN/neximus"
  command -v update-desktop-database >/dev/null && update-desktop-database -q "$APPS" 2>/dev/null || true
  command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q -t "${ICONS%/512x512/apps}" 2>/dev/null || true
fi
case ":$PATH:" in
  *":$BIN:"*) ;;
  *) warn "$BIN is not in PATH: add it to use the neximus command (fish: fish_add_path ~/.local/bin)." ;;
esac
# a global hotkey for the command palette: Wayland gives apps none, the desktop binds it
if [ -n "${HYPRLAND_INSTANCE_SIGNATURE:-}" ] && ! grep -rqs -- "neximus --palette" "$HOME/.config/hypr" 2>/dev/null; then
  printf '   global hotkey: add to your Hyprland config  %sbind = SUPER, N, exec, neximus --palette%s\n' "$c_dim" "$c_off"
fi
niri_hotkey

# --- 7. open it again ------------------------------------------------------------------------------------------
if [ "$LAUNCH" = 1 ] && [ "$DRY" = 0 ] && [ -z "${NEXIMUS_INSTALL_SKIP_PROCS:-}" ]; then
  if [ -n "${WAYLAND_DISPLAY:-}${DISPLAY:-}" ]; then
    step "Opening Neximus $NEW_VERSION"
    (cd "$HOME" && setsid "$TARGET" >/dev/null 2>&1 </dev/null &)
  else
    printf '   no desktop session here: open Neximus from the app menu\n'
  fi
fi
step "Done: Neximus $NEW_VERSION is installed."
[ -d "$HOME/.config/Neximus Agent Coder" ] && printf '   %sThe old Electron settings folder ~/.config/Neximus Agent Coder is no longer used (kept; delete it if you like).%s\n' "$c_dim" "$c_off"
exit 0
