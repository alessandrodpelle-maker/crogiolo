//! Programmi scritti in Python o JavaScript (GJS): ciò che usano non è collegato come una
//! libreria C, quindi né la compilazione né linuxdeploy lo vedono. Qui si leggono gli
//! `import` del programma, si trovano nella distro i moduli Python e le descrizioni delle
//! librerie GObject (typelib) che gli servono, si installano se mancano e si copiano
//! nell'AppImage.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::runner::Ctx;

/// Moduli Python della distro dentro l'AppDir: Python di Debian e Ubuntu li cerca lì anche
/// con PYTHONHOME.
pub const PY_DIR: &str = "usr/lib/python3/dist-packages";
/// Elenco (in PY_DIR) dei moduli presi dalla distro.
const COPIED: &str = ".ci-moduli";
/// Typelib dentro l'AppDir.
pub const GIR_DIR: &str = "usr/lib/girepository-1.0";

/// Moduli che le librerie nominano ma che servono solo a chi sviluppa.
const DEV_ONLY: &[&str] = &[
    "setuptools", "pkg_resources", "pip", "pytest", "nose", "sphinx", "wheel", "distutils", "cython", "Cython", "mypy",
    "IPython", "tox", "hypothesis", "mock", "matplotlib_inline",
];

/// Nomi di primo livello importati da un sorgente Python (esclusi quelli relativi).
pub fn python_imports(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut add = |n: &str| {
        let n = n.trim().split(['.', ' ', ';', '#']).next().unwrap_or("");
        if !n.is_empty()
            && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            && !n.starts_with(|c: char| c.is_ascii_digit())
        {
            out.insert(n.to_string());
        }
    };
    for l in text.lines() {
        let t = l.trim_start();
        if let Some(r) = t.strip_prefix("import ") {
            r.split(',').for_each(&mut add);
        } else if let Some(r) = t.strip_prefix("from ")
            && let Some((m, _)) = r.split_once(" import")
            && !m.trim_start().starts_with('.')
        {
            add(m);
        }
        // «__import__('pkg_resources')», «import_module("x.y")»
        for call in ["__import__(", "import_module("] {
            for r in t.split(call).skip(1) {
                if let Some(q) = r.chars().next().filter(|c| *c == '\'' || *c == '"')
                    && let Some(m) = r[1..].split(q).next().filter(|m| !m.starts_with('.'))
                {
                    add(m);
                }
            }
        }
    }
    out
}

/// Librerie GObject usate da un sorgente Python o JavaScript: (nome, versione se scritta).
pub fn gi_namespaces(text: &str) -> Vec<(String, Option<String>)> {
    let mut out: Vec<(String, Option<String>)> = Vec::new();
    let mut add = |n: &str, v: Option<String>| {
        let n = n.trim();
        if n.is_empty() || !n.starts_with(|c: char| c.is_ascii_uppercase()) || !n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return;
        }
        match out.iter_mut().find(|(x, _)| x == n) {
            Some((_, old)) => {
                if old.is_none() {
                    *old = v;
                }
            }
            None => out.push((n.to_string(), v)),
        }
    };
    let quoted = |s: &str| -> Vec<String> {
        s.split(['\'', '"']).skip(1).step_by(2).map(str::to_string).collect()
    };
    // gi.require_version('Gtk', '4.0')
    for part in text.split("require_version(").skip(1) {
        let q = quoted(part.split(')').next().unwrap_or(""));
        if let [n, v, ..] = &q[..] {
            add(n, Some(v.clone()));
        }
    }
    // gi.require_versions({'Gtk': '4.0', …})
    for part in text.split("require_versions(").skip(1) {
        for p in quoted(part.split(')').next().unwrap_or("")).chunks(2) {
            if let [n, v] = p {
                add(n, Some(v.clone()));
            }
        }
    }
    // from gi.repository import Gtk, Gio as G  (anche tra parentesi, su più righe)
    for part in text.split("from gi.repository import").skip(1) {
        let part = part.trim_start_matches([' ', '\t']);
        let list = match part.strip_prefix('(') {
            Some(r) => r.split(')').next().unwrap_or(""),
            None => part.lines().next().unwrap_or(""),
        };
        for l in list.lines() {
            for n in l.split('#').next().unwrap_or("").split(',') {
                add(n.split(" as ").next().unwrap_or(""), None);
            }
        }
    }
    // GJS: import Gtk from 'gi://Gtk?version=4.0'
    for part in text.split("gi://").skip(1) {
        let u = part.split(['\'', '"', '`']).next().unwrap_or("");
        let (n, q) = u.split_once('?').unwrap_or((u, ""));
        add(n, q.strip_prefix("version=").map(str::to_string));
    }
    // GJS vecchio stile: imports.gi.versions.Gtk = '3.0', imports.gi.Gtk, const {Gtk} = imports.gi
    for part in text.split("imports.gi.").skip(1) {
        if let Some(r) = part.strip_prefix("versions.") {
            let n: String = r.chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
            let v = quoted(r.lines().next().unwrap_or("")).first().cloned();
            add(&n, v);
        } else {
            let n: String = part.chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
            add(&n, None);
        }
    }
    // Perl: use Gtk3; Glib::Object::Introspection->setup(basename => 'X', version => '1.0', …)
    for l in text.lines() {
        let m = l.trim().strip_prefix("use ").map(|r| r.trim_end_matches(';').split_whitespace().next().unwrap_or(""));
        if m == Some("Gtk3") {
            add("Gtk", Some("3.0".into()));
        }
    }
    for part in text.split("Introspection->setup").skip(1) {
        let q = quoted(part.split(';').next().unwrap_or(""));
        if let [n, v, ..] = &q[..]
            && part.contains("basename")
            && v.starts_with(|c: char| c.is_ascii_digit())
        {
            add(n, Some(v.clone()));
        }
    }
    for (i, _) in text.match_indices("imports.gi;") {
        if let Some(open) = text[..i].rfind('{') {
            for n in text[open + 1..i].split('}').next().unwrap_or("").split(',') {
                add(n.split(':').next().unwrap_or(""), None);
            }
        }
    }
    out
}

fn read_text(p: &Path) -> Option<String> {
    let m = std::fs::metadata(p).ok()?;
    if m.len() > 4 << 20 {
        return None;
    }
    String::from_utf8(std::fs::read(p).ok()?).ok()
}

/// Libreria standard di Python nell'AppDir («usr/lib/python3.14/json/…»). I pacchetti lì accanto no:
/// con «/usr/local» Meson, CMake e make installano i moduli del programma in
/// «lib/python3.14/dist-packages» (Debian, Ubuntu) o «site-packages» (le altre distro).
fn is_stdlib(s: &str) -> bool {
    s.strip_prefix("usr/lib/python3.")
        .and_then(|r| r.split_once('/'))
        .is_some_and(|(_, r)| !r.starts_with("dist-packages/") && !r.starts_with("site-packages/"))
}

/// File di testo del programma nell'AppDir: .py, .js e gli script in usr/bin.
/// Nella cartella dei moduli Python ci sono sia quelli del programma (meson li installa lì) sia
/// quelli della distro copiati dopo, elencati in [`COPIED`]: contano solo i primi.
fn sources(appdir: &Path) -> Vec<(PathBuf, String)> {
    sources_of(appdir, "")
}

/// Come [`sources`], per una cartella che corrisponde a `at` dell'AppDir: con «usr» va bene
/// «usr/local» di un pacchetto .deb. I percorsi restituiti sono quelli che avrebbe nell'AppDir.
fn sources_of(appdir: &Path, at: &str) -> Vec<(PathBuf, String)> {
    let copied = std::fs::read_to_string(appdir.join(PY_DIR).join(COPIED)).unwrap_or_default();
    let copied: BTreeSet<&str> = copied.lines().collect();
    let from_distro = |r: &Path| {
        r.strip_prefix(PY_DIR)
            .ok()
            .and_then(|r| r.components().next())
            .is_some_and(|c| copied.contains(&*c.as_os_str().to_string_lossy()))
    };
    crate::package::list_files(appdir)
        .into_iter()
        .map(|f| (Path::new(at).join(&f), appdir.join(f)))
        .filter(|(r, file)| {
            let s = r.to_string_lossy();
            !is_stdlib(&s)
                && !from_distro(r)
                && (s.ends_with(".py")
                    || s.ends_with(".js")
                    || s.ends_with(".in")
                    || s.starts_with("usr/bin/")
                    || (s.starts_with("usr/libexec/") && !s.contains('.'))
                    // Script senza estensione in altre cartelle (usr/share/<programma>/<programma>).
                    || (r.extension().is_none() && starts_with_interpreter(file)))
        })
        .filter_map(|(r, file)| read_text(&file).map(|t| (r, t)))
        .collect()
}

/// La prima riga è «#!… python» o «#!… gjs»?
fn starts_with_interpreter(p: &Path) -> bool {
    use std::io::Read;
    let mut b = [0u8; 100];
    let n = std::fs::File::open(p).and_then(|mut f| f.read(&mut b)).unwrap_or(0);
    let first = b[..n].split(|c| *c == b'\n').next().unwrap_or(&[]);
    first.starts_with(b"#!") && ([&b"python"[..], b"gjs", b"perl"].iter().any(|n| crate::glibdata::contains(first, n)))
}

/// Risorse GResource (programmi GJS e Python moderni): il codice sta lì dentro, non in file.
fn resource_texts(appdir: &Path) -> Vec<String> {
    crate::package::list_files(appdir)
        .into_iter()
        .filter(|r| r.extension().is_some_and(|x| x == "gresource"))
        .filter_map(|r| std::fs::read(appdir.join(r)).ok())
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .collect()
}

