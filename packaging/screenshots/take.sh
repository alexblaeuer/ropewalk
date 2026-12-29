#!/bin/sh
# Takes the pictures in screenshots/ of the real app, with invented data only.
# The app runs in a container without network and never sees your own files.
# Needs Docker and, on Ubuntu 24.04, the packages to build Ropewalk, xvfb, dbus,
# xdotool, imagemagick, fonts-inter and python3-paramiko.
# Usage: packaging/screenshots/take.sh
set -eu
cd "$(dirname "$0")/../.."
cargo build -p ropewalk
cargo build -p ropewalk-core --example sample_vault
WORK=$(mktemp -d)
NAME=ropewalk-screenshots-$$
trap 'docker rm -f "$NAME" > /dev/null 2>&1 || true; rm -rf "$WORK"' EXIT
mkdir -m 700 "$WORK/home"
python3 packaging/screenshots/sample.py "$WORK/home" target/debug/examples/sample_vault
HOSTS="web-01 web-02 web-03 db-01 db-02 backup-01 build-box"
set -- --add-host netbox.example.net:127.0.0.1
at=10
for host in $HOSTS; do
    set -- "$@" --add-host "$host.example.net:127.0.0.$at"
    at=$((at + 1))
done
# The libraries, tools and fonts come from this computer, read-only.
docker run -d --name "$NAME" --network none --user "$(id -u):$(id -g)" "$@" \
    -e HOME=/work/home -e HOSTS="$HOSTS" -e DISPLAY=:9 -e XDG_RUNTIME_DIR=/tmp \
    -e GDK_BACKEND=x11 -e GSK_RENDERER=cairo -e GTK_A11Y=none -e GSETTINGS_BACKEND=memory \
    -e LANG=C.UTF-8 -e TZ=Europe/Zurich \
    -v /usr:/usr:ro -v /etc/fonts:/etc/fonts:ro -v /etc/alternatives:/etc/alternatives:ro \
    -v /etc/ssl/certs:/etc/ssl/certs:ro -v /etc/ImageMagick-6:/etc/ImageMagick-6:ro \
    -v "$PWD/target/debug/ropewalk:/app/ropewalk:ro" \
    -v "$PWD/packaging/screenshots:/scripts:ro" -v "$WORK:/work" \
    ubuntu:24.04 sleep 600 > /dev/null
docker exec -d "$NAME" sh /scripts/start.sh
docker exec "$NAME" sh /scripts/scene.sh || { cat "$WORK/app.log"; exit 1; }
for picture in "$WORK"/*.png; do
    name=$(basename "$picture")
    case $name in
        main-window*) ;;
        *) # These windows have round corners.
            size=$(identify -format '%w,%h' "$picture")
            convert "$picture" \( +clone -alpha transparent -fill white \
                -draw "roundrectangle 0,0 $size 15,15" \) \
                -compose DstIn -composite "$picture" ;;
    esac
    # A few colors are enough, and nothing about this computer is kept.
    convert "$picture" -strip -colors 256 "screenshots/$name"
done
