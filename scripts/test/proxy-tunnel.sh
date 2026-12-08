#!/bin/sh
# The live test of the Proxy menu's Cloudflare Tunnel (src/netops/tunnel.rs, test `live_ssh_container`): an SSH test
# container (sshd as PID 1, no systemd) with a fake cloudflared, a fake docker and a fake curl. Cloudflare itself is
# the mock of the test; nothing here talks to it. Needs the test environment (NEXIMUS_* data in a test folder, the
# agent variables unset, a failing sudo first on PATH) and Docker; removes its container at the end.
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
NAME=nxtest-proxy-p3
PORT=${NX_P3_SSH_PORT:-22813}
KEYDIR=$(mktemp -d)
trap 'docker rm -f "$NAME" >/dev/null 2>&1 || true; rm -rf "$KEYDIR"' EXIT
docker image inspect "$NAME" >/dev/null 2>&1 || docker build -t "$NAME" "$HERE/proxy-tunnel"
ssh-keygen -q -t ed25519 -N '' -f "$KEYDIR/key"
docker rm -f "$NAME" >/dev/null 2>&1 || true
docker run -d --init --name "$NAME" -p "127.0.0.1:$PORT:22" -v "$HERE/proxy-tunnel/fake:/opt/fake-src:ro" "$NAME" >/dev/null
docker exec "$NAME" sh -c "cp -r /opt/fake-src /opt/fake && install -m 600 /dev/null /root/.ssh/authorized_keys"
docker exec -i "$NAME" sh -c 'cat > /root/.ssh/authorized_keys' < "$KEYDIR/key.pub"
docker exec "$NAME" sh /opt/fake/setup.sh
i=0; until ssh-keyscan -p "$PORT" 127.0.0.1 >/dev/null 2>&1 || [ $i -gt 20 ]; do sleep 1; i=$((i+1)); done
cd "$HERE/../.."
NX_P3_SSH_PORT=$PORT NX_P3_SSH_KEY="$KEYDIR/key" cargo test --release -j2 --bin neximus -- --ignored tunnel::tests::live_ssh_container --nocapture