/// Dal Python della distro: per ogni nome, dove sta il modulo (stdlib esclusa) o niente.
fn find_modules(names: &BTreeSet<String>) -> Vec<(String, Found)> {
    if names.is_empty() {
        return vec![];
    }
    const PROG: &str = "import sys, importlib.util as u\n\
std = getattr(sys, 'stdlib_module_names', ())\n\
for n in sys.argv[1:]:\n\
\x20   if n in std or n in sys.builtin_module_names or n == '__main__':\n\
\x20       print(n, 'std', sep='\\t'); continue\n\
\x20   try: s = u.find_spec(n)\n\
\x20   except Exception: s = None\n\
\x20   p = None\n\
\x20   if s is not None:\n\
\x20       p = s.origin if s.origin and s.origin not in ('built-in', 'frozen', 'namespace') else None\n\
\x20       if s.submodule_search_locations: p = list(s.submodule_search_locations)[0]\n\
\x20   print(n, p or 'no', sep='\\t')\n";
    let out = std::process::Command::new("python3")
        .args(["-I", "-c", PROG])
        .args(names)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    out.lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(n, p)| {
            let f = match p {
                "std" => Found::Std,
                "no" => Found::Missing,
                p => Found::At(PathBuf::from(p)),
            };
            (n.to_string(), f)
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
enum Found {
    Std,
    Missing,
    At(PathBuf),
}

/// Pacchetti Debian di alcuni moduli Python: quello dell'indice dei file, poi i nomi usuali.
/// Tutti insieme: l'indice è grande e leggerlo per ogni modulo (FreeCAD ne nomina decine che non
/// ci sono) prendeva venti secondi.
fn python_packages(modules: &[&String]) -> Vec<(String, Vec<String>)> {
    let pm = crate::pkgmgr::current();
    let key = |m: &str| format!("py:{m}");
    let keys: Vec<String> = modules.iter().map(|m| key(m)).collect();
    let found = crate::index::lookup(pm, &keys);
    let usual = |m: &str| {
        let l = m.to_lowercase();
        [format!("python3-{l}"), format!("python3-{}", l.replace('_', "-"))]
    };
    let unknown: Vec<String> = modules.iter().filter(|m| found.get(&key(m)).is_none_or(Vec::is_empty)).flat_map(|m| usual(m)).collect();
    let there: BTreeSet<String> = if unknown.is_empty() { BTreeSet::new() } else { pm.available(&unknown).into_iter().collect() };
    modules
        .iter()
        .map(|m| {
            let mut v: Vec<String> = found.get(&key(m)).cloned().unwrap_or_default();
            // Più pacchetti possono fornire lo stesso nome: prima «python3-<nome>».
            v.sort_by_key(|p| (!p.starts_with("python3-"), p.len()));
            if v.is_empty() {
                v = usual(m).into_iter().filter(|p| there.contains(p)).collect();
            }
            v.truncate(1);
            (m.to_string(), v)
        })
        .collect()
}

/// Dipendenze d'uso dichiarate per il programma (python3-…, gir1.2-…): dal debian/control del
/// progetto e dal pacchetto con lo stesso nome nella distro. Valgono per i programmi
/// interpretati, dove la compilazione non può accorgersi che mancano.
pub fn declared_runtime(dir: &Path, name: &str) -> Vec<String> {
    let mut text = String::new();
    if let Ok(t) = std::fs::read_to_string(dir.join("debian/control")) {
        text.push_str(&t);
        text.push('\n');
    }
    if let Some(t) = crate::runner::capture("apt-cache", &["show", "--no-all-versions", name]) {
        text.push_str(&t);
    }
    let mut v: Vec<String> = Vec::new();
    let mut inside = false;
    for l in text.lines() {
        if !l.starts_with([' ', '\t']) {
            inside = l.starts_with("Depends:");
        }
        if !inside {
            continue;
        }
        for d in l.trim_start_matches("Depends:").split([',', '|']) {
            let n = d.trim().split([' ', '(', ':', '[']).next().unwrap_or("");
            if (n.starts_with("python3-") || n.starts_with("gir1.2-")) && !v.iter().any(|x| x == n) {
                v.push(n.to_string());
            }
        }
    }
    v
}

/// La cartella del modulo c'è, ma il programma ci mette solo qualche file in più (QGIS installa un
/// plugin in «PyQt6/uic/widget-plugins»): il modulo vero è quello della distro.
fn only_additions(module: &Path) -> bool {
    module.is_dir()
        && std::fs::read_dir(module).is_ok_and(|mut d| {
            !d.any(|e| e.is_ok_and(|e| e.path().is_file() && e.path().extension().is_some_and(|x| x == "py" || x == "so" || x == "pyc")))
        })
}

fn copy_path(from: &Path, to: &Path) -> bool {
    if only_additions(to) && from.join("__init__.py").is_file() {
        // «cp -n» non tocca i file del programma, ma con certe versioni segnala un errore.
        let _ = std::process::Command::new("cp").arg("-rLn").arg(from.join(".")).arg(to).stderr(std::process::Stdio::null()).status();
        return to.join("__init__.py").is_file();
    }
    if to.exists() {
        return true;
    }
    if let Some(d) = to.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    // -L: i pacchetti Debian mettono spesso collegamenti verso /usr/share.
    std::process::Command::new("cp")
        .arg("-rL")
        .arg(from)
        .arg(to)
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Cartelle (relative all'AppDir) delle librerie installate da pip insieme al programma: le
/// loro dipendenze le ha già risolte pip. Il programma stesso ha il file REQUESTED.
fn pip_packages(appdir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for r in crate::package::list_files(appdir) {
        let info = r.parent().unwrap_or(Path::new(""));
        if r.file_name().is_none_or(|n| n != "RECORD")
            || info.extension().is_none_or(|x| x != "dist-info")
            || appdir.join(info).join("REQUESTED").exists()
        {
            continue;
        }
        let base = info.parent().unwrap_or(Path::new(""));
        let text = std::fs::read_to_string(appdir.join(&r)).unwrap_or_default();
        let tops: BTreeSet<&str> = text
            .lines()
            .filter_map(|l| l.split([',', '/']).next())
            .filter(|t| !t.is_empty() && *t != ".." && !t.ends_with(".dist-info"))
            .collect();
        out.extend(tops.into_iter().map(|t| base.join(t)));
    }
    out
}

/// Librerie Python della distro che il programma si copia nella sua cartella (Blender con numpy):
/// contano come quelle di pip. Le loro prove e i loro strumenti nominano mezza distro (sympy,
/// jedi, mypy), e il programma non li usa. Fuori dalle cartelle solite, dove c'è il programma stesso.
fn copied_packages(appdir: &Path, system: &Path) -> Vec<PathBuf> {
    let mut out: BTreeSet<PathBuf> = BTreeSet::new();
    for r in crate::package::list_files(appdir) {
        let parts: Vec<_> = r.components().collect();
        let Some(i) = parts.iter().position(|c| matches!(&*c.as_os_str().to_string_lossy(), "dist-packages" | "site-packages")) else { continue };
        let usual = parts[..i].iter().rev().take(2).any(|c| c.as_os_str() == "lib") && !parts[..i].iter().any(|c| c.as_os_str() == "share" || c.as_os_str() == "opt");
        if usual || i + 2 >= parts.len() {
            continue;
        }
        let top: PathBuf = parts[..i + 2].iter().collect();
        if !out.contains(&top) && system.join(parts[i + 1]).join("__init__.py").exists() {
            out.insert(top);
        }
    }
    out.into_iter().collect()
}

/// File di prova del programma (non girano nell'uso normale).
fn is_test(r: &Path) -> bool {
    r.components().any(|c| matches!(&*c.as_os_str().to_string_lossy(), "test" | "tests" | "testing"))
        || r.file_name().is_some_and(|n| {
            let n = n.to_string_lossy();
            n.starts_with("test_") || n.starts_with("conftest")
        })
}

/// Byte da scaricare per installare i pacchetti (solo apt).
fn download_size(pkgs: &[String]) -> u64 {
    let mut args = vec!["install", "-y", "--print-uris"];
    args.extend(pkgs.iter().map(String::as_str));
    crate::runner::capture("apt-get", &args)
        .unwrap_or_default()
        .lines()
        .filter(|l| l.starts_with('\''))
        .filter_map(|l| l.split_whitespace().nth(2)?.parse::<u64>().ok())
        .sum()
}

/// Pacchetti facoltativi: quelli da poco si installano, quelli enormi (CUDA, TeX…) no.
fn split_by_size(pkgs: Vec<String>) -> (Vec<String>, Vec<String>) {
    const ALL: u64 = 60_000_000;
    const ONE: u64 = 20_000_000;
    if pkgs.is_empty() || crate::pkgmgr::current() != crate::pkgmgr::Pm::Apt || download_size(&pkgs) <= ALL {
        return (pkgs, vec![]);
    }
    pkgs.into_iter().partition(|p| download_size(std::slice::from_ref(p)) <= ONE)
}

/// I moduli Python che collegano a Qt: se ne usa uno solo.
const QT_BINDINGS: [&str; 4] = ["PyQt5", "PySide2", "PyQt6", "PySide6"];

/// Le parti di Qt nominate nelle righe «import» («from PyQt6.QtSvg import…», «from qtpy import
/// QtSvg»).
fn qt_parts(code: &[&String]) -> BTreeSet<String> {
    let mut v = BTreeSet::new();
    for l in code.iter().flat_map(|t| t.lines()) {
        let l = l.trim_start();
        if !(l.starts_with("from ") || l.starts_with("import ")) || !(l.contains("Py") || l.contains("qt")) {
            continue;
        }
        for w in l.split(|c: char| !c.is_ascii_alphanumeric()) {
            if w.len() > 3 && w.starts_with("Qt") && w.as_bytes()[2].is_ascii_uppercase() {
                v.insert(w.to_string());
            }
        }
    }
    v
}

/// Finestre disegnate con Qt Designer 6 («Qt::ShortcutContext::ApplicationShortcut»): PyQt5 si
/// ferma con «type object 'Qt' has no attribute».
fn qt6_forms(dir: &Path) -> bool {
    crate::package::list_files(dir).iter().filter(|f| f.extension().is_some_and(|e| e == "ui") && !f.starts_with("_pkg-ci")).any(|f| {
        std::fs::read_to_string(dir.join(f)).is_ok_and(|t| {
            t.split("<enum>").skip(1).any(|e| e.split('<').next().is_some_and(|v| v.matches("::").count() == 2))
        })
    })
}

/// Versione di Qt con cui è compilato il programma, se ce n'è una sola: i suoi plugin in Python
/// (Krita) devono usare la stessa. Si chiama prima di copiare le librerie nell'AppDir.
fn compiled_qt(appdir: &Path) -> Option<char> {
    let (mut five, mut six) = (false, false);
    for rel in crate::package::list_files(appdir) {
        let p = appdir.join(&rel);
        if p.is_symlink() || !crate::package::is_elf(&p) {
            continue;
        }
        let Ok(b) = std::fs::read(&p) else { continue };
        five |= crate::glibdata::contains(&b, b"libQt5Core.so.5\0");
        six |= crate::glibdata::contains(&b, b"libQt6Core.so.6\0");
        if five && six {
            return None;
        }
    }
    if six { Some('6') } else { five.then_some('5') }
}

/// I pacchetti che contengono questi due percorsi: il primo dipende dal secondo (o è lo stesso)?
fn depends_on(user: &Path, module: &Path) -> bool {
    let owned = |p: &Path| crate::package::dpkg_owned(&[p.to_path_buf()]).into_iter().next().map(|(_, n)| n);
    let (Some(a), Some(b)) = (owned(user), owned(module)) else { return true };
    let b = b.split(':').next().unwrap_or(&b).to_string();
    let deps = crate::runner::capture("dpkg-query", &["-W", "-f=${Depends}, ${Pre-Depends}", &a]).unwrap_or_default();
    a.split(':').next() == Some(&b) || deps.split([',', '|']).any(|d| d.trim().split([' ', '(', ':']).next() == Some(&b))
}

/// Quello scelto dal programma: importato sempre (a inizio riga), oppure il primo che prova.
/// `compiled`: la versione di Qt della parte compilata; un'altra nello stesso programma non funziona.
fn qt_binding(code: &[&String], needed: &BTreeSet<String>, compiled: Option<char>) -> Option<String> {
    let always: Vec<&&str> = QT_BINDINGS.iter().filter(|b| needed.contains(**b)).collect();
    if let [one] = always[..] {
        return Some(one.to_string());
    }
    let named = |b: &str| {
        code.iter().any(|t| t.lines().any(|l| {
            let l = l.trim_start();
            l.strip_prefix("from ").or(l.strip_prefix("import ")).is_some_and(|r| r.split([' ', '.', ',']).next() == Some(b))
        }))
    };
    let mut all: Vec<&&str> = QT_BINDINGS.iter().filter(|b| named(b)).collect();
    if let Some(v) = compiled {
        let same = |b: &&&str| b.ends_with(if v == '6' { '6' } else { '5' }) || v == '5' && ***b == *"PySide2";
        if all.iter().any(&same) {
            all.retain(|b| same(b));
        }
    }
    // Più di uno: resta quello che c'è nella distro (se non c'è nessuno, si decide dopo).
    let installed = find_modules(&all.iter().map(|b| b.to_string()).collect());
    match all[..] {
        [] => None,
        [one] => Some(one.to_string()),
        _ => installed.into_iter().find(|(_, f)| matches!(f, Found::At(_))).map(|(n, _)| n),
    }
}

/// Programmi nati dal modello «Quickly» di Ubuntu: «__programma_data_directory__ = '../data/'»
/// va riscritto quando si installa, e con pip non viene giusto. Si mette il percorso dentro l'AppImage.
fn set_data_directory(dir: &Path, appdir: &Path) {
    for rel in crate::package::list_files(appdir) {
        if !rel.file_name().is_some_and(|n| n.to_string_lossy().ends_with("config.py")) || rel.starts_with(PY_DIR) {
            continue;
        }
        let file = appdir.join(&rel);
        let Ok(text) = std::fs::read_to_string(&file) else { continue };
        let Some((line, name, folder)) = text.lines().find_map(|l| {
            let (var, value) = l.split_once('=')?;
            // Anche solo «__data_directory__» (impostazioni di LightDM GTK).
            let name = var.trim().strip_prefix("__")?.strip_suffix("data_directory__")?.trim_end_matches('_');
            let value = value.trim().trim_matches(['\'', '"']);
            // setup.py può averci scritto la cartella provvisoria in cui pip l'ha installato.
            let built = value.starts_with('/') && value.contains("/share/") && !value.starts_with("/usr/");
            (matches!(value, "../data" | "../data/") || built).then(|| {
                let folder = value.split_once("/share/").map_or("", |(_, d)| d.split('/').next().unwrap_or(""));
                (l, name, folder)
            })
        }) else {
            continue;
        };
        let here = file.parent().unwrap_or(appdir);
        if here.join("../data").is_dir() {
            continue;
        }
        let names = [folder.to_string(), name.replace('_', "-"), name.to_string()];
        let mut places = names.iter().filter(|n| !n.is_empty()).map(|n| Path::new("usr/share").join(n));
        let Some(share) = places.clone().find(|p| appdir.join(p).is_dir()).or_else(|| places.next_back()) else { continue };
        if !appdir.join(&share).is_dir() && !(dir.join("data").is_dir() && copy_path(&dir.join("data"), &appdir.join(&share))) {
            continue;
        }
        let up = "../".repeat(rel.components().count() - 1);
        let var = line.split('=').next().unwrap_or("").trim();
        let new = format!("{var} = '{up}{}/'", share.display());
        let _ = std::fs::write(&file, text.replacen(line, &new, 1));
    }
}

/// Librerie compilate contro numpy: modulo e nome del pacchetto in PyPI.
const NUMPY_MODULES: &[(&str, &str)] = &[
    ("matplotlib", "matplotlib"), ("scipy", "scipy"), ("pandas", "pandas"), ("h5py", "h5py"), ("skimage", "scikit-image"),
    ("sklearn", "scikit-learn"), ("cv2", "opencv-python-headless"), ("pywt", "PyWavelets"), ("numba", "numba"),
    ("astropy", "astropy"), ("netCDF4", "netCDF4"), ("tables", "tables"), ("shapely", "shapely"), ("numexpr", "numexpr"),
];

/// Se pip ha già messo numpy insieme al programma, le librerie che si appoggiano a numpy e che
/// il programma usa senza dichiararle vengono anche loro da PyPI: quelle della distro sono
/// compilate per il numpy della distro («numpy.core.multiarray failed to import»).
fn add_numpy_modules(appdir: &Path, wanted: &BTreeSet<String>, ctx: &Ctx) -> Vec<String> {
    let mods: Vec<&(&str, &str)> = NUMPY_MODULES.iter().filter(|(m, _)| wanted.contains(*m)).collect();
    if mods.is_empty() {
        return vec![];
    }
    let numpy = crate::package::list_files(appdir).into_iter().find_map(|r| {
        let info = r.parent()?;
        let version = info.file_name()?.to_str()?.strip_prefix("numpy-")?.strip_suffix(".dist-info")?.to_string();
        (r.file_name()? == "RECORD" && !info.starts_with(PY_DIR)).then(|| (info.parent().map(|p| appdir.join(p)), version))
    });
    let Some((Some(site), version)) = numpy else { return vec![] };
    let mut args: Vec<String> = ["-m", "pip", "install", "--no-compile", "--only-binary", ":all:", "--disable-pip-version-check", "--no-input", "--target"]
        .map(String::from)
        .to_vec();
    args.push(site.display().to_string());
    args.push(format!("numpy=={version}"));
    args.extend(mods.iter().map(|(_, p)| p.to_string()));
    ctx.line(format!(
        "  Il programma usa anche {} e porta con sé numpy {version}: li prendo adatti a quello.",
        mods.iter().map(|(m, _)| *m).collect::<Vec<_>>().join(", ")
    ));
    let step = crate::runner::Step::user("Librerie Python legate a numpy", "python3", args, None);
    if !crate::run_steps(&[step], ctx) {
        return vec![];
    }
    mods.iter().map(|(m, _)| m.to_string()).filter(|m| site.join(m).exists()).collect()
}

/// Nomi dei moduli che il programma porta con sé: importabili da soli, e dentro un suo pacchetto.
fn own_modules(appdir: &Path, at: &str) -> (BTreeSet<String>, BTreeSet<String>) {
    // Nomi che il programma porta con sé (moduli e cartelle nell'AppDir).
    // Quelli dentro un pacchetto («Mailnag/daemon/dbus.py») non si importano con il nome da solo:
    // «import dbus» lì è la libreria della distro, se c'è.
    let mut own: BTreeSet<String> = BTreeSet::new();
    let mut nested: BTreeSet<String> = BTreeSet::new();
    let packaged = |p: Option<&Path>| p.is_some_and(|p| p.strip_prefix(at).is_ok_and(|p| appdir.join(p).join("__init__.py").is_file()));
    for r in crate::package::list_files(appdir) {
        let r = Path::new(at).join(r);
        let s = r.to_string_lossy().to_string();
        if is_stdlib(&s) {
            continue;
        }
        // Le imitazioni per le prove automatiche («tests/__mock__/gi») non sono moduli veri.
        if is_test(&r) {
            continue;
        }
        if s.ends_with(".py") || s.ends_with(".so") {
            if let Some(n) = r.file_name() {
                let n = n.to_string_lossy().split('.').next().unwrap_or("").to_string();
                if packaged(r.parent()) { nested.insert(n) } else { own.insert(n) };
            }
            for a in r.ancestors().skip(1) {
                if let Some(n) = a.file_name() {
                    let n = n.to_string_lossy().to_string();
                    if packaged(a.parent()) { nested.insert(n) } else { own.insert(n) };
                }
            }
        }
    }
    (own, nested)
}

/// Il file è scritto in Python?
fn is_python(r: &Path, t: &str) -> bool {
    r.extension().is_some_and(|x| x == "py" || x == "in") || t.lines().next().is_some_and(|l| l.contains("python"))
}

/// Solo le righe che si eseguono sempre: non dentro «try», «if» o una funzione.
fn top_level(t: &str) -> String {
    t.lines().filter(|l| !l.starts_with([' ', '\t'])).collect::<Vec<_>>().join("\n")
}

/// Pacchetti della distro che servono a un programma Python installato in `prefix`
/// («…/usr/local»): vanno tra le dipendenze del .deb, dove la compilazione non può vederli.
pub fn python_depends(prefix: &Path) -> Vec<String> {
    let files = sources_of(prefix, "usr");
    let code: Vec<String> =
        files.iter().filter(|(r, t)| is_python(r, t) && !is_test(r)).map(|(_, t)| top_level(t)).collect();
    if code.is_empty() {
        return vec![];
    }
    let (own, _) = own_modules(prefix, "usr");
    let want: BTreeSet<String> = code.iter().flat_map(|t| python_imports(t)).filter(|n| !own.contains(n)).collect();
    let mut v = vec!["python3".to_string()];
    let mut push = |p: String| if !v.contains(&p) { v.push(p) };
    let modules = find_modules(&want);
    let outside: Vec<&String> = modules.iter().filter(|(_, f)| *f != Found::Std).map(|(m, _)| m).collect();
    python_packages(&outside).into_iter().flat_map(|(_, p)| p).for_each(&mut push);
    let pm = crate::pkgmgr::current();
    if want.contains("gi") && files.iter().any(|(_, t)| t.contains("Gtk")) {
        pm.available(&["python3-gi-cairo".to_string()]).into_iter().for_each(&mut push);
    }
    let gir = same_gtk(most_wanted(code.iter().map(|t| gi_namespaces(t))));
    typelib_packages(&gir.iter().collect::<Vec<_>>()).into_iter().for_each(&mut push);
    v
}

/// Gdk senza versione è quello del Gtk del programma: da solo si prenderebbe il più recente, e un
/// programma Gtk 3 dipenderebbe anche da Gtk 4.
fn same_gtk(mut v: Vec<(String, Option<String>)>) -> Vec<(String, Option<String>)> {
    let gtk = v.iter().find(|(n, _)| n == "Gtk").and_then(|(_, v)| v.clone());
    for (n, ver) in &mut v {
        if ver.is_none() && matches!(n.as_str(), "Gdk" | "GdkX11" | "GdkWayland") {
            *ver = gtk.clone();
        }
    }
    v
}

/// Pacchetti della distro con i typelib chiesti (nome e versione), dall'indice dei file.
fn typelib_packages(wanted: &[&(String, Option<String>)]) -> Vec<String> {
    let pm = crate::pkgmgr::current();
    // Senza versione: le più comuni, dalla più recente.
    let tries: Vec<Vec<String>> = wanted
        .iter()
        .map(|(n, v)| match v {
            Some(v) => vec![format!("gir:{n}-{v}")],
            None => ["6.0", "5", "4.1", "4.0", "3.0", "2.0", "1.0", "1", "0.7", "0.3", "0.1"]
                .iter()
                .map(|v| format!("gir:{n}-{v}"))
                .collect(),
        })
        .collect();
    let found = crate::index::lookup(pm, &tries.concat());
    let mut pkgs: Vec<String> = Vec::new();
    for keys in tries {
        let Some(key) = keys.into_iter().find(|k| found.contains_key(k)) else { continue };
        if let Some(p) = found.get(&key).and_then(|v| v.first())
            && !pkgs.contains(p)
        {
            pkgs.push(p.clone());
        }
    }
    pkgs
}

/// Moduli importati dal codice Python che un programma compilato e collegato a libpython ha tra le
/// sue stringhe.
fn embedded_imports(appdir: &Path) -> BTreeSet<String> {
    let mut v = BTreeSet::new();
    for e in std::fs::read_dir(appdir.join("usr/bin")).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_symlink() || p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("python")) || !crate::package::is_elf(&p) {
            continue;
        }
        let Ok(b) = std::fs::read(&p) else { continue };
        if crate::glibdata::contains(&b, b"libpython3") {
            v.extend(imports_in_strings(&b));
        }
    }
    v
}

fn imports_in_strings(b: &[u8]) -> BTreeSet<String> {
    b.split(|c| *c == 0)
        .filter(|s| s.len() > 8 && s.len() < 4000 && (crate::glibdata::contains(s, b"import ")))
        .filter_map(|s| std::str::from_utf8(s).ok())
        // Una riga intera di codice, non una frase che contiene la parola «import».
        .flat_map(|s| s.lines())
        .filter(|l| {
            let w: Vec<&str> = l.split_whitespace().collect();
            match w.as_slice() {
                ["import", m] => !m.contains('%'),
                ["import", _, "as", _] => true,
                ["from", _, "import", ..] => true,
                _ => false,
            }
        })
        .flat_map(python_imports)
        .collect()
}

/// Un programma in C++ con Python dentro (Natron) che offre le sue classi a Python tramite PySide:
/// all'avvio importa «PySide2.QtCore» e le altre parti di Qt a cui è collegato, che nessun file
/// Python nomina.
fn pyside_linked(appdir: &Path) -> Option<(String, BTreeSet<String>)> {
    let libs = crate::glibdata::linked_libraries(appdir, &[], &std::env::var("LD_LIBRARY_PATH").unwrap_or_default());
    pyside_parts(&libs.iter().filter_map(|l| Some(l.file_name()?.to_string_lossy().into_owned())).collect::<Vec<_>>())
}

fn pyside_parts(libs: &[String]) -> Option<(String, BTreeSet<String>)> {
    let v = ["2", "6"].into_iter().find(|v| libs.iter().any(|l| l.starts_with(&format!("libpyside{v}."))))?;
    let qt = if v == "2" { "libQt5" } else { "libQt6" };
    const PARTS: [&str; 7] = ["Core", "Gui", "Widgets", "Network", "Svg", "OpenGL", "Xml"];
    let mut parts: BTreeSet<String> = PARTS.iter().filter(|p| libs.iter().any(|l| l.starts_with(&format!("{qt}{p}.so")))).map(|p| format!("Qt{p}")).collect();
    parts.insert("QtCore".into());
    Some((format!("PySide{v}"), parts))
}

/// Copia nell'AppDir i moduli Python della distro usati dal programma, e quelli che questi
/// usano a loro volta. Installa quelli che mancano. Ritorna le cartelle con librerie
/// compilate, di cui linuxdeploy deve mettere le dipendenze.
pub fn add_python_modules(dir: &Path, appdir: &Path, name: &str, ctx: &Ctx) -> Vec<PathBuf> {
    set_data_directory(dir, appdir);
    let files = sources(appdir);
    let (mut own, nested) = own_modules(appdir, "");
    let forced = FORCED.lock().map(|f| f.clone()).unwrap_or_default();
    own.retain(|n| !forced.contains(n) && !(only_additions(&appdir.join(PY_DIR).join(n)) && Path::new("/usr/lib/python3/dist-packages").join(n).join("__init__.py").is_file()));
    let mut third = pip_packages(appdir);
    third.extend(copied_packages(appdir, Path::new("/usr/lib/python3/dist-packages")));
    let code: Vec<&String> = files
        .iter()
        .filter(|(r, t)| is_python(r, t) && !is_test(r) && !third.iter().any(|p| r.starts_with(p)))
        .map(|(_, t)| t)
        .collect();
    let mut want: BTreeSet<String> =
        code.iter().flat_map(|t| python_imports(t)).filter(|n| !own.contains(n)).chain(forced).collect();
    let embedded = pyside_linked(appdir);
    // Il codice Python scritto dentro un programma in C o C++ («import qtpy» in Natron).
    let inside = embedded_imports(appdir);
    want.extend(inside.into_iter().filter(|n| !own.contains(n)));
    want.extend(embedded.iter().map(|(b, _)| b.clone()));
    // Importati a inizio riga: servono sempre. Quelli dentro «try», «if» o una funzione possono
    // essere facoltativi: si installano solo se non pesano.
    let needed: BTreeSet<String> = code
        .iter()
        .flat_map(|t| python_imports(&top_level(t)))
        .collect();
    let list = |v: Vec<&String>| v.into_iter().cloned().collect::<Vec<_>>().join(", ");
    ctx.line(format!(
        "  File Python del programma letti: {}. Moduli che importa sempre: {}. Solo in certi casi: {}",
        code.len(),
        list(needed.iter().filter(|n| !own.contains(*n)).collect()),
        list(want.difference(&needed).collect())
    ));
    if want.is_empty() {
        return vec![];
    }
    for m in add_numpy_modules(appdir, &want.intersection(&needed).cloned().collect(), ctx) {
        want.remove(&m);
        own.insert(m);
    }
    let declared = declared_runtime(dir, name);
    let mut done: BTreeSet<String> = BTreeSet::new();
    // Il ponte verso Qt nominato dal programma: gli altri, provati da librerie come qtpy, non
    // servono e due Qt diverse nella stessa AppImage non funzionano.
    let mut qt = qt_binding(&code, &needed, compiled_qt(appdir));
    if qt.is_none() && needed.contains("qtpy") && qt6_forms(dir) && !crate::pkgmgr::current().available(&["python3-pyqt6".to_string()]).is_empty() {
        // qtpy va con tutte, ma quelle finestre si leggono solo con Qt 6.
        want.insert("PyQt6".into());
        qt = Some("PyQt6".into());
    }
    if let Some(q) = &qt {
        done.extend(QT_BINDINGS.iter().filter(|b| *b != q).map(|b| b.to_string()));
        want.retain(|n| !done.contains(n));
    }
    let mut copied: Vec<String> = Vec::new();
    let mut copied_files: Vec<String> = Vec::new();
    let mut copied_from: Vec<PathBuf> = Vec::new();
    let mut absent: Vec<String> = Vec::new();
    let mut first = true;
    let mut namespaces = false;
    // Nominati solo dentro «try», «if» o una funzione di un modulo della distro: chi li nomina.
    let mut optional_for: std::collections::BTreeMap<String, PathBuf> = Default::default();
    let mut left_out: Vec<String> = Vec::new();
    // Quelli che nomina il programma stesso non sono mai di troppo.
    let direct = want.clone();
    while !want.is_empty() && done.len() < 400 {
        let mut found = find_modules(&want);
        found.retain(|(n, f)| *f != Found::Missing || !nested.contains(n));
        if first {
            // Solo quelli del programma si installano; quelli che le librerie nominano senza
            // averli tra le dipendenze sono facoltativi.
            let missing: Vec<&String> = found.iter().filter(|(_, f)| *f == Found::Missing).map(|(n, _)| n).collect();
            let pm = crate::pkgmgr::current();
            let itself = format!("python3-{}", name.to_lowercase());
            let mut pkgs: Vec<String> = pm.available(&declared).into_iter().filter(|p| *p != itself).collect();
            let mut optional: Vec<String> = Vec::new();
            for (m, found) in python_packages(&missing) {
                let list = if needed.contains(&m) { &mut pkgs } else { &mut optional };
                for p in found {
                    if !list.contains(&p) {
                        list.push(p);
                    }
                }
            }
            let optional: Vec<String> = pm.missing(&optional).into_iter().filter(|p| !pkgs.contains(p)).collect();
            let (light, heavy) = split_by_size(optional);
            if !heavy.is_empty() {
                ctx.line(format!(
                    "  Moduli forse facoltativi e molto grandi, non inclusi: {}",
                    heavy.join(" ")
                ));
            }
            pkgs.extend(light);
            // I programmi GTK che disegnano da sé vogliono il ponte tra gi e cairo («Couldn't
            // find foreign struct converter for 'cairo.Context'»): è in un pacchetto a parte.
            if want.contains("gi") && code.iter().any(|t| t.contains("Gtk")) {
                pkgs.extend(pm.available(&["python3-gi-cairo".to_string()]));
            }
            if want.contains("tkinter") {
                pkgs.push("python3-tk".into());
            }
            // Le parti di Qt (QtSvg, QtMultimedia…) sono in pacchetti a parte.
            if let Some(q) = qt.as_deref().or_else(|| QT_BINDINGS.into_iter().find(|b| want.contains(*b))) {
                let mut names = qt_parts(&code);
                names.extend(embedded.iter().filter(|(b, _)| b == q).flat_map(|(_, parts)| parts.iter().cloned()));
                // Anche quelle che servono alle librerie prese con pip (matplotlib vuole QtSvg),
                // senza le parti grandi che nominano solo per chi le ha.
                let line = format!("from {q}");
                // Rilette: quelle legate a numpy sono arrivate dopo il primo elenco.
                let inside: Vec<String> = sources(appdir)
                    .iter()
                    .map(|(_, t)| t.lines().filter(|l| l.trim_start().starts_with(&line)).collect::<Vec<_>>().join("\n"))
                    .collect();
                const LARGE: [&str; 6] = ["Web", "3D", "Quick", "Qml", "Designer", "Help"];
                names.extend(qt_parts(&inside.iter().collect::<Vec<_>>()).into_iter().filter(|n| !LARGE.iter().any(|b| n.contains(b))));
                let parts: Vec<String> = names.iter().map(|p| format!("python3-{}.{}", q.to_lowercase(), p.to_lowercase())).collect();
                pkgs.extend(pm.available(&parts));
                // I programmi che leggono i file .ui mentre girano: per PyQt6 «uic» sta con gli
                // strumenti di sviluppo.
                if q == "PyQt6" && code.iter().any(|t| t.lines().any(|l| l.contains("import") && l.contains("uic"))) {
                    pkgs.extend(pm.available(&["pyqt6-dev-tools".to_string()]));
                }
                // Il lettore audio di Qt 5 è un plugin a parte: senza, la finestra c'è ma non suona.
                if q == "PyQt5" && names.contains("QtMultimedia") {
                    pkgs.extend(pm.available(&["libqt5multimedia5-plugins".to_string()]));
                }
            }
            let mut pkgs = pm.missing(&pkgs);
            let mut seen = BTreeSet::new();
            pkgs.retain(|p| seen.insert(p.clone()));
            if !pkgs.is_empty() {
                ctx.line(format!("  Moduli Python e librerie che il programma usa mentre gira: {}", pkgs.join(" ")));
                crate::install_missing(pkgs, "Installazione dei moduli Python del programma", ctx);
                found = find_modules(&want);
            }
            absent = found.iter().filter(|(_, f)| *f == Found::Missing).map(|(n, _)| n.clone()).collect();
            first = false;
        }
        done.extend(want.iter().cloned());
        let mut next: BTreeSet<String> = BTreeSet::new();
        let mut fresh: Vec<PathBuf> = Vec::new();
        for (n, f) in found {
            let Found::At(p) = f else { continue };
            let Some(file) = p.file_name() else { continue };
            if QT_BINDINGS.contains(&n.as_str()) {
                if qt.as_ref().is_some_and(|q| *q != n) {
                    continue;
                }
                qt = Some(n.clone());
            }
            // Un modulo grande che una libreria sa usare ma non ha tra le dipendenze (rope con
            // mercurial): è finito nel contenitore per altri motivi, al programma non serve.
            if !direct.contains(&n)
                && let Some(user) = optional_for.get(&n)
                && crate::cleanup::size_of(&p) > 5_000_000
                && !depends_on(user, &p)
            {
                left_out.push(n);
                continue;
            }
            let dest = appdir.join(PY_DIR).join(file);
            if !copy_path(&p, &dest) {
                continue;
            }
            copied.push(n);
            copied_from.push(p.clone());
            copied_files.push(file.to_string_lossy().to_string());
            fresh.push(p.clone());
            let texts: Vec<String> = if dest.is_dir() {
                crate::package::list_files(&dest)
                    .into_iter()
                    .filter(|r| r.extension().is_some_and(|x| x == "py") && !r.to_string_lossy().contains("test"))
                    .filter_map(|r| read_text(&dest.join(r)))
                    .collect()
            } else {
                read_text(&dest).into_iter().collect()
            };
            let always: BTreeSet<String> = texts.iter().flat_map(|t| python_imports(&top_level(t))).collect();
            optional_for.retain(|m, _| !always.contains(m));
            for t in texts {
                let all = python_imports(&t);
                for m in all.iter().filter(|m| !always.contains(*m) && !next.contains(*m)) {
                    optional_for.entry(m.clone()).or_insert_with(|| p.clone());
                }
                next.extend(all);
                // Pacchetti divisi in più parti (zope, …): senza pkg_resources non si importano.
                namespaces |= t.lines().any(|l| l.trim_start().starts_with("__import__(") && l.contains("pkg_resources"));
            }
            // Moduli compilati: gi usa _gi_cairo e cairo, PyQt il suo sip…
            if file == "gi" {
                next.insert("cairo".into());
            }
            if file.to_string_lossy().starts_with("PyQt") {
                next.insert("sip".into());
            }
        }
        // Metadati (versione, punti di ingresso): molti programmi li leggono all'avvio.
        copy_metadata(&fresh, appdir);
        want = next
            .into_iter()
            .filter(|n| {
                !done.contains(n) && !own.contains(n) && (!DEV_ONLY.contains(&n.as_str()) || namespaces && n == "pkg_resources")
            })
            .collect();
    }
    if done.contains("tkinter") {
        add_tk(appdir);
    }
    trim_modules(appdir, &copied_files);
    if !copied_files.is_empty() {
        let _ = std::fs::write(appdir.join(PY_DIR).join(COPIED), copied_files.join("\n"));
    }
    if let Ok(mut i) = INCLUDED.lock() {
        *i = copied.iter().cloned().zip(copied_from.iter().cloned()).collect();
    }
    if !copied.is_empty() {
        ctx.line(format!("  Moduli Python della distro inclusi: {}", copied.join(", ")));
        ctx.line(format!("  Versioni: {}", package_versions(&copied_from).join(", ")));
    }
    if !left_out.is_empty() {
        ctx.line(format!("  Moduli facoltativi e grandi di altre librerie, non inclusi: {}", left_out.join(", ")));
    }
    if !absent.is_empty() {
        ctx.line(format!(
            "  Moduli Python nominati dal programma e non trovati nella distro (forse facoltativi): {}",
            absent.join(", ")
        ));
    }
    so_dirs(&appdir.join(PY_DIR))
}

/// Moduli della distro messi nell'ultima AppImage, e da dove vengono.
static INCLUDED: std::sync::Mutex<Vec<(String, PathBuf)>> = std::sync::Mutex::new(Vec::new());

/// «No module named 'xapp.util'» con «xapp» già nell'AppImage: la versione della distro non ha
/// quella parte. Aggiungere ancora il pacchetto non serve, serve una distro con una versione più
/// recente. Toglie dalla lista i moduli già inclusi e ritorna la spiegazione.
pub fn incomplete_modules(text: &str, missing: &mut Vec<crate::runtime::LaunchMissing>) -> Vec<String> {
    let included = INCLUDED.lock().map(|i| i.clone()).unwrap_or_default();
    let mut out: Vec<String> = Vec::new();
    for (part, top, from) in missing_parts(text, &included) {
        missing.retain(|m| !matches!(m, crate::runtime::LaunchMissing::Python(n) if *n == top));
        let l = format!(
            "Il modulo Python «{top}» c'è ({}), ma in questa versione non ha «{part}», che il programma usa",
            package_versions(&[from]).join(", ")
        );
        if !out.contains(&l) {
            out.push(l);
        }
    }
    out
}

/// Parti mancanti di moduli inclusi: («xapp.util», «xapp», cartella). Le parti di Qt stanno in
/// pacchetti a parte e non dicono niente sulla versione.
fn missing_parts(text: &str, included: &[(String, PathBuf)]) -> Vec<(String, String, PathBuf)> {
    text.lines()
        .filter_map(|l| l.split("No module named ").nth(1))
        .filter_map(|r| r.trim().strip_prefix('\'')?.split('\'').next())
        .filter_map(|part| {
            let (top, _) = part.split_once('.')?;
            let (_, from) = included.iter().find(|(n, _)| n == top && !QT_BINDINGS.contains(&top))?;
            Some((part.to_string(), top.to_string(), from.clone()))
        })
        .collect()
}

/// Moduli Python che la prova di avvio non ha trovato: si includono anche se il programma ha un
/// file con lo stesso nome (che evidentemente non è quello che cerca).
static FORCED: std::sync::Mutex<BTreeSet<String>> = std::sync::Mutex::new(BTreeSet::new());

/// La prova di avvio ha appena nominato un modulo nuovo.
static NEW_FORCED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Tra i moduli appena nominati dalla prova ce n'è uno già installato qui: basta includerlo.
pub fn forced_is_here() -> bool {
    NEW_FORCED.swap(false, std::sync::atomic::Ordering::SeqCst)
        && FORCED.lock().is_ok_and(|f| find_modules(&f).iter().any(|(_, f)| matches!(f, Found::At(_))))
}

pub fn force_modules(missing: &[crate::runtime::LaunchMissing]) {
    if let Ok(mut f) = FORCED.lock() {
        let before = f.len();
        f.extend(missing.iter().filter_map(|m| match m {
            crate::runtime::LaunchMissing::Python(n) => Some(n.clone()),
            _ => None,
        }));
        if f.len() > before {
            NEW_FORCED.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }
}

/// Cartelle con moduli compilati (.so) sotto `base`.
fn so_dirs(base: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = crate::package::list_files(base)
        .into_iter()
        .filter(|r| r.to_string_lossy().ends_with(".so"))
        .filter_map(|r| base.join(r).parent().map(Path::to_path_buf))
        .collect();
    v.sort();
    v.dedup();
    v
}

/// «python3-gi 3.50.0-4» per ogni modulo copiato: nel log, per capire i difetti legati a una versione.
fn package_versions(files: &[PathBuf]) -> Vec<String> {
    let mut args = vec!["-S".to_string()];
    args.extend(files.iter().map(|f| f.display().to_string()));
    let Ok(o) = std::process::Command::new("dpkg-query").args(&args).output() else { return vec![] };
    let text = String::from_utf8_lossy(&o.stdout).to_string();
    let pkgs: BTreeSet<String> = text
        .lines()
        .filter_map(|l| l.split_once(": "))
        .flat_map(|(p, _)| p.split(',').map(|p| p.trim().to_string()))
        .collect();
    if pkgs.is_empty() {
        return vec![];
    }
    let mut args = vec!["-W".to_string(), "-f=${Package} ${Version}\n".to_string()];
    args.extend(pkgs);
    let Ok(o) = std::process::Command::new("dpkg-query").args(&args).output() else { return vec![] };
    String::from_utf8_lossy(&o.stdout).lines().map(str::to_string).collect()
}

/// Toglie dai moduli della distro ciò che serve solo a chi li sviluppa: le loro prove automatiche
/// (matplotlib: 33 MB di immagini), le librerie statiche, i dati di Qt per compilare.
fn trim_modules(appdir: &Path, modules: &[String]) {
    fn walk(dir: &Path) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let (p, name) = (e.path(), e.file_name().to_string_lossy().to_string());
            let Ok(t) = e.file_type() else { continue };
            if !t.is_dir() {
                if t.is_file() && name.ends_with(".a") {
                    let _ = std::fs::remove_file(&p);
                }
                continue;
            }
            let tests = name == "tests"
                && std::fs::read_dir(&p).is_ok_and(|r| {
                    r.flatten().any(|f| f.file_name().to_string_lossy().starts_with("test_") && f.path().extension().is_some_and(|x| x == "py"))
                });
            if tests || name == "metatypes" || name == "typesystems" {
                let _ = std::fs::remove_dir_all(&p);
            } else {
                walk(&p);
            }
        }
    }
    for m in modules {
        walk(&appdir.join(PY_DIR).join(m));
    }
    // La libreria standard: «config-3.x» contiene Python per chi lo compila dentro un programma.
    for e in std::fs::read_dir(appdir.join("usr/lib")).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().starts_with("python3.") {
            walk(&e.path());
        }
    }
}

