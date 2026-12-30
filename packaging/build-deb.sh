#!/bin/sh
# Crea il pacchetto crogiolo_<versione>_<arch>.deb nella cartella principale.
#
# Il pacchetto funziona sulla distro dove lo compili e su quelle più recenti.
# Per un .deb che vada su Debian 12 e successive (Ubuntu 24.04, Mint 22, MX 23…)
# usa packaging/build-deb-debian12.sh, che esegue questo script in un container Debian 12.
set -e

cd "$(dirname "$0")/.."
VERSION="$(cargo pkgid | sed 's/.*[#@]//')"
ARCH="$(dpkg --print-architecture)"
TARGET="${CARGO_TARGET_DIR:-target}"
PKG="$TARGET/deb/crogiolo"
DOC="$PKG/usr/share/doc/crogiolo"

for tool in dpkg-deb dpkg-shlibdeps; do
    command -v "$tool" >/dev/null || { echo "Manca $tool: sudo apt install dpkg-dev" >&2; exit 1; }
done

cargo build --release --locked

if [ -d "$PKG" ]; then rm -r -- "$PKG"; fi
mkdir -p "$PKG/DEBIAN" "$PKG/usr/bin" "$PKG/usr/share/applications" \
         "$PKG/usr/share/icons/hicolor/scalable/apps" "$DOC"

install -m755 "$TARGET/release/crogiolo" "$PKG/usr/bin/"
install -m644 packaging/io.github.alessandrodpelle_maker.crogiolo.desktop "$PKG/usr/share/applications/"
install -m644 packaging/crogiolo.svg "$PKG/usr/share/icons/hicolor/scalable/apps/"
install -m644 README.md "$DOC/"
# Titolare del copyright: un solo punto da cambiare.
COPYRIGHT_HOLDER="${COPYRIGHT_HOLDER:-alessandrodpelle-maker}"
YEAR="$(date +%Y)"
cat > "$DOC/copyright" <<EOF
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: crogiolo

Files: *
Copyright: 2026-$YEAR $COPYRIGHT_HOLDER
License: AGPL-3.0-or-later
 This program is free software: you can redistribute it and/or modify
 it under the terms of the GNU Affero General Public License as published
 by the Free Software Foundation, either version 3 of the License, or
 (at your option) any later version.
 .
 This program is distributed in the hope that it will be useful,
 but WITHOUT ANY WARRANTY; without even the implied warranty of
 MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
 GNU Affero General Public License for more details.
 .
 The full text of the license is in /usr/share/doc/crogiolo/LICENSE.
EOF
install -m644 LICENSE "$DOC/LICENSE"
chmod 644 "$DOC/copyright"

# Dipendenze calcolate dalle librerie che il binario usa davvero, con le versioni minime
# della distro su cui si compila. dpkg-shlibdeps vuole un debian/control: ne usiamo uno
# minimo in una cartella temporanea.
WORK="$(mktemp -d)"
trap 'rm -rf -- "$WORK"' EXIT
mkdir "$WORK/debian"
printf 'Source: crogiolo\n\nPackage: crogiolo\nArchitecture: any\n' > "$WORK/debian/control"
BIN="$(readlink -f "$PKG/usr/bin/crogiolo")"
DEPENDS="$(cd "$WORK" && dpkg-shlibdeps -O -e"$BIN" | sed -n 's/^shlibs:Depends=//p')"
[ -n "$DEPENDS" ] || { echo "dpkg-shlibdeps non ha prodotto dipendenze" >&2; exit 1; }

SIZE="$(du -ks "$PKG/usr" | cut -f1)"
# Fino alla 0.2.19 il pacchetto si chiamava compila-installa: questo lo sostituisce.
cat > "$PKG/DEBIAN/control" <<EOF
Package: crogiolo
Version: $VERSION
Section: devel
Priority: optional
Architecture: $ARCH
Installed-Size: $SIZE
Depends: $DEPENDS
Provides: compila-installa
Conflicts: compila-installa
Replaces: compila-installa
Recommends: pkexec | policykit-1, build-essential, pkg-config, git, dpkg-dev
Suggests: apt-file, cmake, meson, ninja-build, pipx, rpm, curl
Maintainer: ${DEB_MAINTAINER:-Crogiolo <noreply@localhost>}
Homepage: https://github.com/alessandrodpelle-maker/crogiolo
Description: Compila e installa programmi da sorgente
 Interfaccia GTK3 che riconosce il sistema di compilazione (Cargo, Meson,
 CMake, Waf, Autotools, Makefile, Python), compila mostrando il log e crea
 un pacchetto .deb, .rpm o AppImage da salvare o installare. Suggerisce i
 pacchetti -dev mancanti leggendo gli errori di compilazione.
EOF

(cd "$PKG" && find usr -type f -print0 | sort -z | xargs -0 md5sum > DEBIAN/md5sums)
chmod 644 "$PKG/DEBIAN/control" "$PKG/DEBIAN/md5sums"

OUT="crogiolo_${VERSION}_${ARCH}.deb"
# xz: compressione supportata da ogni dpkg (Debian 12 compreso).
dpkg-deb --root-owner-group -Zxz --build "$PKG" "$OUT"
echo
echo "Fatto: $(pwd)/$OUT"
echo "Depends: $DEPENDS"
