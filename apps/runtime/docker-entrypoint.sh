#!/bin/sh
set -eu

# Explicit arguments use the ordinary CLI, including custom configurations.
if [ "$#" -gt 0 ]; then
    exec framework-runtime "$@"
fi

if [ ! -e /data/runtime.local.json ]; then
    umask 077
    setup_dir=$(mktemp -d /data/.setup.XXXXXX)
    trap 'rm -rf "$setup_dir"' EXIT HUP INT TERM
    framework-runtime init --config "$setup_dir/runtime.local.json"
    jq '.listen = "0.0.0.0:7760" | .nats.url = "nats://nats:4222" | .nats.client_url = "nats://127.0.0.1:4222"' "$setup_dir/runtime.local.json" > "$setup_dir/container.json"
    mv "$setup_dir/container.json" /data/runtime.local.json
    rm -rf "$setup_dir"
    trap - EXIT HUP INT TERM
fi

if [ "${FRAMEWORK_CONFIGURE_ONLY:-0}" = 1 ]; then
    umask 077
    setup_dir=$(mktemp -d /data/.setup.XXXXXX)
    trap 'rm -rf "$setup_dir"' EXIT HUP INT TERM
    framework-runtime nats-config --config /data/runtime.local.json > "$setup_dir/local.conf"
    sed 's/listen: "127\.0\.0\.1:/listen: "0.0.0.0:/g' "$setup_dir/local.conf" > "$setup_dir/nats.conf"
    printf '\nhttp: "127.0.0.1:8222"\n' >> "$setup_dir/nats.conf"
    mv "$setup_dir/nats.conf" /broker/nats-server.conf
    rm -rf "$setup_dir"
    trap - EXIT HUP INT TERM
    exit 0
fi

exec framework-runtime serve --config /data/runtime.local.json
