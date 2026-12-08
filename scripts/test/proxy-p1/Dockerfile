# Test server of the Proxy menu's core (WP-P1): sshd as PID 1, nginx and OpenResty as plain processes, a fake
# `docker` describing pretend containers (an nginx box and an existing Nginx Proxy Manager) and a mock NPM API.
FROM debian:12
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
      openssh-server nginx python3 procps iproute2 curl ca-certificates gnupg \
 && rm -rf /var/lib/apt/lists/* && mkdir -p /run/sshd /root/.ssh && chmod 700 /root/.ssh \
 && sed -i 's/^#\?PermitRootLogin.*/PermitRootLogin prohibit-password/' /etc/ssh/sshd_config
# OpenResty from its official repository (a failed download leaves the image without it; the test then skips it)
RUN (curl -fsSL https://openresty.org/package/pubkey.gpg | gpg --dearmor -o /usr/share/keyrings/openresty.gpg \
  && echo "deb [signed-by=/usr/share/keyrings/openresty.gpg] http://openresty.org/package/debian bookworm openresty" > /etc/apt/sources.list.d/openresty.list \
  && apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends openresty \
  && rm -rf /var/lib/apt/lists/*) || echo "OPENRESTY NOT INSTALLED"
COPY fake-docker /usr/local/bin/docker
COPY box-nginx /opt/box/bin/nginx
COPY mock-npm.py /opt/mock-npm.py
COPY entry.sh /entry.sh
RUN chmod +x /usr/local/bin/docker /opt/box/bin/nginx /entry.sh
CMD ["/entry.sh"]
