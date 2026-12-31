#!/bin/sh
# Crea il pacchetto crogiolo-<versione>-1.<arch>.rpm nella cartella principale.
#
# Va bene per Fedora e openSUSE: le dipendenze sono dichiarate per libreria
# (libgtk-3.so.0…), con i nomi uguali su tutte le distro rpm. Serve solo «rpmbuild», che c'è
# anche su Debian e Ubuntu (sudo apt install rpm).
#
# Il programma richiede la glibc della distro dove è stato compilato, o una più recente:
# packaging/build-deb-debian12.sh crea .deb e .rpm insieme, con lo stesso eseguibile.
#
# BINARY=/percorso/crogiolo usa un eseguibile già compilato invece di compilarlo.
set -e

cd "$(dirname "$0")/.."
VERSION="$(sed -n 's/^version *= *"\(.*\)"/\1/p' Cargo.toml | head -1)"
ARCH="$(uname -m)"
TARGET="${CARGO_TARGET_DIR:-target}"

command -v rpmbuild >/dev/null || {
    echo "Manca rpmbuild: sudo dnf install rpm-build (Debian e Ubuntu: sudo apt install rpm)" >&2
    exit 1
}

if [ -z "$BINARY" ]; then
    cargo build --release --locked
    BINARY="$TARGET/release/crogiolo"
fi
BINARY="$(readlink -f "$BINARY")"
[ -x "$BINARY" ] || { echo "Eseguibile non trovato: $BINARY" >&2; exit 1; }

# Fuori dalla cartella del progetto: rpmbuild non accetta spazi nei percorsi.
WORK="$(mktemp -d)"
trap 'rm -rf -- "$WORK"' EXIT
mkdir "$WORK/files"
install -m755 "$BINARY" "$WORK/files/crogiolo"
install -m644 packaging/io.github.alessandrodpelle_maker.crogiolo.desktop packaging/crogiolo.svg \
    README.md LICENSE "$WORK/files/"

# I percorsi sono scritti per esteso e non con le macro (%{_docdir}…), che su Debian e
# openSUSE puntano ad altre cartelle: il pacchetto è lo stesso ovunque lo si crei.
cat > "$WORK/crogiolo.spec" <<SPEC
Name:           crogiolo
Version:        $VERSION
Release:        1
Summary:        Compila e installa programmi da sorgente
License:        AGPL-3.0-or-later
Packager:       ${RPM_PACKAGER:-Crogiolo <noreply@localhost>}
URL:            https://github.com/alessandrodpelle-maker/crogiolo
# Fino alla 0.2.19 il pacchetto si chiamava compila-installa: questo lo sostituisce.
Provides:       compila-installa = %{version}-%{release}
Obsoletes:      compila-installa < 1
# pkexec: la finestra che chiede la password.
Requires:       /usr/bin/pkexec
Requires:       hicolor-icon-theme
# Le icone dei pulsanti: su Fedora arrivano con GTK 3, su openSUSE sono solo consigliate.
Requires:       adwaita-icon-theme
# Legge le icone SVG: su openSUSE Leap 16.1 GTK 3 non lo installa. Dove non esiste (Fedora,
# Tumbleweed) un pacchetto consigliato si ignora.
Recommends:     gdk-pixbuf-loader-rsvg
# Il contenitore, dove si compila se non si sceglie «Su questo PC».
Recommends:     podman
Recommends:     git-core
Suggests:       rpm-build

%description
Interfaccia GTK3 che riconosce il sistema di compilazione (Cargo, Meson,
CMake, Waf, Autotools, Makefile, Python), compila mostrando il log e crea
un pacchetto .deb, .rpm o AppImage da salvare o installare. Suggerisce i
pacchetti di sviluppo mancanti leggendo gli errori di compilazione.

%install
install -Dm755 $WORK/files/crogiolo %{buildroot}/usr/bin/crogiolo
install -Dm644 $WORK/files/io.github.alessandrodpelle_maker.crogiolo.desktop %{buildroot}/usr/share/applications/io.github.alessandrodpelle_maker.crogiolo.desktop
install -Dm644 $WORK/files/crogiolo.svg %{buildroot}/usr/share/icons/hicolor/scalable/apps/crogiolo.svg
install -Dm644 $WORK/files/README.md %{buildroot}/usr/share/doc/crogiolo/README.md
install -Dm644 $WORK/files/LICENSE %{buildroot}/usr/share/licenses/crogiolo/LICENSE

%files
/usr/bin/crogiolo
/usr/share/applications/io.github.alessandrodpelle_maker.crogiolo.desktop
/usr/share/icons/hicolor/scalable/apps/crogiolo.svg
%dir /usr/share/doc/crogiolo
%doc /usr/share/doc/crogiolo/README.md
%dir /usr/share/licenses/crogiolo
%license /usr/share/licenses/crogiolo/LICENSE
SPEC

# Niente pacchetto di debug e nessun ritocco dell'eseguibile, che è già senza simboli.
# zstd: lo leggono tutte le Fedora e le openSUSE supportate.
rpmbuild -bb --quiet --target "$ARCH" \
    --define "_topdir $WORK/rpm" \
    --define "_rpmdir $WORK/out" \
    --define "_build_id_links none" \
    --define "debug_package %{nil}" \
    --define "__os_install_post %{nil}" \
    --define "_binary_payload w19.zstdio" \
    "$WORK/crogiolo.spec"

OUT="crogiolo-$VERSION-1.$ARCH.rpm"
cp -- "$WORK/out/$ARCH/$OUT" "$OUT"
echo
echo "Fatto: $(pwd)/$OUT"
echo "Dipendenze:"
rpm -qp --requires "$OUT" | sort -u | sed 's/^/  /'
