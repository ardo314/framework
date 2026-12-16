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
    jq '.listen = "0.0.0.0:7760"' "$setup_dir/runtime.local.json" > "$setup_dir/container.json"
    mv "$setup_dir/container.json" /data/runtime.local.json
    rm -rf "$setup_dir"
    trap - EXIT HUP INT TERM
fi

exec framework-runtime serve --config /data/runtime.local.json
