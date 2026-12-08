#!/bin/sh
# Starts sshd as PID 1. The test fills /etc/caddy and starts caddy itself (through the fixture script).
ssh-keygen -A >/dev/null 2>&1
exec /usr/sbin/sshd -D -e
