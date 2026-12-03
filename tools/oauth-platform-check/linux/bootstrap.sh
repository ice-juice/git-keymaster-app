#!/bin/sh
set -eu

# This script is invoked only in the dedicated, disposable Docker container.
export DEBIAN_FRONTEND=noninteractive
apt-get update
apt-get install -y --no-install-recommends \
    build-essential pkg-config libdbus-1-dev dbus gnome-keyring ca-certificates
useradd --create-home --uid 10001 oauthqa
install -d -m 700 -o oauthqa -g oauthqa /tmp/oauth-runtime /opt/oauth-cargo
: > /work/.gkm-oauth-qa
chown -R oauthqa:oauthqa /work
