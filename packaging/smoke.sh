#!/bin/sh
# Starts the real app on a virtual display and checks that it shows a window and
# begins to connect. Never touches your desktop or files: home and runtime
# folder are temporary, and the private D-Bus cannot start services.
# Needs xvfb-run, dbus-run-session and python3.
# Usage: packaging/smoke.sh [path to the program]
set -eu
BIN=$(realpath "${1:-target/debug/ropewalk}")
OUT=$(mktemp -d)
trap 'rm -rf "$OUT"' EXIT
export BIN OUT HOME="$OUT/home" XDG_RUNTIME_DIR="$OUT/runtime"
export GSETTINGS_BACKEND=memory GDK_BACKEND=x11 GSK_RENDERER=cairo GTK_A11Y=none
unset WAYLAND_DISPLAY DBUS_SESSION_BUS_ADDRESS SSH_AUTH_SOCK
unset XDG_CONFIG_HOME XDG_DATA_HOME XDG_CACHE_HOME
mkdir -m 700 "$HOME" "$XDG_RUNTIME_DIR"
cat > "$OUT/bus.conf" <<END
<busconfig>
  <type>session</type>
  <listen>unix:tmpdir=$OUT</listen>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
END
cat > "$OUT/check.py" <<'END'
import os
import socket
import subprocess

server = socket.create_server(("127.0.0.1", 0))
server.settimeout(20)
port = server.getsockname()[1]
app = subprocess.Popen([os.environ["BIN"], f"nobody@127.0.0.1:{port}"])
try:
    # A session connects only once its terminal is on the screen.
    connection, _ = server.accept()
    connection.settimeout(10)
    connection.sendall(b"SSH-2.0-Smoke\r\n")
    greeting = connection.recv(100)
    assert greeting.startswith(b"SSH-2.0-"), greeting
    connection.close()
    # Time for the message about the lost connection.
    try:
        raise SystemExit(f"the app ended by itself: {app.wait(2)}")
    except subprocess.TimeoutExpired:
        pass
finally:
    app.kill()
END
fail() { echo "FAIL: $1"; cat "$OUT/log"; exit 1; }

"$BIN" --version | grep -q '^Ropewalk [0-9]' || { echo "FAIL: no version"; exit 1; }
timeout 60 dbus-run-session --config-file="$OUT/bus.conf" -- \
    xvfb-run -a python3 "$OUT/check.py" > "$OUT/log" 2>&1 || fail "the app did not start or connect"
if grep -E 'CRITICAL|WARNING|panicked' "$OUT/log"; then fail "there were problems"; fi
echo "smoke test passed"
