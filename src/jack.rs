//! Programmi musicali che vogliono JACK. Sulla maggior parte dei PC non c'è un server JACK
//! acceso e questi programmi si chiudono subito. Due rimedi:
//! - se i sorgenti sanno usare anche l'audio normale (ALSA) si compila con quello;
//! - se sanno usare solo JACK, l'AppImage porta il client JACK di PipeWire, l'audio delle distro
//!   attuali: risponde lui al posto del server. Con un server JACK acceso si usa quello.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::runner::Ctx;

pub const DIR: &str = "usr/lib/compila-installa-jack";
/// Per ultimo: la sua cartella deve venire prima di quelle aggiunte dagli altri script.
const HOOK: &str = "apprun-hooks/compila-installa-zz-jack.sh";
/// Quello che l'AppImage scrive quando non trova né JACK né PipeWire.
const NO_SERVER: &str = "crogiolo: questo programma usa l'audio JACK";
/// Messaggi dei programmi che non trovano il server.
const MESSAGES: &[&str] = &[
    "jack server is not running", "Cannot connect to JACK", "JackServerNotRunning", "Can't connect to JACK", "cannot connect to jack",
    "JACK server not running", "Please start JACK", "Failed to connect to JACK", "could not connect to JACK", "Unable to connect to JACK",
    "jack server not running", "JackOpenError", "Cannot connect to server socket", NO_SERVER,
];

/// Segna la prova di avvio con PipeWire acceso.
pub const WITH_PIPEWIRE: &str = "CI_PROVA_PIPEWIRE";
/// Il collegamento a PipeWire manca e si può ancora aggiungere.
pub static CAN_ADD: AtomicBool = AtomicBool::new(false);
/// Il programma chiama direttamente JACK, anche se sa usare altri sistemi audio.
static CALLS_JACK: AtomicBool = AtomicBool::new(false);
/// Il programma usa il MIDI di ALSA (ALSA Sequencer).
static CALLS_MIDI: AtomicBool = AtomicBool::new(false);

/// Definizioni di RtAudio e RtMidi: ogni progetto che li usa sceglie così il tipo di audio.
const RT_JACK: &str = "-D__UNIX_JACK__";
const RT_ALSA: &str = "-D__LINUX_ALSA__";

/// La distro sceglie JACK, ma i sorgenti sanno usare anche ALSA, che ogni PC ha (PipeWire e
/// PulseAudio rispondono anche lì). Ritorna true se ha cambiato le opzioni.
pub fn prefer_alsa(options: &mut [String], dir: &Path) -> bool {
    let jack = |o: &String| o.split(['=', ' ']).any(|w| w == RT_JACK);
    if !options.iter().any(jack) || !mentions(dir, "__LINUX_ALSA__", 0) {
        return false;
    }
    for o in options.iter_mut() {
        *o = if o.contains(RT_ALSA) { o.replace(RT_JACK, "") } else { o.replace(RT_JACK, RT_ALSA) };
    }
    true
}

/// Adattamento per i programmi scritti per RtAudio 5 (vedi il file).
const RTAUDIO5: &str = include_str!("rtaudio5.h");

/// Il progetto conta i dispositivi audio come in RtAudio 5, ma qui c'è la 6, che compila lo stesso e
/// poi non ne trova nessuno. Ritorna l'opzione del compilatore che rimette il vecchio modo.
pub fn rtaudio5_flag(dir: &Path) -> Option<String> {
    let header = ["/usr/include/rtaudio/RtAudio.h", "/usr/local/include/rtaudio/RtAudio.h", "/usr/include/RtAudio.h"].iter().find_map(|f| std::fs::read_to_string(f).ok())?;
    let major = header.lines().find_map(|l| l.trim().strip_prefix("#define RTAUDIO_VERSION_MAJOR")?.trim().parse::<u32>().ok());
    if major.is_none_or(|m| m < 6) || !counts_devices(dir) {
        return None;
    }
    let file = dir.join(crate::detect::BUILD_DIR).join("ci-rtaudio5.h");
    std::fs::create_dir_all(file.parent()?).ok()?;
    std::fs::write(&file, RTAUDIO5).ok()?;
    Some(format!("-include {}", file.display()))
}

/// Usa RtAudio, conta i dispositivi e non conosce il modo della 6.
fn counts_devices(dir: &Path) -> bool {
    mentions(dir, "RtAudio.h", 0) && mentions(dir, "getDeviceCount", 0) && !mentions(dir, "getDeviceIds", 0) && !mentions(dir, "RTAUDIO_VERSION_MAJOR", 0)
}

