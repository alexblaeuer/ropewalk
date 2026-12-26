#!/bin/sh
# Builds target/deb/ropewalk_VERSION_ARCH.deb. Run it on Ubuntu 24.04, because
# the package needs at least the library versions of the system that built it.
set -eu
umask 022
cd "$(dirname "$0")/.."

ID=io.github.alexblaeuer.Ropewalk
OUT=target/deb
ROOT=$OUT/root
VERSION=$(sed -n '/^\[workspace.package\]/,/^\[dep/s/^version = "\(.*\)"/\1/p' Cargo.toml)
MAINTAINER=$(sed -n 's/^authors = \["\(.*\)"\]/\1/p' Cargo.toml)
WEBSITE=$(sed -n 's/^repository = "\(.*\)"/\1/p' Cargo.toml)
# A tilde sorts before the final release: 1.0.0~rc1 is older than 1.0.0.
DEB_VERSION=$(echo "$VERSION" | sed 's/-/~/')
ARCH=$(dpkg --print-architecture)

# No paths of this computer in the program.
CARGO=${CARGO_HOME:-$HOME/.cargo}
export RUSTFLAGS="--remap-path-prefix=$CARGO=/cargo --remap-path-prefix=$PWD=/ropewalk"
export CFLAGS="-ffile-prefix-map=$CARGO=/cargo -ffile-prefix-map=$PWD=/ropewalk"
cargo build --release --locked --target-dir "$OUT/build"

rm -rf "$ROOT"
mkdir -p "$ROOT/DEBIAN" "$ROOT/debian"
put() { install -D -m "$1" "$2" "$ROOT/$3"; }
put 755 "$OUT/build/release/ropewalk" usr/bin/ropewalk
put 644 "packaging/$ID.desktop" "usr/share/applications/$ID.desktop"
put 644 "packaging/$ID.metainfo.xml" "usr/share/metainfo/$ID.metainfo.xml"
put 644 "packaging/icons/$ID.svg" "usr/share/icons/hicolor/scalable/apps/$ID.svg"
put 644 "packaging/icons/$ID-symbolic.svg" "usr/share/icons/hicolor/symbolic/apps/$ID-symbolic.svg"
DOC=usr/share/doc/ropewalk
put 644 README.md "$DOC/README.md"
python3 packaging/licenses.py | gzip -9n > "$ROOT/$DOC/third-party-licenses.gz"
mkdir -p "$ROOT/usr/share/man/man1"
gzip -9nc packaging/ropewalk.1 > "$ROOT/usr/share/man/man1/ropewalk.1.gz"
RELEASED=$(sed -n "s/.*<release version=\"$VERSION\" date=\"\(.*\)\".*/\1/p" "packaging/$ID.metainfo.xml")
[ -n "$RELEASED" ] || { echo "version $VERSION is missing in $ID.metainfo.xml" >&2; exit 1; }
gzip -9n > "$ROOT/$DOC/changelog.gz" <<END
ropewalk ($DEB_VERSION) unstable; urgency=medium

  * Release $VERSION. See $WEBSITE

 -- $MAINTAINER  $(LC_ALL=C date -u -R -d "$RELEASED")
END
# The standard library of Rust is in the program too.
RUST_NOTICE=$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html
[ -f "$RUST_NOTICE" ] || { echo "$RUST_NOTICE is missing. Use a toolchain from rustup" >&2; exit 1; }
gzip -9nc "$RUST_NOTICE" > "$ROOT/$DOC/rust-standard-library.html.gz"
cat > "$ROOT/$DOC/copyright" <<END
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: Ropewalk
Source: $WEBSITE
Comment: The program contains Rust crates under other licences. They are listed
 in third-party-licenses.gz and rust-standard-library.html.gz in this folder.

Files: *
Copyright: 2026 Alex Bläuer
License: GPL-3.0-or-later
 This program is free software: you can redistribute it and/or modify it under
 the terms of the GNU General Public License as published by the Free Software
 Foundation, either version 3 of the License, or (at your option) any later
 version.
 .
 This program is distributed in the hope that it will be useful, but WITHOUT ANY
 WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A
 PARTICULAR PURPOSE. See the GNU General Public License for more details.
 .
 The full text is in /usr/share/common-licenses/GPL-3.
END

# The libraries that the program needs, with their lowest versions. That of VTE
# is raised to what we test with. Our icons are SVG files, which GTK can only
# show with librsvg2-common.
printf 'Source: ropewalk\n\nPackage: ropewalk\nArchitecture: any\n' > "$ROOT/debian/control"
DEPENDS=$(cd "$ROOT" && dpkg-shlibdeps -O usr/bin/ropewalk |
    sed -n 's/^shlibs:Depends=//p' | sed 's/\(libvte-2.91-gtk4-0\) ([^)]*)/\1 (>= 0.76)/')
rm -r "$ROOT/debian"
[ -n "$DEPENDS" ] || { echo "the needed libraries were not found" >&2; exit 1; }
cat > "$ROOT/DEBIAN/control" <<END
Package: ropewalk
Version: $DEB_VERSION
Architecture: $ARCH
Maintainer: $MAINTAINER
Installed-Size: $(du -sk "$ROOT/usr" | cut -f1)
Depends: $DEPENDS, adwaita-icon-theme, librsvg2-common
Section: net
Priority: optional
Homepage: $WEBSITE
Description: SSH session manager with tabs and split panes
 Ropewalk keeps SSH connections in a tree of folders and opens them in tabs and
 split panes. Settings are inherited from folders, and shared credentials are
 kept in an encrypted vault.
 .
 One command can be sent to many sessions. Sessions can be logged, go through
 jump hosts, and highlight chosen words. Devices can be read from NetBox.
END
# Without packages of earlier versions, so that only this one is published.
rm -f "$OUT"/ropewalk_*.deb
DEB=$OUT/ropewalk_${DEB_VERSION}_$ARCH.deb
dpkg-deb --root-owner-group --build "$ROOT" "$DEB"
echo "$DEB"
