#!/bin/sh
# The `nzbforgeget` command inside the container: `nzbforgeget start` runs the server, anything else is a
# console command (for example `podman exec nzbforgeget nzbforgeget create-user sonarr`).
set -eu

# Fewer heaps in the C library: by default it keeps up to eight per processor, each with freed memory.
export MALLOC_ARENA_MAX="${MALLOC_ARENA_MAX:-2}"
export MALLOC_TRIM_THRESHOLD_="${MALLOC_TRIM_THRESHOLD_:-131072}"

# The key that signs cookies: APP_KEY, or one made on the first start and kept with the data.
if [ -z "${APP_KEY:-}" ]; then
    keyfile="${APP_KEY_FILE:-/data/app.key}"
    if [ ! -s "$keyfile" ]; then
        key=$(/app/nzbforgeget key:generate --show)
        (umask 077 && printf '%s\n' "$key" > "$keyfile")
    fi
    APP_KEY=$(cat "$keyfile")
    export APP_KEY
fi

if [ "${1:-}" = start ]; then
    # Creates the tables and folders; on the very first start it also makes the admin user.
    /app/nzbforgeget db:init
    exec /app/nzbforgeget serve --host 0.0.0.0 --port "${PORT:-6789}"
fi
exec /app/nzbforgeget "$@"