/// Metadati («….dist-info») dei moduli appena copiati, per tutti insieme: una ricerca di dpkg per
/// ogni modulo dura un terzo di secondo, e un programma come FreeCAD ne ha decine.
fn copy_metadata(modules: &[PathBuf], appdir: &Path) {
    let mut pkgs: Vec<String> = crate::package::dpkg_owned(modules).into_iter().map(|(_, p)| p).collect();
    pkgs.sort();
    pkgs.dedup();
    if pkgs.is_empty() {
        return;
    }
    let mut args = vec!["-L"];
    args.extend(pkgs.iter().map(String::as_str));
    let Some(files) = crate::runner::capture("dpkg-query", &args) else { return };
    for f in files.lines().filter(|f| f.ends_with(".dist-info") || f.ends_with(".egg-info")) {
        let p = Path::new(f);
        if let Some(n) = p.file_name() {
            copy_path(p, &appdir.join(PY_DIR).join(n));
        }
    }
}

/// tkinter: il modulo, la sua parte compilata e gli script di Tcl/Tk.
fn add_tk(appdir: &Path) {
    let Some(std) = crate::runner::capture("python3", &["-c", "import sysconfig; print(sysconfig.get_paths()['stdlib'])"]) else {
        return;
    };
    let std = PathBuf::from(std.trim());
    let Some(ver) = std.file_name().map(|n| n.to_owned()) else { return };
    let dest = appdir.join("usr/lib").join(ver);
    copy_path(&std.join("tkinter"), &dest.join("tkinter"));
    if let Ok(rd) = std::fs::read_dir(std.join("lib-dynload")) {
        for e in rd.flatten().filter(|e| e.file_name().to_string_lossy().starts_with("_tkinter")) {
            copy_path(&e.path(), &dest.join("lib-dynload").join(e.file_name()));
        }
    }
    let mut hook = String::from("# crogiolo: Tcl/Tk per tkinter\n");
    if let Ok(rd) = std::fs::read_dir("/usr/share/tcltk") {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            copy_path(&e.path(), &appdir.join("usr/share/tcltk").join(&n));
            if n.strip_prefix("tcl").is_some_and(|v| v.starts_with(|c: char| c.is_ascii_digit())) {
                hook.push_str(&format!("export TCL_LIBRARY=\"$APPDIR/usr/share/tcltk/{n}\"\n"));
            } else if n.strip_prefix("tk").is_some_and(|v| v.starts_with(|c: char| c.is_ascii_digit())) {
                hook.push_str(&format!("export TK_LIBRARY=\"$APPDIR/usr/share/tcltk/{n}\"\n"));
            }
        }
    }
    hook.push_str("true\n");
    let _ = crate::package::write_hook(&appdir.join("apprun-hooks/compila-installa-tk.sh"), &hook);
}

