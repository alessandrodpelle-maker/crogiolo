//! Dipendenze che servono solo all'avvio del programma e che né la compilazione né
//! dpkg-shlibdeps vedono: moduli QML (`import QtQuick.Controls`), plugin di Qt (SVG,
//! Wayland, piattaforma) e, dalla prova di avvio, moduli Python e librerie mancanti.
//!
//! Prima di creare il pacchetto si installano sul sistema (così il programma parte qui) e
//! si scrivono tra le dipendenze del pacchetto (così parte anche su un altro PC). Dopo,
//! una prova di avvio senza finestre conferma che il programma parte davvero.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::pkgmgr::Pm;

/// Versione di Qt usata dagli eseguibili (5 o 6), dalle librerie collegate.
pub fn qt_major(root: &Path) -> Option<u8> {
    // PyQt e PySide presi da pip portano la loro copia di Qt, con i suoi plugin: non è quella
    // della distro e non va mescolata.
    let private = |p: &Path| p.components().any(|c| c.as_os_str() == "python");
    let own_qt = !files(root, &|p| private(p) && p.file_name().is_some_and(|n| {
        let n = n.to_string_lossy();
        n.starts_with("libQt5Core") || n.starts_with("libQt6Core")
    }))
    .is_empty();
    let needed = needed_by(root, &|p| !(own_qt && private(p)));
    if needed.iter().any(|l| l.starts_with("libQt6")) {
        Some(6)
    } else if needed.iter().any(|l| l.starts_with("libQt5")) {
        Some(5)
    } else {
        None
    }
}

/// Librerie dichiarate (NEEDED) dagli ELF sotto `root`.
pub fn needed_libs(root: &Path) -> BTreeSet<String> {
    needed_by(root, &|_| true)
}

/// Librerie dichiarate dai programmi e dai moduli propri dell'AppDir, non da quelle di altri
/// (usr/lib e le copie dei file di sistema).
pub fn own_needed(appdir: &Path) -> BTreeSet<String> {
    needed_by(&appdir.join("usr"), &|p| is_own(appdir, p))
}

/// File del programma, non una libreria della distro né un'aggiunta dell'app.
fn is_own(appdir: &Path, p: &Path) -> bool {
    p.parent() != Some(appdir.join("usr/lib").as_path()) && !p.to_string_lossy().contains("/compila-installa-")
}

/// I file del programma chiamano una funzione che comincia così e che sta in una libreria?
pub fn own_calls(appdir: &Path, prefix: &str) -> bool {
    files(&appdir.join("usr"), &|p| is_own(appdir, p) && crate::package::is_elf(p)).chunks(200).any(|some| {
        std::process::Command::new("readelf")
            .args(["--dyn-syms", "-W"])
            .args(some)
            .env("LC_ALL", "C")
            .output()
            .is_ok_and(|o| calls(&String::from_utf8_lossy(&o.stdout), prefix))
    })
}

/// «12: 0000000000000000 0 FUNC GLOBAL DEFAULT UND snd_pcm_open@ALSA_0.9 (3)» nell'elenco di readelf.
fn calls(symbols: &str, prefix: &str) -> bool {
    symbols.lines().any(|l| l.split_once(" UND ").is_some_and(|(_, n)| n.trim_start().starts_with(prefix)))
}

fn needed_by(root: &Path, keep: &dyn Fn(&Path) -> bool) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    // Molti file per volta: un readelf per ognuno costa secondi con i programmi grandi.
    for some in files(root, &|p| keep(p) && crate::package::is_elf(p)).chunks(200) {
        let Ok(o) = std::process::Command::new("readelf").args(["-d", "-W"]).args(some).env("LC_ALL", "C").output() else { continue };
        for l in String::from_utf8_lossy(&o.stdout).lines() {
            if l.contains("(NEEDED)")
                && let Some(n) = l.split('[').nth(1).and_then(|r| r.split(']').next())
            {
                out.insert(n.to_string());
            }
        }
    }
    out
}

/// File sotto `dir` (senza cartelle di compilazione, .git e simili) che passano il filtro.
fn files(dir: &Path, keep: &dyn Fn(&Path) -> bool) -> Vec<PathBuf> {
    fn walk(d: &Path, depth: usize, keep: &dyn Fn(&Path) -> bool, out: &mut Vec<PathBuf>) {
        if depth > 10 || out.len() > 20_000 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(d) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                // _build-ci resta: lì ci sono i .qml generati dalla compilazione (es. mx-tools
                // riscrive «import QtCore» in «import Qt.labs.settings» con Qt < 6.5).
                if !name.starts_with('.') && name != "_pkg-ci" && name != "_build-ci-altro" {
                    walk(&p, depth + 1, keep, out);
                }
            } else if ft.is_file() && keep(&p) {
                out.push(p);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, 0, keep, &mut out);
    out
}

