#!/bin/sh
# Runs INSIDE the nxtest-proxy-p2 container (see caddy-live.sh): the Caddy test server of WP-P2.
#  - caddy on "the host": /etc/caddy/Caddyfile with a few site blocks, run as a plain process (no systemd)
#  - a pretend caddy container "nxtest-caddy-box" answered by a fake docker: its /etc/caddyc and /data are folders of
#    this server (symlinks), as bind mounts would be; `docker exec` runs the command right here
set -eu
mkdir -p /srv/www/static /srv/caddyc/conf /srv/caddyc/data /var/lib/caddy
echo "static ok" > /srv/www/static/index.html
ln -sfn /srv/caddyc/conf /etc/caddyc
ln -sfn /srv/caddyc/data /data

cat > /usr/local/bin/docker <<'EOF'
#!/bin/sh
# fake docker for the tests: one pretend container, nxtest-caddy-box
case "${1:-}" in
ps) echo '{"ID":"c0ffee000001","Names":"nxtest-caddy-box","Image":"caddy:2","State":"running","Status":"Up 1 hour","Ports":"0.0.0.0:8080->80/tcp"}' ;;
inspect) cat <<'J'
[{"Id":"c0ffee000001","Name":"/nxtest-caddy-box","Config":{"Image":"caddy:2","Env":["XDG_DATA_HOME=/data","XDG_CONFIG_HOME=/config"],"Cmd":["caddy","run","--config","/etc/caddyc/Caddyfile","--adapter","caddyfile"]},"State":{"Status":"running","Running":true},"Mounts":[{"Type":"bind","Source":"/srv/caddyc/conf","Destination":"/etc/caddyc"},{"Type":"bind","Source":"/srv/caddyc/data","Destination":"/data"}]}]
J
;;
port) echo "80/tcp -> 0.0.0.0:8080" ;;
exec)
  shift
  while [ $# -gt 0 ]; do
    case "$1" in
      -i|-t|-it|-d) shift ;;
      -e|-u|-w) shift 2 ;;
      -*) shift ;;
      *) break ;;
    esac
  done
  shift
  exec "$@" ;;
*) echo "fake docker: $*" >&2; exit 1 ;;
esac
EOF
chmod 755 /usr/local/bin/docker

BOB=$(caddy hash-password --plaintext bobpw)
cat > /etc/caddy/Caddyfile <<EOF
# The test Caddyfile of WP-P2
{
	admin localhost:2019
	local_certs
	skip_install_trust
}

(common) {
	header X-Test yes
}

proxy.test {
	reverse_proxy 127.0.0.1:3000
}

old.test {
	redir https://new.test{uri} 301
}

static.test {
	root * /srv/www/static
	file_server
}

# a complex one: only as text
api.test {
	import common
	@v1 path /v1/*
	handle @v1 {
		reverse_proxy 127.0.0.1:4000
	}
	handle {
		respond "api" 200
	}
}

http://plain.test {
	basicauth {
		bob $BOB
	}
	reverse_proxy 127.0.0.1:8081
}

http://:8081 {
	respond "backend ok" 200
}
EOF

cat > /srv/caddyc/conf/Caddyfile <<'EOF'
{
	admin localhost:2020
	http_port 8080
	https_port 8443
	local_certs
	skip_install_trust
}

box.test {
	reverse_proxy 127.0.0.1:8081
}
EOF

HOME=/var/lib/caddy caddy start --config /etc/caddy/Caddyfile --adapter caddyfile >/var/log/caddy-host.log 2>&1
XDG_DATA_HOME=/data HOME=/root caddy start --config /etc/caddyc/Caddyfile --adapter caddyfile >/var/log/caddy-box.log 2>&1
# Caddy issues its local certificates in the background
for i in 1 2 3 4 5 6 7 8 9 10; do
  ls /var/lib/caddy/.local/share/caddy/certificates/local/proxy.test/proxy.test.crt /data/caddy/certificates/local/box.test/box.test.crt >/dev/null 2>&1 && break
  sleep 1
done
echo "fixture ready"
