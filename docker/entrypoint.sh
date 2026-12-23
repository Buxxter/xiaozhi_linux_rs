#!/bin/sh
# Render the client config from the environment, then exec the client.
# The environment is the source of truth: nothing is baked into the image.
set -eu

TEMPLATE="${CONFIG_TEMPLATE:-/usr/share/xiaozhi/xiaozhi_config.template.json}"
CONFIG_DIR="${CONFIG_DIR:-/etc/xiaozhi}"
CONFIG="${CONFIG_DIR}/xiaozhi_config.json"

: "${XIAOZHI_WS_URL:?XIAOZHI_WS_URL is not set}"
: "${XIAOZHI_OTA_URL:?XIAOZHI_OTA_URL is not set}"
: "${DEVICE_ID:?DEVICE_ID is not set}"

mkdir -p "${CONFIG_DIR}"

export XIAOZHI_WS_URL XIAOZHI_OTA_URL DEVICE_ID
# Optional: marusia-d REST URL for state indication; empty disables it.
export MARUSIA_D_URL="${MARUSIA_D_URL:-}"

# A path is "mounted" when it is a mount point in mountinfo, field 5.
mounted() {
    awk -v p="$1" '$5 == p { found = 1 } END { exit !found }' /proc/self/mountinfo
}

render() {
    envsubst '${XIAOZHI_WS_URL} ${XIAOZHI_OTA_URL} ${DEVICE_ID} ${MARUSIA_D_URL}' \
        < "${TEMPLATE}" > "${CONFIG}.tmp"
    mv "${CONFIG}.tmp" "${CONFIG}"
    echo "entrypoint: rendered ${CONFIG} from ${TEMPLATE}"
}

# Mounted config, file or directory, is owned by the operator: never touch it.
# Anything else is our own state and follows the environment.
if mounted "${CONFIG}"; then
    echo "entrypoint: ${CONFIG} is mounted, keeping it"
elif mounted "${CONFIG_DIR}" && [ -f "${CONFIG}" ]; then
    echo "entrypoint: ${CONFIG} is in a mounted directory, keeping it"
else
    render
fi

exec xiaozhi_linux_rs --config "${CONFIG}" "$@"