/// Moduli QML che la prova di avvio ha chiesto per nome: nessun file del progetto li importa.
static ASKED_QML: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

pub fn ask_qml(missing: &[LaunchMissing]) {
    let mut asked = ASKED_QML.lock().unwrap();
    for m in missing {
        if let LaunchMissing::Qml(m) = m
            && !asked.contains(m)
        {
            asked.push(m.clone());
        }
    }
}

/// Stile dei controlli scelto nel codice C++: «QQuickStyle::setStyle("org.kde.desktop")» carica quel
/// modulo senza nessun import. Quelli di Qt («Fusion») arrivano già con QtQuick.Controls.
fn styles_in_code(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for call in ["QQuickStyle::setStyle(", "QQuickStyle::setFallbackStyle("] {
        for part in text.split(call).skip(1) {
            let arg = part.split(')').next().unwrap_or("");
            if let Some(name) = arg.split('"').nth(1)
                && name.contains('.')
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
            {
                out.push(name.to_string());
            }
        }
    }
    out
}

/// Moduli QML che nessun file .qml importa: chiesti dalla prova di avvio o scelti come stile nel
/// codice. Gli strumenti di Qt non li vedono, quindi nell'AppImage li mette l'app.
pub fn named_qml(dir: &Path) -> Vec<String> {
    let mut named = ASKED_QML.lock().unwrap().clone();
    for f in files(dir, &|p| p.extension().is_some_and(|x| ["cpp", "cc", "cxx"].iter().any(|e| x == *e))) {
        named.extend(styles_in_code(&std::fs::read_to_string(&f).unwrap_or_default()));
    }
    named.sort();
    named.dedup();
    named
}

/// Moduli QML importati dai file .qml del progetto (con la versione, se c'è) e stili scelti nel
/// codice, tranne quelli che il progetto definisce da sé.
pub fn qml_imports(dir: &Path) -> Vec<(String, Option<u32>)> {
    let own = own_qml_modules(dir);
    let mut out: Vec<(String, Option<u32>)> = Vec::new();
    for f in files(dir, &|p| p.extension().is_some_and(|x| x == "qml")) {
        let Ok(text) = std::fs::read_to_string(&f) else {
            continue;
        };
        for (m, v) in parse_imports(&text) {
            let mine = own
                .iter()
                .any(|o| m == *o || m.starts_with(&format!("{o}.")));
            if !mine && !out.iter().any(|(x, _)| *x == m) {
                out.push((m, v));
            }
        }
    }
    // Senza file QML il programma non usa QML: inutile leggere il codice.
    if !out.is_empty() {
        for m in named_qml(dir) {
            if !own.contains(&m) && !out.iter().any(|(x, _)| *x == m) {
                out.push((m, None));
            }
        }
    }
    out.sort();
    out
}

pub fn parse_imports(text: &str) -> Vec<(String, Option<u32>)> {
    let mut out = Vec::new();
    for l in text.lines() {
        let Some(rest) = l.trim().strip_prefix("import ") else {
            continue;
        };
        let mut w = rest.split_whitespace();
        let Some(m) = w.next() else { continue };
        // Import di cartelle («import "./parti"») e di JavaScript: non sono moduli.
        if m.starts_with('"') || m.starts_with('\'') {
            continue;
        }
        let m = m.trim_end_matches(';');
        if !m
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
        {
            continue;
        }
        let ver = w
            .next()
            .and_then(|v| v.split('.').next())
            .and_then(|v| v.parse().ok());
        out.push((m.to_string(), ver));
    }
    out
}

/// Moduli QML del progetto stesso: `qt_add_qml_module(... URI X)` e file qmldir `module X`.
pub fn own_qml_modules(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for f in files(dir, &|p| {
        p.file_name()
            .is_some_and(|n| n == "CMakeLists.txt" || n == "qmldir")
    }) {
        let Ok(text) = std::fs::read_to_string(&f) else {
            continue;
        };
        let words: Vec<&str> = text.split_whitespace().collect();
        for w in words.windows(2) {
            if w[0] == "URI" || w[0] == "module" {
                let m = w[1].trim_matches(|c| c == '"' || c == ')');
                if !m.is_empty() {
                    out.push(m.to_string());
                }
            }
        }
    }
    out
}