/// Cartelle dei typelib nel sistema.
fn typelib_dirs() -> Vec<PathBuf> {
    let mut v = vec![PathBuf::from("/usr/lib/girepository-1.0"), PathBuf::from("/usr/lib64/girepository-1.0")];
    if let Ok(rd) = std::fs::read_dir("/usr/lib") {
        for e in rd.flatten() {
            if e.file_name().to_string_lossy().contains("-linux-gnu") {
                v.push(e.path().join("girepository-1.0"));
                v.push(e.path().join("gjs/girepository-1.0"));
            }
        }
    }
    v.retain(|d| d.is_dir());
    v
}

fn all_typelibs() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = typelib_dirs()
        .iter()
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flat_map(|r| r.flatten().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "typelib"))
        .collect();
    v.sort();
    v
}

fn pick_typelib<'a>(all: &'a [PathBuf], ns: &str, ver: Option<&str>) -> Option<&'a PathBuf> {
    let stem = |p: &Path| p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    match ver {
        Some(v) => all.iter().find(|p| stem(p) == format!("{ns}-{v}")),
        // Senza versione GObject prende la più recente installata.
        None => all.iter().rev().find(|p| stem(p).rsplit_once('-').is_some_and(|(n, _)| n == ns)),
    }
}

/// La libreria GObject «Nome-versione», con le sue dipendenze, va d'accordo con quella
/// versione di GTK (non usa un altro Gtk o un altro Gdk)?
fn agrees_with_gtk(stem: &str, deps: &[String], gtk: &str) -> bool {
    std::iter::once(stem).chain(deps.iter().map(String::as_str)).all(|d| match d.split_once('-') {
        Some(("Gtk" | "Gdk", v)) => v == gtk,
        _ => true,
    })
}