/// Un sorgente C o C++ del progetto contiene questa parola.
fn mentions(dir: &Path, word: &str, depth: usize) -> bool {
    let mut dirs = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let (p, name) = (e.path(), e.file_name().to_string_lossy().into_owned());
        let Ok(t) = e.file_type() else { continue };
        if t.is_dir() {
            if depth < 6 && !name.starts_with('.') && name != crate::detect::BUILD_DIR {
                dirs.push(p);
            }
        } else if p.extension().is_some_and(|x| ["c", "cc", "cpp", "cxx", "h", "hpp"].iter().any(|k| x == *k))
            && std::fs::read(&p).is_ok_and(|b| crate::glibdata::contains(&b, word.as_bytes()))
        {
            return true;
        }
    }
    dirs.iter().any(|d| mentions(d, word, depth + 1))
}

/// Il programma dice che non trova il server JACK.
pub fn server_missing(text: &str) -> bool {
    text.lines().any(|l| MESSAGES.iter().any(|m| l.contains(m)))
}

/// Il programma usa JACK e resta aperto con una finestra d'errore: i suoi messaggi può mostrarli
/// solo lì dentro (Qtractor), quindi il server che manca non si legge da nessuna parte.
pub fn error_dialog(windows: &[crate::windows::Window]) -> bool {
    CALLS_JACK.load(Ordering::SeqCst) && windows.iter().any(crate::windows::Window::is_error)
}

/// La finestra d'errore può dipendere dal MIDI, che nel contenitore non c'è.
pub fn midi_absent() -> bool {
    CALLS_MIDI.load(Ordering::SeqCst) && !Path::new("/dev/snd/seq").exists()
}

/// L'AppImage ha il collegamento, ma qui non ha trovato PipeWire.
pub fn bridge_unused(text: &str) -> bool {
    text.contains(NO_SERVER)
}

/// I programmi dell'AppDir sanno suonare solo con JACK: lo chiamano direttamente e nessun altro
/// sistema audio. ALSA conta solo se la usano per suonare (`alsa_audio`): molti, come Qtractor, la
/// usano solo per il MIDI.
fn only_jack(needed: &std::collections::BTreeSet<String>, alsa_audio: impl Fn() -> bool) -> bool {
    const OTHERS: &[&str] = &["libpulse", "libportaudio", "librtaudio", "libopenal", "libpipewire", "libsndio", "libSDL2_mixer", "libQt5Multimedia", "libQt6Multimedia", "libgstreamer"];
    needed.contains("libjack.so.0")
        && !needed.iter().any(|n| OTHERS.iter().any(|o| n.starts_with(o)))
        && !(needed.iter().any(|n| n.starts_with("libasound.")) && alsa_audio())
}

/// Il client JACK di PipeWire, dal sistema o dai pacchetti della distro.
struct Client {
    jack: PathBuf,
    /// Libreria di PipeWire della stessa versione e la sua cartella di moduli: il client chiama
    /// funzioni che la libreria di un PC con una versione precedente non ha, e non partirebbe.
    library: PathBuf,
    modules: PathBuf,
    plugins: PathBuf,
    conf: PathBuf,
}

/// Moduli e plugin nominati da jack.conf o caricati dal client.
const MODULES: &[&str] = &["rt", "protocol-native", "client-node", "metadata"];
const PLUGINS: &[&str] = &["support/libspa-support.so", "support/libspa-dbus.so", "audiomixer/libspa-audiomixer.so", "control/libspa-control.so"];

fn client_in(base: &Path) -> Option<Client> {
    let libs = std::fs::read_dir(base.join("usr/lib")).into_iter().flatten().flatten().map(|e| e.path());
    libs.chain([base.join("usr/lib"), base.join("usr/lib64")]).find_map(|d| {
        let c = Client {
            jack: d.join("pipewire-0.3/jack/libjack.so.0"),
            library: d.join("libpipewire-0.3.so.0"),
            modules: d.join("pipewire-0.3"),
            plugins: d.join("spa-0.2"),
            conf: base.join("usr/share/pipewire/jack.conf"),
        };
        let native = c.modules.join("libpipewire-module-protocol-native.so");
        let there = [&c.jack, &c.library, &c.conf, &native, &c.plugins.join(PLUGINS[0])].iter().all(|p| p.is_file());
        there.then_some(c)
    })
}

