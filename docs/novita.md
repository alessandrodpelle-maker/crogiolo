# Novità di ogni versione

## 0.2.2

- **Uso massimo della CPU** in percentuale (Impostazioni), oltre al numero di core.
- **Librerie troppo vecchie**: prima di compilare si confrontano le versioni richieste (solo dipendenze obbligatorie) con quelle della distro; se non bastano l'app si ferma subito e spiega le scelte (contenitore più nuovo o versione precedente del programma).
- **Funzioni facoltative**: le librerie facoltative che la configurazione cerca (es. Lua, VA-API) si installano e si riconfigura una volta («Includi le funzioni facoltative», attiva).
- **Percorsi fissi nelle AppImage**: dati e traduzioni cercati in /usr/local si trovano dentro l'AppImage.
- **Progetti Python** (setup.py/pyproject) diventano pacchetti veri; l'AppImage include Python.
- **Avviso di fine lavoro** con Apri cartella, Avvia, Crea anche in un altro formato, Nuovo progetto e, se fallisce, Apri il log con la diagnosi.
- **Cronologia** dei lavori: ogni log si salva da solo (max 200, senza nome utente, nome del PC, percorsi della home, credenziali negli indirizzi e identificativi dei dischi) in `~/.local/state/crogiolo/log`, con in cima la **Diagnosi** (passo fallito, codice, causa, correzioni tentate, cosa fare, tempi), poi ambiente (distro vera, processore, RAM, impostazioni e cambi del limite CPU durante il lavoro), log completo con orari ed estratti dei log interni (meson-log.txt, CMake, config.log).


## 0.2.3

