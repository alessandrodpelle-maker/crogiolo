#!/bin/sh
# Crea il .deb e il .rpm, con lo stesso eseguibile, dentro un container Debian 12 (bookworm), così il pacchetto richiede
# la glibc e il GTK3 di Debian 12 e si installa su Debian 12 e su tutte le distro
# più recenti: Debian 13, Ubuntu 24.04, Mint 22, MX 23… Il .rpm va su Fedora e openSUSE.
#
# Serve podman oppure docker. Il risultato finisce nella cartella principale del progetto.
# Al primo avvio scarica l'immagine debian:12 e Rust (rustup); le volte successive
# riusa la cache di cargo e rustup nei volumi "crogiolo-*".
set -e

cd "$(dirname "$0")/.."
if command -v podman >/dev/null; then ENGINE=podman
elif command -v docker >/dev/null; then ENGINE=docker
else echo "Serve podman o docker (sudo apt install podman)" >&2; exit 1
fi
# Con docker i file creati nel container appartengono a root: alla fine li restituiamo a te.
# Con podman (senza root) appartengono già a te.
FIX_OWNER=0
[ "$ENGINE" = docker ] && FIX_OWNER=1

# Versione minima di Rust richiesta dal progetto (rust-version in Cargo.toml).
RUST_VERSION="$(sed -n 's/^rust-version *= *"\(.*\)"/\1/p' Cargo.toml | head -1)"
RUST_VERSION="${RUST_VERSION:-stable}"

"$ENGINE" run --rm \
    -v "$(pwd):/src" \
    -v crogiolo-rustup:/root/.rustup \
    -v crogiolo-cargo:/root/.cargo \
    -e HOST_UID="$(id -u)" -e HOST_GID="$(id -g)" -e FIX_OWNER="$FIX_OWNER" \
    -e RUST_VERSION="$RUST_VERSION" \
    -e DEB_MAINTAINER \
    -e CARGO_TARGET_DIR=/src/target/debian12 \
    -w /src \
    docker.io/library/debian:12 \
    sh -euc '
        export DEBIAN_FRONTEND=noninteractive
        apt-get update -q
        apt-get install -y -q --no-install-recommends \
            build-essential pkg-config libgtk-3-dev dpkg-dev rpm curl ca-certificates
        if [ ! -x /root/.cargo/bin/rustup ]; then
            curl --proto "=https" --tlsv1.2 -sSf https://sh.rustup.rs \
                | sh -s -- -y --profile minimal --default-toolchain none
        fi
        export PATH="/root/.cargo/bin:$PATH"
        rustup toolchain install "$RUST_VERSION" --profile minimal
        rustup default "$RUST_VERSION"
        sh packaging/build-deb.sh
        BINARY="$CARGO_TARGET_DIR/release/crogiolo" sh packaging/build-rpm.sh
        if [ "$FIX_OWNER" = 1 ]; then
            chown -R "$HOST_UID:$HOST_GID" target crogiolo_*.deb crogiolo-*.rpm
        fi
    '
