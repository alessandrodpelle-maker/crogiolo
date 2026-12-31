#!/bin/sh
# Crea tutto ciò che si pubblica di una versione, tranne la firma: .deb, .rpm,
# Crogiolo-x86_64.AppImage e crogiolo-aggiornamento.toml.
#
#   sh packaging/build-release.sh CARTELLA
#
# CARTELLA deve essere vuota o non esistere. Si usa ciò che è nell'ultimo commit, non le modifiche
# in corso. Lo esegue .github/workflows/release.yml, ma funziona anche su un PC con podman,
# squashfs-tools, Rust e libgtk-3-dev.
set -e

OUT="${1:?Uso: sh packaging/build-release.sh CARTELLA}"
mkdir -p "$OUT"
OUT="$(readlink -f "$OUT")"
[ -z "$(ls -A "$OUT")" ] || { echo "La cartella non è vuota: $OUT" >&2; exit 1; }

cd "$(dirname "$0")/.."
VERSION="$(sed -n 's/^version *= *"\(.*\)"/\1/p' Cargo.toml | head -1)"
WORK="$(mktemp -d)"
trap 'rm -rf -- "$WORK"' EXIT
mkdir "$WORK/crogiolo-$VERSION" "$WORK/appimage"
git archive HEAD | tar -x -C "$WORK/crogiolo-$VERSION"

echo "== .deb e .rpm"
(cd "$WORK/crogiolo-$VERSION" && sh packaging/build-deb-debian12.sh)
mv "$WORK/crogiolo-$VERSION/crogiolo_${VERSION}_amd64.deb" \
   "$WORK/crogiolo-$VERSION/crogiolo-$VERSION-1.x86_64.rpm" "$OUT/"
# Il programma appena creato: compilato per la glibc di Debian 12, gira anche nel contenitore.
EXE="$WORK/crogiolo"
mv "$WORK/crogiolo-$VERSION/target/debian12/release/crogiolo" "$EXE"
rm -rf -- "$WORK/crogiolo-$VERSION/target"
[ "$("$EXE" --version)" = "Crogiolo $VERSION" ] || { echo "Il programma non parte o non è la versione $VERSION" >&2; exit 1; }

echo "== AppImage, fatta da Crogiolo stesso"
CI_DIR="$WORK/crogiolo-$VERSION" CI_OUT="$WORK/appimage" CI_EXE="$EXE" CI_BASE=ubuntu-22.04 \
CI_NAME=crogiolo CI_VER="$VERSION" \
    cargo test --locked -- --ignored lavoro_contenitore --nocapture
APPIMAGE="$WORK/appimage/crogiolo-$VERSION-x86_64.AppImage"
[ -f "$APPIMAGE" ] || { echo "AppImage non creata: vedi il log qui sopra" >&2; exit 1; }
sh packaging/build-appimage.sh "$APPIMAGE"
# Deve partire anche su una distro più vecchia di quella dove è nata, con la glibc che ha dentro.
[ "$(podman run --rm -v "$APPIMAGE:/app:ro" -w /tmp docker.io/library/debian:11 /app --appimage-extract-and-run --version)" = "Crogiolo $VERSION" ] || {
    echo "L'AppImage non parte su Debian 11" >&2
    exit 1
}
mv "$APPIMAGE" "$OUT/Crogiolo-x86_64.AppImage"

# Nel log, per confrontare una versione con la precedente quando cambia la dimensione.
echo "== File dentro l'AppImage"
(cd "$WORK" && "$OUT/Crogiolo-x86_64.AppImage" --appimage-extract >/dev/null && cd squashfs-root && find . -type f -printf '%s %P\n' | sort -rn)

echo "== Elenco da firmare"
"$EXE" --crea-aggiornamento "$OUT"
ls -l "$OUT"
