#!/bin/sh
# Prepara l'AppImage di Crogiolo da distribuire, partendo da quella che Crogiolo crea di sé stesso.
#
# 1. In Crogiolo scegli questa cartella, «AppImage», nel contenitore Ubuntu 22.04, con
#    «Massima compatibilità» attiva.
# 2. sh packaging/build-appimage.sh crogiolo-<versione>-x86_64.AppImage
#
# Di norma un'AppImage porta con sé i comandi che il programma avvia. Per Crogiolo è un danno:
# curl, pkg-config, strip e gli altri devono essere quelli del PC, che conoscono le sue cartelle,
# e se mancano l'app li deve installare. Si tolgono anche i file del progetto che il programma
# nomina nel codice ma che cerca nei progetti da compilare, non accanto a sé.
#
# Per pubblicarla si chiama Crogiolo-x86_64.AppImage, senza versione: aggiornandosi il file tiene il
# suo nome (vedi packaging/firma-aggiornamento.sh).
#
# Servono mksquashfs e readelf: sudo apt install squashfs-tools binutils. Il file si riscrive sul posto.
set -e

FILE="$(readlink -f "${1:?Uso: sh packaging/build-appimage.sh crogiolo-<versione>-x86_64.AppImage}")"
command -v mksquashfs >/dev/null || { echo "Manca mksquashfs: sudo apt install squashfs-tools" >&2; exit 1; }
command -v readelf >/dev/null || { echo "Manca readelf: sudo apt install binutils" >&2; exit 1; }

WORK="$(mktemp -d)"
trap 'rm -rf -- "$WORK"' EXIT
cd "$WORK"
chmod 755 "$FILE"
"$FILE" --appimage-extract >/dev/null
BIN=squashfs-root/usr/bin
[ -x "$BIN/crogiolo" ] || { echo "Non è un'AppImage di Crogiolo: $FILE" >&2; exit 1; }

# Le librerie che servono ai file elencati in ingresso, uno per riga, e alle loro librerie.
needed() {
    cat > queue
    : > found
    while [ -s queue ]; do
        while read -r e; do readelf -d "$e" 2>/dev/null; done < queue |
            sed -n 's/.*(NEEDED).*\[\(.*\)\]$/\1/p' | sort -u | grep -vxFf found > new || true
        cat new >> found
        while read -r l; do
            for p in squashfs-root/usr/lib/"$l" squashfs-root/compat/"$l"; do [ ! -e "$p" ] || echo "$p"; done
        done < new > queue
    done
    sort -u found
}
for f in "$BIN"/* "$BIN"/.[!.]*; do
    case "${f##*/}" in
        crogiolo|.crogiolo.ci-real) ;;
        *) [ ! -e "$f" ] || echo "$f" ;;
    esac
done | needed > of-commands

for f in "$BIN"/* "$BIN"/.[!.]*; do
    case "${f##*/}" in
        crogiolo|.crogiolo.ci-real) ;;
        *) [ ! -e "$f" ] || { echo "Tolgo ${f##*/}"; rm -f -- "$f"; } ;;
    esac
done
rm -rf -- squashfs-root/usr/lib/crogiolo/packaging squashfs-root/usr/lib/crogiolo/_build-ci

# Le librerie che servivano solo a quei comandi. Una libreria resta se serve a un altro file che
# non sia anche lui tra quelle.
find squashfs-root -type f | while read -r f; do
    grep -qxF "${f##*/}" of-commands || echo "$f"
done | needed > of-others
grep -vxFf of-others of-commands | while read -r l; do
    [ ! -e "squashfs-root/usr/lib/$l" ] || { echo "Tolgo $l"; rm -f -- "squashfs-root/usr/lib/$l"; }
done

# Stesso avvio (runtime) e stessa compressione gzip, che ogni AppImageLauncher sa leggere.
head -c "$("$FILE" --appimage-offset)" "$FILE" > nuova
mksquashfs squashfs-root fs -root-owned -noappend -comp gzip -b 128K -no-progress -quiet >/dev/null
cat fs >> nuova
chmod 755 nuova
cp nuova "$FILE"
echo "Fatto: $FILE"