fn pipewire_client(ctx: &Ctx) -> Option<Client> {
    // L'AppImage si può rifare più volte nello stesso lavoro: i pacchetti si scaricano una volta.
    let dir = std::env::temp_dir().join(format!("compila-installa-jack-{}", std::process::id()));
    if let Some(x) = client_in(Path::new("/")).or_else(|| client_in(&dir)) {
        return Some(x);
    }
    let pm = crate::pkgmgr::current();
    if !crate::container::inside() || pm != crate::pkgmgr::Pm::Apt {
        return None;
    }
    // Alcuni nomi sono cambiati: il client con Ubuntu 22.10 e Debian 12, la libreria con Ubuntu 24.04
    // e Debian 13.
    let mut pkgs = Vec::new();
    for names in [&["pipewire-jack", "pipewire-audio-client-libraries"][..], &["libpipewire-0.3-0t64", "libpipewire-0.3-0"], &["libpipewire-0.3-modules"], &["libspa-0.2-modules"], &["pipewire-bin"]] {
        pkgs.push(pm.available(&names.iter().map(|n| n.to_string()).collect::<Vec<_>>()).into_iter().next()?);
    }
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).ok()?;
    let get = "cd \"$0\" && apt-get download \"$@\" && for d in *.deb; do dpkg -x \"$d\" . && rm -f \"$d\"; done".to_string();
    let argv = ["sh".to_string(), "-c".into(), get, dir.display().to_string()].into_iter().chain(pkgs).collect();
    let step = crate::runner::Step::root("Client JACK di PipeWire", argv, None);
    if !crate::runner::run_steps(&[step], ctx) {
        return None;
    }
    client_in(&dir)
}

/// Copia il client e le sue parti nell'AppDir. I moduli facoltativi che la distro non ha si saltano.
fn copy_client(c: &Client, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to.join("moduli"))?;
    std::fs::copy(&c.jack, to.join("libjack.so.0"))?;
    std::fs::copy(&c.library, to.join("libpipewire-0.3.so.0"))?;
    std::fs::copy(&c.conf, to.join("jack.conf"))?;
    for m in MODULES.iter().map(|m| format!("libpipewire-module-{m}.so")).filter(|m| c.modules.join(m).is_file()) {
        std::fs::copy(c.modules.join(&m), to.join("moduli").join(&m))?;
    }
    for p in PLUGINS.iter().filter(|p| c.plugins.join(p).is_file()) {
        let dest = to.join("spa").join(p);
        std::fs::create_dir_all(dest.parent().unwrap_or(to))?;
        std::fs::copy(c.plugins.join(p), dest)?;
    }
    Ok(())
}

/// Il programma si è chiuso e i messaggi dicono che non ha trovato JACK o una scheda audio.
pub fn wants_audio(text: &str) -> bool {
    server_missing(text) || pipewire_missing(text) || text.lines().any(|l| l.starts_with("ALSA lib") && ["cannot find card", "Invalid CTL", "libasound_module_ctl"].iter().any(|k| l.contains(k)))
}