/// Pacchetto Debian/Ubuntu di un modulo QML: «QtQuick.Controls» → qml6-module-qtquick-controls
/// (Qt 6), qml-module-qtquick-controls2 (Qt 5 con versione 2).
fn apt_qml_package(module: &str, ver: Option<u32>, qt: u8) -> String {
    // Gli stili dei controlli (QtQuick.Controls.Material…) stanno nel pacchetto dei controlli.
    let base = if module.starts_with("QtQuick.Controls.") {
        "QtQuick.Controls"
    } else {
        module
    };
    let dashed = base.to_lowercase().replace('.', "-");
    if qt == 6 {
        format!("qml6-module-{dashed}")
    } else if base == "QtQuick.Controls" && ver == Some(2) {
        "qml-module-qtquick-controls2".into()
    } else if ["QtQuick", "QtQuick.Window", "QtQuick.Templates"].contains(&base) {
        // Con Qt 5 questi hanno la versione nel nome.
        format!("qml-module-{dashed}2")
    } else {
        format!("qml-module-{dashed}")
    }
}

/// Il programma usa immagini SVG (file .svg nel progetto o libreria Qt Svg): serve il
/// plugin delle immagini SVG di Qt, altrimenti le icone restano vuote.
pub fn uses_svg(source: &Path, root: &Path) -> bool {
    needed_libs(root).iter().any(|l| l.contains("Svg"))
        || !files(source, &|p| p.extension().is_some_and(|x| x == "svg")).is_empty()
}

/// Il programma porta immagini in formati che Qt legge solo con i plugin aggiuntivi (la schermata
/// iniziale di Kdenlive è in WebP): senza, al loro posto resta un buco.
pub fn uses_extra_images(source: &Path) -> bool {
    !files(source, &|p| p.extension().is_some_and(|x| ["webp", "tga", "tif", "tiff", "icns"].iter().any(|e| x.eq_ignore_ascii_case(e)))).is_empty()
}

/// Pacchetti che servono all'avvio, per il gestore indicato. Non controlla se esistono:
/// ci pensa chi li installa (i nomi che non esistono si saltano).
pub fn runtime_packages(pm: Pm, source: &Path, root: &Path) -> Vec<String> {
    let Some(qt) = qt_major(root) else {
        return vec![];
    };
    let imports = qml_imports(source);
    let svg = uses_svg(source, root);
    let mut v: Vec<String> = Vec::new();
    if uses_extra_images(source) {
        v.push(
            match (pm, qt) {
                (Pm::Apt, 6) => "qt6-image-formats-plugins",
                (Pm::Apt, _) => "qt5-image-formats-plugins",
                (Pm::Zypper, 6) => "qt6-imageformats",
                (Pm::Zypper, _) => "libqt5-qtimageformats",
                (Pm::Dnf, 6) => "qt6-qtimageformats",
                (Pm::Dnf, _) => "qt5-qtimageformats",
                (Pm::Pacman, 6) => "qt6-imageformats",
                (Pm::Pacman, _) => "qt5-imageformats",
            }
            .into(),
        );
    }
    match pm {
        Pm::Apt => {
            if qt == 6 {
                // Plugin di piattaforma (X11/XWayland) e Wayland nativo.
                v.extend(["qt6-qpa-plugins".into(), "qt6-wayland".into()]);
                if svg {
                    // Debian 12: qt6-svg-plugins; Ubuntu 24.04 e Mint 22: dentro libqt6svg6.
                    v.extend(["qt6-svg-plugins".into(), "libqt6svg6".into()]);
                }
                if !imports.is_empty() {
                    // Moduli di base che QtQuick carica sempre.
                    for m in [
                        "qml6-module-qtquick",
                        "qml6-module-qtquick-window",
                        "qml6-module-qtqml-workerscript",
                    ] {
                        v.push(m.into());
                    }
                    if imports
                        .iter()
                        .any(|(m, _)| m.starts_with("QtQuick.Controls"))
                    {
                        v.push("qml6-module-qtquick-templates".into());
                    }
                }
            } else {
                v.push("qtwayland5".into());
                if svg {
                    v.push("libqt5svg5".into());
                }
            }
            for (m, ver) in &imports {
                v.push(apt_qml_package(m, *ver, qt));
            }
        }
        Pm::Dnf => {
            let p = if qt == 6 { "qt6-" } else { "qt5-" };
            v.push(format!("{p}qtwayland"));
            if svg {
                v.push(format!("{p}qtsvg"));
            }
            if !imports.is_empty() {
                v.push(format!("{p}qtdeclarative"));
                if qt == 5 {
                    v.push("qt5-qtquickcontrols2".into());
                }
            }
        }
        Pm::Zypper => {
            if qt == 6 {
                v.extend(["qt6-wayland".into()]);
                if svg {
                    v.push("qt6-svg".into());
                }
                if !imports.is_empty() {
                    v.push("qt6-declarative-imports".into());
                }
            } else {
                v.push("libqt5-qtwayland".into());
                if svg {
                    v.push("libqt5-qtsvg".into());
                }
                if !imports.is_empty() {
                    v.extend([
                        "libqt5-qtdeclarative".into(),
                        "libqt5-qtquickcontrols2".into(),
                    ]);
                }
            }
        }
        Pm::Pacman => {
            let p = if qt == 6 { "qt6-" } else { "qt5-" };
            v.push(format!("{p}wayland"));
            if svg {
                v.push(format!("{p}svg"));
            }
            if !imports.is_empty() {
                v.push(format!("{p}declarative"));
                if qt == 5 {
                    v.push("qt5-quickcontrols2".into());
                }
            }
        }
    }
    let mut seen = BTreeSet::new();
    v.retain(|p| seen.insert(p.clone()));
    v
}

