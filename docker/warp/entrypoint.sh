#!/bin/sh
set -eu
umask 077
warp_config="${WARP_CONFIG:-/state/warp-config.json}"
if [ ! -s "$warp_config" ]; then
    /app/usque register -c "$warp_config.registering" -a -n "${WARP_DEVICE_NAME:-solver-wrapper}"
    mv "$warp_config.registering" "$warp_config"
fi
exec /app/usque l4-http-proxy -c "$warp_config" -b 0.0.0.0 -p 8080 -P "${WARP_CONNECT_PORT:-443}"