/// Il programma parla direttamente con PipeWire e qui non lo trova (EasyEffects, Helvum).
fn pipewire_missing(text: &str) -> bool {
    const FAILED: &[&str] = &["could not", "couldn't", "can't", "cannot", "failed", "unable", "not running", "no such file"];
    text.lines().map(str::to_lowercase).any(|l| (["pipewire", "pw.conf"].iter().any(|k| l.contains(k)) || l.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').any(|w| w.starts_with("pw_"))) && FAILED.iter().any(|f| l.contains(f)))
}

/// Una sessione audio come sul desktop: PipeWire e chi collega i programmi agli altoparlanti.
/// Senza, i programmi restano ad aspettare l'audio e sembrano aperti.
pub const SESSION: &str = "pipewire >/dev/null 2>&1 & p=$!; sleep 1; w=; if command -v wireplumber >/dev/null 2>&1; then wireplumber >/dev/null 2>&1 & w=$!; sleep 1; fi; \"$@\"; r=$?; kill $w $p 2>/dev/null; exit $r";

/// Altoparlanti finti per la prova di avvio (`config` è la .config della prova).
pub fn fake_speakers(config: &Path) {
    let d = config.join("pipewire/pipewire.conf.d");
    let _ = std::fs::create_dir_all(&d);
    let _ = std::fs::write(
        d.join("prova.conf"),
        "context.objects = [ { factory = adapter args = { factory.name = support.null-audio-sink node.name = prova \
         media.class = Audio/Sink object.linger = true audio.position = [ FL FR ] } } ]\n",
    );
}

/// PipeWire per la prova di avvio: sul PC c'è, nel contenitore si installa quando serve.
pub fn service_ready(ctx: &Ctx) -> bool {
    let there = || crate::detect::which("pipewire").is_some();
    if there() {
        return true;
    }
    let pm = crate::pkgmgr::current();
    if !crate::container::inside() || pm != crate::pkgmgr::Pm::Apt {
        return false;
    }
    let pkgs = pm.missing(&pm.available(&["pipewire", "pipewire-alsa", "wireplumber"].map(String::from)));
    !pkgs.is_empty() && crate::runner::run_steps(&[crate::runner::Step::root("PipeWire per la prova di avvio", pm.install_cmd(&pkgs), None)], ctx) && there()
}

/// All'avvio: server JACK acceso → la libreria di sempre; altrimenti, se c'è PipeWire, il suo
/// client (quello del PC, se c'è). Deve funzionare anche con «set -e».
const HOOK_TEXT: &str = r#"# crogiolo: programma che usa l'audio JACK.
if [ "${CI_JACK_DECISO:-}" != "$APPDIR" ]; then
    CI_JACK_DECISO="$APPDIR"; export CI_JACK_DECISO
    _ci_acceso=""
    for _ci_f in /proc/[0-9]*/comm; do
        _ci_n=""
        { read -r _ci_n < "$_ci_f"; } 2>/dev/null || true
        case "$_ci_n" in jackd|jackdbus|jackdmp) _ci_acceso=1; break ;; esac
    done
    _ci_run="${PIPEWIRE_RUNTIME_DIR:-${XDG_RUNTIME_DIR:-/run/user/$(id -u 2>/dev/null || true)}}"
    if [ -n "$_ci_acceso" ]; then
        :
    elif [ -S "$_ci_run/${PIPEWIRE_REMOTE:-pipewire-0}" ]; then
        _ci_jack=""
        for _ci_f in /usr/lib/x86_64-linux-gnu /usr/lib/aarch64-linux-gnu /usr/lib64 /usr/lib; do
            if [ -e "$_ci_f/pipewire-0.3/jack/libjack.so.0" ]; then _ci_jack="$_ci_f/pipewire-0.3/jack"; break; fi
        done
        if [ -z "$_ci_jack" ]; then
            # Libreria, moduli e configurazione della stessa versione: quelli del PC possono non andare.
            _ci_jack="$APPDIR/usr/lib/compila-installa-jack"
            export PIPEWIRE_MODULE_DIR="$_ci_jack/moduli" SPA_PLUGIN_DIR="$_ci_jack/spa"
            if [ ! -e /etc/pipewire/jack.conf ] && [ ! -e "${XDG_CONFIG_HOME:-${HOME:-}/.config}/pipewire/jack.conf" ]; then
                export PIPEWIRE_CONFIG_NAME="$_ci_jack/jack.conf"
            fi
        fi
        export CI_JACK_CARTELLA="$_ci_jack"
        if [ -n "${CI_GLIBC_INCLUSA:-}" ]; then
            export CI_LIBRERIE_INCLUSE="$_ci_jack:$CI_LIBRERIE_INCLUSE"
        else
            export LD_LIBRARY_PATH="$_ci_jack${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
        fi
    else
        echo "crogiolo: questo programma usa l'audio JACK, ma su questo PC non trovo né un server JACK acceso né PipeWire. Avvia JACK (per esempio con QjackCtl) e riprova." >&2
    fi
fi
unset _ci_acceso _ci_f _ci_n _ci_run _ci_jack
true
"#;

/// Aggiunge il collegamento a PipeWire se i programmi sanno usare solo JACK, o se all'avvio hanno
/// detto che manca il server (`asked`).
pub fn add_bridge(appdir: &Path, asked: bool, ctx: &Ctx) {
    let needed = crate::runtime::own_needed(appdir);
    CALLS_JACK.store(needed.contains("libjack.so.0"), Ordering::SeqCst);
    let midi = needed.iter().any(|n| n.starts_with("libasound.")) && crate::runtime::own_calls(appdir, "snd_seq_");
    CALLS_MIDI.store(midi, Ordering::SeqCst);
    if !asked && !only_jack(&needed, || crate::runtime::own_calls(appdir, "snd_pcm_")) {
        CAN_ADD.store(true, Ordering::SeqCst);
        return;
    }
    CAN_ADD.store(false, Ordering::SeqCst);
    let Some(client) = pipewire_client(ctx) else {
        ctx.line("  ⚠ Il programma usa l'audio JACK: per usarlo serve un server JACK acceso sul PC.");
        return;
    };
    let copied = copy_client(&client, &appdir.join(DIR)).is_ok();
    if copied && crate::package::write_hook(&appdir.join(HOOK), HOOK_TEXT).is_ok() {
        ctx.line("  Il programma usa l'audio JACK: aggiungo il collegamento a PipeWire, così funziona anche senza un server JACK acceso.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_normale_al_posto_di_jack() {
        let d = std::env::temp_dir().join(format!("ci-jack-{}", std::process::id()));
        std::fs::create_dir_all(d.join("src")).unwrap();
        let mut o = vec!["LIBS=-ljack -lrtaudio".to_string(), "CPPFLAGS=-D__UNIX_JACK__ -DX".into()];
        assert!(!prefer_alsa(&mut o, &d));
        std::fs::write(d.join("src/audio.cc"), "#elif defined __LINUX_ALSA__\n").unwrap();
        assert!(prefer_alsa(&mut o, &d));
        assert_eq!(o, ["LIBS=-ljack -lrtaudio", "CPPFLAGS=-D__LINUX_ALSA__ -DX"]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn programmi_per_rtaudio_5() {
        let d = std::env::temp_dir().join(format!("ci-rtaudio-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("a.cc"), "#include \"RtAudio.h\"\nint n = dac.getDeviceCount();\n").unwrap();
        assert!(counts_devices(&d));
        std::fs::write(d.join("b.cc"), "auto v = dac.getDeviceIds();\n").unwrap();
        assert!(!counts_devices(&d));
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Il client va nell'AppImage con la libreria e i moduli della sua versione, e l'avvio li usa
    /// insieme: con la sola libjack il programma non parte sui PC con un PipeWire precedente.
    #[test]
    fn client_completo() {
        let d = std::env::temp_dir().join(format!("ci-pipewire-{}", std::process::id()));
        let lib = d.join("usr/lib/x86_64-linux-gnu");
        let put = |p: PathBuf| {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "x").unwrap();
        };
        put(lib.join("pipewire-0.3/jack/libjack.so.0"));
        assert!(client_in(&d).is_none(), "manca il resto");
        for f in ["libpipewire-0.3.so.0", "pipewire-0.3/libpipewire-module-protocol-native.so", "pipewire-0.3/libpipewire-module-client-node.so", "spa-0.2/support/libspa-support.so"] {
            put(lib.join(f));
        }
        put(d.join("usr/share/pipewire/jack.conf"));
        let (app, run) = (d.join("app"), d.join("run"));
        copy_client(&client_in(&d).unwrap(), &app.join(DIR)).unwrap();
        std::fs::create_dir_all(&run).unwrap();
        let socket = std::os::unix::net::UnixListener::bind(run.join("pipewire-0")).unwrap();
        let script = format!("set -e\n{HOOK_TEXT}\necho \"$CI_JACK_CARTELLA|${{PIPEWIRE_MODULE_DIR:-}}|${{SPA_PLUGIN_DIR:-}}\"");
        let o = std::process::Command::new("sh")
            .args(["-c", &script])
            .env("APPDIR", &app)
            .env("PIPEWIRE_RUNTIME_DIR", &run)
            .env_remove("CI_JACK_DECISO")
            .env_remove("PIPEWIRE_REMOTE")
            .output()
            .unwrap();
        drop(socket);
        let out = String::from_utf8_lossy(&o.stdout).trim().to_string();
        let ours = app.join(DIR);
        // Sul PC di chi prova può esserci già il client della distro, o un server JACK acceso.
        if out.starts_with(&ours.display().to_string()) {
            assert_eq!(out, format!("{0}|{0}/moduli|{0}/spa", ours.display()));
        }
        assert!(o.status.success());
        assert!(ours.join("moduli/libpipewire-module-client-node.so").is_file() && ours.join("spa/support/libspa-support.so").is_file());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn programmi_solo_jack() {
        let n = |l: &[&str]| l.iter().map(|s| s.to_string()).collect();
        assert!(only_jack(&n(&["libjack.so.0", "libc.so.6"]), || false));
        assert!(!only_jack(&n(&["libjack.so.0", "libasound.so.2"]), || true));
        assert!(only_jack(&n(&["libjack.so.0", "libasound.so.2"]), || false), "ALSA solo per il MIDI");
        assert!(!only_jack(&n(&["libjack.so.0", "libpulse.so.0"]), || false));
        assert!(!only_jack(&n(&["libc.so.6"]), || false));
        assert!(server_missing("a\njack server is not running or cannot be started\n"));
        assert!(!server_missing("JACK support: yes"));
        assert!(wants_audio("easyeffects: pw_manager.cpp:414\tCould not create PipeWire context"));
        assert!(wants_audio("easyeffects: pw_manager.cpp:420\tContext connection failed"));
        assert!(!wants_audio("PipeWire support: yes"));
    }
}