// ------------------------------------------------------------------ prova di avvio

/// Cosa manca secondo l'errore stampato dal programma all'avvio.
#[derive(Debug, PartialEq)]
pub enum LaunchMissing {
    /// Modulo QML, es. «QtQuick.Controls».
    Qml(String),
    /// Libreria condivisa, es. «libfoo.so.2».
    Lib(String),
    /// Modulo Python, es. «gi».
    Python(String),
    /// Schema delle impostazioni (GSettings), es. «org.mate.interface».
    Schema(String),
}

/// Legge l'uscita di una prova di avvio e riconosce le dipendenze mancanti.
pub fn parse_launch(output: &str) -> Vec<LaunchMissing> {
    let mut v = Vec::new();
    for l in output.lines() {
        // module "QtQuick.Controls" plugin "qtquickcontrols2plugin" not found
        // module "QtQuick.Dialogs" is not installed
        if let Some(rest) = l.split("module \"").nth(1)
            && (l.contains("not found") || l.contains("is not installed"))
            && let Some(m) = rest.split('"').next()
        {
            push(&mut v, LaunchMissing::Qml(m.to_string()));
        }
        if let Some(rest) = l.split("error while loading shared libraries: ").nth(1)
            && let Some(lib) = rest.split(':').next()
        {
            push(&mut v, LaunchMissing::Lib(lib.trim().to_string()));
        }
        // GLib-GIO-ERROR **: Settings schema 'org.mate.interface' is not installed
        if let Some(id) = l.split("Settings schema '").nth(1).and_then(|r| r.split_once("' is not installed")).map(|(n, _)| n) {
            push(&mut v, LaunchMissing::Schema(id.to_string()));
        }
        // ModuleNotFoundError: No module named 'gi.repository' → «gi»
        // Lo stesso da un modulo compilato di PySide: «could not import module 'PySide2.QtCore'».
        if let Some(rest) = l.split("No module named ").nth(1).or_else(|| l.split("ImportError: could not import module ").nth(1)) {
            let m = rest
                .trim_matches(|c| c == '\'' || c == '"' || c == ' ')
                .split(['.', '\'', '"'])
                .next()
                .unwrap_or("");
            if !m.is_empty() {
                push(&mut v, LaunchMissing::Python(m.to_string()));
            }
        }
    }
    v
}

/// L'errore con cui si è fermato un programma in Rust («panicked at …»), in Go («panic: …») o in C++
/// («what(): …»), con il punto del sorgente quando c'è. Vale il primo: gli altri ne sono la conseguenza.
pub fn panic_message(output: &str) -> Option<String> {
    let lines: Vec<&str> = output.lines().map(str::trim).collect();
    let short = |s: &str| s.chars().take(220).collect::<String>();
    for (i, l) in lines.iter().enumerate() {
        if let Some((_, at)) = l.split_once(" panicked at ") {
            // Fino a Rust 1.72 il messaggio era sulla stessa riga: «'messaggio', file.rs:1:2».
            if let Some((m, place)) = at.strip_prefix('\'').and_then(|r| r.rsplit_once("', ")) {
                return Some(short(&format!("{m} ({place})")));
            }
            let m = lines.get(i + 1).copied().unwrap_or("");
            return Some(short(&format!("{m} ({})", at.trim_end_matches(':'))));
        }
        if let Some(m) = l.strip_prefix("panic: ").or_else(|| l.strip_prefix("what():")) {
            return Some(short(m.trim()));
        }
    }
    None
}

/// Il programma non ha trovato un suo file: cambiare base non serve.
pub fn own_file_missing(message: &str) -> bool {
    ["No such file or directory", "NotFound", "no such file or directory"].iter().any(|x| message.contains(x))
}

