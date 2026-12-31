#!/bin/sh
# Per chi pubblica Crogiolo: firma una nuova versione, così le copie già installate la accettano.
#
#   sh firma-aggiornamento.sh             la prima volta: crea la chiave e mostra la parte pubblica
#   sh firma-aggiornamento.sh CARTELLA    firma la versione che sta in quella cartella
#
# La cartella contiene .deb, .rpm, AppImage e crogiolo-aggiornamento.toml, che si crea con
# «crogiolo --crea-aggiornamento CARTELLA». Dopo la firma, «crogiolo --verifica-aggiornamento
# CARTELLA» controlla tutto con la chiave pubblica che sta dentro l'app.
#
# Di norma non serve: firma e pubblicazione le fa .github/workflows/release.yml con
# firma-automatica.sh. Questo resta per creare la chiave e per firmare a mano se GitHub non va.
#
# La chiave privata resta in ~/chiave-crogiolo, protetta da una password, e nei segreti
# dell'ambiente «release» del repository. Non va mai messa tra i file del repository né mandata a
# nessuno: chi ha la chiave e la password può far installare qualunque cosa a chi usa Crogiolo. Se
# si perde, le copie già installate non si aggiornano più da sole.
set -e

DIR="$HOME/chiave-crogiolo"
KEY="$DIR/crogiolo.key"
PUB="$DIR/crogiolo.pub"

command -v minisign >/dev/null || {
    echo "Manca il programma minisign. Installalo con:" >&2
    echo "  sudo apt install minisign    (Mint, Ubuntu, Debian, MX)" >&2
    echo "  sudo dnf install minisign    (Fedora)" >&2
    exit 1
}

if [ ! -f "$KEY" ]; then
    if [ -n "${1:-}" ]; then
        echo "Qui non c'è la chiave ($KEY). Se l'hai su un altro PC o in una copia, rimettila lì." >&2
        exit 1
    fi
    mkdir -p "$DIR"
    chmod 700 "$DIR"
    echo "Creo la chiave. Scegli una password lunga e scrivila in un posto sicuro (mentre la digiti non si vede)."
    minisign -G -p "$PUB" -s "$KEY"
    echo
    echo "Fatto. Copia la cartella $DIR su una chiavetta USB e tienila da parte."
fi

if [ -z "${1:-}" ]; then
    echo
    echo "Chiave pubblica, da mettere dentro Crogiolo (questa si può mostrare a tutti):"
    echo
    sed -n 2p "$PUB"
    exit 0
fi

cd "$1"
FILE=crogiolo-aggiornamento.toml
[ -f "$FILE" ] || { echo "In questa cartella manca $FILE" >&2; exit 1; }

# Si firma solo se i pacchetti sono quelli elencati nel file.
sed -n 's/^nome = "\(.*\)"$/\1/p' "$FILE" > .nomi
sed -n 's/^sha256 = "\(.*\)"$/\1/p' "$FILE" > .impronte
paste -d' ' .impronte .nomi | sed 's/ /  /' > .controllo
rm -f .nomi .impronte
[ -s .controllo ] && sha256sum -c .controllo || { rm -f .controllo; echo "I file non corrispondono: non firmo." >&2; exit 1; }
rm -f .controllo

VERSION="$(sed -n 's/^versione = "\(.*\)"$/\1/p' "$FILE")"
echo "Firmo Crogiolo $VERSION."
minisign -S -H -s "$KEY" -m "$FILE" -t "Crogiolo $VERSION"
minisign -V -q -p "$PUB" -m "$FILE"
echo "Firma creata: carica su GitHub, nella stessa versione, anche $FILE e $FILE.minisig."