/// Ogni libreria GObject con la versione chiesta da più file: un modulo incluso (Twisted) può
/// nominare Gtk 3.0 per un caso facoltativo mentre il programma usa la 4.0.
fn most_wanted(files: impl Iterator<Item = Vec<(String, Option<String>)>>) -> Vec<(String, Option<String>)> {
    let mut votes: Vec<(String, Vec<(String, usize)>)> = Vec::new();
    for (n, v) in files.flatten() {
        let i = votes.iter().position(|(x, _)| *x == n).unwrap_or_else(|| {
            votes.push((n, Vec::new()));
            votes.len() - 1
        });
        let Some(v) = v else { continue };
        match votes[i].1.iter_mut().find(|(x, _)| *x == v) {
            Some((_, c)) => *c += 1,
            None => votes[i].1.push((v, 1)),
        }
    }
    votes
        .into_iter()
        .map(|(n, vs)| {
            let best = vs.iter().map(|(_, c)| *c).max();
            (n, vs.into_iter().find(|(_, c)| Some(*c) == best).map(|(v, _)| v))
        })
        .collect()
}

/// Typelib che il progetto installa da sé («usr/lib/…/xed/girepository-1.0/Xed-1.0.typelib»).
fn own_typelibs(appdir: &Path) -> Vec<PathBuf> {
    crate::package::list_files(appdir)
        .into_iter()
        .filter(|r| r.extension().is_some_and(|x| x == "typelib") && !r.starts_with(GIR_DIR))
        .map(|r| appdir.join(r))
        .collect()
}

