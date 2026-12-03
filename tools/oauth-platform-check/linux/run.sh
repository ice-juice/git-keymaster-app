#!/bin/sh
set -eu

test "$(id -u)" = 10001
test "${XDG_RUNTIME_DIR:-}" = /tmp/oauth-runtime
test -f /work/.gkm-oauth-qa

# A disposable keyring owned by this container user. This is a synthetic test
# password; it never unlocks a host user's keyring.
printf '%s\n' 'git-keymaster-synthetic-keyring-password' |
    gnome-keyring-daemon --unlock --components=secrets

rustc --version
gnome-keyring-daemon --version
cargo test --locked --offline --manifest-path tools/oauth-platform-check/Cargo.toml \
    secure_store::tests::native_store_roundtrip_search_delete -- \
    --ignored --exact

export GKM_OAUTH_TEST_NAMESPACE="$(cat /proc/sys/kernel/random/uuid)"
export GKM_OAUTH_TEST_KEY="$(cat /proc/sys/kernel/random/uuid)"
GKM_OAUTH_TEST_PHASE=write cargo test --locked --offline \
    --manifest-path tools/oauth-platform-check/Cargo.toml \
    linux_tests::native_store_persistence_phase -- --ignored --exact

collection="$(dbus-send --session --print-reply --dest=org.freedesktop.secrets \
    /org/freedesktop/secrets org.freedesktop.Secret.Service.ReadAlias \
    string:default | awk -F '"' '/object path/ {print $2; exit}')"
case "$collection" in
    /org/freedesktop/secrets/collection/*) ;;
    *) exit 1 ;;
esac
dbus-send --session --print-reply --dest=org.freedesktop.secrets \
    /org/freedesktop/secrets org.freedesktop.Secret.Service.Lock \
    "array:objpath:$collection" >/dev/null
locked="$(dbus-send --session --print-reply --dest=org.freedesktop.secrets \
    "$collection" org.freedesktop.DBus.Properties.Get \
    string:org.freedesktop.Secret.Collection string:Locked)"
case "$locked" in *'boolean true'*) ;; *) exit 1 ;; esac
printf 'Credential collection is locked; checking safe failure.\n'
GKM_OAUTH_TEST_PHASE=locked timeout 15s cargo test --locked --offline \
    --manifest-path tools/oauth-platform-check/Cargo.toml \
    linux_tests::native_store_persistence_phase -- --ignored --exact

before="$(dbus-send --session --print-reply --dest=org.freedesktop.DBus \
    /org/freedesktop/DBus org.freedesktop.DBus.GetConnectionUnixProcessID \
    string:org.freedesktop.secrets | awk '/uint32/ {print $2}')"
printf '%s\n' 'git-keymaster-synthetic-keyring-password' |
    gnome-keyring-daemon --replace --unlock --components=secrets
# --unlock may leave the replacement daemon waiting for service activation.
# Wait for D-Bus to activate the secrets service before querying its new PID.
dbus-send --session --print-reply --dest=org.freedesktop.DBus \
    /org/freedesktop/DBus org.freedesktop.DBus.StartServiceByName \
    string:org.freedesktop.secrets uint32:0 >/dev/null
after="$(dbus-send --session --print-reply --dest=org.freedesktop.DBus \
    /org/freedesktop/DBus org.freedesktop.DBus.GetConnectionUnixProcessID \
    string:org.freedesktop.secrets | awk '/uint32/ {print $2}')"
test -n "$before"
test -n "$after"
test "$before" != "$after"
printf 'Credential service restarted: process %s -> %s\n' "$before" "$after"

GKM_OAUTH_TEST_PHASE=read-delete cargo test --locked --offline \
    --manifest-path tools/oauth-platform-check/Cargo.toml \
    linux_tests::native_store_persistence_phase -- --ignored --exact

DBUS_SESSION_BUS_ADDRESS=unix:path=/tmp/gkm-oauth-no-such-bus \
    GKM_OAUTH_TEST_PHASE=unavailable cargo test --locked --offline \
    --manifest-path tools/oauth-platform-check/Cargo.toml \
    linux_tests::native_store_persistence_phase -- --ignored --exact
