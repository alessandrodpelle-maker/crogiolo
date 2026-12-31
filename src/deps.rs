//! Analisi del log per trovare le dipendenze mancanti e i pacchetti apt che le forniscono.

use std::collections::BTreeSet;

use crate::known;
use crate::pkgmgr::Pm;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Missing {
    /// Modulo pkg-config (file .pc)
    PkgConfig(String),
    /// Intestazione C/C++ (es. "openssl/ssl.h")
    Header(String),
    /// Pacchetto CMake (FooConfig.cmake)
    CMake(String),
    /// Programma eseguibile
    Program(String),
    /// Libreria per il linker (-lfoo)
    Lib(String),
    /// File con un percorso preciso, fuori dalle cartelle solite (es. «/usr/lib/qt6/bin/lconvert»)
    File(String),
    /// Modulo Python usato dagli script di compilazione (es. «yaml»)
    PyModule(String),
    /// Libreria GObject (typelib) con la versione, es. `Adw-1`.
    Gir(String),
}

impl Missing {
    /// Il nome come lo scrive il progetto.
    pub fn name(&self) -> &str {
        match self {
            Missing::PkgConfig(n)
            | Missing::Header(n)
            | Missing::CMake(n)
            | Missing::Program(n)
            | Missing::Lib(n)
            | Missing::File(n)
            | Missing::PyModule(n)
            | Missing::Gir(n) => n,
        }
    }

    pub fn describe(&self) -> String {
        match self {
            Missing::PkgConfig(n) => format!("modulo pkg-config «{n}»"),
            Missing::Header(n) => format!("file di intestazione «{n}»"),
            Missing::CMake(n) => format!("pacchetto CMake «{n}»"),
            Missing::Program(n) => format!("programma «{n}»"),
            Missing::Lib(n) => format!("libreria «-l{n}»"),
            Missing::File(p) => format!("file «{p}»"),
            Missing::PyModule(n) => format!("modulo Python «{n}»"),
            Missing::Gir(n) => format!("libreria GObject «{n}»"),
        }
    }

    /// Espressione regolare sul percorso del file cercato (per `pacman -F`).
    fn file_regex(&self) -> String {
        match self {
            Missing::PkgConfig(n) => format!("/{}\\.pc$", re_escape(n)),
            Missing::Header(n) => format!("/include/(.*/)?{}$", re_escape(n)),
            Missing::CMake(n) => {
                let lower = n.to_lowercase();
                format!(
                    "/({}Config|{}-config)\\.cmake$",
                    re_escape(n),
                    re_escape(&lower)
                )
            }
            Missing::Program(n) => format!("^/(usr/)?s?bin/{}$", re_escape(n)),
            Missing::Lib(n) => format!("/lib{}\\.(so|a)$", re_escape(n)),
            Missing::File(p) => format!("^{}$", re_escape(p)),
            Missing::PyModule(n) => format!("/python3/dist-packages/{}(/__init__)?\\.py$", re_escape(&n.replace('.', "/"))),
            Missing::Gir(n) => format!("/girepository-1.0/{}\\.typelib$", re_escape(n)),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Suggestion {
    pub missing: Missing,
    /// Pacchetti candidati; il primo è il preferito.
    pub packages: Vec<String>,
    /// true se ricavato da tabella, indice o gestore dei pacchetti, false se è un'ipotesi.
    pub certain: bool,
    pub selected: bool,
}

/// Nomi della famiglia ncurses (curses, ncursesw, tinfo, panel…): un'unica dipendenza.
fn is_ncurses_family(name: &str) -> bool {
    let n = name.to_lowercase();
    let n = n.strip_prefix("lib").unwrap_or(&n);
    let n = n.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.' || c == '-');
    matches!(
        n,
        "curses"
            | "ncurses"
            | "ncursesw"
            | "ncursest"
            | "ncursestw"
            | "tinfo"
            | "tinfow"
            | "panel"
            | "panelw"
            | "menu"
            | "menuw"
            | "form"
            | "formw"
    )
}

/// Riconosce i messaggi di errore di autoconf che nominano una libreria mancante, es.
/// «configure: error: cannot find required curses/ncurses library».
fn configure_missing_libs(line: &str) -> Vec<String> {
    let Some(i) = line.find("configure: error:") else {
        return vec![];
    };
    let msg = line[i + "configure: error:".len()..].trim().to_lowercase();
    let names = if let Some(n) = between(&msg, "cannot find required ", " librar") {
        n
    } else if let Some(n) = between(&msg, "could not find ", " librar") {
        n
    } else if let Some(n) = between(&msg, "cannot find ", " librar") {
        n
    } else if let Some(j) = msg
        .find(" library not found")
        .or_else(|| msg.find(" library is required"))
    {
        msg[..j].rsplit(' ').next().unwrap_or("")
    } else if let Some(n) = [" not found", " is required", " is missing", " missing"]
        .iter()
        .find_map(|s| msg.trim_end_matches('.').strip_suffix(s))
        .filter(|n| n.starts_with("lib") && !n.contains(' '))
    {
        // «configure: error: libedit not found»
        n
    } else {
        return vec![];
    };
    let mut out: Vec<String> = Vec::new();
    for n in names.split(['/', ',', ' ']) {
        let n = n.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '+' && c != '_');
        let n = n.strip_prefix("lib").unwrap_or(n);
        if n.is_empty() || matches!(n, "or" | "and" | "the" | "a" | "development") {
            continue;
        }
        // curses e ncurses sono la stessa cosa: una sola voce.
        let n = if is_ncurses_family(n) { "ncurses" } else { n };
        if !out.iter().any(|x| x == n) {
            out.push(n.to_string());
        }
    }
    out
}

/// Librerie cercate in un percorso fisso: «cannot find /usr/local/lib/libcdb.a: No such file»,
/// «No rule to make target '/usr/local/lib/libcdb.a'».
pub fn fixed_library_paths(lines: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for l in lines {
        // qmake e script: «searching in /usr/lib for libX.so*».
        let searched = l.split_once("in /").and_then(|(_, r)| r.split_once(" for lib")).and_then(|(d, n)| {
            let n = n.split_whitespace().next()?.trim_end_matches('*');
            (!d.contains(' ')).then(|| format!("{}/lib{n}", d.trim_end_matches('/')))
        });
        let p = between(l, "cannot find /", ": No such file")
            .or_else(|| between(l, "No rule to make target '/", "'"))
            .or(searched.as_deref());
        if let Some(p) = p
            && ["usr/", "opt/"].iter().any(|d| p.starts_with(d))
            && !p.contains(' ')
            && p.rsplit('/').next().is_some_and(|n| n.starts_with("lib") && (n.ends_with(".a") || n.ends_with(".so")))
            && !out.contains(&format!("/{p}"))
        {
            out.push(format!("/{p}"));
        }
    }
    out
}

fn re_escape(s: &str) -> String {
    let mut o = String::new();
    for c in s.chars() {
        if "\\.+*?()|[]{}^$".contains(c) {
            o.push('\\');
        }
        o.push(c);
    }
    o
}

fn between<'a>(line: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let i = line.find(start)? + start.len();
    let rest = &line[i..];
    let j = rest.find(end)?;
    Some(&rest[..j])
}

/// Cerca nel log i messaggi tipici di dipendenza mancante.
pub fn parse_log(lines: &[String]) -> Vec<Missing> {
    let mut found = BTreeSet::new();
    for l in lines {
        parse_line(l, &mut found);
    }
    // Cercata in un modo e non trovata, poi trovata in un altro («-- Found MEDFile: /usr/include»):
    // non manca.
    found.retain(|m| {
        let Missing::CMake(n) = m else { return true };
        !lines.iter().any(|l| l.trim_start_matches(['│', ' ']).strip_prefix("-- Found ").and_then(|r| r.strip_prefix(n.as_str())).is_some_and(|r| r.starts_with(':')))
    });
    // CMake: errore scritto dal progetto, «CMake Error at x.cmake:24 (message):» e sotto «HarfBuzz not
    // found» (FreeCAD, anche tra due righe di «====»): la libreria che ferma tutto è quella.
    for (i, l) in lines.iter().enumerate() {
        if l.contains("CMake Error at ")
            && l.trim_end().ends_with("(message):")
            && let Some(n) = lines[i + 1..]
                .iter()
                .take(5)
                .map(|x| x.trim_start_matches(['│', ' ']).trim())
                .take_while(|x| !x.starts_with("Call Stack"))
                .find_map(project_not_found)
        {
            found.insert(Missing::CMake(n.into()));
        }
    }
    // CMake: «The imported target "Qt6::lconvert" references the file» e, qualche riga
    // dopo (anche mescolata ad altre), «"/usr/lib/qt6/bin/lconvert"»: manca quel file.
    for (i, l) in lines.iter().enumerate() {
        if l.contains("references the file")
            && let Some(p) = lines[i + 1..]
                .iter()
                .take(6)
                .map(|x| x.trim_start_matches(['│', ' ']).trim())
                .find(|x| x.starts_with("\"/") && x.ends_with('"') && x.len() > 3)
        {
            found.insert(Missing::File(p.trim_matches('"').to_string()));
        }
    }
    // CMake recente: «Target "x" links to:», riga vuota, «Qt6::WaylandClientPrivate», riga vuota,
    // «but the target was not found».
    for (i, l) in lines.iter().enumerate() {
        if l.contains("but the target was not found")
            && let Some(t) = lines[i.saturating_sub(4)..i].iter().rev().find_map(|x| lone_target(x))
        {
            found.insert(Missing::CMake(t));
        }
    }
    // La shell: «sh: 1: /usr/lib/qt6/bin/lrelease: not found».
    for l in lines {
        if let Some(p) = l.trim_end().strip_suffix(": not found").and_then(|r| r.rsplit(": ").next())
            && p.starts_with("/usr/")
            && !p.starts_with("/usr/local/")
            && !p.contains(' ')
        {
            found.insert(Missing::File(p.to_string()));
        }
    }
    // sip-build: «core.sip: line 104: column 9: 'QtXml/QtXmlmod.sip' could not be found»: le
    // definizioni di PyQt, in un pacchetto di sviluppo a parte (pyqt6-dev, pyqt6.qsci-dev).
    let pyqt = if lines.iter().any(|l| l.contains("PyQt6") || l.contains("mod6.sip'")) { 6 } else { 5 };
    for l in lines.iter().filter(|l| l.contains(".sip' could not be found")) {
        if let Some(f) = l.split("' could not be found").next().and_then(|a| a.rsplit('\'').next())
            && f.contains('/')
            && !f.starts_with(['/', '.'])
        {
            found.insert(Missing::File(format!("/usr/lib/python3/dist-packages/PyQt{pyqt}/bindings/{f}")));
        }
    }
    // qmake: «Unknown module(s) in QT: svg multimedia». La versione di Qt la dice la riga con
    // cui parte la configurazione («Uso /usr/bin/qmake6 (Qt 6.4.2)»).
    for l in lines {
        if let Some(mods) = l.split("Unknown module(s) in QT:").nth(1) {
            let qt = lines
                .iter()
                .rev()
                .find_map(|x| x.split("qmake").nth(1).and(x.split("(Qt ").nth(1)))
                .and_then(|r| r.split('.').next()?.parse::<u8>().ok())
                // Nelle sottocartelle qmake lo lancia make, e quella riga non c'è.
                .unwrap_or(if lines.iter().any(|x| x.contains("qmake6") || x.contains("/qt6/bin/qmake")) { 6 } else { 5 });
            for m in mods.split_whitespace() {
                if let Some(c) = crate::prescan::qt_module(m, qt) {
                    found.insert(Missing::CMake(c));
                }
            }
        }
        // «Project ERROR: libssh development package not found»
        if let Some(m) = between(l, "Project ERROR: ", " development package not found") {
            found.insert(Missing::PkgConfig(m.trim().to_string()));
        }
    }
    // Un messaggio di un controllo facoltativo o di un giro precedente può nominare qualcosa
    // che adesso c'è: si tiene solo ciò che manca davvero (altrimenti si installa a vuoto e
    // si incolpa la dipendenza sbagliata).
    for (asked, real) in cmake_real_names(lines) {
        if found.remove(&Missing::CMake(asked)) {
            found.insert(Missing::CMake(real));
        }
    }
    let progs: Vec<String> = found
        .iter()
        .filter_map(|m| match m {
            Missing::Program(n) => Some(n.clone()),
            _ => None,
        })
        .collect();
    let cmakes: Vec<String> = found
        .iter()
        .filter_map(|m| match m {
            Missing::CMake(n) => Some(n.clone()),
            _ => None,
        })
        .collect();
    found
        .into_iter()
        // Pacchetto «ombrello» con componenti («KF5» quando mancano KF5Archive, KF5I18n…):
        // non ha un pacchetto suo, bastano i componenti.
        .filter(|m| {
            !matches!(m, Missing::CMake(n) if cmakes.iter().any(|c| c.len() > n.len()
                && c.starts_with(n.as_str())
                && c[n.len()..].starts_with(|ch: char| ch.is_ascii_uppercase())))
        })
        // Lo stesso nome come programma e come modulo («missing dependency gegl» + «Could not
        // find native gegl executable»): vale il messaggio più preciso, il programma.
        .filter(|m| !matches!(m, Missing::PkgConfig(n) if progs.contains(n)))
        .filter(|m| !satisfied(m))
        .flat_map(|m| match &m {
            Missing::PkgConfig(n) => {
                let chain = broken_chain(n);
                if chain.is_empty() { vec![m] } else { chain.into_iter().map(Missing::PkgConfig).collect() }
            }
            _ => vec![m],
        })
        .fold(Vec::new(), |mut v, m| {
            if !v.contains(&m) {
                v.push(m);
            }
            v
        })
}

/// Come [`parse_log`], ma tiene anche i controlli facoltativi degli autotools
/// («checking for libheif >= 1.5.0... no»): servono per le funzioni facoltative, non per
/// capire perché la configurazione è fallita.
pub fn parse_optional(lines: &[String]) -> Vec<Missing> {
    let mut v = parse_log(lines);
    for l in lines {
        if let Some(m) = autotools_check_no(l)
            && !v.contains(&m)
            && !satisfied(&m)
        {
            v.push(m);
        }
    }
    v
}

/// «checking for gexiv2 >= 0.10.6... no» → modulo pkg-config «gexiv2».
fn autotools_check_no(l: &str) -> Option<Missing> {
    let rest = l.trim().strip_prefix("checking for ")?;
    let what = rest.strip_suffix("... no")?;
    let words: Vec<&str> = what.split_whitespace().collect();
    match words.as_slice() {
        [n, ">=" | ">" | "=" | "<=", _v] if module_like(n) => Some(Missing::PkgConfig((*n).into())),
        _ => None,
    }
}

/// Nome di modulo pkg-config plausibile (gtk+-2.0, babl-0.1, json-glib-1.0, OpenEXR).
fn module_like(n: &str) -> bool {
    n.len() >= 2
        && n.len() <= 60
        && n.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && n.chars().all(|c| c.is_ascii_alphanumeric() || "-_.+".contains(c))
}

/// Opzioni di compatibilità per codice scritto per compilatori più vecchi, ricavate dagli
/// errori: (opzioni C, opzioni C++). Le distro compilano così lo stesso codice.
/// - «multiple definition of» al collegamento → -fcommon (GCC 10 ha cambiato il default);
/// - avvisi diventati errori («error: … [-Wimplicit-function-declaration]», «[-Werror=…]»)
///   → -Wno-error=<avviso>;
/// - C++ «[-fpermissive]» → -fpermissive.
pub fn compat_flags(lines: &[String]) -> (Vec<String>, Vec<String>) {
    let (mut c, mut cxx): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    let add = |v: &mut Vec<String>, f: String| {
        if !v.contains(&f) {
            v.push(f);
        }
    };
    for l in lines {
        if l.contains("multiple definition of") {
            add(&mut c, "-fcommon".into());
        }
        // I configure di molti anni fa provano il compilatore con «main(){…}» senza tipo, che dal
        // GCC 14 è un errore: anche i loro controlli delle funzioni direbbero «no» a tutto.
        if l.contains("C compiler cannot create executables") {
            for w in ["implicit-int", "implicit-function-declaration", "int-conversion", "incompatible-pointer-types"] {
                add(&mut c, format!("-Wno-error={w}"));
            }
        }
        if l.contains("error:") || l.contains("[-Werror") {
            for tag in l.split('[').skip(1) {
                let tag = tag.split(']').next().unwrap_or("");
                let w = tag.strip_prefix("-Werror=").or_else(|| tag.strip_prefix("-W"));
                if let Some(w) = w
                    && !w.is_empty()
                    && w.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '=')
                    && !w.starts_with("error")
                {
                    let f = format!("-Wno-error={}", w.split('=').next().unwrap_or(w));
                    add(&mut c, f.clone());
                    add(&mut cxx, f);
                }
                if tag == "-fpermissive" {
                    add(&mut cxx, "-fpermissive".into());
                }
            }
        }
        // Il GCC 15 usa il C23, dove «int f()» vuol dire nessun argomento e bool, true e false
        // sono parole del linguaggio: il codice scritto prima si compila con lo standard di allora.
        let c23 = l.contains("-std=c23")
            || (l.contains(".c:") || l.contains(".h:"))
                && l.contains("error:")
                && (l.contains("too many arguments to function") && l.contains("expected 0")
                    || l.contains("cannot use keyword '")
                    || l.contains("conflicting types for") && l.contains("(void)'"));
        // Codice di quell'epoca ha spesso anche variabili definite in più file, che si scoprono solo
        // al collegamento: con «-fcommon» subito (era il comportamento normale fino al GCC 9) si
        // risparmia un giro intero. Vale solo per il C: chi non ne ha bisogno non cambia.
        if c23 {
            add(&mut c, "-std=gnu17".into());
            add(&mut c, "-fcommon".into());
        }
        if let Some(h) = forgotten_header(l) {
            add(&mut cxx, format!("-include {h}"));
        }
    }
    (c, cxx)
}