/// «modulo Python «gi»»…, per il log e la Diagnosi.
pub fn missing_names(v: &[LaunchMissing]) -> Vec<String> {
    v.iter()
        .map(|m| match m {
            LaunchMissing::Qml(n) => format!("modulo QML «{n}»"),
            LaunchMissing::Lib(n) => format!("libreria «{n}»"),
            LaunchMissing::Python(n) => format!("modulo Python «{n}»"),
            LaunchMissing::Schema(n) => format!("schema delle impostazioni «{n}»"),
        })
        .collect()
}

fn push(v: &mut Vec<LaunchMissing>, m: LaunchMissing) {
    if !v.contains(&m) {
        v.push(m);
    }
}

/// Pacchetti candidati per ciò che manca all'avvio.
pub fn launch_packages(pm: Pm, missing: &[LaunchMissing], qt: Option<u8>) -> Vec<String> {
    let mut v = Vec::new();
    for m in missing {
        match m {
            LaunchMissing::Qml(module) => match pm {
                Pm::Apt => {
                    let qt = qt.unwrap_or(6);
                    v.push(apt_qml_package(module, None, qt));
                    // La versione non si sa: con Qt 5 i controlli sono due pacchetti diversi.
                    let two = apt_qml_package(module, Some(2), qt);
                    if !v.contains(&two) {
                        v.push(two);
                    }
                }
                Pm::Dnf => v.push(if qt == Some(5) {
                    "qt5-qtquickcontrols2".into()
                } else {
                    "qt6-qtdeclarative".into()
                }),
                Pm::Zypper => v.push("qt6-declarative-imports".into()),
                Pm::Pacman => v.push("qt6-declarative".into()),
            },
            // rpm conosce il pacchetto dal nome esatto della libreria.
            LaunchMissing::Lib(lib) if matches!(pm, Pm::Dnf | Pm::Zypper) => v.push(format!("{lib}()(64bit)")),
            LaunchMissing::Lib(lib) => {
                let stem = lib.split(".so").next().unwrap_or(lib);
                let stem = stem.strip_prefix("lib").unwrap_or(stem).to_string();
                let found = crate::deps::resolve(&[crate::deps::Missing::Lib(stem)]);
                v.extend(
                    found
                        .into_iter()
                        .filter(|s| s.selected)
                        .filter_map(|s| s.packages.into_iter().next()),
                );
            }
            LaunchMissing::Schema(id) => {
                // Un file può contenere anche gli schemi «figli»: si risale il nome.
                let mut keys = Vec::new();
                let mut n = id.as_str();
                while n.matches('.').count() > 0 {
                    keys.push(format!("schema:{n}"));
                    n = n.rsplit_once('.').map_or("", |(a, _)| a);
                }
                let found = crate::index::lookup(pm, &keys);
                v.extend(keys.iter().find_map(|k| found.get(k)).and_then(|p| p.first()).cloned());
            }
            LaunchMissing::Python(module) => {
                let m = module.to_lowercase().replace('_', "-");
                v.push(match (pm, m.as_str()) {
                    (Pm::Apt, "gi") => "python3-gi".into(),
                    (Pm::Apt, _) => format!("python3-{m}"),
                    (Pm::Dnf, "gi") => "python3-gobject".into(),
                    (Pm::Dnf, _) => format!("python3-{m}"),
                    (Pm::Zypper, "gi") => "python3-gobject".into(),
                    (Pm::Zypper, _) => format!("python3-{m}"),
                    (Pm::Pacman, "gi") => "python-gobject".into(),
                    (Pm::Pacman, _) => format!("python-{m}"),
                });
            }
        }
    }
    v
}

/// Esito di una prova di avvio.
pub struct Launch {
    /// Il programma è partito (è ancora vivo dopo qualche secondo o è uscito senza errori).
    pub ok: bool,
    pub missing: Vec<LaunchMissing>,
    /// Prima riga d'errore utile, per il log.
    pub error: Option<String>,
}

