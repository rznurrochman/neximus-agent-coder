#!/bin/sh
# Engines as plain processes (no systemd), then sshd as PID 1.
mkdir -p /srv/box/nginx/conf.d /srv/box/logs /var/www/box
ln -sfn /srv/box/nginx /etc/nginx-box
[ -f /srv/box/nginx/nginx.conf ] || cat > /srv/box/nginx/nginx.conf <<'CONF'
user www-data;
worker_processes 1;
pid /run/nginx-box.pid;
error_log /srv/box/logs/error.log;
events { worker_connections 64; }
http {
    include /etc/nginx/mime.types;
    access_log /srv/box/logs/access.log;
    include /etc/nginx-box/conf.d/*.conf;
}
CONF
[ -f /srv/box/nginx/conf.d/app.conf ] || cat > /srv/box/nginx/conf.d/app.conf <<'CONF'
# the box's own site
server {
    listen 8080;
    server_name box.example.test;
    location / {
        proxy_pass http://127.0.0.1:9000;
    }
}
CONF
# the pretend nginx container must not see OpenResty (the server finds it in /usr/local/openresty/bin)
rm -f /usr/bin/openresty
if [ -x /usr/local/openresty/bin/openresty ]; then
  sed -i 's/listen       80;/listen       8081;/' /usr/local/openresty/nginx/conf/nginx.conf
  /usr/local/openresty/bin/openresty
fi
nginx
/usr/sbin/nginx -c /etc/nginx-box/nginx.conf
python3 /opt/mock-npm.py >/var/log/mock-npm.log 2>&1 &
exec /usr/sbin/sshd -D -e
