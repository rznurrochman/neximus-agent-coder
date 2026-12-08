# The SSH test server of the Cloudflare Tunnel live test (scripts/test/proxy-tunnel.sh): sshd as PID 1, no systemd,
# a fake cloudflared and a fake docker. Nothing in it talks to Cloudflare.
FROM debian:12
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends openssh-server procps \
 && rm -rf /var/lib/apt/lists/* && mkdir -p /run/sshd /root/.ssh && chmod 700 /root/.ssh \
 && sed -i 's/^#\?PermitRootLogin.*/PermitRootLogin prohibit-password/' /etc/ssh/sshd_config
CMD ["/usr/sbin/sshd", "-D", "-e"]