/// Come `Command::output`, ma non resta mai appeso: un programma che lascia processi in sottofondo
/// tiene aperta l'uscita, e aspettarne la fine vorrebbe dire aspettare loro. L'uscita va in due
/// file, il tempo ha un limite, e alla fine si chiude tutto quello che la prova ha avviato.
pub fn output_within(mut cmd: std::process::Command, secs: u32) -> std::io::Result<std::process::Output> {
    use std::os::unix::process::CommandExt;
    static TURN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let turn = TURN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let base = std::env::temp_dir().join(format!("compila-installa-uscita-{}-{turn}", std::process::id()));
    let (out, err) = (base.with_extension("out"), base.with_extension("err"));
    // Nel contenitore manca: un programma da terminale direbbe «Error opening terminal: unknown».
    if std::env::var("TERM").map_or(true, |t| matches!(t.as_str(), "" | "dumb" | "unknown")) {
        cmd.env("TERM", "xterm");
    }
    // Da una cartella vuota, come con un doppio clic: da quella dei sorgenti troverebbe dati che
    // su un altro PC non ci sono.
    let empty = base.with_extension("cartella");
    if cmd.get_current_dir().is_none() && std::fs::create_dir_all(&empty).is_ok() {
        use std::os::unix::fs::PermissionsExt;
        // La prova può girare da utente normale.
        let _ = std::fs::set_permissions(&empty, std::fs::Permissions::from_mode(0o777));
        cmd.current_dir(&empty);
    }
    cmd.stdout(std::fs::File::create(&out)?).stderr(std::fs::File::create(&err)?);
    // SAFETY: setsid è ammessa tra fork ed exec, e non tocca la memoria del processo.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = cmd.spawn()?;
    let end = std::time::Instant::now() + std::time::Duration::from_secs(secs.into());
    let mut status = child.try_wait()?;
    while status.is_none() && std::time::Instant::now() < end {
        std::thread::sleep(std::time::Duration::from_millis(50));
        status = child.try_wait()?;
    }
    kill_session(child.id());
    let status = match status {
        Some(s) => s,
        None => {
            let _ = child.kill();
            child.wait()?;
            // Come dice `timeout` quando deve chiudere con la forza: era ancora aperto.
            std::os::unix::process::ExitStatusExt::from_raw(137 << 8)
        }
    };
    let o = std::process::Output { status, stdout: std::fs::read(&out)?, stderr: std::fs::read(&err)? };
    let _ = std::fs::remove_file(out);
    let _ = std::fs::remove_file(err);
    let _ = std::fs::remove_dir_all(empty);
    Ok(o)
}

/// Chiude i processi rimasti della sessione aperta da `output_within`.
fn kill_session(sid: u32) {
    for e in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<i32>().ok()) else { continue };
        let stat = std::fs::read_to_string(e.path().join("stat")).unwrap_or_default();
        // Dopo il nome tra parentesi: stato, padre, gruppo, sessione.
        let session = stat.rsplit_once(')').and_then(|(_, r)| r.split_whitespace().nth(3)?.parse::<u32>().ok());
        if session == Some(sid) {
            // SAFETY: semplice segnale a un processo della nostra prova.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
    }
}

