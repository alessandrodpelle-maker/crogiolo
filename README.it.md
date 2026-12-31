<div align="center">

<img src="packaging/crogiolo.svg" width="112" alt="Icona di Crogiolo">

# Crogiolo

**Entra il codice sorgente. Esce un'app per Linux pronta da usare.**

Incolli un link, premi un pulsante e ottieni un'AppImage, un `.deb` o un `.rpm`.<br>
Niente terminale, niente caccia ai pacchetti `-dev`, niente avanzi nel sistema.

![Licenza: AGPL-3.0-or-later](https://img.shields.io/badge/licenza-AGPL--3.0--or--later-blue)
![Stato: beta](https://img.shields.io/badge/stato-beta-orange)
![Scritto in Rust](https://img.shields.io/badge/Rust-GTK3-b7410e)

[English](README.md) · **Italiano**

<img src="docs/images/compile.png" width="820" alt="Crogiolo mentre compila un programma">

</div>

Nel crogiolo si fonde il metallo grezzo per farne qualcosa di utile. Qui dentro si mette il codice sorgente.

La storia la conosci. L'app che vuoi è su GitHub, ma la tua distro ha una versione vecchia, o non ce l'ha proprio. Il README dice `./configure && make`, e mezz'ora dopo stai ancora cercando in quale pacchetto si trova `foo.h`. Quella parte la fa Crogiolo.

## Che cosa fa

- 🔗 **Accetta qualsiasi sorgente**: un link di GitHub o GitLab, un repository git, un `.tar.xz` o uno `.zip`, oppure una cartella trascinata nella finestra.
- 🧠 **Capisce il progetto**: CMake, Meson, Autotools, Cargo, Go, QMake, Waf, Python e Makefile semplici.
- 📦 **Trova da solo le dipendenze**: legge il progetto, installa ciò che manca e, se la compilazione si ferma, legge l'errore, corregge la causa e riprova.
- 🧼 **Tiene pulito il PC**: di norma succede tutto in un contenitore [podman](https://podman.io) senza privilegi. Per compilare non serve la password.
- 🚀 **Crea AppImage che viaggiano**: dentro ci sono librerie, plugin, traduzioni e, se serve, anche la glibc, così un'app fatta su una distro recente può partire su quelle più vecchie.
- ✅ **Prova prima di consegnare**: le AppImage si avviano su una copia pulita della distro, e i pacchetti fatti nel contenitore ci si installano. Se manca qualcosa te lo dice Crogiolo, non chi userà la tua app.
- 🔄 **Tiene aggiornate le app**: ricorda da dove arriva ogni programma e lo ricompila quando esce una versione nuova. Anche Crogiolo si aggiorna, con un clic e solo con pacchetti firmati.
- 🩺 **Spiega gli errori**: ogni log comincia con una diagnosi in parole semplici: che cosa si è rotto, perché e che cosa fare.
- 🔒 **Ti rispetta**: niente telemetria, niente account, nessun server nostro.

## Funziona davvero?

Crogiolo compila programmi molto diversi tra loro, dalle piccole utilità alle grandi applicazioni grafiche. Non sempre riesce al primo colpo: quando qualcosa si ferma, cerchiamo la regola generale dietro l'errore e la insegniamo all'app, così il miglioramento vale per tutti i programmi. Per questo anche una tua compilazione fallita ci è preziosa.

## 🤝 Aiuta Crogiolo a imparare

I programmi là fuori sono migliaia e nessuno può provarli tutti da solo. **Ogni programma che provi rende Crogiolo migliore per tutti**, anche se non scrivi codice:

| Hai… | Cosa fare |
|---|---|
| 5 minuti | Compila un'app che ti piace. Se non riesce, [manda il log](../../issues/new?template=log.yml): i dati personali vengono tolti prima, e rileggi il testo prima di pubblicarlo. |
| openSUSE o Arch | Raccontaci come va. Lì il supporto è sperimentale, e saresti tra i primi a provarlo. |
| Un'altra lingua | Traduci l'interfaccia: copia [`src/i18n_en.rs`](src/i18n_en.rs), scrivi i testi nella tua lingua, e a collegarlo all'app pensiamo noi. |
| Un'idea | [Proponila](../../issues/new?template=idea.yml). |
| Un po' di Rust | Leggi [CONTRIBUTING.md](CONTRIBUTING.md) e scegli una [segnalazione aperta](../../issues). |

Se il progetto ti piace, una ⭐ aiuta altre persone a trovarlo.

## Installazione

Crogiolo è una **beta**: qualche bug c'è, e segnalarlo aiuta. I pacchetti sono per PC x86-64 e si trovano nella pagina [Releases](../../releases).

**Debian, Ubuntu, Linux Mint, MX Linux**

```sh
sudo apt install ./crogiolo_*_amd64.deb
```

**Fedora**

```sh
sudo dnf install ./crogiolo-*.x86_64.rpm
```

**openSUSE** (lo stesso `.rpm` di Fedora)

```sh
sudo zypper install --allow-unsigned-rpm ./crogiolo-*.x86_64.rpm
```

L'opzione serve perché il pacchetto non ha una firma RPM: senza, zypper si ferma.

**Tutte le altre distro: AppImage**

```sh
chmod +x Crogiolo-x86_64.AppImage
./Crogiolo-x86_64.AppImage
```

Un solo file, niente da installare: porta con sé le sue librerie, glibc compresa, quindi parte anche su distro più vecchie. Gli strumenti per compilare (podman e gli altri) restano quelli della tua distro: ci pensa **Installa strumenti**.

| Distro | Stato |
|---|---|
| Ubuntu 22.04, 24.04, 26.04 · Debian 12, 13 · Linux Mint 22 · MX Linux · Fedora 45 | ✅ provate |
| openSUSE Tumbleweed, Leap 16.1, 15.6 | 🧪 sperimentale: il `.rpm` si installa e l'app si apre (provato in contenitori), la compilazione dei programmi non è ancora stata provata a dovere |
| Arch | 🧪 sperimentale: il codice c'è, ma non è ancora stata provata a dovere |

## Primi passi

1. Premi una volta **Installa strumenti**: prepara podman e ciò che serve all'app.
2. Incolla un link, per esempio `https://github.com/htop-dev/htop`, e premi **Prepara**.
3. Scegli AppImage, `.deb` o `.rpm` e avvia.

La prima compilazione prepara il contenitore e richiede qualche minuto in più. Le successive lo riusano.

## Da sapere

- **Compila solo sorgenti di cui ti fidi.** Il contenitore protegge i tuoi file da una compilazione maldestra, ma non è una macchina virtuale, e quando avvii o installi un programma il suo codice gira sul tuo PC. I dettagli sono in [SECURITY.md](SECURITY.md).
- **Non tutto si può compilare.** I progetti Java, SCons ed Electron non sono ancora supportati: Crogiolo te lo dice subito.
- **Controlla la licenza** di un programma prima di distribuire il pacchetto che hai creato. Nelle AppImage ci sono anche alcune piccole parti AGPL di Crogiolo: vedi [Licenza](#licenza).

## Compilare Crogiolo

Serve Rust 1.88 o più recente.

```sh
sudo apt install build-essential libgtk-3-dev
cargo build --release
./target/release/crogiolo
```

`sh packaging/build-deb-debian12.sh` crea il `.deb` e il `.rpm` in un contenitore Debian 12, così funzionano anche sulle distro meno recenti.

L'AppImage la crea Crogiolo stesso: vedi `packaging/build-appimage.sh`.

## Altro

- [Guida completa](docs/guida.md) e [novità di ogni versione](docs/novita.md)
- [Come contribuire](CONTRIBUTING.md)
- [Sicurezza](SECURITY.md)

## Licenza

Copyright © 2026 alessandrodpelle-maker

Crogiolo è software libero con licenza [GNU Affero General Public License](LICENSE), versione 3 o successive. La licenza riguarda questa app, non i programmi che compili: ognuno mantiene la propria.

Anche le piccole parti che Crogiolo copia nelle AppImage (`src/compat.c`, `src/percorsi.c` e gli script di avvio che genera) sono AGPL-3.0-or-later. Chi distribuisce un'AppImage creata con Crogiolo deve rendere disponibile anche il sorgente di quelle parti: il modo più semplice è un link a questo repository, alla versione usata.
