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

/// L'AppImage ha il collegamento, ma qui non ha trovato PipeWire.
pub fn bridge_unused(text: &str) -> bool {
    text.contains(NO_SERVER)
}

/// I programmi dell'AppDir usano solo JACK: lo chiamano direttamente e nessun altro sistema audio.
fn only_jack(needed: &std::collections::BTreeSet<String>) -> bool {
    const OTHERS: &[&str] = &["libasound.", "libpulse", "libportaudio", "librtaudio", "libopenal", "libpipewire", "libsndio", "libSDL2_mixer", "libQt5Multimedia", "libQt6Multimedia", "libgstreamer"];
    needed.contains("libjack.so.0") && !needed.iter().any(|n| OTHERS.iter().any(|o| n.starts_with(o)))
}

/// Il client JACK di PipeWire e la sua configurazione, dal sistema o dal pacchetto della distro.
fn pipewire_client(ctx: &Ctx) -> Option<(PathBuf, Option<PathBuf>)> {
    let find = |base: &Path| {
        let libs = std::fs::read_dir(base.join("usr/lib")).into_iter().flatten().flatten().map(|e| e.path());
        let lib = libs.chain([base.join("usr/lib"), base.join("usr/lib64")]).map(|d| d.join("pipewire-0.3/jack/libjack.so.0")).find(|p| p.is_file())?;
        let conf = base.join("usr/share/pipewire/jack.conf");
        Some((lib, conf.is_file().then_some(conf)))
    };
    if let Some(x) = find(Path::new("/")) {
        return Some(x);
    }
    let pm = crate::pkgmgr::current();
    if !crate::container::inside() || pm != crate::pkgmgr::Pm::Apt {
        return None;
    }
    // Il nome del pacchetto è cambiato con Ubuntu 22.10 e Debian 12.
    let pkg = pm.available(&["pipewire-jack".to_string(), "pipewire-audio-client-libraries".into()]).into_iter().next()?;
    let dir = std::env::temp_dir().join(format!("compila-installa-jack-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).ok()?;
    let get = "cd \"$0\" && apt-get download \"$1\" && for d in *.deb; do dpkg -x \"$d\" .; done".to_string();
    let step = crate::runner::Step::root("Client JACK di PipeWire", vec!["sh".into(), "-c".into(), get, dir.display().to_string(), pkg], None);
    if !crate::runner::run_steps(&[step], ctx) {
        return None;
    }
    find(&dir)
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
        _ci_jack="$APPDIR/usr/lib/compila-installa-jack"
        for _ci_f in /usr/lib/x86_64-linux-gnu /usr/lib/aarch64-linux-gnu /usr/lib64 /usr/lib; do
            if [ -e "$_ci_f/pipewire-0.3/jack/libjack.so.0" ]; then _ci_jack="$_ci_f/pipewire-0.3/jack"; break; fi
        done
        if [ ! -e /usr/share/pipewire/jack.conf ] && [ ! -e /etc/pipewire/jack.conf ] && [ -e "$APPDIR/usr/lib/compila-installa-jack/jack.conf" ]; then
            export PIPEWIRE_CONFIG_NAME="$APPDIR/usr/lib/compila-installa-jack/jack.conf"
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
    if !asked && !only_jack(&crate::runtime::own_needed(appdir)) {
        CAN_ADD.store(true, Ordering::SeqCst);
        return;
    }
    CAN_ADD.store(false, Ordering::SeqCst);
    let Some((lib, conf)) = pipewire_client(ctx) else {
        ctx.line("  ⚠ Il programma usa l'audio JACK: per usarlo serve un server JACK acceso sul PC.");
        return;
    };
    let to = appdir.join(DIR);
    let copied = std::fs::create_dir_all(&to).is_ok() && std::fs::copy(&lib, to.join("libjack.so.0")).is_ok();
    if let Some(c) = conf {
        let _ = std::fs::copy(c, to.join("jack.conf"));
    }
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

    #[test]
    fn programmi_solo_jack() {
        let n = |l: &[&str]| l.iter().map(|s| s.to_string()).collect();
        assert!(only_jack(&n(&["libjack.so.0", "libc.so.6"])));
        assert!(!only_jack(&n(&["libjack.so.0", "libasound.so.2"])));
        assert!(!only_jack(&n(&["libc.so.6"])));
        assert!(server_missing("a\njack server is not running or cannot be started\n"));
        assert!(!server_missing("JACK support: yes"));
        assert!(wants_audio("easyeffects: pw_manager.cpp:414\tCould not create PipeWire context"));
        assert!(wants_audio("easyeffects: pw_manager.cpp:420\tContext connection failed"));
        assert!(!wants_audio("PipeWire support: yes"));
    }
}