/// Copia nell'AppDir i typelib delle librerie GObject usate dal programma (Python con gi, o
/// GJS), con quelli da cui dipendono. Ritorna le librerie condivise che caricano.
pub fn add_typelibs(appdir: &Path, linked: &[PathBuf], ctx: &Ctx) -> Vec<PathBuf> {
    let texts = sources(appdir).into_iter().map(|(_, t)| t).chain(resource_texts(appdir));
    let mut wanted = most_wanted(texts.map(|t| gi_namespaces(&t)));
    // Quelli di cui hanno bisogno i typelib del progetto e i plugin libpeas, con la loro versione.
    let own_libs = own_typelibs(appdir);
    let named = |p: &PathBuf| p.file_stem().and_then(|s| s.to_string_lossy().split_once('-').map(|(n, _)| n.to_string()));
    let ours: BTreeSet<String> = own_libs.iter().filter_map(named).collect();
    let from_own = own_libs.iter().filter_map(|p| std::fs::read(p).ok()).flat_map(|b| typelib_strings(&b).0);
    let from_own = from_own.filter_map(|d| d.split_once('-').map(|(n, v)| (n.to_string(), Some(v.to_string()))));
    for (n, v) in from_own.chain(crate::embedded::peas_namespaces(linked)).collect::<Vec<_>>() {
        match wanted.iter_mut().find(|(x, _)| *x == n) {
            Some(w) => w.1 = v,
            None => wanted.push((n, v)),
        }
    }
    // Quelli del progetto non si cercano nella distro: ci sono già.
    wanted.retain(|(n, _)| !ours.contains(n));
    if wanted.is_empty() {
        return vec![];
    }
    // I moduli base servono sempre a gi e a gjs.
    for b in ["GLib", "GObject", "Gio", "GIRepository"] {
        if !wanted.iter().any(|(n, _)| n == b) {
            wanted.push((b.into(), None));
        }
    }
    // L'interprete JavaScript ne ha uno suo, in una cartella privata.
    if appdir.join("usr/bin/gjs").exists() {
        wanted.push(("GjsPrivate".into(), None));
    }
    let mut all = all_typelibs();
    // Ciò che manca si cerca nell'indice dei file della distro.
    let missing: Vec<&(String, Option<String>)> =
        wanted.iter().filter(|(n, v)| pick_typelib(&all, n, v.as_deref()).is_none()).collect();
    if !missing.is_empty() {
        let pm = crate::pkgmgr::current();
        let pkgs = typelib_packages(&missing);
        let pkgs = pm.missing(&pkgs);
        if !pkgs.is_empty() {
            ctx.line(format!("  Librerie GObject che il programma usa mentre gira: {}", pkgs.join(" ")));
            crate::install_missing(pkgs, "Installazione delle librerie GObject del programma", ctx);
            all = all_typelibs();
        }
    }
    let dest = appdir.join(GIR_DIR);
    if std::fs::create_dir_all(&dest).is_err() {
        return vec![];
    }
    // Le librerie senza versione seguono quella di GTK del programma: con Gtk 3.0, GdkX11 è la
    // 3.0 anche se nel contenitore c'è la 4.0 (nell'AppImage resterebbe solo quella sbagliata).
    if let Some(gtk) = wanted.iter().find(|(n, _)| n == "Gtk").map(|(_, v)| v.clone()) {
        let gtk = gtk.or_else(|| {
            let p = pick_typelib(&all, "Gtk", None)?;
            p.file_stem()?.to_string_lossy().split_once('-').map(|(_, v)| v.to_string())
        });
        if let Some(gtk) = gtk {
            all.retain(|p| {
                let deps = std::fs::read(p).map(|b| typelib_strings(&b).0).unwrap_or_default();
                let stem = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                agrees_with_gtk(&stem, &deps, &gtk)
            });
        }
    }
    let mut queue: Vec<PathBuf> =
        wanted.iter().filter_map(|(n, v)| pick_typelib(&all, n, v.as_deref()).cloned()).collect();
    // GLib recente ha messo le parti per Unix a parte: Gio le carica da sé, senza nominarle.
    queue.extend(all.iter().filter(|p| p.file_stem().is_some_and(|s| s == "GioUnix-2.0" || s == "GLibUnix-2.0")).cloned());
    for p in &own_libs {
        if let Some(n) = p.file_name() {
            let _ = std::fs::copy(p, dest.join(n));
        }
    }
    let mut seen: Vec<PathBuf> = Vec::new();
    let mut sonames: BTreeSet<String> = BTreeSet::new();
    while let Some(p) = queue.pop() {
        if seen.contains(&p) {
            continue;
        }
        let Ok(bytes) = std::fs::read(&p) else { continue };
        if let Some(n) = p.file_name() {
            let _ = std::fs::copy(&p, dest.join(n));
        }
        let (deps, libs) = typelib_strings(&bytes);
        sonames.extend(libs);
        for d in deps {
            if let Some(q) = all.iter().find(|q| q.file_stem().is_some_and(|s| s.to_string_lossy() == d)) {
                queue.push(q.clone());
            }
        }
        seen.push(p);
    }
    if !seen.is_empty() {
        let mut names: Vec<String> =
            seen.iter().filter_map(|p| p.file_stem()).map(|n| n.to_string_lossy().to_string()).collect();
        names.sort();
        ctx.line(format!("  Librerie GObject incluse (typelib): {} ({})", names.len(), names.join(", ")));
        let _ = crate::package::write_hook(
            &appdir.join("apprun-hooks/compila-installa-typelib.sh"),
            "# crogiolo: librerie GObject (typelib) dell'AppImage\n\
             export GI_TYPELIB_PATH=\"$APPDIR/usr/lib/girepository-1.0${GI_TYPELIB_PATH:+:$GI_TYPELIB_PATH}\"\ntrue\n",
        );
    }
    let own = appdir.join("usr/lib");
    sonames
        .iter()
        .filter(|s| !own.join(s).exists())
        .filter_map(|s| crate::package::find_library(s, appdir, &[]))
        .collect()
}

/// Librerie C che un modulo Python apre da sé, per nome: «find_library('jack')»,
/// «CDLL("libmagic.so.1")», «dlopen('libusb-1.0.so.0')». Senza «lib» e senza versione se il testo
/// non le ha.
fn opened_libraries(text: &str) -> BTreeSet<String> {
    // Del sistema (glibc) o dei driver: mai dentro l'AppImage.
    const HOST: [&str; 14] = ["c", "m", "dl", "rt", "pthread", "util", "GL", "EGL", "GLX", "X11", "xcb", "cuda", "OpenCL", "vulkan"];
    let mut v = BTreeSet::new();
    for l in text.lines().filter(|l| !l.trim_start().starts_with('#')) {
        for call in ["find_library(", "CDLL(", "LoadLibrary(", "dlopen("] {
            for r in l.split(call).skip(1) {
                let Some(q) = r.chars().next().filter(|c| *c == '\'' || *c == '"') else { continue };
                let Some(n) = r[1..].split(q).next() else { continue };
                let good = n.len() < 60 && !n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || "-_.+".contains(c));
                let stem = n.strip_prefix("lib").unwrap_or(n).split(".so").next().unwrap_or("");
                if !good || HOST.contains(&stem) || (call != "find_library(" && !n.contains(".so")) {
                    continue;
                }
                v.insert(if n.contains(".so.") { n.to_string() } else { stem.to_string() });
            }
        }
    }
    v
}

