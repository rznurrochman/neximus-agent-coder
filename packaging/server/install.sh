#!/usr/bin/env bash
# Installs or updates the web version of Neximus Agent Coder on a Linux server, as a systemd service.
#
#   sudo bash install.sh [options]
#
# Options:
#   --user NAME            the account Neximus and its agents run as (default: neximus; made when missing)
#   --port N               the port it listens on, on 127.0.0.1 only (default: 4777)
#   --projects SPEC        the projects folders every agent's folder lives in, by name: "work=/srv/work;home=/srv/home",
#                          or one folder (named "projects"). Default /srv/neximus/projects; an update keeps the
#                          folders set before. Change them later in the web version (Settings > Projects folders):
#                          it moves their projects. They belong to the --user account (mode 750; root reads them too).
#   --tunnel-token TOKEN   connect a Cloudflare Tunnel made in the Cloudflare dashboard (Zero Trust > Networks >
#                          Tunnels > Create a tunnel > Cloudflared: the token of its install command), and give it the
#                          public hostname there: Service http://localhost:PORT
#   --password-file FILE   the admin password, read from FILE (otherwise asked when none is set yet)
#   --no-deps              do not install the packages it needs (libX11, git, ssh, tar, zstd, rsync, curl)
#   --uninstall            stop and remove the service and the program (the data and projects stay)
#   -h, --help
#
# Run it again with a newer package to update: the program is replaced, the service restarted, the data kept. The
# agents keep running through an update (they live in Neximus's terminal process, which the restart leaves alone).
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
RUN_AS=neximus
PORT=4777
PROJECTS=""
PROJECTS_GIVEN=0
TOKEN=""
PASSWORD_FILE=""
DEPS=1
UNINSTALL=0
PREFIX=/opt/neximus
UNIT=/etc/systemd/system/neximus.service

say() { printf '==> %s\n' "$*"; }
warn() { printf '!   %s\n' "$*" >&2; }
die() { printf 'x   %s\n' "$*" >&2; exit 1; }

while [ $# -gt 0 ]; do
  case "$1" in
    --user) shift; RUN_AS="${1:-}" ;;
    --port) shift; PORT="${1:-}" ;;
    --projects) shift; PROJECTS="${1:-}"; PROJECTS_GIVEN=1 ;;
    --tunnel-token) shift; TOKEN="${1:-}" ;;
    --password-file) shift; PASSWORD_FILE="${1:-}" ;;
    --no-deps) DEPS=0 ;;
    --uninstall) UNINSTALL=1 ;;
    -h|--help) sed -n '2,/^set -e/p' "$0" | grep '^#' | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) die "Unknown option: $1 (see --help)" ;;
  esac
  shift
done

