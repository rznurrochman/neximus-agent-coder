#!/bin/sh
# Live test of the Proxy menu's core (WP-P1): builds the nxtest-proxy-p1 image when missing, starts it with its SSH
# port on 127.0.0.1, runs the #[ignore] test src/netops/live_tests.rs against it with test data folders, and removes
# the container. KEEP_IMAGE=0 also removes the image.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../.." && pwd)
T=${NX_P1_TEST_DIR:-$HOME/.cache/nx-ports/proxy-p1-test}
port=${NX_P1_SSH_PORT:-22461}
mkdir -p "$T/ssh" "$T/run" "$T/fakebin"
[ -f "$T/ssh/id_ed25519" ] || ssh-keygen -q -t ed25519 -N '' -f "$T/ssh/id_ed25519" -C nxtest
docker image inspect nxtest-proxy-p1 >/dev/null 2>&1 || docker build -t nxtest-proxy-p1 "$here"
docker rm -f nxtest-proxy-p1 >/dev/null 2>&1 || true
docker run -d --name nxtest-proxy-p1 -p "127.0.0.1:$port:22" nxtest-proxy-p1 >/dev/null
trap '[ "${KEEP_CONTAINER:-0}" = 1 ] || docker rm -f nxtest-proxy-p1 >/dev/null 2>&1 || true; [ "${KEEP_IMAGE:-1}" = 1 ] || docker rmi nxtest-proxy-p1 >/dev/null 2>&1 || true' EXIT
docker cp "$T/ssh/id_ed25519.pub" nxtest-proxy-p1:/root/.ssh/authorized_keys
docker exec nxtest-proxy-p1 sh -c 'chown root:root /root/.ssh/authorized_keys && chmod 600 /root/.ssh/authorized_keys'
sleep 2
# test data only, never the agent's own environment
rm -rf "$T/run" && mkdir -p "$T/run/home" "$T/run/config" "$T/run/data" "$T/run/cache" "$T/run/state" "$T/run/accounts" "$T/run/nxdata" /tmp/claude-$(id -u)/rt-pp1
chmod 700 /tmp/claude-$(id -u)/rt-pp1
printf '#!/bin/sh\necho "sudo: disabled in tests" >&2\nexit 1\n' > "$T/fakebin/sudo" && chmod +x "$T/fakebin/sudo"
unset APPIMAGE APPDIR NEXIMUS_BIN NEXIMUS_AGENT_ID NEXIMUS_AGENT_NAME NEXIMUS_AGENT_COLOR NEXIMUS_VAULT_SOCK NEXIMUS_VAULT_TOKEN NEXIMUS_GUARD_JOBS
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export NEXIMUS_DATA="$T/run/nxdata/state.json" NEXIMUS_ACCOUNTS_DIR="$T/run/accounts" HOME="$T/run/home"
export XDG_CONFIG_HOME="$T/run/config" XDG_DATA_HOME="$T/run/data" XDG_CACHE_HOME="$T/run/cache" XDG_STATE_HOME="$T/run/state" XDG_RUNTIME_DIR=/tmp/claude-$(id -u)/rt-pp1
export PATH="$T/fakebin:$PATH" NX_P1_SSH_PORT="$port" NX_P1_SSH_KEY="$T/ssh/id_ed25519"
cd "$repo"
# NX_P1_TEST_BIN: an already built test binary (cargo test --release --no-run prints its path)
if [ -n "${NX_P1_TEST_BIN:-}" ]; then
  "$NX_P1_TEST_BIN" netops::live_tests --ignored --nocapture --test-threads=1
else
  cargo test --release -j2 --bin neximus netops::live_tests -- --ignored --nocapture --test-threads=1
fi