/// Intestazione che il codice C++ usa senza includerla: con compilatori e librerie più vecchi
/// arrivava da un'altra.
/// - GCC: «this is probably fixable by adding '#include <cstdint>'», «did you forget to
///   '#include <memory>'?»;
/// - classi di Qt: «aggregate 'QPainterPath bgPath' has incomplete type», «invalid use of
///   incomplete type 'class QButtonGroup'»: l'intestazione ha il nome della classe.
fn forgotten_header(l: &str) -> Option<String> {
    if (l.contains("fixable by adding") || l.contains("did you forget to"))
        && let Some(h) = between(l, "#include <", ">")
        && !h.is_empty()
        && !h.contains([' ', '/', '.'])
    {
        return Some(h.to_string());
    }
    let r = l.split("aggregate '").nth(1).or_else(|| l.split("incomplete type '").nth(1))?;
    if !l.contains("incomplete type") || !l.contains("error:") {
        return None;
    }
    let class = r.trim_start_matches("const ").trim_start_matches("class ").trim_start_matches("struct ");
    let class: String = class.chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
    let mut ch = class.chars();
    (ch.next() == Some('Q') && ch.next().is_some_and(|c| c.is_ascii_uppercase()) && class.len() > 3).then_some(class)
}

/// Valori che finiscono come «comando» quando una variabile di configure vale «no» o è vuota
/// («./configure: line 26475: no: command not found»): non sono programmi da installare.
const NOT_PROGRAMS: &[&str] = &[
    "no", "yes", "none", "true", "false", "auto", "unknown", "disabled", "enabled", "n/a",
];

/// Opzioni che il progetto stesso propone per fare a meno di una funzione facoltativa
/// («skip building the python scripting extension by passing --disable-python to configure»,
/// «use --without-foo», «re-run configure with --disable-bar»).
pub fn suggested_disables(lines: &[String]) -> Vec<String> {
    const GENERIC: &[&str] = &[
        "--disable-option-checking",
        "--disable-dependency-tracking",
        "--disable-silent-rules",
        "--disable-maintainer-mode",
        "--disable-fast-install",
        "--disable-libtool-lock",
        "--disable-nls",
        "--disable-rpath",
    ];
    let mut v: Vec<String> = Vec::new();
    for l in lines {
        let t = l.trim().trim_start_matches(['*', '-', ' ', '|']);
        let low = t.to_lowercase();
        if low.starts_with("checking ")
            || !["pass", "use ", "using", "skip", "add ", "re-run", "rerun", "run configure", "configure with", "specify"]
                .iter()
                .any(|k| low.contains(k))
        {
            continue;
        }
        for w in t.split(|c: char| c.is_whitespace() || "\"'`(),;«»".contains(c)) {
            let w = w.trim_end_matches(['.', ':']);
            let Some(name) = w.strip_prefix("--disable-").or_else(|| w.strip_prefix("--without-")) else {
                continue;
            };
            if !name.is_empty()
                && name.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))
                && !GENERIC.contains(&w)
                && !v.iter().any(|x| x == w)
            {
                v.push(w.to_string());
            }
        }
    }
    v
}

/// Moduli pkg-config che mancano a uno già installato («Package 'dtk6log', required by
/// 'dtk6core', not found»): il pacchetto della distro a volte non li ha tra le dipendenze, e
/// chi compila dice solo che manca il primo.
fn broken_chain(n: &str) -> Vec<String> {
    if cfg!(test) {
        return vec![];
    }
    std::process::Command::new("pkg-config")
        .args(["--print-errors", "--exists", n])
        .env("LC_ALL", "C")
        .output()
        .map(|o| required_by(&format!("{}{}", String::from_utf8_lossy(&o.stderr), String::from_utf8_lossy(&o.stdout))))
        .unwrap_or_default()
}

fn required_by(text: &str) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for l in text.lines().filter(|l| l.contains("required by") && l.contains("not found")) {
        if let Some(n) = l.split('\'').nth(1)
            && !v.iter().any(|x| x == n)
        {
            v.push(n.to_string());
        }
    }
    v
}

/// La dipendenza c'è già su questo sistema?
pub fn satisfied(m: &Missing) -> bool {
    if cfg!(test) {
        return false;
    }
    match m {
        Missing::PkgConfig(n) => std::process::Command::new("pkg-config")
            .args(["--exists", n])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false),
        Missing::Program(n) => crate::detect::which(n).is_some(),
        Missing::File(p) => std::path::Path::new(p).exists(),
        Missing::PyModule(n) => std::process::Command::new("python3")
            .args(["-c", "import importlib.util,sys; sys.exit(importlib.util.find_spec(sys.argv[1]) is None)", n])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success()),
        _ => false,
    }
}

