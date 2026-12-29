#!/bin/sh
# Started by take.sh in the container: uses the app and takes the pictures.
set -eu
x() { xdotool "$@"; }
until_ok() { n=0; until eval "$1"; do n=$((n+1)); [ $n -gt 60 ] && { echo "gave up: $1"; import -window root /work/failed.png; exit 1; }; sleep .2; done; }
sessions() { until_ok "[ \$(grep -c 'session connected' /work/app.log) -ge $1 ]"; sleep .6; }
top() { x mousemove 141 300 click --repeat 15 --delay 10 4; sleep .4; }
dbl() { top; x mousemove $1 $2 click --repeat 2 --delay 80 1; }
until_ok "x search --onlyvisible --name Ropewalk >/dev/null 2>&1"; sleep 1.5
x mousemove 1305 884 click 1; sleep 1; x type sample-master-password; x key Return
until_ok "ls /work/home/.cache/ropewalk/inventory/*.json >/dev/null 2>&1"; sleep .8
x mousemove 141 213 click 1; sleep .8; dbl 141 213; sessions 1; dbl 115 429; sessions 2; dbl 135 309; sessions 3
x mousemove 385 82 click 1; sleep .5
top; x mousemove 141 237 click 1; sleep .5; x mousemove 130 844 click 1; sessions 4
top; x mousemove 141 261 click 1; sleep .5; x mousemove 130 844 click 1; sessions 5
x mousemove 998 28 click 1; sleep .6
x mousemove 1115 117 mousedown 1
for p in "1105 200" "1050 400" "960 600" "955 690" "950 700" "951 701"; do x mousemove $p; sleep .12; done
x mouseup 1; sleep .8
x mousemove 430 752 click 1; sleep .6; x mousemove 440 672; sleep .2; x click 1; sleep .8
x mousemove 800 810 click 1; sleep .4; x click 1; sleep .3
for c in "systemctl is-active nginx" "uptime -p" "tail -n 4 shop.log"; do x type --delay 10 "$c"; sleep .2; x key ctrl+Return; sleep .8; done
x type --delay 10 "df -h /"; x key Return; x type --delay 10 "free -m"
x mousemove 700 640; sleep 1.2
top; x mousemove 700 640; sleep 2.5; import -window root -crop 1352x892+4+4 +repage /work/main-window.png
x mousemove 1218 28 click 1; sleep .4; x mousemove 800 810 click 1; x mousemove 700 640; sleep 1.2
import -window root -crop 1352x892+4+4 +repage /work/main-window-dark.png

# The other windows, in light. They are closed with the mouse, because keys
# would make the outline of the focus visible.
window() { sleep .8; import -window root -crop "$2" +repage "/work/$1.png"; }
x mousemove 1218 28 click 1; sleep .5
top; x mousemove 141 141 click 1; sleep .6; x mousemove 121 843 click 1; sleep 1
x mousemove 330 268 click 1; x mousemove 700 640; window folder-settings 820x600+270+150
x mousemove 318 172 click 1; sleep .6
top; x mousemove 141 333 click 1; sleep .6; x mousemove 190 809 click 1; sleep 1
x mousemove 440 237 click 1; x mousemove 700 720; window settings-hierarchy 660x600+350+150
x mousemove 986 172 click 1; sleep .6
top; x mousemove 85 461 click 1; sleep .8; x mousemove 62 843 click 1; sleep 1
x mousemove 330 310 click 1; x mousemove 1000 640; window netbox-server 820x600+270+150
