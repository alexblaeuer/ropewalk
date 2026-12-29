#!/bin/sh
# Started by take.sh in the container.
# shellcheck disable=SC2086 # one argument for each host
python3 /scripts/servers.py /work/home/hostkey $HOSTS > /work/servers.log 2>&1 &
Xvfb :9 -screen 0 1500x1000x24 -nolisten tcp > /dev/null 2>&1 &
sleep 1
exec dbus-run-session --config-file=/scripts/bus.conf -- /app/ropewalk > /work/app.log 2>&1