/// Moduli di Qt chiesti da meson, che li cerca tutti sotto il nome «qt6»: come i pacchetti
/// CMake con lo stesso nome.
pub fn meson_qt(qt: &str, modules: &[&str]) -> Vec<Missing> {
    let base = if qt == "qt6" { "Qt6" } else { "Qt5" };
    let mut v: Vec<Missing> = modules
        .iter()
        .filter(|m| !m.is_empty() && m.chars().all(|c| c.is_ascii_alphanumeric()))
        .map(|m| Missing::CMake(format!("{base}{m}")))
        .collect();
    if v.is_empty() {
        v.push(Missing::CMake(base.into()));
    }
    v
}

/// «fatal error: 'stddef.h' file not found»: lo scrive libclang usata da uno strumento (shiboken per
/// Python e Qt, bindgen per Rust). Queste intestazioni sono interne a Clang e stanno in un pacchetto
/// che la libreria non chiede: il progetto e la distro non c'entrano.
pub fn clang_headers_missing(lines: &[String]) -> bool {
    const BUILTIN: [&str; 10] = ["stddef.h", "stdarg.h", "limits.h", "stdbool.h", "stdint.h", "float.h", "stdatomic.h", "stdalign.h", "mm_malloc.h", "immintrin.h"];
    lines.iter().any(|l| BUILTIN.iter().any(|h| l.contains(&format!("'{h}' file not found"))))
}

/// Un programma della compilazione vuole una lingua vera (di solito en_US.UTF-8) e il sistema ha
/// solo «C»: GIMP («setlocale() failed … install at least "en_US.UTF-8"»), Python («unsupported
/// locale setting»), script di shell con «set -e». Il «Setting locale failed» di perl è solo un
/// avviso.
pub fn wanted_locale(lines: &[String]) -> Option<String> {
    let l = lines.iter().find(|l| {
        let low = l.to_lowercase();
        !low.contains("perl: warning")
            && !low.contains("bash: warning")
            && (low.contains("setlocale() failed") || low.contains("setlocale failed") || low.contains("unsupported locale setting") || low.contains("locale::facet::_s_create_c_locale"))
    })?;
    let named = l.split(['"', '\'', ' ', '(', ')', ',']).find(|w| {
        let low = w.to_lowercase();
        (low.ends_with(".utf-8") || low.ends_with(".utf8")) && w.as_bytes().get(2) == Some(&b'_') && w.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c))
    });
    Some(named.unwrap_or("en_US.UTF-8").to_string())
}

/// Messaggi degli autogen.sh: «You need to install mate-common from the MATE Git», «You must
/// have `intltool' installed to compile X».
fn asked_by_script(l: &str) -> Option<String> {
    let low = l.to_ascii_lowercase();
    let i = ["you need to install ", "you must install ", "please install "]
        .iter()
        .find_map(|p| low.find(p).map(|i| i + p.len()))
        .or_else(|| low.find("you must have ").map(|i| i + 14).filter(|_| low.contains(" installed")))?;
    let w = l.get(i..)?.split_whitespace().next()?.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '+');
    const WORDS: [&str; 18] = [
        "them", "it", "the", "all", "some", "any", "either", "version", "following", "these", "those", "this", "development", "your", "missing", "required", "one", "both",
    ];
    if w.len() < 3 || !program_like(w) || WORDS.contains(&w.to_ascii_lowercase().as_str()) || w.starts_with("lib") {
        return None;
    }
    // mate-common e gnome-common sono pacchetti: il programma che contengono è un altro.
    Some(match w {
        "gnome-common" => "gnome-autogen.sh".into(),
        _ => w.strip_suffix("-common").map_or_else(|| w.to_string(), |n| format!("{n}-autogen")),
    })
}

/// CMake manda a capo i messaggi lunghi: con un nome lungo la seconda riga comincia dal nome
/// («"Qt5WebEngineWidgets" with any of the following names:»).
fn wrapped_package(l: &str) -> Option<&str> {
    let (n, rest) = l.trim_start_matches(['│', ' ']).strip_prefix('"')?.split_once('"')?;
    let ok = !n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || "-_.+".contains(c));
    (ok && (rest.starts_with(" with any") || rest.starts_with(" (requested"))).then_some(n)
}

/// Bersaglio importato da solo su una riga («Qt6::WaylandClientPrivate»): CMake recente lo scrive
/// così sotto «Target "x" links to:».
fn lone_target(l: &str) -> Option<String> {
    let (p, c) = l.trim_start_matches(['│', ' ']).trim_end().split_once("::")?;
    let word = |s: &str| s.len() > 1 && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_.+".contains(c));
    (word(p) && word(c)).then(|| format!("{p}{c}"))
}

/// Il codice (o l'intestazione di una libreria recente) usa C++ più nuovo di quello che il
/// progetto chiede al compilatore: ritorna lo standard che serve (17, 20, 23).
/// - GCC: «'std::span' is only available from C++20 onwards»;
/// - controlli delle librerie: «#error "Qt requires a C++17 compiler"»;
/// - nomi della libreria standard che non esistono nello standard in uso.
pub fn wanted_cxx(lines: &[String]) -> Option<u32> {
    const BY_NAME: [(u32, &[&str]); 2] = [
        (20, &["std::span", "std::ranges", "std::source_location", "std::format", "std::strong_ordering", "std::same_as", "std::convertible_to", "'span' is not a member of 'std'", "'ranges' is not a member of 'std'", "'starts_with' has not been", "'ends_with' has not been", "has no member named 'starts_with'", "has no member named 'ends_with'", "has no member named 'contains'"]),
        (17, &["std::optional", "std::string_view", "std::variant", "std::filesystem", "std::any", "'optional' is not a member of 'std'", "'string_view' is not a member of 'std'", "'variant' is not a member of 'std'", "std::void_t", "std::is_same_v", "std::enable_if_t"]),
    ];
    lines
        .iter()
        .filter_map(|l| {
            let l = l.replace(['‘', '’'], "'");
            if let Some(n) = between(&l, "is only available from C++", " ") {
                return n.parse().ok();
            }
            if !l.contains("error:") {
                return None;
            }
            if l.contains("#error") || l.contains("static assertion failed") {
                return l
                    .split("C++")
                    .skip(1)
                    .filter_map(|r| r.chars().take_while(char::is_ascii_digit).collect::<String>().parse::<u32>().ok())
                    .find(|n| (14..=26).contains(n));
            }
            if !["has not been declared", "is not a member of", "does not name a", "no member named", "was not declared"].iter().any(|w| l.contains(w)) {
                return None;
            }
            BY_NAME.iter().find(|(_, names)| names.iter().any(|n| l.contains(n))).map(|(v, _)| *v)
        })
        .max()
}

/// CMake elenca i file che cercava («Qt6Config.cmake») sotto il nome che il progetto dà al
/// pacchetto («QT», con NAMES Qt6 Qt5): se sono diversi, il pacchetto vero è quello del file.
/// Ritorna (nome dato dal progetto, nome vero).
fn cmake_real_names(lines: &[String]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut asked: Option<String> = None;
    for l in lines {
        let l = l.trim_start_matches(['│', ' ']).trim();
        if let Some(n) = between(l, "provided by \"", "\"").or_else(|| wrapped_package(l)) {
            asked = Some(n.to_string());
        } else if let Some(file) = l.strip_suffix("Config.cmake")
            && !file.contains([' ', '/'])
            && let Some(a) = asked.take()
            && !file.eq_ignore_ascii_case(&a)
        {
            out.push((a, file.to_string()));
        }
    }
    out
}

/// «HarfBuzz not found», «OpenCASCADE not found!»: una sola parola, scritta dal CMakeLists del progetto.
fn project_not_found(line: &str) -> Option<&str> {
    let n = line.trim().trim_end_matches(['!', '.']).strip_suffix(" not found")?;
    (n.len() > 1 && n.chars().all(|c| c.is_ascii_alphanumeric() || "+-_.".contains(c))).then_some(n)
}

/// «/usr/include/eigen3/…/JacobiSVD.h:805:1: note: declared here» dopo un errore: il codice usa in
/// un altro modo qualcosa dichiarato da una libreria della distro. Ritorna l'intestazione.
pub fn library_header_note(line: &str) -> Option<&str> {
    let t = line.trim_start_matches(['│', ' ']);
    let (at, note) = t.split_once(": note: ")?;
    (at.starts_with("/usr/include/") && note.contains("declared here")).then(|| at.split(':').next().unwrap_or(at))
}

/// La riga dice che manca qualcosa? Si tengono solo queste (il resto del log non serve
/// a [`parse_log`], che guarda una riga alla volta): così il log intero non resta in memoria.
pub fn is_relevant(line: &str) -> bool {
    // Servono anche le opzioni proposte per fare a meno di una funzione e la riga che dice
    // che la configurazione è fallita (vedi [`suggested_disables`]).
    let t = line.trim_start_matches(['│', ' ']);
    if t.contains("--disable-")
        || t.contains("--without-")
        || t.contains("multiple definition of")
        || t.contains("[-Werror")
        || t.contains("[-fpermissive]")
        || (t.contains("error:") && t.contains("[-W"))
        || t.contains("references the file")
        // sip-build, e la riga di CMake che dice quale PyQt usa il progetto.
        || t.contains(".sip' could not be found")
        || t.starts_with("-- Found PyQt")
        // «includes non-existent path» e, da sola in una riga, la cartella tra virgolette.
        || t.contains("includes non-existent path")
        || t.contains("INSTALL cannot find")
        || t.starts_with("\"/usr/")
        || t.contains("but the target was not found")
        || lone_target(t).is_some()
        || t.contains("is only available from C++")
        || t.contains("Unknown CMake command")
        || (t.contains("CMake Error at ") && t.contains("(message)"))
        || project_not_found(t).is_some()
        || t.starts_with("-- Found ")
        || t.starts_with("Call Stack (most recent")
        // Le variabili NOTFOUND stanno da sole nelle righe dopo l'errore (vedi culprit.rs).
        || t.contains("but they are set to NOTFOUND")
        || crate::culprit::unset_variable(t).is_some()
        || t.contains("CMAKE_POLICY_VERSION_MINIMUM")
        || (t.contains("error:") && t.contains("C++"))
        || t.contains("Bad substitution")
        || t.contains("required file '")
        || (t.starts_with("Collecting ") && t.contains(" (from "))
        || t.starts_with("╰─> ")
        || t.contains("Failed to build ")
        || t.contains("Failed building wheel for ")
        || t.contains("No matching distribution found for ")
        || t.contains("error: package directory '")
        || t.contains("AM_GNU_GETTEXT without")
        || crate::joblog::go_error(t)
        || (t.starts_with("\"/") && t.ends_with('"'))
        || t.starts_with("configure: error")
        || t.to_lowercase().contains("configuration failed")
        // pip senza isolamento e Rust più recente (vedi main.rs: pip_needs_system, rust_too_old).
        || t.contains("Getting requirements to build")
        || t.contains("Preparing metadata")
        || t.contains("setup.py egg_info")
        || t.contains("No module named")
        || t.contains("not stabilized in this version of Cargo")
        || t.contains("requires rustc")
        || t.contains("is not supported by the following package")
        || t.contains("failed to select a version for")
        || t.contains("undefined reference to `")
        || t.contains("error: undefined symbol: ")
        || t.contains("failed to read root of directory source: ")
        || (t.contains("#include <") && (t.contains("fixable by adding") || t.contains("did you forget to")))
        // La versione di Qt in uso (moduli mancanti di qmake).
        || (t.starts_with("Uso /") && t.contains("(Qt "))
        || t.contains("/qmake6 -o Makefile")
        || t.contains("/qt6/bin/qmake -o Makefile")
        || (t.contains(": /usr/") && t.trim_end().ends_with(": not found"))
        || (t.trim_end().ends_with("Config.cmake") && !t.contains(' '))
        || (t.contains("failed to parse manifest at") && t.contains("/registry/"))
        || t.contains("`resolver` setting")
        || t.contains("unhandled reboot has occurred")
        || (t.contains("needs to be updated") && t.contains("--locked"))
        // Errori di compilazione con il file (newer.rs: funzione facoltativa da disattivare).
        || (t.contains(": error:") && [".c:", ".cc:", ".cpp:", ".cxx:", ".h:", ".hpp:"].iter().any(|e| t.contains(e)))
        // Strumenti troppo vecchi (vedi tools.rs).
        || t.contains("Meson version is ")
        || (t.starts_with("CMake ") && t.contains("or higher is required"))
        || t.contains("Could not detect Ninja v1.")
        // Progetto senza git, config.sub vecchio (vedi main.rs: git_wanted, old_config_sub).
        || t.contains("not a git repository")
        || t.contains("No rule to make target")
        || t.contains("Multiple top-level ")
        || t.contains(".go:")
        || t.contains("lang item `panic_impl`")
        || t.contains("`#[panic_handler]` function required")
        || t.contains("config.sub")
        || (t.contains("Invalid configuration") && t.contains("not recognized"))
    {
        return true;
    }
    let mut found = BTreeSet::new();
    parse_line(line, &mut found);
    !found.is_empty()
}

