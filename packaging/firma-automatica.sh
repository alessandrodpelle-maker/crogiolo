#!/bin/sh
# Firma una versione senza chiedere niente: la usa .github/workflows/release.yml. A mano si usa
# firma-aggiornamento.sh, che spiega anche come nasce la chiave.
#
#   CROGIOLO_KEY=… CROGIOLO_KEY_PASSWORD=… sh packaging/firma-automatica.sh CARTELLA
#
# CROGIOLO_KEY è il contenuto di crogiolo.key. Si firma solo se la chiave è quella che le copie già
# installate conoscono (KEYS in src/selfupdate.rs) e i pacchetti sono quelli dell'elenco.
set -eu

DIR="${1:?Uso: sh packaging/firma-automatica.sh CARTELLA}"
FILE=crogiolo-aggiornamento.toml
KEYS="$(sed -n '/^const KEYS:/,/;$/p' "$(dirname "$0")/../src/selfupdate.rs" | grep -o 'RW[A-Za-z0-9+/=]\{54\}')"
[ -n "$KEYS" ] || { echo "Chiave pubblica non trovata in src/selfupdate.rs" >&2; exit 1; }
if [ -z "${CROGIOLO_KEY:-}" ] || [ -z "${CROGIOLO_KEY_PASSWORD:-}" ]; then
    echo "Mancano CROGIOLO_KEY o CROGIOLO_KEY_PASSWORD (Settings, Environments, release)." >&2
    exit 1
fi

cd "$DIR"
[ -f "$FILE" ] || { echo "In questa cartella manca $FILE" >&2; exit 1; }

# La chiave su disco solo per il tempo della firma, leggibile solo da questo utente.
umask 077
TMP="$(mktemp -d)"
trap 'rm -rf -- "$TMP"' EXIT
sed -n 's/^nome = "\(.*\)"$/\1/p' "$FILE" > "$TMP/nomi"
sed -n 's/^sha256 = "\(.*\)"$/\1/p' "$FILE" > "$TMP/impronte"
paste -d' ' "$TMP/impronte" "$TMP/nomi" | sed 's/ /  /' > "$TMP/controllo"
[ "$(wc -l < "$TMP/controllo")" -eq 3 ] || { echo "In $FILE ci devono essere tre pacchetti" >&2; exit 1; }
sha256sum -c "$TMP/controllo"

VERSION="$(sed -n 's/^versione = "\(.*\)"$/\1/p' "$FILE")"
printf '%s\n' "$CROGIOLO_KEY" | tr -d '\r' > "$TMP/chiave"
PASSWORD="$CROGIOLO_KEY_PASSWORD"
unset CROGIOLO_KEY CROGIOLO_KEY_PASSWORD
rm -f "$FILE.minisig"
printf '%s\n' "$PASSWORD" | minisign -S -H -s "$TMP/chiave" -m "$FILE" -t "Crogiolo $VERSION" >/dev/null || {
    echo "Firma non riuscita: chiave o password non giuste." >&2
    exit 1
}
for k in $KEYS; do
    if minisign -V -q -P "$k" -m "$FILE"; then
        echo "Crogiolo $VERSION firmato."
        exit 0
    fi
done
rm -f "$FILE.minisig"
echo "La chiave non è quella che le copie già installate conoscono: firma scartata." >&2
exit 1