- **Contenitore che si sistema da solo**: prima del lavoro si controllano i programmi che podman usa (uidmap e id secondari dell'utente, catatonit, pasta o slirp4netns, certificati) e si installano con una sola password; se podman si ferma per un programma mancante, l'app lo installa e riprova. Serve sulle distro che non installano i pacchetti consigliati (es. MX).
- **Sorgenti spariti** (pulizia, cache svuotata): da archivio, link o repository si preparano di nuovo e il lavoro riparte.
- **Installa strumenti**: all'avvio solo gli strumenti di base e del formato; i nomi che la distro non ha si saltano.
- **Esporta log**: si sceglie al salvataggio (il lavoro può finire a finestra aperta); anche il log dallo schermo ha la Diagnosi. Cronologia con cartella di riserva se quella dei log non è scrivibile.
- **Diagnosi** più precisa: errori presi dal passo fallito; riconosciuti «exec: X: executable file not found» (podman, docker), «unable to execute X» e i file mancanti di Python.


## 0.2.3, cartelle

- **Cartelle** (Impostazioni): si scelgono le cartelle per i pacchetti creati, i log esportati, la cronologia dei log e i sorgenti/file di lavoro (che possono occupare diversi GB: utile un altro disco). «Predefinita» torna a quella di sempre. La cartella dei file di lavoro deve permettere di eseguire programmi: un disco «noexec» o FAT/NTFS viene rifiutato con la spiegazione. La rotella del mouse sopra menù e numeri scorre la pagina e non cambia più le impostazioni per sbaglio.
La chiusura del contenitore non usa più `podman diff` e i file temporanei restano fuori dall'immagine salvata: è molto più veloce.


## 0.2.4

- **Librerie troppo vecchie nel contenitore**: se il progetto chiede una libreria più nuova di quella della base, l'app la prende dai backports o dalle release successive della distro, la compila nel contenitore e la include nell'AppImage (glibc esclusa). Meson, CMake e Ninja troppo vecchi si aggiornano da soli.
- **Massima compatibilità** (Impostazioni, attiva di default): l'AppImage include anche la glibc e il suo caricatore, e parte su distro più vecchie (es. creata su Ubuntu 24.04, parte su Ubuntu 20.04, Debian 10, CentOS 7). Driver grafici e audio restano quelli del PC.
- **Plugin della distro inclusi**: moduli caricati durante l'uso (babl/gegl, caricatori di immagini, plugin Qt/KDE, GStreamer…) e librerie aperte con il nome dei pacchetti di sviluppo finiscono nell'AppImage.
- **Prova su un PC pulito**: ogni AppImage si avvia anche in un contenitore con la stessa distro senza strumenti di sviluppo, e si controlla che carichi gli stessi moduli.


## 0.2.5
 la cartella temporanea del contenitore ha i permessi di /tmp (1777). Prima apt non riusciva a controllare le firme dei repository («Couldn't create temporary file … apt-key») su ogni PC con podman configurato normalmente; ora la Diagnosi riconosce anche questa causa.


## 0.2.6

- **Wayland nei programmi Qt**: nelle AppImage ci sono anche i sotto-plugin Wayland di Qt (shell, grafica, decorazioni); prima sotto Wayland programmi come Okular non si aprivano. La prova lo controlla.
- **Log** che segue le righe nuove finché sei in fondo; se scorri in su si ferma, tornando in fondo riparte.
- **Librerie troppo vecchie**: il pacchetto giusto si trova dal file di configurazione installato (non dal nome), anche se nelle release successive il sorgente cambia nome; l'app dice subito quale contenitore ha già la versione richiesta.
- Una compilazione fatta con un'altra base del contenitore non si riusa più per «Crea pacchetto».


## 0.2.7

- **Contenitore «Automatico»** (predefinito): prima di compilare l'app legge le versioni minime chieste dal progetto e usa il contenitore più vecchio che le ha già (Ubuntu 22.04, 24.04 o 26.04); se ne serve un altro durante la configurazione, ci passa da sola. Ogni contenitore ha la sua cache. Una scelta a mano resta quella.
- **Barra di avanzamento con la fase** («Fase 4 di 5: Compilazione · totale 62%»).
- **Core e uso della CPU** cambiano subito, anche a compilazione avviata.
- **Linker veloce automatico**: si usa se il compilatore lo accetta; se il progetto non lo sopporta si ricompila con quello normale e lo si dice in fondo al log.
- **Spazio e pulizia**: si calcola da sola, «Svuota tutto», niente più «Permesso negato» sui file del contenitore.
- **AppImage predefinita** in «Risultato».
- **AppImage più complete**: plugin Wayland di Qt 6.10, plugin e programmi ausiliari delle librerie (KIO), HTTPS di Qt 6, icone Breeze dei programmi KDE, impostazioni GSettings dei programmi GNOME, smistatori OpenGL per GTK 4, programmi che si rilanciano come amministratore (pkexec).
- **Prova di avvio** con sessione D-Bus (niente falsi errori) e **Diagnosi** senza cause già risolte.
- Niente controllo AppStream online; «Crea pacchetto» dei progetti meson non ricompila più da capo.


## 0.2.8

- **«Dove compilare»** per tutti i formati: nel contenitore (predefinito, il PC resta pulito) o su questo PC. Per .deb e .rpm nel contenitore c'è **«Per quale distro»** (Ubuntu, Debian, Fedora, openSUSE): il pacchetto si crea lì, il nome del file dice la distro e l'app lo prova da sola su quella distro pulita prima di dartelo.
- **Nuovi contenitori**: Debian Testing (anche ultima scelta di «Automatico»), Fedora e openSUSE Leap sempre aggiornati; «Automatico» passa anche a un contenitore più vecchio se la distro ha tolto un pacchetto.
- **Prevenzione**: prima di configurare l'app legge dai file del progetto nome vero, dipendenze di debian/control, linguaggi e programmi richiesti da meson e CMake; usa le correzioni e le opzioni della distro quando servono; recupera i sottomoduli mancanti.
- **Più sistemi di compilazione**: QMake, Go, script bootstrap, secondo sistema del progetto se il primo non va; messaggio chiaro per Java, SCons, Node/Electron e per ciò che non può diventare AppImage.
- **AppImage più robuste**: programma principale scelto meglio, file di debian/install inclusi, immagini SVG (glycin), schemi GSettings, Perl e Python inclusi, plugin trovati prima di creare l'AppImage, avvio da cartelle con percorsi lunghi, librerie facoltative non più scambiate per errori. Prova sul PC pulito con PipeWire e PulseAudio.
- **Sorgente**: pulsanti «Cartella…» e «Archivio…», scelta del progetto se la cartella ne contiene più d'uno, testo incollato su più righe.


## 0.2.9

- **AppImageLauncher**, anche in versione Lite: ogni AppImage si può integrare nel menù (compressione gzip, .desktop mai nascosto) e il log dice se qualcosa lo impedisce. I file crescono di circa il 10%.
- **Programmi Python e GJS** (anche con meson): moduli, librerie GObject e dati letti prima di compilare; se la distro del contenitore ha una libreria troppo vecchia si passa subito a una più recente.
- **XApp di Linux Mint**: plugin Python dei programmi compilati, icone «xsi-», lettore di icone SVG sempre incluso nei programmi GTK 3, dati delle librerie, progetti già disposti come nel sistema.
- **Programmi che chiedono la password**: parte sempre quello dell'AppImage, anche se nel PC c'è un'altra versione installata; il log mostra cosa parte dopo la password.
- **Distro più recenti**: le AppImage create su Ubuntu 22.04 usano le librerie di sistema del PC quando ci sono (systemd, mount, SELinux) e si aprono anche su Ubuntu 26.04.
- **Dati del programma** presi dai pacchetti della distro quando il progetto non li contiene (giochi, tessere, ROM libere).
- **Pacchetti .deb**: file presenti anche nella distro dichiarati con «Replaces»; prova d'installazione in fila con gli altri lavori.


## 0.2.10

- **Programmi audio, video e multimediali**: le AppImage dei programmi che usano GStreamer contengono formati e codec (con la 0.2.9 si aprivano ma senza); i programmi che vogliono JACK partono anche con PipeWire o con l'audio normale; i driver NVIDIA non si scaricano e non si includono più.
- **Programmi con un servizio di sistema** (per esempio Btrfs Assistant 3.1): l'AppImage chiede la password, avvia il servizio e lo toglie alla chiusura; nei .deb e .rpm le regole vanno dove il sistema le legge.
- **Programmi che chiedono la password**: riconosciuti anche quelli in libexec e in Python, quelli che cambiano PATH e quelli che usano opzioni di pkexec.
- **Meno dati scaricati**: i contenitori usati negli ultimi 30 giorni restano, quelli da aggiornare si completano invece di rifarli, elenchi e librerie dei linguaggi si scaricano una volta sola per tutti. Spazio massimo predefinito: 20 GB in tutto.
- **Icona giusta nel pannello** anche con «Massima compatibilità»: il programma parte con il suo nome.
- **Prova di avvio**: segnala le finestre di dialogo aperte all'avvio; quella sul PC pulito è più breve e usa la distro del contenitore scelto.
- **Log**: gli avvisi dovuti solo al contenitore sono segnati come nota.


## 0.2.11

- **Traduzioni complete nelle AppImage**: dentro ci sono anche quelle delle librerie (menù e finestre di KDE, «Apri» e «Salva» di GTK 3 e 4, libadwaita, GLib, Qt), che prima restavano in inglese. Per le AppImage create su Ubuntu quelle di GTK e GNOME sono incluse solo nella lingua del tuo PC; per le altre lingue si usano quelle del PC di chi le apre.
- **Meno spazio su disco**: contenitore e PC pulito dividono le parti uguali; le dipendenze salvate sono una per tipo di programma invece che una per progetto; niente documentazione, pacchetti solo consigliati e file temporanei di apt nelle immagini.
- **AppImage** senza i plugin e i file di Qt Designer, se il programma non li usa.
- **Opzioni dallo script del progetto**: se i sorgenti hanno un loro script di compilazione automatico, l'app ne usa le opzioni e le librerie che scarica (Aseprite).
- **Prova di avvio più severa**: un programma compilato senza la sua finestra, o che si chiude per un errore di Python, non è più dato per riuscito.
- **Comandi del PC avviati da un'AppImage**: usano le loro librerie e non quelle dell'AppImage (GDebi non riusciva a installare i pacchetti).
- **Programmi che chiedono la password**: funzionano anche quelli che si rilanciano da soli come amministratore (GDebi), quelli con la configurazione in `/etc` (gufw: la cartella si crea al primo avvio da amministratore) e quelli con uno script di avvio a parte (UNetbootin).
- **Programmi Qt e Python**: inclusi gli stili delle finestre scelti nel codice (EasyEffects), i moduli Qt 6 chiesti da qmake (Pencil2D) e i dati dei programmi Python installati fuori dalle cartelle solite (MyPaint, gufw).
- **Progetti riconosciuti meglio**: il nome viene dalla voce di menù quando quello dichiarato è di una libreria (Gaupol); versione scritta a pezzi in CMake (Inkscape); programmi a 32 bit già pronti nei sorgenti lasciati stare.
- **Connessioni sicure** anche su Fedora e openSUSE, che tengono i certificati in un'altra cartella.
- **Cartelle senza codice**: se dentro ci sono solo documenti e immagini l'app lo dice e mostra gli indirizzi dei sorgenti scritti nel README.
- **Home cifrate (eCryptfs)**: i file con il nome troppo lungo non fermano più il lavoro; se servono alla compilazione l'app continua in una cartella temporanea fuori dalla home (solo per i sorgenti scaricati o estratti da lei). Lo spazio mostrato è quello occupato davvero sul disco.


## 0.2.12

- **Librerie più nuove di quelle che il programma accetta** (GIMP 3.2.8 su Debian Testing): l'app le distingue da quelle troppo vecchie e applica le correzioni con cui la distro compila lo stesso programma, anche quando la versione è un po' diversa. Se non ce ne sono, con «Automatico» passa alla base che ha la versione giusta; altrimenti dice quale contenitore scegliere, senza consigliarne uno più recente.
- **Plug-in in Python di programmi compilati** (GIMP: circa 30 filtri e strumenti): l'AppImage porta con sé Python e i suoi moduli, prima fuori dalla distro usata per crearla non partivano.
- **Lingua mancante nel contenitore**: se la compilazione pretende una lingua vera (GIMP vuole `en_US.UTF-8`), l'app la aggiunge e riprende da dove era.
- **Dipendenze di meson**: niente più pacchetti inesistenti ricavati dal numero di versione («lib>=-dev») o da parti che il progetto tiene spente.
- **Programmi con un servizio di sistema** (KDE Partition Manager, Btrfs Assistant): l'AppImage usa il servizio installato nel PC solo se è lo stesso programma; se la versione è diversa avvia il suo e lo toglie alla chiusura. Il log non dà più l'avviso falso «crede che il servizio sia già installato».

## 0.2.13

- **Programmi Rust e Go con file propri** (Blue Recorder): traduzioni, immagini e dati che il programma cerca accanto a sé, e che cargo e go non installano, entrano nel pacchetto insieme a lui. I comandi che avvia (`ffmpeg`, `xwininfo`) sono inclusi nell'AppImage e diventano dipendenze del .deb.
- **Errori all'avvio più chiari**: la Diagnosi riporta l'errore scritto dal programma e, se gli manca un suo file, non consiglia più di cambiare base.
- **Meno dati**: l'elenco dei pacchetti di Debian unstable non si scarica più due volte.
- **Log più ordinato**: in cima esito, problemi con la causa, tempi, dati scaricati e spazio; al centro le fasi in poche righe, con l'errore completo dove una si ferma; in fondo tutti i dettagli tecnici, con le righe ripetute raggruppate.
- **Stima di tempo e spazio** prima di compilare, che impara dalla velocità del PC.
- **Ricette di altre distribuzioni**: se Debian e Ubuntu non hanno il programma, l'app legge quella di un'altra loro versione, poi quelle di Arch, Flathub, AUR, Fedora, nixpkgs, Gentoo e Linux From Scratch. Ne prende le dipendenze e le opzioni; non esegue mai niente di quello che contengono, e scarica solo la ricetta di quel programma, quando serve.
- **AppImage più veloce da preparare**: simboli e licenze delle librerie si sistemano tutti insieme.
- **Ripresa**: con lo stesso archivio o repository di prima l'app riprende la compilazione già iniziata, senza riscaricare né riestrarre. Un archivio che sul sito non è cambiato non si riscarica.
- **Librerie più nuove compilate con tutti i core**, anche quelle che la distro fa un file per volta (embree, per Blender).
- **Programmi con Qt 5 e Qt 6** (Krita): si compilano con la stessa versione di Qt che usa la distro.
- **Immagini WebP, TIFF e TGA nei programmi Qt** (schermata iniziale di Kdenlive).
- **Script e plugin in Python**: nell'AppImage entra PyQt o PySide della stessa versione di Qt del programma (Krita).
- **AppImage più leggere**: restano fuori compilatori, prove interne e grandi moduli facoltativi che il programma non usa (FreeCAD da 985 a 642 MB). Le prove interne dei progetti non si compilano nemmeno.
- **Base scelta meglio**: contano le versioni richieste davvero per Linux, non quelle per macOS e Windows; se nessuna distro ha tutto, si parte da quella che ha di più.
- **Librerie che non vanno d'accordo con il progetto**: se una è di anni più vecchia del codice, l'app cerca una base che ha quella nuova; se è facoltativa e dà errori, la lascia fuori; se nel programma ce ne sono due copie, ricompila con quella della distro (Blender).
- **Disco quasi pieno**: le dipendenze si salvano solo se c'è lo spazio per farlo.
- **Progetti CMake più esigenti**: versione di Python diversa da quella attesa e file che la distro ha messo in una cartella insolita (Blender).

## 0.2.14

- **Librerie più nuove del programma** (Inkscape 1.4.4 con Poppler 26 su Debian Testing): l'app riconosce che manca solo l'adattamento, non un pacchetto. Usa le correzioni al codice di Debian, Arch, Fedora o Gentoo; se non bastano passa a una base con la libreria di prima, o dice nel log qual è la causa vera.
- **Correzioni della distro scelte meglio** (RetroArch): quelle che cambiano solo impostazioni e percorsi della distro restano fuori.
- **Parti facoltative in un altro archivio** (icone e font di RetroArch): se il Makefile le installa quando ci sono e il progetto dice dove stanno, l'app le scarica, solo le cartelle che servono.
- **Plugin e dati trovati dentro l'AppImage** (digiKam): i plugin che il programma cerca solo nella cartella di Qt e i file chiesti con il loro percorso completo. Prima foto, strumenti e mappa mancavano; in Calligra mancavano i modelli dei documenti.
- **Programmi in C++ con Python dentro** (Natron): moduli Python e parti di Qt per Python inclusi da subito, più i file interni di Clang che servono a shiboken.
- **Librerie divise in più pacchetti o cambiate** (KiCad): si aggiungono le altre parti della stessa libreria; se una versione nuova ha tolto dei file, si usa una base con quella di prima.
- **Funzioni facoltative** (QGIS): se la distro non ha la loro libreria si spegne solo quella funzione, invece di cambiare base.
- **Traduzioni spente di norma** (KiCad): se il progetto ha un interruttore per compilarle, l'app lo accende. Le prove per gli sviluppatori si spengono anche quando sono dichiarate su più righe.
- **Qt giusto e moduli Python** (QGIS): le intestazioni si prendono solo dalla versione di Qt usata dal progetto; le definizioni di PyQt che mancano si riconoscono e si installano; le librerie del programma stesso, di un'altra versione, restano fuori.
- **Compilazione ripresa, non rifatta** (QGIS): se il compilatore si ferma perché un'intestazione sta in un'altra cartella, l'app la aggiunge e continua da dove era. Prima ricompilava tutti i file.
- **Niente documentazione per programmatori** (QGIS): le opzioni della distro che la generano si scartano, perché in un'AppImage non serve e può durare più della compilazione.
- **Dati e moduli della distro solo se della stessa serie** (QGIS 4 con il 3 nei repository), moduli Python completati quando il programma ne porta solo un pezzo, versione letta anche da tag come «final-4_4_1».
- **Plugin di cifratura di QCA** (QGIS e programmi KDE): trovati anche sui PC che non hanno la loro cartella; prima l'archivio delle password di QGIS restava disattivato.
- **Librerie tolte dalla distro** (AbiWord su Debian Testing): con «Automatico» si passa alla base che le ha ancora; altrimenti la Diagnosi dice quale scegliere, senza altri tentativi. Niente più pacchetti inventati dai commenti di configure.
- **Fedora**: l'app esce anche in .rpm; i pacchetti .rpm fatti «Nel contenitore» non si fermano più per un nome di pacchetto sbagliato, e due finestre aperte insieme non si disturbano.
- **Icona e voce di menù** dei programmi che tengono i loro dati accanto all'eseguibile (Blue Recorder), senza rifare l'AppImage.

## 0.2.15

- **Dipendenze che la distro non ha** (Font Manager su Fedora): un nome sconosciuto non ferma più l'installazione di tutte le altre. L'app prova il pacchetto con lo stesso nome (`pkgconfig(yelp-tools)` → yelp-tools) e salta ciò che non esiste, scrivendolo nel log. Vale per Fedora, openSUSE, Debian e Ubuntu.
- **Programmi con librerie proprie su Fedora**: la creazione del .rpm si fermava dicendo che il programma non parte. Ora l'app trova le librerie in `lib64`, e il programma installato trova le sue in /usr/local, che Fedora di norma non guarda. Anche i .deb le registrano quando si installano.
- **Dipendenze di avvio su Fedora e openSUSE**: cercate con il nome esatto della libreria; quelle che la distro non ha non entrano nel .rpm, che altrimenti non si installerebbe.
- **Diagnosi**: spiega i pacchetti che la distro non ha; se non trova righe di errore, mostra le ultime del passo fallito.


## 0.2.16

- **Uso massimo della CPU su ogni core**: con 70% tutti i core dedicati lavorano al massimo al 70%, sul PC e nel contenitore. Prima 70% di 4 core diventava «3 core al 100%». Il limite vale anche per un solo processo pesante (per esempio il linker) e si cambia durante la compilazione. Resta fuori l'installazione dei pacchetti con la password. Le prove di avvio aspettano di più quando la CPU è limitata.


## 0.2.17

- **Contenitore con podman vecchi** (Ubuntu 22.04, Mint 21): la preparazione si fermava con «invalid argument "missing" for "--pull" flag». Ora usa solo opzioni che ogni versione di podman accetta.


## 0.2.18

- **Dati del PC nei log**: distro vera (anche MX e antiX, che si presentano come Debian), processore, core fisici e logici, RAM e swap. Se il limite della CPU cambia durante il lavoro, il cambio e il suo orario compaiono in cima al log.
- **Meno dati personali**: oltre a nome utente e cartella home, dai log spariscono il nome del PC, il nome dell'account, password e token negli indirizzi web e gli identificativi dei dischi.


## 0.2.19

- **Avviso di aggiornamento**: dopo un aggiornamento fatto nel contenitore «Aggiorna a…» restava anche se il programma era già aggiornato. Ora conta la versione davvero installata, e l'app ricorda da dove arrivano anche i programmi installati dal contenitore.
- **Barre di avanzamento**: due barre accanto al log, una per la fase e una per tutto il lavoro, più fedeli ai tempi veri.
- **Log**: quello del lavoro in corso non si può più cancellare dalla Cronologia, e se il file sparisce le righe non si perdono. Se manca qualcosa, la Diagnosi lo dice.


## 0.3.0

- **Nuovo nome: Crogiolo.** Impostazioni, cronologia e programmi installati restano.
- **Interfaccia nuova**: barra laterale, un passo alla volta, fasi del lavoro in elenco con la durata di ognuna, diagnosi nella finestra quando qualcosa non riesce, pagina «Informazioni», icona nuova.
- **Invia log su GitHub**: l'app mostra il testo, già senza dati personali, lo copia e apre la segnalazione nel browser. Non invia niente da sola.
- **Log in inglese** quando l'app è in inglese.
- **Sicurezza**: nel contenitore il progetto vede una cartella vuota al posto di quella dei pacchetti e non può cambiare gli strumenti che finiscono nelle AppImage; escono solo file .AppImage, .deb e .rpm. I nomi dei pacchetti presi dal progetto si controllano prima di passarli al gestore dei pacchetti, e i sottomoduli git non possono finire fuori dal progetto. Avviso per i link non protetti.
- **Contenitori**: spazio massimo predefinito 8 GB invece di 20 (chi lo ha già scelto tiene il suo). Se le dipendenze di un programma enorme non ci stanno si tolgono quelle, non la base. I sorgenti delle librerie ricompilate non restano nell'immagine.
- **Meno dati scaricati**: le correzioni della distro si scaricano una volta per lavoro.
- **Impostazioni**: se il file è rovinato se ne tiene una copia «.rotto» invece di perderlo.
- **AppImage di Crogiolo**, oltre a .deb, .rpm e sorgente: parte anche su distro più vecchie.
- **AppImage con la glibc inclusa**: quelle create con più script di avvio non partivano sulle distro più vecchie; ora sì.


## 0.3.1

- **Aggiornamento di Crogiolo con un clic**: avviso quando esce una versione nuova, con le novità; .deb, .rpm e AppImage. Ogni pacchetto si installa solo se è firmato da chi pubblica l'app. Il controllo è giornaliero e si può spegnere.
- **Invia log su GitHub**: si sceglie con quale browser aprire la pagina (anche Flatpak e Snap; la scelta resta), oppure si copiano l'indirizzo e il log per usarli in un altro browser o su un altro computer. La finestra resta aperta: se in quel browser non hai fatto l'accesso ne provi subito un altro.
- **Log più completi**: quante volte e per quanto il lavoro è stato in pausa (le pause non contano nei tempi), le azioni fatte nell'app prima e durante il lavoro, il formato con cui Crogiolo è installato e, nella Diagnosi, i tentativi fatti con opzioni di compatibilità. Password e indirizzi e-mail non si scrivono mai.
- **Versione vera dei progetti presi da git**: per esempio `3.6.0~dev+git20261230.943d468` invece di `0.0+git20261230.943d468`. Una versione di prova risulta più vecchia di quella definitiva con lo stesso numero, e chi ha il pacchetto `0.0` passa a quello nuovo.
- **Finestra**: si apre a 900×600 e, dopo averla massimizzata, torna sempre alla misura di prima.
- **Informazioni**: si legge se Crogiolo è installato come .deb, .rpm o AppImage, o compilato dal sorgente.
- **AppImage create**: contengono i moduli per scrivere con IBus e Fcitx, perché quelli del PC possono non andare d'accordo con le librerie incluse; la prova finale avvisa quando succede con altre librerie.
- **Codice C vecchio con compilatori nuovi**: `-std=gnu17` e `-fcommon` si provano insieme, con un tentativo in meno.
- **AppImage di Crogiolo**: browser, file e cartelle si aprono senza le librerie dell'AppImage.
- **Wayland**: la finestra di Crogiolo ha la sua icona nella barra del titolo e in quella delle applicazioni.
- **Log lunghi inviati a GitHub**: si tolgono prima le righe sui pacchetti installati, e ogni fase conserva la sua parte (prima poteva mancare tutta la compilazione). L'avviso sul file completo si nota di più e un pulsante apre la sua cartella.
- **Tempi dei passi**: la prova dell'AppImage ha la sua durata vera; con il limite della CPU non compare più «forwarding signal 18 to container» a lavoro finito.


## 0.3.2

- **Log senza testi incollati per sbaglio**: di ciò che si scrive nei campi entrano solo link di progetti, percorsi che esistono, nomi di pacchetto e versioni; del resto si scrive quanto è lungo. I log già salvati dalla 0.3.1 si ripuliscono quando si inviano o si esportano. Se nel campo del sorgente non c'è un link, l'app lo dice subito.
- **Programmi audio che usano JACK** (per esempio Qtractor): ALSA conta come uscita audio solo se il programma la usa per suonare, non solo per il MIDI. Nelle AppImage il collegamento a PipeWire ha le librerie della sua stessa versione, perciò funziona anche sulle distro con un PipeWire più vecchio. Quelle già create vanno rifatte.
- **Installati**: l'icona di un programma appena installato compare subito, senza riaprire Crogiolo.
- **AM e AppMan**: dopo l'aggiornamento con un clic registrano la versione nuova e non la riscaricano. Se Crogiolo l'ha installato un altro utente, l'app dice come aggiornarlo. Aggiornando dalla 0.3.1 la versione registrata resta ancora quella vecchia: si corregge da sola al primo aggiornamento fatto con AM o AppMan.
- **Chi usa Crogiolo da root**: gli strumenti per le AppImage si trovano anche nel contenitore.