fn parse_line(l: &str, found: &mut BTreeSet<Missing>) {
    parse_line_raw(l, found);
    found.retain(|m| !matches!(m, Missing::Program(n) if NOT_PROGRAMS.contains(&n.as_str())));
    // «pam_modules.h not found»: un file di intestazione, non un programma.
    let is_header = |n: &str| [".h", ".hpp", ".hh", ".hxx"].iter().any(|e| n.ends_with(e));
    let headers: Vec<String> = found.iter().filter_map(|m| if let Missing::Program(n) = m { is_header(n).then(|| n.clone()) } else { None }).collect();
    for h in headers {
        found.remove(&Missing::Program(h.clone()));
        found.insert(Missing::Header(h));
    }
}

fn parse_line_raw(l: &str, found: &mut BTreeSet<Missing>) {
    {
        let l = l.trim();
        // bindgen: «Unable to find libclang: couldn't find any valid shared libraries…».
        if l.contains("Unable to find libclang") {
            found.insert(Missing::Lib("clang".into()));
        }
        // Crate Rust che usano pkg-config (system-deps, pkg-config-rs): «The system library
        // `glib-2.0` required by crate `glib-sys` was not found.», «The file `x.pc` needs…».
        for (start, end) in [("The system library `", "` required by crate"), ("The file `", ".pc` needs to be installed")] {
            if let Some(rest) = l.split(start).nth(1)
                && let Some((n, _)) = rest.split_once(end)
                && module_like(n)
            {
                found.insert(Missing::PkgConfig(n.into()));
            }
        }
        // Riepiloghi degli autotools: «configure: …Missing dep: babl-0.1 >= 0.1.78»,
        // «- Error: missing dependency gexiv2 >= 0.10.6».
        for marker in ["Missing dep: ", "missing dependency ", "Missing dependency: "] {
            if let Some(rest) = l.split(marker).nth(1)
                && let Some(n) = rest.split_whitespace().next()
                && module_like(n)
            {
                found.insert(Missing::PkgConfig(n.into()));
            }
        }
        // CMake: «Target "x" links to target "Qt5::CorePrivate" but the target was not found»:
        // il bersaglio importato «Pacchetto::Componente» viene dal pacchetto CMake omonimo.
        if l.contains("links to target \"")
            && let Some(t) = between(l, "links to target \"", "\"")
            && let Some((pkg, comp)) = t.split_once("::")
            && !pkg.is_empty()
            && !comp.is_empty()
            && (l.contains("but the target") || l.contains("not found"))
        {
            found.insert(Missing::CMake(format!("{pkg}{comp}")));
        }
        if let Some(n) = asked_by_script(l) {
            found.insert(Missing::Program(n));
        }
        // «*** Could not find native gegl executable in your PATH».
        if let Some(n) = between(l, "Could not find native ", " executable")
            .or_else(|| between(l, "Could not find ", " executable in"))
            && program_like(n)
        {
            found.insert(Missing::Program(n.into()));
        }
        // blueprint-compiler: «error: Namespace Adw-1 could not be found»; g-ir-scanner e
        // g-ir-compiler: «Couldn't find include 'Gtk-4.0.gir'».
        if let Some(n) = between(l, "Namespace ", " could not be found").filter(|n| n.contains('-') && module_like(n)) {
            found.insert(Missing::Gir(n.into()));
        }
        if let Some(n) = between(l, "find include '", ".gir'").filter(|n| module_like(n)) {
            found.insert(Missing::File(format!("/usr/share/gir-1.0/{n}.gir")));
        }
        // pkg-config chiamato da cgo o da un Makefile: «Package lxc was not found in the
        // pkg-config search path.», «Package 'lxc' not found».
        for (a, b) in [("Package ", " was not found in the pkg-config"), ("Package '", "' not found")] {
            if let Some(n) = between(l, a, b).filter(|n| module_like(n)) {
                found.insert(Missing::PkgConfig(n.into()));
            }
        }
        // pkg-config, configure e pkg_check_modules di CMake.
        if let Some(n) = between(l, "No package '", "' found") {
            found.insert(Missing::PkgConfig(n.into()));
        }
        if let Some(n) = between(l, "Package '", "', required by")
            && l.contains("not found")
        {
            found.insert(Missing::PkgConfig(n.into()));
        }
        // meson
        if l.contains("Dependency")
            && l.contains("not found")
            && let Some(n) = between(l, "Dependency \"", "\"")
        {
            found.insert(Missing::PkgConfig(n.into()));
        }
        if (l.contains("dependency") || l.contains("Dependency")) && l.contains(" found: NO") {
            // "Run-time dependency gtk4 found: NO (tried pkgconfig)"
            if let Some(rest) = l.split("dependency ").nth(1)
                && let Some(n) = rest.split_whitespace().next()
            {
                found.insert(Missing::PkgConfig(n.into()));
            }
        }
        if l.contains("found: NO")
            && l.starts_with("Program ")
            && let Some(n) = l.trim_start_matches("Program ").split_whitespace().next()
        {
            found.insert(Missing::Program(n.into()));
        }
        // compilatore C/C++
        if l.contains("fatal error:")
            && l.contains("No such file or directory")
            && let Some(n) = between(l, "fatal error: ", ": No such file")
        {
            found.insert(Missing::Header(
                n.trim_matches(['\'', '"', '<', '>']).into(),
            ));
        }
        // meson: «Run-time dependency qt6 (modules: Core, Qml) found: NO»
        for qt in ["qt5", "qt6"] {
            if let Some(m) = between(l, &format!("dependency {qt} (modules: "), ") found: NO") {
                let list: Vec<&str> = m.split(',').map(str::trim).collect();
                found.extend(meson_qt(qt, &list));
                found.insert(Missing::Program(if qt == "qt6" { "qmake6".into() } else { "qmake".into() }));
            }
        }
        // cmake find_package
        if let Some(n) = between(l, "provided by \"", "\"")
            && (l.contains("package configuration file") || l.contains("Could not find"))
        {
            found.insert(Missing::CMake(n.into()));
        }
        if let Some(n) = wrapped_package(l) {
            found.insert(Missing::CMake(n.into()));
        }
        // Componenti di X11 (modulo FindX11 di CMake): «Could NOT find X11 (missing: xf86vmode)»
        // → intestazione X11/extensions/<componente>.h, che dice quale pacchetto installare.
        if l.contains("Could NOT find X11 (missing:")
            && let Some(list) = between(l, "(missing:", ")")
        {
            for c in list.split_whitespace().filter(|c| !c.contains('_') && *c != "X11") {
                found.insert(Missing::Header(format!("X11/extensions/{c}.h")));
            }
        }
        if let Some(n) = between(l, "Could NOT find ", " ") {
            found.insert(Missing::CMake(n.trim_end_matches(':').into()));
        } else if let Some(n) = l.strip_prefix("Could NOT find ") {
            found.insert(Missing::CMake(n.trim_end_matches(':').into()));
        }
        // Moduli di CMake con un messaggio proprio (FAIL_MESSAGE, FindXercesC): «Failed to find XercesC
        // (missing: XercesC_LIBRARY …». Il nome si ricava dalle variabili mancanti, qualunque sia la frase.
        if !l.contains("Could NOT find")
            && let Some((_, rest)) = l.split_once("(missing: ")
            && let Some(var) = rest.split([' ', ')']).next()
            && let Some(n) = ["_LIBRARY", "_LIBRARIES", "_INCLUDE_DIR", "_INCLUDE_DIRS", "_DIR"].iter().find_map(|x| var.strip_suffix(x))
            && !n.is_empty()
        {
            found.insert(Missing::CMake(n.into()));
        }
        // Libreria con il percorso scritto nel Makefile (vedi main.rs: link_old_paths).
        for p in fixed_library_paths(std::slice::from_ref(&l.to_string())) {
            let n = p.rsplit('/').next().unwrap_or("").trim_start_matches("lib").trim_end_matches(".a").trim_end_matches(".so");
            found.insert(Missing::Lib(n.into()));
        }
        // autoconf: «configure: error: Python not found. Use --with-python…»
        if let Some(n) = between(l, "configure: error: ", " not found") {
            let n = n.to_lowercase();
            if ["python", "python3", "perl", "ruby", "bison", "flex", "doxygen", "swig", "lua", "tclsh"].contains(&n.as_str()) {
                found.insert(Missing::Program(n));
            }
        }
        // linker
        if let Some(n) = between(l, "cannot find -l", ":") {
            found.insert(Missing::Lib(n.into()));
        } else if let Some(i) = l.find("cannot find -l") {
            let n: String = l[i + 14..]
                .chars()
                .take_while(|c| !c.is_whitespace())
                .collect();
            if !n.is_empty() {
                found.insert(Missing::Lib(n));
            }
        }
        // cmake pkg_search_module: «None of the required 'libqpdf >= 10.6.0' found»
        // Con più nomi per la stessa libreria («lua>=5.1;lua-5.1;lua5.1») si cercano tutti: la distro
        // ne ha uno, gli altri si saltano.
        if let Some(n) = between(l, "None of the required '", "' found") {
            for m in n.split(';').filter_map(|x| x.trim().split([' ', '<', '>', '=']).next()).filter(|m| !m.is_empty()) {
                found.insert(Missing::PkgConfig(m.into()));
            }
        }
        // waf: «Checking for boost library >= 1.68 : no», «Checking for header foo.h : not found»
        if let Some(rest) = l.strip_prefix("Checking for ")
            && (l.ends_with(": no") || l.ends_with(": not found"))
            && !rest.starts_with('\'')
        {
            let what = rest.split(':').next().unwrap_or("").trim();
            let words: Vec<&str> = what.split_whitespace().collect();
            match words.as_slice() {
                ["boost", ..] => {
                    found.insert(Missing::Header("boost/version.hpp".into()));
                }
                ["header", h, ..] => {
                    found.insert(Missing::Header((*h).into()));
                }
                ["program", n, ..] => {
                    found.insert(Missing::Program((*n).into()));
                }
                [n, "library", ..] | ["library", n, ..] => {
                    found.insert(Missing::Lib(n.trim_start_matches("lib").into()));
                }
                _ => {}
            }
        }
        // «libarchive not found», da solo sulla riga.
        if let Some(n) = l.trim().trim_end_matches('.').strip_suffix(" not found").filter(|n| program_like(n)).and_then(library_name) {
            found.insert(Missing::Lib(n.into()));
        }
        // Messaggio scritto a mano in CMake (darktable): «No suitable GMIC development files found».
        if let Some(n) = between(l, "No suitable ", " development files found").filter(|n| !n.contains(' ')) {
            found.insert(Missing::Lib(n.to_lowercase().trim_start_matches("lib").into()));
        }
        // waf: «Checking for 'glib-2.0' >= 2.28   : not found»
        if l.starts_with("Checking for '")
            && l.ends_with("not found")
            && let Some(n) = between(l, "Checking for '", "'")
        {
            found.insert(Missing::PkgConfig(n.into()));
        }
        // Script Python lanciati dalla compilazione (generatori di codice, documentazione).
        for start in ["ModuleNotFoundError: No module named ", "ImportError: No module named "] {
            if let Some(r) = l.split(start).nth(1) {
                let m = r.trim_matches(['\'', '"', ' ']).split(['\'', '"', ' ', ';']).next().unwrap_or("").trim_end_matches('.');
                // Con il punto («PySide6.QtSvgWidgets») il primo pezzo c'è già: manca proprio quella parte.
                if !m.is_empty() && !m.starts_with('.') && m.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.') {
                    found.insert(Missing::PyModule(m.into()));
                }
            }
        }
        // make: «Makefile:55: /usr/lib/yorick/Make: No such file or directory» (file della
        // distro incluso dal Makefile).
        if let Some(r) = l.strip_suffix(": No such file or directory")
            && let Some((place, p)) = r.rsplit_once(": ")
            && (p.starts_with("/usr/lib") || p.starts_with("/usr/share/"))
            && place.rsplit(':').next().is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
            && !p.contains(' ')
        {
            found.insert(Missing::File(p.into()));
        }
        // qtchooser senza nessun Qt: «qmake: could not find a Qt installation of ''»; con la
        // versione, manca quello strumento di quella Qt («lrelease: could not find … of '6'»).
        if let Some((tool, r)) = l.split_once(": could not find a Qt installation of '")
            && let Some(v) = r.chars().next().filter(|c| c.is_ascii_digit())
        {
            let tool = tool.rsplit([' ', '/']).next().unwrap_or(tool);
            found.insert(Missing::File(format!("/usr/lib/qt{v}/bin/{tool}")));
        } else if l.contains("could not find a Qt installation of") {
            found.insert(Missing::Header("QtCore/QtGlobal".into()));
        }
        // autoconf: «configure: error: cannot find required curses/ncurses library»
        for n in configure_missing_libs(l) {
            found.insert(Missing::Lib(n));
        }
        // Programmi mancanti, messaggi generici di cmake/meson/configure:
        // «help2man is missing; …», «Could not find program 'xsltproc'», «doxygen not found».
        if let Some(n) = missing_program(l) {
            found.insert(Missing::Program(n));
        }
        // Programma lanciato e non trovato (codice 127), qualunque sia il programma:
        // «make: pandoc: No such file or directory», «/usr/bin/env: 'node': No such file or
        // directory», «xargs: foo: No such file or directory», «sh: 1: foo: not found».
        if let Some(n) = launched_missing(l) {
            found.insert(Missing::Program(n));
        }
        // shell / make
        if let Some(n) = l
            .strip_suffix(": command not found")
            .or_else(|| l.strip_suffix(": not found"))
            && let Some(n) = n.rsplit([':', ' ']).next()
        {
            let n = n.trim();
            if !n.is_empty() && !n.contains('/') {
                found.insert(Missing::Program(n.into()));
            }
        }
    }
}

