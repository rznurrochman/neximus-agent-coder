#!/bin/sh
# Live test of the Caddy engine of the Proxy menu (WP-P2, src/netops/caddy.rs).
#
# Builds (once) the SSH test server image nxtest-proxy-p2 (Debian 12 + sshd as PID 1 + Debian's caddy), starts the
# container nxtest-proxy-p2 with only its SSH port published on 127.0.0.1, fills it with caddy-fixture.sh, and runs
# the ignored test netops::caddy::live_tests against it as a saved SSH server of the TEST data.
#
#   NX_TEST_ENV=/path/to/env.sh scripts/test/caddy-live.sh      (KEEP=1 keeps the container afterwards)
#
# The env script sets the test folders (NEXIMUS_DATA, HOME, XDG_*), a failing sudo, and unsets the agent variables.
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
. "${NX_TEST_ENV:?set NX_TEST_ENV to the test env script}"
IMG=nxtest-proxy-p2
NAME=nxtest-proxy-p2
docker image inspect "$IMG" >/dev/null 2>&1 || docker build -t "$IMG" "$HERE/caddy-image"
docker rm -f "$NAME" >/dev/null 2>&1 || true
KEY="$T/sshkey"
[ -f "$KEY" ] || ssh-keygen -q -t ed25519 -N '' -f "$KEY"
docker run -d --name "$NAME" -p 127.0.0.1::22 "$IMG" >/dev/null
cleanup() { [ "${KEEP:-}" = 1 ] || docker rm -f "$NAME" >/dev/null 2>&1 || true; }
trap cleanup EXIT
PORT=$(docker port "$NAME" 22/tcp | head -n1 | sed 's/.*://')
docker cp "$KEY.pub" "$NAME:/root/.ssh/authorized_keys"
docker exec "$NAME" sh -c 'chown root:root /root/.ssh/authorized_keys && chmod 600 /root/.ssh/authorized_keys'
docker cp "$HERE/caddy-fixture.sh" "$NAME:/fixture.sh"
docker exec "$NAME" sh /fixture.sh
cd "$ROOT"
NX_CADDY_PORT=$PORT NX_CADDY_KEY=$KEY cargo test --release -j2 --bin neximus netops::caddy::live_tests -- --ignored --nocapture --test-threads=1
