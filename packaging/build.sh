#!/bin/sh
# SPDX-FileCopyrightText: 2026 darshan64-bit
# SPDX-License-Identifier: MIT

# Builds the Debian package from a finished program:  packaging/build.sh PROGRAM ARCHITECTURE
# The architecture is arm64, armhf or amd64. Needs only dpkg-deb. The result is dist/glint-ARCHITECTURE.deb.
set -eu
program=${1:?"Which program?"}
architecture=${2:?"Which architecture? arm64, armhf or amd64"}

cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)

root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
chmod 755 "$root"

install -D -m 755 "$program" "$root/usr/bin/glint"
install -D -m 644 packaging/glint.service "$root/usr/lib/systemd/system/glint.service"
install -D -m 644 packaging/settings "$root/usr/share/glint/settings"
install -D -m 644 README.md "$root/usr/share/doc/glint/README.md"
install -D -m 644 LICENSE "$root/usr/share/doc/glint/copyright"

mkdir "$root/DEBIAN"
for name in preinst postinst prerm postrm; do
    install -m 755 "packaging/$name" "$root/DEBIAN/$name"
done
cat > "$root/DEBIAN/control" <<CONTROL
Package: glint
Version: $version
Architecture: $architecture
Maintainer: darshan64-bit <371379300+darshan64-bit@users.noreply.github.com>
Section: hamradio
Priority: optional
Depends: rtl-sdr
Installed-Size: $(du -sk "$root/usr" | cut -f1)
Homepage: https://github.com/darshan64-bit/glint
Description: Decoder for ADS-B and Mode S on 1090 MHz
 Turns the signals of aircraft from an RTL-SDR stick into files for maps, and
 into Beast, AVR and BaseStation for feeders and other programs. It is made for
 small computers and weak signals, and needs less than 5 MB of memory.
CONTROL

mkdir -p dist
dpkg-deb --root-owner-group -Zxz --build "$root" "dist/glint-$architecture.deb"