/// Variabili per provare un programma dalla cartella del pacchetto, prima di installarlo: librerie,
/// moduli Python, dati e impostazioni (GSettings), che da installato starebbero in /usr/local.
/// La seconda parte è la cartella provvisoria con gli schemi compilati, da cancellare dopo.
pub fn staged_env(local: &Path, libs: &[String]) -> (Vec<(String, String)>, Option<PathBuf>) {
    let mut env = vec![("LD_LIBRARY_PATH".to_string(), libs.join(":"))];
    let share = local.join("share");
    env.push(("XDG_DATA_DIRS".into(), format!("{}:/usr/local/share:/usr/share", share.display())));
    let mut py: Vec<String> = Vec::new();
    let libs = ["lib", "lib64"].into_iter().filter_map(|d| std::fs::read_dir(local.join(d)).ok());
    for e in libs.flatten().flatten() {
        if e.file_name().to_string_lossy().starts_with("python3") {
            for d in ["dist-packages", "site-packages"] {
                let p = e.path().join(d);
                if p.is_dir() {
                    py.push(p.display().to_string());
                }
            }
        }
    }
    if !py.is_empty() {
        py.sort();
        env.push(("PYTHONPATH".into(), py.join(":")));
        // La prova non deve lasciare i suoi «__pycache__» nel pacchetto.
        env.push(("PYTHONDONTWRITEBYTECODE".into(), "1".into()));
    }
    let schemas = share.join("glib-2.0/schemas");
    let mut tmp = None;
    if schemas.is_dir() {
        let t = std::env::temp_dir().join(format!("compila-installa-schemi-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&t);
        let ok = std::process::Command::new("glib-compile-schemas")
            .arg(format!("--targetdir={}", t.display()))
            .arg(&schemas)
            .output()
            .is_ok_and(|o| o.status.success());
        if ok {
            env.push(("GSETTINGS_SCHEMA_DIR".into(), t.display().to_string()));
        }
        tmp = Some(t);
    }
    (env, tmp)
}

/// Avvia `program args` senza finestre (Qt offscreen, niente display) per qualche secondo,
/// con una home temporanea: così la prova non tocca le impostazioni dell'utente.
pub fn try_launch(program: &Path, args: &[&str], env: &[(String, String)]) -> Launch {
    let home = std::env::temp_dir().join(format!("compila-installa-prova-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&home);
    let mut c = std::process::Command::new("timeout");
    let secs = crate::cpulimit::patience(8);
    c.args(["-k", "3", &secs.to_string()])
        .arg(std::path::absolute(program).unwrap_or_else(|_| program.to_path_buf()))
        .args(args)
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_DATA_HOME", home.join(".local/share"))
        .env("XDG_CACHE_HOME", home.join(".cache"))
        .env("XDG_RUNTIME_DIR", &home)
        .env("QT_QPA_PLATFORM", "offscreen")
        .env("LC_ALL", "C.UTF-8")
        .env("APPIMAGE_EXTRACT_AND_RUN", "1")
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .stdin(std::process::Stdio::null());
    for (k, v) in env {
        c.env(k, v);
    }
    let res = output_within(c, secs + 12);
    let _ = std::fs::remove_dir_all(&home);
    let Ok(o) = res else {
        return Launch {
            ok: true,
            missing: vec![],
            error: None,
        };
    };
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    let missing = parse_launch(&text);
    let error = text
        .lines()
        .map(str::trim)
        .find(|l| {
            l.contains("not found")
                || l.contains("not installed")
                || l.contains("error while loading")
                || l.contains("No module named")
                || l.contains("ImportError: could not import module")
                || l.contains("failed to load")
        })
        .map(|l| l.chars().take(200).collect());
    Launch {
        ok: missing.is_empty(),
        missing,
        error,
    }
}

/// Programma da provare: quello del file .desktop (Exec=), altrimenti quello col nome del
/// pacchetto in bin. Ritorna il nome (relativo a bin) e se è grafico.
pub fn program_to_try(local: &Path, name: &str) -> Option<(String, bool)> {
    let apps = local.join("share/applications");
    let mut desktops: Vec<PathBuf> = std::fs::read_dir(&apps)
        .map(|r| {
            r.flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == "desktop"))
                .collect()
        })
        .unwrap_or_default();
    desktops.sort();
    for d in desktops {
        let Ok(text) = std::fs::read_to_string(&d) else {
            continue;
        };
        let terminal = text.lines().any(|l| l.trim() == "Terminal=true");
        if let Some(exec) = text.lines().find_map(|l| l.strip_prefix("Exec="))
            && let Some(first) = exec.split_whitespace().next()
        {
            let base = first.rsplit('/').next().unwrap_or(first).to_string();
            if local.join("bin").join(&base).is_file() {
                return Some((base, !terminal));
            }
        }
    }
    local
        .join("bin")
        .join(name)
        .is_file()
        .then(|| (name.to_string(), false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn funzioni_chiamate() {
        let s = "   Num:    Value          Size Type    Bind   Vis      Ndx Name\n    12: 0000000000000000     0 FUNC    GLOBAL DEFAULT  UND snd_seq_open@ALSA_0.9 (3)\n    13: 0000000000001139    22 FUNC    GLOBAL DEFAULT   14 snd_pcm_mia\n";
        assert!(calls(s, "snd_seq_"));
        assert!(!calls(s, "snd_pcm_"), "definita dal programma, non chiamata");
    }

    #[test]
    fn errore_del_programma() {
        let blue = "thread 'main' (29308) panicked at gui/src/fluent.rs:16:12:\ncalled `Result::unwrap()` on an `Err` value: Os { code: 2, kind: NotFound, message: \"No such file or directory\" }\nthread 'main' (29308) panicked at /usr/src/rustc-1.99.1/library/core/src/panicking.rs:225:5:\npanic in a function that cannot unwind";
        let m = panic_message(blue).unwrap();
        assert!(m.ends_with("(gui/src/fluent.rs:16:12)") && own_file_missing(&m), "{m}");
        assert_eq!(panic_message("thread 'main' panicked at 'boh', src/main.rs:1:2").as_deref(), Some("boh (src/main.rs:1:2)"));
        assert_eq!(panic_message("  what():  basic_string").as_deref(), Some("basic_string"));
        assert_eq!(panic_message("Gtk-WARNING: x"), None);
    }

    #[test]
    fn moduli_python_non_ancora_installati() {
        let d = std::env::temp_dir().join(format!("ci-staging-{}", std::process::id()));
        std::fs::create_dir_all(d.join("lib/python3.14/dist-packages/mio")).unwrap();
        let (env, _) = staged_env(&d, &["/x".to_string()]);
        let py = env.iter().find(|(k, _)| k == "PYTHONPATH").map(|(_, v)| v.clone());
        assert_eq!(py, Some(d.join("lib/python3.14/dist-packages").display().to_string()));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn prova_mai_appesa() {
        let run = |script: &str, secs| {
            let mut c = std::process::Command::new("sh");
            c.args(["-c", script]);
            let t = std::time::Instant::now();
            let o = output_within(c, secs).unwrap();
            assert!(t.elapsed().as_secs() < 10);
            (o.status.code(), String::from_utf8_lossy(&o.stdout).into_owned())
        };
        // Un processo lasciato in sottofondo tiene aperta l'uscita.
        assert_eq!(run("sleep 41 & setsid sleep 12 & echo ciao; exit 3", 30), (Some(3), "ciao\n".into()));
        assert_eq!(run("echo ecco; sleep 42", 1), (Some(137), "ecco\n".into()));
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(!std::process::Command::new("pgrep").args(["-x", "-f", "sleep 4[12]"]).output().is_ok_and(|o| o.status.success()));
    }

    #[test]
    fn stile_scelto_nel_codice() {
        let t = "QQuickStyle::setStyle(QStringLiteral(\"org.kde.desktop\"));\nQQuickStyle::setFallbackStyle(\"Fusion\"); QApplication::setStyle(\"a.b\");";
        assert_eq!(super::styles_in_code(t), ["org.kde.desktop"]);
    }

    #[test]
    fn qml_imports_parsed() {
        let t = "import QtQuick 2.15\nimport QtQuick.Controls\nimport QtQuick.Controls.Material\n\
                 import \"./parts\"\nimport MxTools.Ui 1.0\nimport Qt.labs.settings 1.0\n";
        let v = parse_imports(t);
        assert!(v.contains(&("QtQuick".into(), Some(2))));
        assert!(v.contains(&("QtQuick.Controls".into(), None)));
        assert!(!v.iter().any(|(m, _)| m.starts_with('"')));
        assert_eq!(
            apt_qml_package("QtQuick.Controls.Material", None, 6),
            "qml6-module-qtquick-controls"
        );
        assert_eq!(
            apt_qml_package("Qt.labs.settings", None, 6),
            "qml6-module-qt-labs-settings"
        );
        assert_eq!(
            apt_qml_package("QtQml.WorkerScript", None, 6),
            "qml6-module-qtqml-workerscript"
        );
        assert_eq!(
            apt_qml_package("QtQuick.Window", None, 5),
            "qml-module-qtquick-window2"
        );
        assert_eq!(
            apt_qml_package("QtQuick.Controls", Some(2), 5),
            "qml-module-qtquick-controls2"
        );
    }

    #[test]
    fn own_modules_skipped() {
        let d = std::env::temp_dir().join(format!("ci-qml-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("qml")).unwrap();
        std::fs::write(
            d.join("CMakeLists.txt"),
            "qt_add_qml_module(app URI MxTools VERSION 1.0 QML_FILES qml/Main.qml)",
        )
        .unwrap();
        std::fs::write(
            d.join("qml/Main.qml"),
            "import QtQuick\nimport QtQuick.Layouts\nimport MxTools.Ui\n",
        )
        .unwrap();
        let v: Vec<String> = qml_imports(&d).into_iter().map(|(m, _)| m).collect();
        assert_eq!(v, vec!["QtQuick", "QtQuick.Layouts"]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn launch_errors() {
        let out = "QQmlApplicationEngine failed to load component\n\
                   qrc:/MxTools/qml/Main.qml:2:1: module \"QtQuick.Controls\" plugin \"qtquickcontrols2plugin\" not found\n\
                   foo: error while loading shared libraries: libbar.so.3: cannot open shared object file\n\
                   ModuleNotFoundError: No module named 'gi.repository'\n";
        let v = parse_launch(out);
        assert_eq!(
            v,
            vec![
                LaunchMissing::Qml("QtQuick.Controls".into()),
                LaunchMissing::Lib("libbar.so.3".into()),
                LaunchMissing::Python("gi".into()),
            ]
        );
        assert_eq!(parse_launch("ImportError: could not import module 'PySide2.QtCore'"), [LaunchMissing::Python("PySide2".into())]);
        assert_eq!(
            launch_packages(Pm::Apt, &v[..1], Some(6)),
            vec!["qml6-module-qtquick-controls"]
        );
        assert_eq!(
            launch_packages(Pm::Apt, &v[2..], Some(6)),
            vec!["python3-gi"]
        );
    }
}
