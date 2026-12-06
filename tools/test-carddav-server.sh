#!/bin/sh
# Starts a throwaway Radicale CardDAV server for the engine's integration
# tests.
#
#   tools/test-carddav-server.sh         # listens on 127.0.0.1:35232
#   PIUMA_TEST_CARDDAV=127.0.0.1:35232 cargo test -p piuma-core --test carddav_server
#
# Users: alice, bob and carol, password "test". The tests make their own
# address books. Everything lives in a temporary folder deleted when the
# server stops (Ctrl+C).
# Needs Radicale 3 (GPL-3.0, a test tool only, never shipped): with
# RADICALE set to its command, or else it is installed with pip into the
# temporary folder (needs python3 with venv; network the first time).
set -eu
PORT="${PORT:-35232}"
DIR="$(mktemp -d)"
PID=""
# "|| true": with set -e a failed kill (the server already gone) would
# end the trap before the folder is removed.
trap 'if [ -n "$PID" ]; then kill "$PID" 2>/dev/null || true; fi; rm -rf "$DIR"' EXIT INT TERM
if [ -z "${RADICALE:-}" ]; then
  python3 -m venv "$DIR/venv"
  "$DIR/venv/bin/pip" install --quiet --disable-pip-version-check "radicale==3.5.10"
  RADICALE="$DIR/venv/bin/radicale"
fi
printf 'alice:test\nbob:test\ncarol:test\n' > "$DIR/users"
mkdir -p "$DIR/collections"
cat > "$DIR/config" <<CONF
[server]
hosts = 127.0.0.1:$PORT
[auth]
type = htpasswd
htpasswd_filename = $DIR/users
htpasswd_encryption = plain
[rights]
type = owner_only
[storage]
filesystem_folder = $DIR/collections
[logging]
level = warning
CONF
echo "Radicale on 127.0.0.1:$PORT, in $DIR"
"$RADICALE" --config "$DIR/config" &
PID=$!
wait "$PID"
