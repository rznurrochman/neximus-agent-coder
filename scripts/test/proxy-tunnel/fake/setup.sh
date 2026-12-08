#!/bin/sh
# Runs inside the test container once: the fakes, the pretend tunnel files, the fake cloudflared package, and a
# cloudflared started by hand.
set -e
install -m 755 /opt/fake/cloudflared /usr/local/bin/cloudflared
install -m 755 /opt/fake/docker /usr/local/bin/docker
install -m 755 /opt/fake/curl /usr/local/bin/curl
mkdir -p /etc/cloudflared /srv/cfd /opt/fake/deb/DEBIAN /opt/fake/deb/usr/bin
cp /opt/fake/config.yml /etc/cloudflared/config.yml
echo '{"AccountTag":"acc1","TunnelSecret":"c2VjcmV0","TunnelID":"6ff42ae2-765d-4adf-8112-31c55c1551ef"}' > /etc/cloudflared/6ff42ae2-765d-4adf-8112-31c55c1551ef.json
chmod 600 /etc/cloudflared/*.json
ln -sfn /srv/cfd /etc/cfd
printf 'tunnel: 6ff42ae2-765d-4adf-8112-31c55c1551ef\ncredentials-file: /etc/cfd/6ff42ae2-765d-4adf-8112-31c55c1551ef.json\ningress:\n  - service: http_status:404\n' > /srv/cfd/config.yml
cp /etc/cloudflared/6ff42ae2-765d-4adf-8112-31c55c1551ef.json /srv/cfd/
cp /opt/fake/cloudflared /opt/fake/deb/usr/bin/cloudflared
printf 'Package: cloudflared\nVersion: 2026.11.0\nArchitecture: all\nMaintainer: Test <test@example.invalid>\nDescription: fake cloudflared\n' > /opt/fake/deb/DEBIAN/control
dpkg-deb --build /opt/fake/deb /opt/fake/cloudflared.deb >/dev/null
cd /root && nohup /usr/local/bin/cloudflared tunnel --config /etc/cloudflared/config.yml run </dev/null >/dev/null 2>&1 &
echo ready
