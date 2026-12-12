#!/bin/sh
# Render the client config from the environment, then exec the client.
# The environment is the source of truth: nothing is baked into the image.
set -eu

TEMPLATE="${CONFIG_TEMPLATE:-/etc/xiaozhi/xiaozhi_config.template.json}"
CONFIG_DIR="${CONFIG_DIR:-/data}"
CONFIG="${CONFIG_DIR}/xiaozhi_config.json"

: "${SRV_HOST:?SRV_HOST is not set}"
: "${DEVICE_ID:?DEVICE_ID is not set}"
: "${SRV_WS_PORT:=8989}"

mkdir -p "${CONFIG_DIR}"

# Stable Client-Id: keep the generated UUID in the state volume so a restart
# does not present a new client to the server.
if [ -z "${CLIENT_ID:-}" ]; then
    if [ -s "${CONFIG_DIR}/client_id" ]; then
        CLIENT_ID="$(cat "${CONFIG_DIR}/client_id")"
    else
        CLIENT_ID="$(cat /proc/sys/kernel/random/uuid)"
        printf '%s\n' "${CLIENT_ID}" > "${CONFIG_DIR}/client_id"
    fi
fi

export SRV_HOST SRV_WS_PORT DEVICE_ID CLIENT_ID

if [ ! -f "${CONFIG}" ] || [ "${RECREATE_CONFIG:-0}" = "1" ]; then
    envsubst '${SRV_HOST} ${SRV_WS_PORT} ${DEVICE_ID} ${CLIENT_ID}' \
        < "${TEMPLATE}" > "${CONFIG}"
    echo "entrypoint: rendered ${CONFIG} from ${TEMPLATE}"
else
    echo "entrypoint: keeping ${CONFIG} (set RECREATE_CONFIG=1 to re-render)"
fi

exec xiaozhi_linux_rs "$@"