/// «<chi lancia>: <programma>: No such file or directory»: chi lancia è make, una shell, env,
/// xargs e simili. Vale solo se il programma non c'è davvero nel sistema.
fn launched_missing(l: &str) -> Option<String> {
    // Programmi in Go (podman, docker, buildah…) e Python: «exec: "X": executable file
    // not found in $PATH», «No such file or directory: 'X'».
    for (start, end) in [
        ("exec: \"", "\": executable file not found"),
        ("unable to execute \"", "\": No such file or directory"),
        ("No such file or directory: '", "'"),
    ] {
        if let Some(i) = l.find(start) {
            let rest = &l[i + start.len()..];
            if let Some(j) = rest.find(end) {
                let prog = &rest[..j];
                // Nel caso di Python può essere un file di dati: si accettano solo nomi
                // senza estensione (ammessi i numeri di versione, es. python3.12).
                let file_like = prog
                    .rsplit_once('.')
                    .is_some_and(|(_, ext)| !ext.chars().all(|c| c.is_ascii_digit()));
                if program_like(prog) && !file_like && crate::detect::which(prog).is_none() {
                    return Some(prog.to_string());
                }
            }
        }
    }
    let rest = l.trim().strip_suffix(": No such file or directory")?;
    let (launcher, prog) = rest.rsplit_once(": ")?;
    let launcher = launcher.trim();
    let base = launcher.rsplit('/').next().unwrap_or(launcher);
    let base = base.split(['[', ':', ' ']).next().unwrap_or(base);
    const LAUNCHERS: &[&str] = &[
        "make", "gmake", "sh", "bash", "dash", "zsh", "env", "xargs", "exec", "nice", "ionice",
        "timeout", "ninja", "find", "nohup", "sudo",
    ];
    let prog = prog.trim().trim_matches(['\'', '"', '`']);
    (LAUNCHERS.contains(&base)
        && program_like(prog)
        && !prog.contains('/')
        && crate::detect::which(prog).is_none())
    .then(|| prog.to_string())
}

/// Nome di programma plausibile: minuscole, cifre e - _ . + (niente percorsi o frasi).
fn program_like(w: &str) -> bool {
    let w = w.trim_matches(['\'', '"', '`', '«', '»', ':', ',', ';', '.']);
    w.len() >= 2
        && w.len() <= 40
        && w.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && w.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "-_.+".contains(c))
}

fn clean_word(w: &str) -> String {
    w.trim_matches(['\'', '"', '`', '«', '»', ':', ',', ';', '.'])
        .to_string()
}

/// Parole comuni che iniziano le frasi «… not found» senza essere programmi
/// («target was not found», «the file is missing»).
const COMMON_WORDS: &[&str] = &[
    "was", "is", "were", "be", "been", "it", "this", "that", "the", "a", "an", "and", "or", "but",
    "file", "files", "library", "libraries", "package", "packages", "target", "targets", "module",
    "modules", "dependency", "dependencies", "command", "program", "executable", "header",
    "headers", "version", "component", "components", "path", "directory", "not", "also", "still",
    "binary", "tool", "tools", "plugin", "plugins", "symbol", "function", "feature", "support",
    "revision", "commit", "tag", "branch", "repository", "value", "option", "variable", "config",
    "configuration", "documentation", "tests", "test", "device", "network", "font", "icon", "theme",
    "compiler", "translation", "translations", "key", "entry", "type", "class", "object", "item",
];

/// «libarchive» è una libreria, non un programma; «libtool» e «libtoolize» invece lo sono.
fn library_name(w: &str) -> Option<&str> {
    w.strip_prefix("lib").filter(|n| n.len() > 1 && !n.starts_with("tool") && !n.starts_with("reoffice"))
}

fn missing_program(l: &str) -> Option<String> {
    // Le frasi generiche valgono solo se il programma non c'è davvero.
    let absent = |n: &str| crate::detect::which(n).is_none();
    let mut l = l.trim_start_matches("CMake Error:").trim();
    // Prefissi tra parentesi quadre dei sotto-progetti: «[portaudio] patchelf not found».
    while l.starts_with('[')
        && let Some(i) = l.find("] ")
    {
        l = l[i + 2..].trim_start();
    }
    for marker in [
        "Could not find program ",
        "Program not found: ",
        "Cannot find program ",
    ] {
        if let Some(rest) = l.split(marker).nth(1)
            && let Some(w) = rest.split_whitespace().next()
            && program_like(w)
        {
            return Some(clean_word(w));
        }
    }
    // meson: «Could not execute Vala compiler: valac», «Unknown compiler(s): [['gfortran']]»
    if let Some(rest) = l.split("Could not execute ").nth(1)
        && let Some((_, prog)) = rest.split_once("compiler: ")
        && let Some(w) = prog.split_whitespace().next()
        && program_like(w)
    {
        return Some(clean_word(w));
    }
    // Librerie Rust e altri: «Could not find `protoc`. If `protoc` is installed…»
    if let Some(n) = between(l, "ould not find `", "`")
        && l.contains("is installed")
        && !n.contains(' ')
        && program_like(n)
    {
        return Some(clean_word(n));
    }
    // meson: «Program 'xsltproc' not found or not executable»
    if let Some(n) = between(l, "Program '", "' not found")
        && program_like(n)
    {
        return Some(n.to_string());
    }
    let words: Vec<&str> = l.split_whitespace().collect();
    match words.as_slice() {
        // «help2man is missing», «xsltproc is required», «doxygen not found»,
        // «msgfmt executable not found», «gperf program not found»
        [
            w,
            "is",
            "missing" | "missing;" | "missing." | "missing," | "required" | "required."
            | "required,",
            ..,
        ]
        | [w, "not", "found" | "found." | "found;" | "found,", ..]
        | [
            w,
            "executable" | "program" | "command",
            "not" | "is",
            "found" | "found." | "missing" | "missing.",
            ..,
        ] if program_like(w) && library_name(w).is_none() && !COMMON_WORDS.contains(&clean_word(w).as_str()) && absent(&clean_word(w)) => {
            Some(clean_word(w))
        }
        _ => None,
    }
}