/// Aggiunta al modulo ctypes dell'AppImage: find_library cerca solo nel sistema, dove la libreria
/// inclusa non c'è. Prima quella dell'AppImage, poi quella del PC, poi quella di riserva.
const FIND_LIBRARY: &str = r#"

# crogiolo: librerie incluse nell'AppImage
_ci_find_library = find_library
def find_library(name):
    import glob
    here = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..")
    def look(d):
        v = sorted(glob.glob(os.path.join(glob.escape(d), "lib" + glob.escape(name) + ".so*")))
        return os.path.realpath(v[0]) if v else None
    return look(here) or _ci_find_library(name) or look(os.path.join(here, "compila-installa-riserva"))
"#;

/// Il pacchetto «libmpv2» (o «libmagic1t64») contiene la libreria «mpv»?
fn provides(package: &str, library: &str) -> bool {
    let stem = library.strip_prefix("lib").unwrap_or(library).split(".so").next().unwrap_or("");
    let rest = package.strip_prefix("lib").and_then(|p| p.strip_prefix(stem.to_lowercase().replace('_', "-").as_str()));
    rest.is_some_and(|r| r.is_empty() || r.trim_start_matches('-').starts_with(|c: char| c.is_ascii_digit()))
}

/// Le librerie aperte per nome dai moduli Python dell'AppDir, da includere. ctypes viene
/// insegnato a trovarle.
pub fn add_opened_libraries(dir: &Path, appdir: &Path, ctx: &Ctx) -> Vec<PathBuf> {
    let lib = appdir.join("usr/lib");
    let mut names: BTreeSet<String> = BTreeSet::new();
    for r in crate::package::list_files(appdir) {
        let s = r.to_string_lossy();
        if !s.ends_with(".py") || is_stdlib(&s) || is_test(&r) {
            continue;
        }
        if let Some(t) = read_text(&appdir.join(&r)).filter(|t| t.contains("find_library") || t.contains(".so")) {
            names.extend(opened_libraries(&t));
        }
    }
    if names.is_empty() {
        return vec![];
    }
    let mut known = crate::runner::capture("ldconfig", &["-p"]).unwrap_or_default();
    // Quelle che qui non ci sono e che il progetto dichiara tra le dipendenze («libmpv2 | libmpv1»).
    let have = |known: &str, n: &str| known.contains(&format!("lib{n}.so")) || known.contains(&format!("\t{n} "));
    if crate::container::inside() && names.iter().any(|n| !have(&known, n)) {
        let pm = crate::pkgmgr::current();
        let declared = crate::companions::declared_libraries(dir);
        let mut pkgs: Vec<String> = Vec::new();
        for n in names.iter().filter(|n| !have(&known, n)) {
            let of: Vec<String> = declared.iter().filter(|p| provides(p, n)).cloned().collect();
            pkgs.extend(pm.available(&of).into_iter().next());
        }
        let pkgs = pm.missing(&pkgs);
        if !pkgs.is_empty() {
            crate::install_missing(pkgs, "Installazione delle librerie che il programma apre mentre gira", ctx);
            known = crate::runner::capture("ldconfig", &["-p"]).unwrap_or_default();
        }
    }
    let mut found: Vec<PathBuf> = Vec::new();
    for n in &names {
        let hit = known.lines().map(str::trim).filter(|l| l.contains("x86-64") || l.contains("AArch64")).find_map(|l| {
            let (so, _) = l.split_once(' ')?;
            let ok = so == n || so.strip_prefix("lib").and_then(|s| s.strip_prefix(n.as_str())).is_some_and(|r| r.starts_with(".so."));
            ok.then(|| l.rsplit("=> ").next().map(PathBuf::from)).flatten()
        });
        if let Some(p) = hit.filter(|p| p.exists() && !found.contains(p)) {
            found.push(p);
        }
    }
    for e in std::fs::read_dir(&lib).into_iter().flatten().flatten() {
        let util = e.path().join("ctypes/util.py");
        if e.file_name().to_string_lossy().starts_with("python3.")
            && let Some(t) = read_text(&util).filter(|t| !t.contains("_ci_find_library"))
        {
            let _ = std::fs::write(&util, t + FIND_LIBRARY);
        }
    }
    if !found.is_empty() {
        ctx.line(format!(
            "  Librerie aperte dai moduli Python per nome, incluse: {}",
            found.iter().filter_map(|p| p.file_name()).map(|n| n.to_string_lossy().to_string()).collect::<Vec<_>>().join(", ")
        ));
    }
    found
}