[ "$(id -u)" = 0 ] || die "Run it as root: sudo bash $0 $*"
command -v systemctl >/dev/null 2>&1 || die "systemd is needed (systemctl was not found)."
[[ "$RUN_AS" =~ ^[a-z_][a-z0-9_-]{0,31}$ ]] || die "Not a user name: $RUN_AS"
[[ "$PORT" =~ ^[0-9]+$ ]] && [ "$PORT" -ge 1 ] && [ "$PORT" -le 65535 ] || die "Not a port: $PORT"
# an update keeps the folders of the installed service
if [ -z "$PROJECTS" ] && [ -f "$UNIT" ]; then
  PROJECTS="$(sed -n 's/^Environment="\{0,1\}NEXIMUS_PROJECTS=\([^"]*\)"\{0,1\}$/\1/p' "$UNIT" | head -1)"
fi
[ -n "$PROJECTS" ] || PROJECTS=/srv/neximus/projects
# "name=/path;name2=/path2" (or one /path) into "name path" lines
project_dirs() {
  local part name path
  IFS=';' read -ra parts <<< "$PROJECTS"
  for part in "${parts[@]}"; do
    part="$(echo "$part" | xargs)"
    [ -n "$part" ] || continue
    if [[ "$part" == *=* ]]; then name="${part%%=*}"; path="${part#*=}"; else name=projects; path="$part"; fi
    name="$(echo "$name" | xargs)"; path="$(echo "$path" | xargs)"
    [[ "$name" =~ ^[A-Za-z0-9_-]{1,40}$ ]] || die "--projects: \"$name\" is not a name (letters, digits, - and _)"
    case "$path" in /*) ;; *) die "--projects: $path must be an absolute path" ;; esac
    case "/$path/" in */../*|*/./*) die "--projects: no . or .. in $path" ;; esac
    echo "$name ${path%/}"
  done
}
project_dirs >/dev/null

if [ "$UNINSTALL" = 1 ]; then
  say "Stopping and removing the service"
  systemctl disable --now neximus.service 2>/dev/null || true
  rm -f "$UNIT" /usr/local/bin/neximus
  systemctl daemon-reload
  rm -rf "$PREFIX"
  say "Removed. The data (~$RUN_AS/.local/share/neximus) and the projects folders stay; a Cloudflare Tunnel stays installed (cloudflared service uninstall)."
  exit 0
fi

[ -x "$HERE/bin/neximus" ] && [ -d "$HERE/share/neximus/web" ] || die "Run this script from the unpacked package (bin/neximus and share/neximus/ next to it)."
VERSION="$(cat "$HERE/VERSION" 2>/dev/null || echo '?')"

# ---------- packages ----------
if [ "$DEPS" = 1 ]; then
  say "Installing the packages Neximus needs"
  if command -v apt-get >/dev/null 2>&1; then
    DEBIAN_FRONTEND=noninteractive apt-get update -qq
    DEBIAN_FRONTEND=noninteractive apt-get install -y -qq libx11-6 git openssh-client tar zstd rsync curl ca-certificates sudo >/dev/null
  elif command -v dnf >/dev/null 2>&1; then
    dnf install -y -q libX11 git openssh-clients tar zstd rsync curl ca-certificates sudo >/dev/null
  elif command -v pacman >/dev/null 2>&1; then
    pacman -Sy --needed --noconfirm libx11 git openssh tar zstd rsync curl ca-certificates sudo >/dev/null
  elif command -v zypper >/dev/null 2>&1; then
    zypper -q install -y libX11-6 git openssh tar zstd rsync curl ca-certificates sudo >/dev/null
  else
    warn "No apt, dnf, pacman or zypper: install libX11, git, ssh, tar, zstd, rsync and curl yourself."
  fi
fi

# ---------- the account ----------
if ! id "$RUN_AS" >/dev/null 2>&1; then
  say "Making the account $RUN_AS (its agents' logins and Neximus's data live in its home)"
  useradd --create-home --shell /bin/bash "$RUN_AS"
fi
HOME_DIR="$(getent passwd "$RUN_AS" | cut -d: -f6)"
[ -d "$HOME_DIR" ] || die "The home of $RUN_AS ($HOME_DIR) does not exist."
GROUP="$(id -gn "$RUN_AS")"

# each projects folder belongs to the account (750: other users cannot read it; root can)
while read -r name path; do
  if [ -d "$path" ]; then
    say "Projects folder $name: $path (there already)"
    runuser -u "$RUN_AS" -- test -w "$path" || warn "$RUN_AS cannot write in $path: chown $RUN_AS:$GROUP $path"
  else
    say "Projects folder $name: $path (made)"
    install -d -o "$RUN_AS" -g "$GROUP" -m 750 "$path"
  fi
done < <(project_dirs)

# ---------- the program (replaced whole, the old one kept until the new one is in place) ----------
say "Installing Neximus $VERSION in $PREFIX"
rm -rf "$PREFIX.new"
mkdir -p "$PREFIX.new"
cp -r "$HERE/bin" "$HERE/share" "$PREFIX.new/"
cp "$HERE/VERSION" "$PREFIX.new/" 2>/dev/null || true
chown -R root:root "$PREFIX.new"
chmod -R u=rwX,go=rX "$PREFIX.new"
rm -rf "$PREFIX.old"
[ -d "$PREFIX" ] && mv "$PREFIX" "$PREFIX.old"
mv "$PREFIX.new" "$PREFIX"
rm -rf "$PREFIX.old"
ln -sf "$PREFIX/bin/neximus" /usr/local/bin/neximus

# ---------- the service ----------
say "Writing the service ($UNIT)"
cat > "$UNIT" <<UNIT
[Unit]
Description=Neximus Agent Coder (web version)
After=network-online.target
Wants=network-online.target

[Service]
User=$RUN_AS
Group=$GROUP
WorkingDirectory=$HOME_DIR
Environment=HOME=$HOME_DIR
Environment=NEXIMUS_BIND=127.0.0.1
Environment=NEXIMUS_PORT=$PORT
Environment="NEXIMUS_PROJECTS=$PROJECTS"
# the terminal process of the agents and its socket
RuntimeDirectory=neximus
RuntimeDirectoryPreserve=yes
Environment=XDG_RUNTIME_DIR=/run/neximus
ExecStart=$PREFIX/bin/neximus --serve
Restart=on-failure
RestartSec=3
# a restart (an update) stops Neximus itself, not the agents it started: they keep running and are adopted again
KillMode=process
LimitNOFILE=65536

[Install]
WantedBy=multi-user.target
UNIT
systemctl daemon-reload

# ---------- the admin password ----------
AUTH="$HOME_DIR/.local/share/neximus/web-auth.json"
set_password() {
  runuser -u "$RUN_AS" -- env HOME="$HOME_DIR" "$PREFIX/bin/neximus" --set-password "$@"
}
if [ -n "$PASSWORD_FILE" ]; then
  [ -r "$PASSWORD_FILE" ] || die "Cannot read $PASSWORD_FILE"
  say "Setting the admin password from $PASSWORD_FILE"
  set_password < "$PASSWORD_FILE"
elif [ ! -f "$AUTH" ]; then
  say "Choose the admin password of the web version (at least 8 characters)"
  if [ -t 0 ]; then
    set_password
  else
    warn "No terminal to ask in: set it later with  sudo -u $RUN_AS neximus --set-password"
  fi
fi

# folders given on an update are set (the web version's Settings is where folders with agents in them move)
if [ "$PROJECTS_GIVEN" = 1 ]; then
  runuser -u "$RUN_AS" -- env HOME="$HOME_DIR" "$PREFIX/bin/neximus" --projects "$PROJECTS" || warn "The projects folders were not changed (see above)."
fi

if systemctl is-active --quiet neximus.service; then
  say "Restarting Neximus (the agents keep running)"
  systemctl restart neximus.service
else
  say "Starting Neximus"
  systemctl enable --now neximus.service
fi

# ---------- Cloudflare Tunnel ----------
if [ -n "$TOKEN" ]; then
  if ! command -v cloudflared >/dev/null 2>&1; then
    say "Installing cloudflared"
    case "$(uname -m)" in
      x86_64|amd64) ARCH=amd64 ;;
      aarch64|arm64) ARCH=arm64 ;;
      armv7l) ARCH=arm ;;
      *) die "No cloudflared for $(uname -m): install it yourself, then run: cloudflared service install TOKEN" ;;
    esac
    curl -fsSL -o /usr/local/bin/cloudflared.new "https://github.com/cloudflare/cloudflared/releases/latest/download/cloudflared-linux-$ARCH"
    chmod 755 /usr/local/bin/cloudflared.new
    mv -f /usr/local/bin/cloudflared.new /usr/local/bin/cloudflared
  fi
  if systemctl list-unit-files cloudflared.service >/dev/null 2>&1 && systemctl is-enabled --quiet cloudflared.service 2>/dev/null; then
    warn "A cloudflared service runs already: left as it is. To use the new token: cloudflared service uninstall, then run this again."
  else
    say "Connecting the Cloudflare Tunnel"
    cloudflared service install "$TOKEN"
  fi
fi

# ---------- check ----------
code=""
for _ in $(seq 1 30); do
  code="$(curl -s -o /dev/null -w '%{http_code}' "http://127.0.0.1:$PORT/login" || true)"
  [ "$code" = 200 ] && break
  sleep 1
done
if [ "$code" = 200 ]; then
  say "Neximus $VERSION runs: http://127.0.0.1:$PORT (on this server)"
else
  warn "Neximus does not answer on port $PORT yet: journalctl -u neximus -n 50"
fi
cat <<DONE

Next:
  - In the Cloudflare dashboard, give the tunnel a public hostname (e.g. neximus.example.com) with the service
    http://localhost:$PORT, and open it in the browser.
  - Agents' folders go in the projects folders ($PROJECTS); change them in Settings > Projects folders.
    Log the agent CLIs in once from the web version (Accounts).
  - Logs: journalctl -u neximus -f      Password: sudo -u $RUN_AS neximus --set-password
  - Update: unpack a newer package and run its install.sh the same way.
DONE