/// Nomi possibili del pacchetto, dal più probabile, per la distro indicata.
/// Su dnf e zypper si usano le «capacità» (`pkgconfig(x)`, `cmake(X)`, `/usr/bin/x`),
/// che il gestore risolve da solo al momento dell'installazione.
pub fn candidates(m: &Missing, pm: Pm) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    let mut add = |x: String| {
        if !x.is_empty() && !v.contains(&x) {
            v.push(x);
        }
    };
    // «librsvg-2.0» → base «rsvg», numero «2», versione «2.0»
    let split = |n: &str| {
        let l = n.to_lowercase();
        let (name, ver) = match l
            .char_indices()
            .find(|&(i, c)| c == '-' && l[i + 1..].starts_with(|d: char| d.is_ascii_digit()))
        {
            Some((i, _)) => (l[..i].to_string(), l[i + 1..].to_string()),
            None => (l.clone(), String::new()),
        };
        let base = name.strip_prefix("lib").unwrap_or(&name).to_string();
        let major = ver.split('.').next().unwrap_or("").to_string();
        (l, base, ver, major)
    };
    match (pm, m) {
        (Pm::Dnf | Pm::Zypper, Missing::PkgConfig(n)) => add(format!("pkgconfig({n})")),
        (Pm::Dnf | Pm::Zypper, Missing::CMake(n)) => add(format!("cmake({n})")),
        (Pm::Dnf | Pm::Zypper, Missing::Program(n)) => add(format!("/usr/bin/{n}")),
        (Pm::Dnf | Pm::Zypper, Missing::File(p)) => add(p.clone()),
        (Pm::Apt | Pm::Pacman, Missing::File(_)) => {}
        (Pm::Dnf | Pm::Zypper, Missing::PyModule(n)) => add(format!("python3dist({})", n.to_lowercase())),
        (Pm::Apt, Missing::PyModule(n)) => {
            let low = n.to_lowercase().replace('_', "-");
            add(format!("python3-{low}"));
            if let Some((first, last)) = low.split_once('.').map(|(f, _)| (f, low.rsplit('.').next().unwrap_or(""))) {
                add(format!("python3-{last}"));
                add(format!("python3-{first}"));
            }
        }
        (Pm::Dnf | Pm::Zypper, Missing::Gir(n)) => add(match n.split_once('-') {
            Some((name, ver)) => format!("typelib({name}) = {ver}"),
            None => format!("typelib({n})"),
        }),
        (Pm::Apt, Missing::Gir(n)) => add(format!("gir1.2-{}", n.to_lowercase())),
        (Pm::Pacman, Missing::Gir(_)) => {}
        (Pm::Pacman, Missing::PyModule(n)) => add(format!("python-{}", n.to_lowercase().replace('_', "-"))),
        (Pm::Dnf | Pm::Zypper, Missing::Lib(n)) => {
            add(format!("lib{}-devel", n.to_lowercase()));
            add(format!("{}-devel", n.to_lowercase()));
        }
        (Pm::Dnf | Pm::Zypper, Missing::Header(h)) => {
            let first = h.split(['/', '.']).next().unwrap_or("").to_lowercase();
            add(format!("{first}-devel"));
            add(format!("lib{first}-devel"));
        }
        (Pm::Apt, Missing::PkgConfig(n)) => {
            let (l, base, ver, major) = split(n);
            add(format!("lib{base}-dev"));
            if !major.is_empty() {
                add(format!("lib{base}{major}-dev"));
                add(format!("lib{base}{ver}-dev"));
                add(format!("lib{base}-{ver}-dev"));
            }
            add(format!("{l}-dev"));
            add(format!("lib{l}-dev"));
            // Non è una libreria ma uno strumento (yelp-tools, gettext): niente «-dev».
            add(l);
        }
        (Pm::Apt, Missing::Lib(n) | Missing::CMake(n)) => {
            let l = n.to_lowercase();
            let base = l.strip_prefix("lib").unwrap_or(&l).to_string();
            add(format!("lib{base}-dev"));
            add(format!("{l}-dev"));
            // Un FindX.cmake può cercare un modulo Python (FindLARK, FindMatplotlib di FreeCAD).
            if matches!(m, Missing::CMake(_)) {
                add(format!("python3-{}", l.replace('_', "-")));
            }
        }
        (Pm::Apt, Missing::Header(h)) => {
            let first = h.split(['/', '.']).next().unwrap_or("").to_lowercase();
            let base = first.strip_prefix("lib").unwrap_or(&first).to_string();
            add(format!("lib{base}-dev"));
            add(format!("{first}-dev"));
        }
        (Pm::Apt | Pm::Pacman, Missing::Program(n)) => {
            let l = n.to_lowercase();
            add(l.clone());
            // Strumenti di una famiglia nello stesso pacchetto: intltool-update → intltool,
            // gtkdoc-scan → gtkdoc (solo come ipotesi, verificata con il gestore).
            if let Some((first, _)) = l.split_once('-')
                && first.len() >= 3
            {
                add(first.to_string());
            }
        }
        (Pm::Pacman, Missing::PkgConfig(n)) => {
            let (l, base, _, _) = split(n);
            add(l.clone());
            add(base.clone());
            add(format!("lib{base}"));
        }
        (Pm::Pacman, Missing::Lib(n) | Missing::CMake(n)) => {
            let l = n.to_lowercase();
            add(l.strip_prefix("lib").unwrap_or(&l).to_string());
            add(format!("lib{}", l.strip_prefix("lib").unwrap_or(&l)));
        }
        (Pm::Pacman, Missing::Header(h)) => {
            add(h.split(['/', '.']).next().unwrap_or("").to_lowercase());
        }
    }
    v
}

/// Chiavi dell'indice da provare, dalla più precisa. I moduli di ricerca di CMake con
/// componenti («Poppler_Qt5», «Poppler_Core») spesso cercano un modulo pkg-config dal nome
/// simile («poppler-qt5», «poppler»).
fn index_keys(m: &Missing) -> Vec<String> {
    let mut v = vec![crate::index::key(m)];
    if let Missing::CMake(n) = m {
        let l = n.to_lowercase();
        v.push(format!("pc:{}", l.replace('_', "-")));
        v.push(format!("pc:{l}"));
        v.push(format!("pc:lib{l}"));
        if let Some((first, _)) = l.split_once('_') {
            v.push(format!("cmake:{first}"));
            v.push(format!("pc:{first}"));
        }
    }
    v.dedup();
    v
}

/// Trova i pacchetti per le dipendenze mancanti, in fretta:
/// 1. tabella interna (istantanea);
/// 2. capacità virtuali su dnf/zypper, oppure nomi probabili verificati con UNA sola
///    interrogazione locale (apt-cache / pacman -Si);
/// 3. solo per ciò che resta: indice locale dei file (apt) o `pacman -F`.
pub fn resolve(missing: &[Missing]) -> Vec<Suggestion> {
    resolve_with(missing, crate::pkgmgr::current())
}