/// Da un typelib: le dipendenze («Gio-2.0|GObject-2.0») e le librerie condivise
/// («libgtk-4.so.1,libgdk-4.so.1»), scritte come testo nel file.
fn typelib_strings(bytes: &[u8]) -> (Vec<String>, Vec<String>) {
    let mut deps = Vec::new();
    let mut libs = Vec::new();
    for s in bytes.split(|b| *b == 0).filter(|s| s.len() > 4 && s.len() < 4000) {
        let Ok(s) = std::str::from_utf8(s) else { continue };
        if s.contains(".so") && s.chars().all(|c| c.is_ascii_graphic()) {
            for l in s.split(',').filter(|l| l.contains(".so")) {
                libs.push(l.rsplit('/').next().unwrap_or(l).to_string());
            }
        } else if s.split('|').all(|d| {
            d.split_once('-').is_some_and(|(n, v)| {
                n.starts_with(|c: char| c.is_ascii_alphabetic())
                    && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                    && v.starts_with(|c: char| c.is_ascii_digit())
                    && v.chars().all(|c| c.is_ascii_digit() || c == '.')
            })
        }) {
            deps.extend(s.split('|').map(str::to_string));
        }
    }
    (deps, libs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aggiunte_a_un_modulo_della_distro() {
        let d = std::env::temp_dir().join(format!("ci-aggiunte-{}", std::process::id()));
        let (distro, app) = (d.join("distro/PyQt6"), d.join("app/PyQt6"));
        std::fs::create_dir_all(distro.join("uic")).unwrap();
        std::fs::create_dir_all(app.join("uic/widget-plugins")).unwrap();
        std::fs::write(distro.join("__init__.py"), "").unwrap();
        std::fs::write(distro.join("QtCore.so"), "").unwrap();
        std::fs::write(app.join("uic/widget-plugins/mio.py"), "mio").unwrap();
        assert!(super::only_additions(&app) && !super::only_additions(&distro) && !super::only_additions(&d.join("manca")));
        assert!(super::copy_path(&distro, &app));
        assert!(app.join("QtCore.so").is_file() && !app.join("PyQt6").exists());
        assert_eq!(std::fs::read_to_string(app.join("uic/widget-plugins/mio.py")).unwrap(), "mio");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn librerie_python_copiate_dal_programma() {
        let d = std::env::temp_dir().join(format!("ci-copiate-{}", std::process::id()));
        let (app, sys) = (d.join("app"), d.join("sistema"));
        for f in ["usr/share/blender/5.3/python/lib/python3.14/dist-packages/numpy/core/a.py", "usr/share/blender/5.3/python/lib/python3.14/dist-packages/mio/a.py", "usr/lib/python3/dist-packages/numpy/a.py"] {
            std::fs::create_dir_all(app.join(f).parent().unwrap()).unwrap();
            std::fs::write(app.join(f), "").unwrap();
        }
        std::fs::create_dir_all(sys.join("numpy")).unwrap();
        std::fs::write(sys.join("numpy/__init__.py"), "").unwrap();
        assert_eq!(copied_packages(&app, &sys), [PathBuf::from("usr/share/blender/5.3/python/lib/python3.14/dist-packages/numpy")]);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn librerie_aperte_per_nome() {
        let t = "x = find_library('jack')\n# CDLL('libno.so.1')\nctypes.CDLL(\"libmagic.so.1\")\nCDLL('libusb-1.0.so')\nCDLL(name)\nfind_library('c')\ncdll.LoadLibrary('kernel32')\n";
        assert_eq!(super::opened_libraries(t).into_iter().collect::<Vec<_>>(), ["jack", "libmagic.so.1", "usb-1.0"]);
    }

    /// Misura dei passaggi della preparazione su un'installazione vera (CI_RADICE = …/usr/local),
    /// da lanciare nel contenitore del programma.
    #[test]
    #[ignore]
    fn tempi_della_preparazione() {
        let Ok(root) = std::env::var("CI_RADICE") else { return };
        let appdir = std::env::temp_dir().join("ci-tempi/AppDir");
        let _ = std::fs::remove_dir_all(&appdir);
        std::fs::create_dir_all(&appdir).unwrap();
        assert!(std::process::Command::new("cp").arg("-a").arg(&root).arg(appdir.join("usr")).status().unwrap().success());
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = Ctx::new(tx, Default::default());
        let mut last = std::time::Instant::now();
        let mut step = |what: &str| {
            println!("{:7.2} s  {what}", last.elapsed().as_secs_f64());
            last = std::time::Instant::now();
        };
        crate::slim::strip_early(&appdir);
        step("strip");
        let linked = crate::glibdata::linked_libraries(&appdir, &[], "");
        step("linked_libraries");
        crate::embedded::runs_python(&appdir, &linked);
        step("runs_python");
        let _ = crate::package::bundle_python(&appdir);
        step("bundle_python");
        let files = sources(&appdir);
        step("sources");
        own_modules(&appdir, "");
        step("own_modules");
        compiled_qt(&appdir);
        step("compiled_qt");
        let n: usize = files.iter().map(|(_, t)| python_imports(t).len()).sum();
        step(&format!("python_imports ({n})"));
        add_python_modules(Path::new("/nessuna"), &appdir, "prova", &ctx);
        step("add_python_modules");
        add_typelibs(&appdir, &linked, &ctx);
        step("add_typelibs");
        add_opened_libraries(Path::new("/nessuna"), &appdir, &ctx);
        step("add_opened_libraries");
        let linked = crate::glibdata::linked_libraries(&appdir, &[], "");
        step("linked_libraries");
        crate::glibdata::add_schemas(&appdir, &linked, &ctx);
        step("add_schemas");
        crate::glibdata::program_dirs(&linked);
        step("program_dirs");
        crate::companions::add(Path::new("/nessuna"), &appdir, "prova", &linked, &ctx);
        step("companions");
        crate::glibdata::add_icons(Path::new(&root), &appdir, &ctx);
        step("add_icons");
        drop(ctx);
        drop(rx);
        let _ = std::fs::remove_dir_all(appdir.parent().unwrap());
    }

    #[test]
    fn moduli_senza_le_loro_prove() {
        let d = std::env::temp_dir().join(format!("ci-prove-{}", std::process::id()));
        let m = d.join(super::PY_DIR).join("grafici");
        for f in ["tests/test_a.py", "tests/dati/x.png", "testing/__init__.py", "a/tests/dati.py", "lib/x.a", "lib/x.so"] {
            let f = m.join(f);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, "").unwrap();
        }
        super::trim_modules(&d, &["grafici".into()]);
        let left: Vec<String> = crate::package::list_files(&m).iter().map(|p| p.display().to_string()).collect();
        assert_eq!(left, ["a/tests/dati.py", "lib/x.so", "testing/__init__.py"]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn qt_della_parte_compilata() {
        // Plugin di Krita: provano PyQt6 e poi PyQt5; vale la versione di Qt del programma.
        let t = "try:\n    from PyQt6.QtCore import Qt\nexcept ImportError:\n    from PyQt5.QtCore import Qt\n".to_string();
        let none = super::BTreeSet::new();
        assert_eq!(super::qt_binding(&[&t], &none, Some('6')).as_deref(), Some("PyQt6"));
        assert_eq!(super::qt_binding(&[&t], &none, Some('5')).as_deref(), Some("PyQt5"));
        let only = "from PyQt5.QtCore import Qt\n".to_string();
        assert_eq!(super::qt_binding(&[&only], &none, Some('6')).as_deref(), Some("PyQt5"));
        assert!(crate::glibdata::contains(b"xxlibQt6Core.so.6\0y", b"libQt6Core.so.6\0"));
    }

    #[test]
    fn un_solo_qt() {
        let a = "from qtpy.QtCore import Qt\nfrom PyQt6 import QtCore\n".to_string();
        let b = "try:\n    from PyQt5 import QtCore\nexcept ImportError:\n    pass\n".to_string();
        let set = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<super::BTreeSet<String>>();
        assert_eq!(super::qt_binding(&[&a, &b], &set(&["qtpy", "PyQt6"]), None).as_deref(), Some("PyQt6"));
        assert_eq!(super::qt_binding(&[&b], &set(&[]), None).as_deref(), Some("PyQt5"));
        assert_eq!(super::qt_binding(&[], &set(&[]), None), None);
        let c = "from PyQt6.QtSvg import X\nfrom qtpy import QtCore, QtXml\nx = QtNo\n".to_string();
        assert_eq!(super::qt_parts(&[&c]).into_iter().collect::<Vec<_>>(), ["QtCore", "QtSvg", "QtXml"]);
    }

    #[test]
    fn versione_gtk_piu_chiesta() {
        let g = |v: Option<&str>| vec![("Gtk".to_string(), v.map(str::to_string))];
        let files = vec![g(Some("3.0")), g(None), g(Some("4.0")), g(Some("4.0"))];
        assert_eq!(most_wanted(files.into_iter()), g(Some("4.0")));
        assert_eq!(most_wanted(vec![g(None)].into_iter()), g(None));
    }

    #[test]
    fn moduli_del_programma_tra_quelli_di_python() {
        let d = std::env::temp_dir().join(format!("ci-moduli-{}", std::process::id()));
        for m in ["mio", "gi"] {
            std::fs::create_dir_all(d.join(PY_DIR).join(m)).unwrap();
            std::fs::write(d.join(PY_DIR).join(m).join("a.py"), "import x\n").unwrap();
        }
        std::fs::write(d.join(PY_DIR).join(COPIED), "gi\n").unwrap();
        let v: Vec<PathBuf> = sources(&d).into_iter().map(|(p, _)| p).collect();
        assert_eq!(v, [Path::new(PY_DIR).join("mio/a.py")]);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Il caso di Meson con prefisso /usr/local su Debian: accanto alla libreria standard.
    #[test]
    fn moduli_del_programma_accanto_alla_libreria_standard() {
        assert!(is_stdlib("usr/lib/python3.14/json/decoder.py"));
        assert!(is_stdlib("usr/lib/python3.14/os.py"));
        assert!(!is_stdlib("usr/lib/python3.14/dist-packages/mio/a.py"));
        assert!(!is_stdlib("usr/lib/python3.12/site-packages/mio/a.py"));
        assert!(!is_stdlib("usr/lib/python3/dist-packages/gi/__init__.py"));
        let d = std::env::temp_dir().join(format!("ci-accanto-{}", std::process::id()));
        for (f, t) in [
            ("usr/lib/python3.14/os.py", "import abc\n"),
            ("usr/lib/python3.14/dist-packages/mio/__init__.py", "from gi.repository import GLib\nimport setproctitle\n"),
        ] {
            std::fs::create_dir_all(d.join(f).parent().unwrap()).unwrap();
            std::fs::write(d.join(f), t).unwrap();
        }
        let v = sources(&d);
        assert_eq!(v.len(), 1);
        assert_eq!(python_imports(&v[0].1).into_iter().collect::<Vec<_>>(), ["gi", "setproctitle"]);
        assert_eq!(gi_namespaces(&v[0].1), [("GLib".to_string(), None)]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn modulo_incluso_ma_senza_una_parte() {
        let inc = [("xapp".to_string(), PathBuf::from("/x/xapp")), ("PyQt5".to_string(), PathBuf::from("/x/PyQt5"))];
        let t = "ModuleNotFoundError: No module named 'xapp.util'\nModuleNotFoundError: No module named 'gi.x'\nModuleNotFoundError: No module named 'PyQt5.QtSvg'\nModuleNotFoundError: No module named 'xapp'\n";
        assert_eq!(missing_parts(t, &inc), [("xapp.util".to_string(), "xapp".to_string(), PathBuf::from("/x/xapp"))]);
    }

    #[test]
    fn gdk_segue_gtk() {
        let g = |n: &str, v: Option<&str>| (n.to_string(), v.map(str::to_string));
        assert_eq!(
            same_gtk(vec![g("Gdk", None), g("Gtk", Some("3.0")), g("Gio", None)]),
            [g("Gdk", Some("3.0")), g("Gtk", Some("3.0")), g("Gio", None)]
        );
    }

    #[test]
    fn import_di_python() {
        let v = python_imports("import os, sys\n  import cairo as c\nfrom gi.repository import Gtk\nfrom .x import y\nfrom PyQt5.QtGui import (\n  A)\n# import no\nimport a.b\n");
        assert_eq!(v.into_iter().collect::<Vec<_>>(), ["PyQt5", "a", "cairo", "gi", "os", "sys"]);
    }

    #[test]
    fn librerie_gobject() {
        let v = gi_namespaces("gi.require_version('Gtk', '3.0')\nfrom gi.repository import Gtk, Gio as G # x\nfrom gi.repository import (\n  Pango,\n  GdkPixbuf)\n");
        assert_eq!(v[0], ("Gtk".into(), Some("3.0".into())));
        for n in ["Gio", "Pango", "GdkPixbuf"] {
            assert!(v.iter().any(|(x, _)| x == n), "{v:?}");
        }
        let j = gi_namespaces("import Adw from 'gi://Adw?version=1';\nimport GLib from \"gi://GLib\";\nimports.gi.versions.Soup = '3.0';\nconst { St, Clutter: C } = imports.gi;\n");
        assert!(j.contains(&("Adw".into(), Some("1".into()))));
        assert!(j.contains(&("Soup".into(), Some("3.0".into()))));
        assert!(j.contains(&("Clutter".into(), None)), "{j:?}");
    }

    #[test]
    fn librerie_di_pip() {
        let d = std::env::temp_dir().join(format!("ci-pip-{}", std::process::id()));
        for (p, top) in [("mio-1.0", "mio"), ("altro-2", "altro")] {
            let i = d.join(format!("usr/lib/mio/python/{p}.dist-info"));
            std::fs::create_dir_all(&i).unwrap();
            std::fs::write(i.join("RECORD"), format!("../../bin/x,,\n{p}.dist-info/RECORD,,\n{top}/__init__.py,,\n")).unwrap();
        }
        std::fs::write(d.join("usr/lib/mio/python/mio-1.0.dist-info/REQUESTED"), "").unwrap();
        assert_eq!(pip_packages(&d), [PathBuf::from("usr/lib/mio/python/altro")]);
        assert!(is_test(Path::new("usr/lib/mio/test/a.py")) && !is_test(Path::new("usr/lib/mio/a.py")));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn typelib_della_versione_di_gtk() {
        let d = |s: &str| s.split('|').map(str::to_string).collect::<Vec<_>>();
        assert!(!agrees_with_gtk("GdkX11-4.0", &d("Gdk-4.0|xlib-2.0"), "3.0"));
        assert!(agrees_with_gtk("GdkX11-3.0", &d("Gdk-3.0|xlib-2.0"), "3.0"));
        assert!(agrees_with_gtk("GdkPixbuf-2.0", &d("Gio-2.0"), "3.0"));
        assert!(!agrees_with_gtk("Gtk-4.0", &[], "3.0"));
    }

    #[test]
    fn pacchetto_della_libreria_aperta() {
        assert!(provides("libmpv2", "mpv") && provides("libmagic1t64", "libmagic.so.1") && provides("libusb-1.0-0", "usb"));
        assert!(!provides("libmpv-dev", "mpv") && !provides("libmpvutils1", "mpv") && !provides("mpv", "mpv"));
    }

    #[test]
    fn stringhe_del_typelib() {
        let (d, l) = typelib_strings(b"GOBJ\0Gio-2.0|GObject-2.0\0libgtk-4.so.1,libgdk-4.so.1\0gtk_foo\0");
        assert_eq!(d, ["Gio-2.0", "GObject-2.0"]);
        assert_eq!(l, ["libgtk-4.so.1", "libgdk-4.so.1"]);
    }

    #[test]
    fn cartella_dei_dati_di_pip() {
        let t = std::env::temp_dir().join(format!("ci-dati-py-{}", std::process::id()));
        let app = t.join("app");
        let conf = app.join("usr/lib/p/python/p_x/installation_config.py");
        std::fs::create_dir_all(conf.parent().unwrap()).unwrap();
        std::fs::create_dir_all(app.join("usr/share/p-x")).unwrap();
        std::fs::write(&conf, "__data_directory__ = '/p_x-1.data/data/share/p-x/'\n__version__ = '1'\n").unwrap();
        set_data_directory(&t, &app);
        assert_eq!(std::fs::read_to_string(&conf).unwrap(), "__data_directory__ = '../../../../../usr/share/p-x/'\n__version__ = '1'\n");
        std::fs::write(&conf, "__p_x_data_directory__ = '../data/'\n").unwrap();
        set_data_directory(&t, &app);
        assert_eq!(std::fs::read_to_string(&conf).unwrap(), "__p_x_data_directory__ = '../../../../../usr/share/p-x/'\n");
        let _ = std::fs::remove_dir_all(&t);
    }

    #[test]
    fn python_scritto_nel_programma() {
        let b = b"\x7fELF\0import qtpy\nfrom qtpy import QtCore\0cannot import file\0import settings from another project\0import %s\0from math import *\0";
        assert_eq!(imports_in_strings(b).into_iter().collect::<Vec<_>>(), ["math", "qtpy"]);
    }

    #[test]
    fn programma_collegato_a_pyside() {
        let v = |l: &[&str]| pyside_parts(&l.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let (b, p) = v(&["libpyside2.cpython-310-x86_64-linux-gnu.so.5.15", "libQt5Core.so.5", "libQt5Widgets.so.5", "libQt5XcbQpa.so.5"]).unwrap();
        assert_eq!(b, "PySide2");
        assert_eq!(p.into_iter().collect::<Vec<_>>(), ["QtCore", "QtWidgets"]);
        assert!(v(&["libQt5Core.so.5"]).is_none());
    }
}
