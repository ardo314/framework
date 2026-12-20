#!/bin/sh
set -eu

/usr/local/bin/docker-entrypoint.sh

# The host issues a credential to this deployment for imperative startup.
# It cannot activate or pause worlds. Existing credentials remain valid.
umask 077
config=/data/runtime.local.json
credential=/home/runtime/credential
world=${FRAMEWORK_PLUGIN_WORLD:-1}
token=
if [ -s "$credential" ]; then
    token=$(jq -r --rawfile current "$credential" --argjson world "$world" '[.credentials[] | select(.token == $current and .kind == "native" and .worlds == [$world] and (.capabilities | sort) == ["execute", "install-schema", "read", "write"])] | first | .token // empty' "$config")
fi
if [ -z "$token" ]; then
    token=$(od -An -N32 -tx1 /dev/urandom | tr -d ' \n')
    temporary=$(mktemp /data/.plugin-config.XXXXXX)
    trap 'rm -f "$temporary"' EXIT HUP INT TERM
    jq --arg token "$token" --argjson world "$world" '.credentials += [{token: $token, kind: "native", worlds: [$world], capabilities: ["read", "write", "install-schema", "execute"]}]' "$config" > "$temporary"
    mv "$temporary" "$config"
    trap - EXIT HUP INT TERM
fi
printf '%s' "$token" > "$credential.tmp"
mv "$credential.tmp" "$credential"