pub fn resolve_with(missing: &[Missing], pm: Pm) -> Vec<Suggestion> {
    let table: Vec<Option<&str>> = missing.iter().map(|m| known::lookup(m, pm)).collect();
    // Un nome della tabella che questa versione della distro non ha (o non ha più) non vale.
    let by_name = table.clone();
    let table: Vec<Option<&str>> = if pm == Pm::Apt && !cfg!(test) {
        let names: Vec<String> = table.iter().flatten().map(|p| p.to_string()).collect();
        let there = if names.is_empty() { vec![] } else { pm.available(&names) };
        table.into_iter().map(|t| t.filter(|p| there.iter().any(|x| x == p))).collect()
    } else {
        table
    };
    // Poi l'indice locale «file → pacchetto» (apt e pacman), letto una volta sola.
    let keys: Vec<String> = missing
        .iter()
        .zip(&table)
        .filter(|(_, t)| t.is_none())
        .flat_map(|(m, _)| index_keys(m))
        .collect();
    let indexed = crate::index::lookup(pm, &keys);
    let table: Vec<Option<String>> = missing
        .iter()
        .zip(table)
        .map(|(m, t)| {
            t.map(str::to_string).or_else(|| {
                index_keys(m)
                    .iter()
                    .find_map(|k| indexed.get(k).and_then(|v| v.first().cloned()))
            })
        })
        .collect();
    // Nessuno dei due: resta il nome della tabella (può essere un pacchetto virtuale).
    let table: Vec<Option<String>> = table.into_iter().zip(by_name).map(|(t, n)| t.or_else(|| n.map(str::to_string))).collect();
    // File precisi che l'indice non tiene (dati, pezzi di Makefile): dagli elenchi completi.
    let table: Vec<Option<String>> = missing
        .iter()
        .zip(table)
        .map(|(m, t)| {
            t.or_else(|| match m {
                Missing::File(p) if pm == Pm::Apt && !cfg!(test) => crate::index::owner_of_file(p),
                _ => None,
            })
        })
        .collect();
    let cands: Vec<Vec<String>> = missing.iter().map(|m| candidates(m, pm)).collect();
    // Una sola chiamata per verificare tutti i candidati delle voci non in tabella.
    let all: Vec<String> = cands
        .iter()
        .zip(&table)
        .filter(|(_, t)| t.is_none())
        .flat_map(|(c, _)| c.clone())
        .collect();
    let avail = pm.available(&all);
    missing
        .iter()
        .zip(table)
        .zip(cands)
        .map(|((m, t), c)| {
            let mut packages: Vec<String> = Vec::new();
            let mut certain = false;
            if let Some(p) = t {
                packages.push(p);
                certain = true;
            } else {
                let found: Vec<String> = c.iter().filter(|x| avail.contains(x)).cloned().collect();
                if !found.is_empty() {
                    // dnf/zypper: le capacità sono esatte per pkgconfig() e cmake().
                    certain = !matches!(pm, Pm::Dnf | Pm::Zypper)
                        || matches!(
                            m,
                            Missing::PkgConfig(_) | Missing::CMake(_) | Missing::Program(_)
                        );
                    packages = found;
                }
            }
            if packages.is_empty() {
                packages = match pm {
                    Pm::Pacman => {
                        crate::pkgmgr::Pm::pacman_owner_of(&m.file_regex().replace("^/", "^"))
                    }
                    _ => vec![],
                };
                certain = !packages.is_empty();
            }
            if packages.is_empty()
                && let Some(g) = c.into_iter().next()
            {
                // Ultima ipotesi: il nome più probabile, da confermare a mano.
                packages.push(g);
            }
            Suggestion {
                missing: m.clone(),
                selected: !packages.is_empty(),
                packages,
                certain,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn definizioni_di_pyqt() {
        let t = "-- Found PyQt6 version: 6.10.2\ngui.sip: line 13: column 9: 'QtXml/QtXmlmod.sip' could not be found\ngui.sip: line 17: column 13: 'Qsci/qscimod6.sip' could not be found\n";
        let v = super::parse_log(&t.lines().filter(|l| super::is_relevant(l)).map(str::to_string).collect::<Vec<_>>());
        for f in ["QtXml/QtXmlmod.sip", "Qsci/qscimod6.sip"] {
            assert!(v.contains(&super::Missing::File(format!("/usr/lib/python3/dist-packages/PyQt6/bindings/{f}"))), "{v:?}");
        }
    }

    #[test]
    fn intestazione_di_una_libreria_in_una_nota() {
        assert_eq!(library_header_note("/usr/include/eigen3/Eigen/src/SVD/JacobiSVD.h:805:1: note: declared here"), Some("/usr/include/eigen3/Eigen/src/SVD/JacobiSVD.h"));
        assert_eq!(library_header_note("../src/a.h:5:1: note: declared here"), None);
        assert_eq!(library_header_note("/usr/include/x.h:5:1: note: candidate expects 1 argument"), None);
    }

    #[test]
    fn lingua_del_sistema() {
        let c = |l: &str| super::clang_headers_missing(&[l.to_string()]);
        assert!(c("/usr/include/limits.h:124:16: fatal error: 'limits.h' file not found") && c("/usr/include/stdio.h:33:10: fatal error: 'stddef.h' file not found"));
        assert!(!c("a.c:1:10: fatal error: 'foo.h' file not found") && !c("a.c:1:10: fatal error: stddef.h: No such file or directory"));
        let v = |l: &str| super::wanted_locale(&[l.to_string()]);
        assert_eq!(v("ERROR: ../tools/gen-languages.c: setlocale() failed. The build system needs to be set up for localization. Please install at least \"en_US.UTF-8\" or set").as_deref(), Some("en_US.UTF-8"));
        assert_eq!(v("locale.Error: unsupported locale setting").as_deref(), Some("en_US.UTF-8"));
        assert_eq!(v("setlocale failed: de_DE.UTF-8").as_deref(), Some("de_DE.UTF-8"));
        assert_eq!(v("perl: warning: Setting locale failed."), None);
    }

    #[test]
    fn programmi_chiesti_da_autogen() {
        let p = |t: &str| super::parse_log(&[t.to_string()]);
        assert_eq!(p("  No suitable GMIC development files found, please install them or disable"), [super::Missing::Lib("gmic".into())]);
        assert_eq!(p("  libarchive not found"), [super::Missing::Lib("archive".into())]);
        assert_eq!(p("  pam_modules.h not found"), [super::Missing::Header("pam_modules.h".into())]);
        assert_eq!(p("You need to install mate-common from the MATE Git"), [super::Missing::Program("mate-autogen".into())]);
        assert_eq!(p("You must have `intltool' installed to compile Foo."), [super::Missing::Program("intltool".into())]);
        assert!(p("You need to install the development files of GTK").is_empty());
        assert!(p("You must have been careful").is_empty());
    }

    #[test]
    fn cmake_messaggi_a_capo() {
        let t = "CMake Error at /usr/lib/x86_64-linux-gnu/cmake/Qt5/Qt5Config.cmake:28 (find_package):\n  Could not find a package configuration file provided by\n  \"Qt5WebEngineWidgets\" with any of the following names:\n\n    Qt5WebEngineWidgetsConfig.cmake\n";
        let l: Vec<String> = t.lines().filter(|l| super::is_relevant(l)).map(String::from).collect();
        assert_eq!(super::parse_log(&l), [super::Missing::CMake("Qt5WebEngineWidgets".into())]);
        let t = "CMake Error at src/CMakeLists.txt:368 (target_link_libraries):\n  Target \"x\" links to:\n\n    Qt6::WaylandClientPrivate\n\n  but the target was not found.  Possible reasons include:\n";
        let l: Vec<String> = t.lines().filter(|l| super::is_relevant(l)).map(String::from).collect();
        assert_eq!(super::parse_log(&l), [super::Missing::CMake("Qt6WaylandClientPrivate".into())]);
    }

    #[test]
    fn standard_cxx_richiesto() {
        let w = |t: &str| {
            assert!(super::is_relevant(t), "{t}");
            super::wanted_cxx(&[t.to_string()])
        };
        assert_eq!(w("/usr/include/poppler/Stream.h:316:26: error: 'std::span' has not been declared"), Some(20));
        assert_eq!(w("/usr/include/a.h:3:1: note: 'std::optional' is only available from C++17 onwards"), Some(17));
        assert_eq!(w("/usr/include/x86_64-linux-gnu/qt6/QtCore/qcompilerdetection.h:1:4: error: #error \"Qt requires a C++17 compiler\""), Some(17));
        assert_eq!(w("a.cpp:3:1: error: 'foo' was not declared in this scope"), None);
    }

    #[test]
    fn intestazioni_dimenticate() {
        let l: Vec<String> = [
            "a.h:3:1: note: 'uint32_t' is defined in header '<cstdint>'; this is probably fixable by adding '#include <cstdint>'",
            "src/tooltip.cpp:202:18: error: aggregate 'QPainterPath bgPath' has incomplete type and cannot be defined",
            "x.cpp:1:1: error: invalid use of incomplete type 'class Foo'",
        ]
        .map(String::from)
        .to_vec();
        assert!(l.iter().take(2).all(|l| super::is_relevant(l)));
        assert_eq!(super::compat_flags(&l).1, ["-include cstdint", "-include QPainterPath"]);
        let v = super::parse_log(&["lrelease: could not find a Qt installation of '6'".to_string()]);
        assert_eq!(v, [Missing::File("/usr/lib/qt6/bin/lrelease".into())]);
    }

    #[test]
    fn nomi_veri_dei_pacchetti_cmake() {
        let l: Vec<String> = [
            "  Could not find a package configuration file provided by \"QT\" with any of",
            "  the following names:",
            "    Qt6Config.cmake",
            "    qt6-config.cmake",
            "Run-time dependency qt5 (modules: Core, Svg) found: NO (tried pkgconfig and config-tool)",
        ]
        .map(String::from)
        .to_vec();
        assert!(l.iter().filter(|l| l.contains("Config.cmake")).all(|l| super::is_relevant(l)));
        let v = super::parse_log(&l);
        for n in ["Qt6", "Qt5Core", "Qt5Svg"] {
            assert!(v.contains(&Missing::CMake(n.into())), "{v:?}");
        }
        assert!(!v.contains(&Missing::CMake("QT".into())), "{v:?}");
    }

    #[test]
    fn modulo_richiesto_da_un_altro() {
        let t = "Package dtk6log was not found in the pkg-config search path.\nPackage 'dtk6log', required by 'dtk6core', not found\n";
        assert_eq!(super::required_by(t), ["dtk6log"]);
    }

    #[test]
    fn programmi_lanciati_e_non_trovati() {
        let p = |l: &str| parse_log(&[l.to_string()]);
        assert_eq!(
            p("make: pandoc-zz: No such file or directory"),
            vec![Missing::Program("pandoc-zz".into())]
        );
        assert_eq!(
            p("Error: command required for rootless mode with multiple IDs: exec: \"newuidmap-zz\": executable file not found in $PATH"),
            vec![Missing::Program("newuidmap-zz".into())]
        );
        assert_eq!(
            p("FileNotFoundError: [Errno 2] No such file or directory: 'msgfmt-zz'"),
            vec![Missing::Program("msgfmt-zz".into())]
        );
        assert!(p("FileNotFoundError: [Errno 2] No such file or directory: 'config.ini'").is_empty());
        assert_eq!(
            p("setup network: netavark: nftables error: unable to execute \"nft-zz\": No such file or directory (os error 2)"),
            vec![Missing::Program("nft-zz".into())]
        );
        assert_eq!(
            p("/usr/bin/env: 'node-zz': No such file or directory"),
            vec![Missing::Program("node-zz".into())]
        );
        assert_eq!(
            p("make[2]: asciidoc-zz: No such file or directory"),
            vec![Missing::Program("asciidoc-zz".into())]
        );
        assert_eq!(
            p("xargs: foo-zz: No such file or directory"),
            vec![Missing::Program("foo-zz".into())]
        );
        // File mancanti, non programmi.
        assert!(p("cat: README.txt: No such file or directory").is_empty());
        assert!(p("make: sh: No such file or directory").is_empty());
        assert!(is_relevant("make: pandoc-zz: No such file or directory"));
    }

    #[test]
    fn moduli_di_qmake() {
        let v = p(&[
            "Uso /usr/bin/qmake6 (Qt 6.4.2)",
            "/bin/sh: 1: /usr/lib/qt6/bin/lrelease: not found",
            "Project ERROR: Unknown module(s) in QT: zzz datavisualization",
            "configure: error: libeditprova not found",
            "configure: error: Python not found. Use --with-python to specify path to python binary",
            "/usr/bin/ld.bfd: cannot find /usr/local/lib/libcdbprova.a: No such file or directory",
            "Project ERROR: libfantasma development package not found",
        ]);
        assert!(v.contains(&Missing::CMake("Qt6DataVisualization".into())), "{v:?}");
        assert!(v.contains(&Missing::PkgConfig("libfantasma".into())), "{v:?}");
        assert!(v.contains(&Missing::Lib("editprova".into())), "{v:?}");
        assert!(v.contains(&Missing::Lib("cdbprova".into())), "{v:?}");
        assert!(v.contains(&Missing::Program("python".into())), "{v:?}");
        assert!(v.contains(&Missing::File("/usr/lib/qt6/bin/lrelease".into())), "{v:?}");
        assert!(is_relevant("Uso /usr/bin/qmake6 (Qt 6.4.2)"));
        assert!(is_relevant("cd core_lib/ && ( test -e Makefile || /usr/lib/qt6/bin/qmake6 -o Makefile /x/core_lib.pro PREFIX=/usr/local )"));
    }

    #[test]
    fn programma_con_prefisso() {
        assert_eq!(missing_program("  [portaudio] patchelf_ci_prova not found"), Some("patchelf_ci_prova".into()));
        assert_eq!(missing_program("meson.build:1:0: ERROR: Could not execute Vala compiler: valac"), Some("valac".into()));
        assert!(is_relevant("  [portaudio] patchelf_ci_prova not found"));
        let mut v = BTreeSet::new();
        parse_line("error: Namespace Adw-1 could not be found", &mut v);
        parse_line("Couldn't find include 'Fantasma-1.0.gir' (search path: x)", &mut v);
        assert!(v.contains(&Missing::Gir("Adw-1".into())), "{v:?}");
        assert!(v.contains(&Missing::File("/usr/share/gir-1.0/Fantasma-1.0.gir".into())), "{v:?}");
        for l in ["Package fantasma was not found in the pkg-config search path.", "Package 'fantasma' not found"] {
            let mut v = BTreeSet::new();
            parse_line(l, &mut v);
            assert!(v.contains(&Missing::PkgConfig("fantasma".into())), "{v:?}");
        }
        let l = "  Error: Custom { kind: NotFound, error: \"Could not find `protoc_ci`. If `protoc_ci` is installed, try setting\" }";
        assert_eq!(missing_program(l), Some("protoc_ci".into()));
        assert!(is_relevant(l));
    }

    #[test]
    fn righe_utili_bastano() {
        // Tenere solo le righe «utili» dà lo stesso risultato del log intero.
        let log: Vec<String> = [
            "gcc -c foo.c",
            "No package 'gtk+-3.0' found",
            "[ 45%] Building CXX object x.o",
            "configure: error: cannot find required curses/ncurses library",
            "help2man: command not found",
            "make: *** [all] Error 2",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let kept: Vec<String> = log.iter().filter(|l| is_relevant(l)).cloned().collect();
        assert_eq!(kept.len(), 3);
        assert_eq!(parse_log(&kept), parse_log(&log));
    }

    fn p(s: &[&str]) -> Vec<Missing> {
        parse_log(&s.iter().map(|x| x.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn parses_common_errors() {
        let m = p(&[
            "No package 'gtk+-3.0' found",
            "Package 'libcurl', required by 'virtual:world', not found",
            "meson.build:12:0: ERROR: Dependency \"sdl2\" not found, tried pkgconfig",
            "Run-time dependency libnotify found: NO (tried pkgconfig and cmake)",
            "src/main.c:3:10: fatal error: openssl/ssl.h: No such file or directory",
            "  Could not find a package configuration file provided by \"Qt6\" with any",
            "/usr/bin/ld: cannot find -lz: No such file or directory",
            "./autogen.sh: 5: gtkdocize: not found",
            "Could NOT find PNG (missing: PNG_LIBRARY PNG_PNG_INCLUDE_DIR)",
        ]);
        assert!(m.contains(&Missing::PkgConfig("gtk+-3.0".into())));
        assert!(m.contains(&Missing::PkgConfig("libcurl".into())));
        assert!(m.contains(&Missing::PkgConfig("sdl2".into())));
        assert!(m.contains(&Missing::PkgConfig("libnotify".into())));
        assert!(m.contains(&Missing::Header("openssl/ssl.h".into())));
        assert!(m.contains(&Missing::CMake("Qt6".into())));
        assert!(m.contains(&Missing::Lib("z".into())));
        assert!(m.contains(&Missing::Program("gtkdocize".into())));
        assert!(m.contains(&Missing::CMake("PNG".into())));
    }

    #[test]
    fn configure_errors() {
        // Log reale di htop 3.5.3 senza libncurses-dev
        let m = p(&[
            "checking for keypad in -lncursesw6... no",
            "checking for keypad in -lcurses -ltinfo... no",
            "configure: error: cannot find required curses/ncurses library",
        ]);
        assert_eq!(m, vec![Missing::Lib("ncurses".into())]);
        assert_eq!(
            p(&["configure: error: libsensors library not found"]),
            vec![Missing::Lib("sensors".into())]
        );
        assert_eq!(
            p(&["configure: error: Could not find the zlib library"]),
            vec![Missing::Lib("zlib".into())]
        );
        assert!(p(&["configure: error: C compiler cannot create executables"]).is_empty());
    }

    #[test]
    fn file_con_percorso() {
        let m = p(&[
            "CMake Error at /usr/lib/x86_64-linux-gnu/cmake/Qt6LinguistTools/Qt6LinguistToolsTargets.cmake:131 (message):",
            "  The imported target \"Qt6::lconvert\" references the file",
            "",
            "     \"/usr/lib/qt6/bin/lconvert\"",
            "-- Configuring incomplete, errors occurred!",
            "  but this file does not exist.",
        ]);
        assert!(m.contains(&Missing::File("/usr/lib/qt6/bin/lconvert".into())), "{m:?}");
        assert_eq!(crate::index::classify("/usr/lib/qt6/bin/lconvert").unwrap(), "path:usr/lib/qt6/bin/lconvert");
        assert!(index_keys(&Missing::CMake("Poppler_Qt5".into())).contains(&"pc:poppler-qt5".to_string()));
    }

    #[test]
    fn compatibilita_compilatori() {
        let v: Vec<String> = [
            "/usr/bin/ld: x.o: multiple definition of `item_x'; y.o: first defined here",
            "foo.c:3:5: error: implicit declaration of function 'bar' [-Wimplicit-function-declaration]",
            "foo.c:9:1: error: unused variable 'z' [-Werror=unused-variable]",
            "a.cc:1:1: error: invalid conversion from 'int' to 'char*' [-fpermissive]",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert!(v.iter().all(|l| is_relevant(l)));
        let old = ["configure: error: installation or configuration problem: C compiler cannot create executables.".to_string()];
        assert!(is_relevant(&old[0]) && compat_flags(&old).0.contains(&"-Wno-error=implicit-int".to_string()));
        for l in [
            "a.c:3:5: error: too many arguments to function 'f'; expected 0, have 1",
            "types.h:9:14: error: cannot use keyword 'false' as enumeration constant",
        ] {
            assert!(is_relevant(l));
            assert_eq!(compat_flags(&[l.to_string()]).0, ["-std=gnu17", "-fcommon"]);
            assert!(compat_flags(&[l.to_string()]).1.is_empty());
        }
        let (c, cxx) = compat_flags(&v);
        assert_eq!(c, ["-fcommon", "-Wno-error=implicit-function-declaration", "-Wno-error=unused-variable"]);
        assert!(cxx.contains(&"-fpermissive".to_string()));
    }

    #[test]
    fn bersaglio_importato() {
        let m = p(&["  Target \"okularcore\" links to target \"Qt5::CorePrivate\" but the target was"]);
        assert_eq!(m, vec![Missing::CMake("Qt5CorePrivate".into())]);
    }

    #[test]
    fn parole_comuni_non_sono_programmi() {
        assert!(p(&["  target was not found.  Perhaps a find_package() call is missing"]).is_empty());
        assert!(p(&["was not found.  Perhaps a find_package() call is missing for an"]).is_empty());
    }

    #[test]
    fn parte_di_un_modulo_python() {
        let m = parse_log(&["  ModuleNotFoundError: No module named 'PySide6.QtSvgWidgets'".to_string()]);
        assert_eq!(m, [Missing::PyModule("PySide6.QtSvgWidgets".into())]);
        assert_eq!(candidates(&m[0], Pm::Apt), ["python3-pyside6.qtsvgwidgets", "python3-qtsvgwidgets", "python3-pyside6"]);
    }

    #[test]
    fn errore_cmake_scritto_dal_progetto() {
        // Come nell'app: arrivano solo le righe che contano.
        let log = |t: &str| parse_log(&t.lines().filter(|l| is_relevant(l)).map(str::to_string).collect::<Vec<_>>());
        assert_eq!(log("CMake Error at cMake/SetupFreeType.cmake:24 (message):\n  HarfBuzz not found\nCall Stack (most recent call first):"), [Missing::CMake("HarfBuzz".into())]);
        assert!(log("-- Could NOT find MEDFile (missing: MEDFile_DIR)\n-- Found MEDFile: /usr/include\n").is_empty());
        assert_eq!(log("-- Could NOT find MEDFile (missing: MEDFile_DIR)\n-- Found MED: x\n"), [Missing::CMake("MEDFile".into())]);
        assert_eq!(log("│ CMake Error at a.cmake:4 (message):\n│   =====\n│\n│   OpenCASCADE not found!\n"), [Missing::CMake("OpenCASCADE".into())]);
        assert!(log("CMake Error at a.cmake:4 (message):\n  Submodule foo bar not found\n").is_empty());
        assert!(log("CMake Error at a.cmake:4 (message):\n  Wrong\nCall Stack (most recent call first):\n  Zlib not found\n").is_empty());
    }

    #[test]
    fn modulo_cmake_con_messaggio_proprio() {
        let log = ["  Failed to find XercesC (missing: XercesC_LIBRARY XercesC_INCLUDE_DIR".to_string(), "  XercesC_VERSION)".to_string()];
        assert_eq!(parse_log(&log).into_iter().collect::<Vec<_>>(), [Missing::CMake("XercesC".into())]);
        // I componenti facoltativi non sono pacchetti.
        assert!(parse_log(&["-- Found Doxygen: /usr/bin/doxygen found components: doxygen missing components: dot".to_string()]).is_empty());
    }

    #[test]
    fn ombrello_cmake() {
        let m = p(&[
            "-- Could NOT find KF5 (missing: Archive)",
            "-- Could NOT find KF5Archive (missing: KF5Archive_DIR)",
        ]);
        assert_eq!(m, vec![Missing::CMake("KF5Archive".into())]);
    }

    #[test]
    fn componenti_x11() {
        let m = parse_log(&["  Could NOT find X11 (missing: xf86vmode Xrandr X11_Xi_LIB)".to_string()]);
        assert!(m.contains(&Missing::Header("X11/extensions/xf86vmode.h".into())));
        assert!(m.contains(&Missing::Header("X11/extensions/Xrandr.h".into())));
        assert!(!m.iter().any(|x| matches!(x, Missing::Header(h) if h.contains("X11_Xi"))));
    }

    #[test]
    fn librerie_dei_crate_rust() {
        let log = "  The system library `glib-2.0` required by crate `glib-sys` was not found.\n  The file `gobject-2.0.pc` needs to be installed and the PKG_CONFIG_PATH environment variable must contain its parent directory.\n";
        let m = parse_log(&log.lines().map(String::from).collect::<Vec<_>>());
        assert!(m.contains(&Missing::PkgConfig("glib-2.0".into())));
        assert!(m.contains(&Missing::PkgConfig("gobject-2.0".into())));
        let m = parse_log(&["  Unable to find libclang: \"couldn't find any valid shared libraries\"".to_string()]);
        assert!(m.contains(&Missing::Lib("clang".into())));
    }

    #[test]
    fn riepiloghi_autotools() {
        let log = [
            "configure: Eeeeeeeeeeeeeeeeeeeeek! Missing dep: babl-0.1 >= 0.1.78",
            "  - Error: missing dependency gtk+-2.0 >= 2.24.32",
            "  - Error: missing dependency gegl",
            "      *** Could not find native gegl executable in your PATH.",
            "./configure: line 26475: no: command not found",
            "checking for libheif >= 1.5.0... no",
        ];
        let m = p(&log);
        assert!(m.contains(&Missing::PkgConfig("babl-0.1".into())));
        assert!(m.contains(&Missing::PkgConfig("gtk+-2.0".into())));
        assert!(m.contains(&Missing::Program("gegl".into())));
        assert!(!m.contains(&Missing::PkgConfig("gegl".into())));
        assert!(!m.contains(&Missing::Program("no".into())));
        // Il controllo facoltativo non spiega l'errore, ma serve per le funzioni facoltative.
        assert!(!m.contains(&Missing::PkgConfig("libheif".into())));
        let v: Vec<String> = log.iter().map(|s| s.to_string()).collect();
        assert!(parse_optional(&v).contains(&Missing::PkgConfig("libheif".into())));
    }

    #[test]
    fn opzioni_per_fare_a_meno() {
        let v: Vec<String> = [
            "      *** Please install it, or skip building the python scripting extension by",
            "      *** passing --disable-python to configure (but then you will not be able",
            "checking whether gcc understands --disable-instructions... no",
            "configure: error: libfoo not found, use --without-foo to build without it",
            "  --disable-dependency-tracking  speeds up one-time build",
            "  pass --disable-nls to skip translations",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(suggested_disables(&v), vec!["--disable-python", "--without-foo"]);
        // Le righe arrivano già filtrate dal runner: devono sopravvivere al filtro.
        let kept: Vec<String> = v.iter().filter(|l| is_relevant(l)).cloned().collect();
        assert_eq!(suggested_disables(&kept), vec!["--disable-python", "--without-foo"]);
        assert!(is_relevant("configure: error:"));
    }

    #[test]
    fn generic_missing_programs() {
        assert_eq!(
            p(&["  help2man is missing; man pages cannot be generated"]),
            vec![Missing::Program("help2man".into())]
        );
        assert_eq!(
            p(&["meson.build:12:0: ERROR: Program 'xsltproc-zz' not found or not executable"]),
            vec![Missing::Program("xsltproc-zz".into())]
        );
        assert_eq!(
            p(&["CMake Error: Could not find program 'gperf-zz'"]),
            vec![Missing::Program("gperf-zz".into())]
        );
        // Programmi già installati o frasi comuni: niente.
        assert!(p(&["sh is missing"]).is_empty());
        assert!(p(&["Library foo not found"]).is_empty());
        assert!(p(&["-- Configuring incomplete, errors occurred!"]).is_empty());
    }
}

#[cfg(test)]
mod tests_log_reale {
    /// CI_LOG=<file> cargo test -- --ignored analisi_log_reale --nocapture
    #[test]
    #[ignore]
    fn analisi_log_reale() {
        let f = std::env::var("CI_LOG").unwrap();
        let lines: Vec<String> = std::fs::read_to_string(f)
            .unwrap()
            .lines()
            .map(|l| l.trim_start_matches(['│', ' ']).to_string())
            .collect();
        println!("mancanti: {:?}", super::parse_log(&lines));
        println!("facoltative: {:?}", super::parse_optional(&lines));
        println!("disattivabili: {:?}", super::suggested_disables(&lines));
    }
}
