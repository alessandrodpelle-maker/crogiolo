//! Riconoscimento del sistema di compilazione e costruzione dei comandi.

use std::path::{Path, PathBuf};

use crate::runner::Step;

/// Questo progetto CMake si compila con make: con ninja ha dato un errore che make non ha.
pub static NO_NINJA: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub const BUILD_DIR: &str = "_build-ci";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BuildSystem {
    Cargo,
    Meson,
    CMake,
    Waf,
    Autotools,
    Autogen,
    Makefile,
    Python,
    QMake,
    Go,
    Unknown,
}

impl BuildSystem {
    pub const ALL: [BuildSystem; 10] = [
        BuildSystem::Cargo,
        BuildSystem::Meson,
        BuildSystem::CMake,
        BuildSystem::Waf,
        BuildSystem::Autotools,
        BuildSystem::Autogen,
        BuildSystem::Makefile,
        BuildSystem::Python,
        BuildSystem::QMake,
        BuildSystem::Go,
    ];

    pub fn label(self) -> &'static str {
        match self {
            BuildSystem::Cargo => "Rust (cargo)",
            BuildSystem::Meson => "Meson",
            BuildSystem::CMake => "CMake",
            BuildSystem::Waf => "Waf (es. Ardour)",
            BuildSystem::Autotools => "Autotools (./configure)",
            BuildSystem::Autogen => "Autotools da generare (autogen/autoreconf)",
            BuildSystem::Makefile => "Makefile semplice",
            BuildSystem::Python => "Python (pip)",
            BuildSystem::QMake => "QMake (Qt)",
            BuildSystem::Go => "Go",
            BuildSystem::Unknown => "Non riconosciuto",
        }
    }

    /// Nome stabile (riga di comando del contenitore).
    pub fn id(self) -> &'static str {
        match self {
            BuildSystem::Cargo => "cargo",
            BuildSystem::Meson => "meson",
            BuildSystem::CMake => "cmake",
            BuildSystem::Waf => "waf",
            BuildSystem::Autotools => "autotools",
            BuildSystem::Autogen => "autogen",
            BuildSystem::Makefile => "make",
            BuildSystem::Python => "python",
            BuildSystem::QMake => "qmake",
            BuildSystem::Go => "go",
            BuildSystem::Unknown => "sconosciuto",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.id() == id)
    }

    pub fn supports_package(self) -> bool {
        !matches!(self, BuildSystem::Unknown)
    }
}

/// Dove pip prepara un progetto Python (relativa al sorgente).
pub const PYTHON_BUILD: &str = "_build-ci/python";

pub fn detect(dir: &Path) -> BuildSystem {
    let has = |f: &str| dir.join(f).exists();
    if python_drives_build(dir) {
        return BuildSystem::Python;
    }
    // Molti programmi GNOME in Rust hanno Cargo.toml e meson.build: è meson che prepara le
    // risorse e i file di configurazione, e che chiama cargo. Da solo cargo non basta.
    // Altri hanno in Rust solo una libreria (un modulo NSS o PAM, un plugin) e il programma in
    // un altro linguaggio: conta il sistema che fa il programma.
    let other = has("meson.build")
        || has("CMakeLists.txt")
        || (has("go.mod") && !go_programs(dir).is_empty());
    if has("Cargo.toml")
        && !(has("meson.build") && meson_drives_cargo(dir))
        && !(other && !cargo_has_programs(dir, 3))
    {
        BuildSystem::Cargo
    } else if has("meson.build") {
        BuildSystem::Meson
    } else if has("CMakeLists.txt") {
        BuildSystem::CMake
    } else if has("wscript") && has("waf") {
        BuildSystem::Waf
    } else if qmake_project(dir).is_some() && !has("configure.ac") && !has("configure.in") {
        // Un «configure» accanto a un .pro è quasi sempre uno script che chiama qmake.
        BuildSystem::QMake
    } else if has("go.mod") && !go_programs(dir).is_empty() {
        BuildSystem::Go
    } else if has("configure") && !(has("Makefile.am") && !has("Makefile.in") && (has("configure.ac") || has("configure.in"))) {
        // Con Makefile.am ma senza Makefile.in il «configure» dell'archivio è rimasto da solo:
        // mancano gli altri file generati e va rifatto tutto.
        BuildSystem::Autotools
    } else if has("configure.ac") || has("configure.in") || has("autogen.sh") {
        BuildSystem::Autogen
    } else if python_project(dir) && !makefile_installs_program(dir) {
        // Un progetto Python dichiarato (pyproject/setup.py) si installa con pip anche se ha
        // un Makefile: quello di solito serve agli sviluppatori (documentazione, test).
        BuildSystem::Python
    } else if has("Makefile") || has("makefile") || has("GNUmakefile") {
        BuildSystem::Makefile
    } else {
        BuildSystem::Unknown
    }
}

/// Programma Python con parti compilate: pyproject.toml dice che è pip a chiamare meson, CMake o
/// cargo, nella versione giusta e con i moduli che servono (Cython, NumPy…).
fn python_drives_build(dir: &Path) -> bool {
    let Ok(t) = std::fs::read_to_string(dir.join("pyproject.toml")) else { return false };
    let backend = t
        .lines()
        .filter_map(|l| l.trim().strip_prefix("build-backend"))
        .any(|l| ["mesonpy", "scikit_build_core", "maturin"].iter().any(|b| l.contains(b)));
    let programs = ["[project.scripts]", "[project.gui-scripts]", "[project.entry-points"].iter().any(|s| t.contains(s));
    backend && programs && !cargo_has_programs(dir, 3)
}

/// C'è almeno un programma (non solo librerie) tra i pacchetti Rust del progetto?
fn cargo_has_programs(dir: &Path, depth: usize) -> bool {
    let program = std::fs::read_to_string(dir.join("Cargo.toml")).is_ok_and(|t| {
        t.contains("[[bin]]")
            || (t.contains("[package]") && (dir.join("src/main.rs").exists() || dir.join("src/bin").is_dir()))
    });
    program
        || (depth > 0
            && std::fs::read_dir(dir).is_ok_and(|rd| {
                rd.flatten().any(|e| {
                    let n = e.file_name().to_string_lossy().to_string();
                    !n.starts_with(['.', '_'])
                        && !matches!(n.as_str(), "target" | "vendor" | "node_modules" | "examples" | "tests")
                        && e.file_type().is_ok_and(|t| t.is_dir())
                        && cargo_has_programs(&e.path(), depth - 1)
                })
            }))
}

/// Il meson.build in cima chiama cargo (o usa il linguaggio rust)?
fn meson_drives_cargo(dir: &Path) -> bool {
    let read = |p: PathBuf| std::fs::read_to_string(p).unwrap_or_default();
    let top = read(dir.join("meson.build"));
    let sub = read(dir.join("src/meson.build"));
    [&top, &sub].iter().any(|t| t.contains("cargo") || t.contains("'rust'"))
}

/// File di progetto di qmake in cima alla cartella: quello con il nome della cartella, o
/// l'unico, o il primo che contiene un progetto vero (TEMPLATE, SOURCES, SUBDIRS).
pub fn qmake_project(dir: &Path) -> Option<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "pro") && p.is_file())
        .filter(|p| {
            std::fs::read_to_string(p)
                .is_ok_and(|t| ["TEMPLATE", "SOURCES", "SUBDIRS", "include(", "TARGET", "QT +="].iter().any(|k| t.contains(k)))
        })
        .collect();
    v.sort();
    let folder = dir.file_name().map(|f| f.to_string_lossy().to_lowercase()).unwrap_or_default();
    let named = v.iter().position(|p| {
        p.file_stem().is_some_and(|s| folder.starts_with(&s.to_string_lossy().to_lowercase()))
    });
    if v.is_empty() { None } else { Some(v.swap_remove(named.unwrap_or(0))) }
}

/// Tutti i file .pro e .pri del progetto (al massimo tre livelli).
pub fn qmake_files(dir: &Path) -> Vec<PathBuf> {
    fn walk(d: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(d) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let n = e.file_name().to_string_lossy().to_string();
            if p.is_dir() {
                if depth > 0 && !n.starts_with(['.', '_']) {
                    walk(&p, depth - 1, out);
                }
            } else if n.ends_with(".pro") || n.ends_with(".pri") {
                out.push(p);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, 3, &mut out);
    out.sort();
    out
}

/// Il file .pro si ferma da solo con Qt 5: «lessThan(QT_MAJOR_VERSION, 6): error(…)».
pub fn qmake_only_qt6(dir: &Path) -> bool {
    qmake_files(dir).iter().any(|p| {
        let t: String = std::fs::read_to_string(p).unwrap_or_default().split_whitespace().collect();
        let t = t.to_lowercase();
        ["lessthan(qt_major_version,6):error(", "!greaterthan(qt_major_version,5):error(", "!versionatleast(qt_version,6"]
            .iter()
            .any(|k| t.contains(k))
    })
}

/// Versione di Qt per un progetto qmake: 6 se il progetto dice di volerla (nei .pro, in
/// debian/control, nelle istruzioni o nelle prove automatiche), altrimenti 5. Una scelta già
/// fatta (dopo un errore con l'altra) sta nel file di segno.
pub fn qmake_qt(dir: &Path) -> u8 {
    // La scelta vale per la distro in cui è stata fatta: su un'altra base si riparte da capo.
    if let Ok(t) = std::fs::read_to_string(dir.join(BUILD_DIR).join(QMAKE_QT_MARK))
        && let Some((v, distro)) = t.split_once('\n')
        && distro.trim() == crate::versions::distro_name()
    {
        return if v.trim() == "6" { 6 } else { 5 };
    }
    let read = |p: &Path| std::fs::read_to_string(p).unwrap_or_default();
    let pro: String = qmake_files(dir).iter().map(|p| read(p)).collect();
    let compact: String = pro.split_whitespace().collect::<String>().to_lowercase();
    if compact.contains("core5compat")
        || compact.contains("lessthan(qt_major_version,6)")
        || compact.contains("greaterthan(qt_major_version,5)")
        || compact.contains("equals(qt_major_version,6)")
        || compact.contains("versionatleast(qt_version,6")
    {
        return 6;
    }
    // I progetti che vanno bene con tutte e due: se la distro usa già la 6, quella. (Se usa la 5
    // può essere perché ha una versione più vecchia del programma.)
    if crate::builddep::distro_qt() == Some(6) {
        return 6;
    }
    // Prevede Qt 5 per nome («isEqual(QT_MAJOR_VERSION, 5) { QT += widgets }») e mai la 6.
    if compact.contains("equal(qt_major_version,5)") || compact.contains("equals(qt_major_version,5)") {
        return 5;
    }
    let mut hints = vec![dir.join("debian/control")];
    for (d, exts) in [(dir.to_path_buf(), ["md", "txt", "rst"]), (dir.join(".github/workflows"), ["yml", "yaml", "yml"])] {
        if let Ok(rd) = std::fs::read_dir(d) {
            hints.extend(rd.flatten().map(|e| e.path()).filter(|p| {
                p.extension().is_some_and(|x| exts.iter().any(|e| x == *e))
            }));
        }
    }
    let text: String = hints.iter().map(|p| read(p).to_lowercase()).collect();
    let six = ["qmake6", "qt6-base", "qt6-qtbase", "qt 6", "qt6"].iter().any(|k| text.contains(k));
    if six { 6 } else { 5 }
}

/// Segno: i comandi del Makefile sono scritti per bash, non per la sh della distro.
pub const BASH_MARK: &str = "make-con-bash";

/// «SHELL=/bin/bash» per make, se serve (vedi [`BASH_MARK`]).
pub fn make_shell(dir: &Path) -> Vec<String> {
    if dir.join(BUILD_DIR).join(BASH_MARK).exists() { vec!["SHELL=/bin/bash".into()] } else { vec![] }
}

/// Errori di sh davanti a comandi di bash: «/bin/sh: 1: Syntax error: "(" unexpected»,
/// «Bad substitution», «[[: not found».
pub fn wants_bash(output: &[String]) -> bool {
    output.iter().any(|l| {
        (l.contains("/bin/sh: ") || l.contains("sh: 1: "))
            && ["Syntax error: \"(\" unexpected", "Syntax error: redirection unexpected", "Bad substitution", "[[: not found", "source: not found", "pushd: not found", "shopt: not found"]
                .iter()
                .any(|k| l.contains(k))
    })
}

/// Programmi GNUstep: i loro makefile includono «$(GNUSTEP_MAKEFILES)/application.make», una
/// variabile che sui sistemi GNUstep imposta la sessione.
pub fn gnustep_args(dir: &Path) -> Vec<String> {
    let uses = ["GNUmakefile", "Makefile"]
        .iter()
        .any(|f| std::fs::read_to_string(dir.join(f)).is_ok_and(|t| t.contains("GNUSTEP_MAKEFILES")));
    if uses {
        vec!["GNUSTEP_MAKEFILES=/usr/share/GNUstep/Makefiles".into(), "GNUSTEP_INSTALLATION_DOMAIN=LOCAL".into()]
    } else {
        vec![]
    }
}

/// Dove si ricorda la versione di Qt scelta dopo un errore con l'altra.
pub const QMAKE_QT_MARK: &str = "qmake-qt";

/// Il file Go si compila su un normale Linux? Dopo «//go:build» c'è una condizione: valgono
/// «linux», l'architettura e poco altro; «ignore», «tools» o altri sistemi lo escludono.
fn go_built_here(text: &str) -> bool {
    let on = |w: &str| matches!(w, "linux" | "unix" | "amd64" | "cgo" | "gc") || w.starts_with("go1");
    let term = |t: &str| {
        let t = t.trim().trim_matches(['(', ')']).trim();
        t.strip_prefix('!').map_or_else(|| on(t), |n| !on(n.trim()))
    };
    if let Some(c) = text.lines().find_map(|l| l.strip_prefix("//go:build ")) {
        return c.split("||").any(|a| a.split("&&").all(term));
    }
    // Forma vecchia: su una riga gli spazi sono «oppure», le virgole «e».
    text.lines().filter_map(|l| l.strip_prefix("// +build ")).all(|c| c.split_whitespace().any(|a| a.split(',').all(term)))
}

/// Cartelle (relative) dei programmi di un progetto Go: la radice se contiene un programma,
/// più quelli in cmd/; altrimenti ogni cartella con un «package main» che non sia di esempio,
/// di prova o uno strumento per gli sviluppatori.
pub fn go_programs(dir: &Path) -> Vec<String> {
    fn is_main(d: &Path) -> bool {
        std::fs::read_dir(d).is_ok_and(|rd| {
            rd.flatten().map(|e| e.path()).any(|p| {
                let n = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                n.ends_with(".go")
                    && !n.ends_with("_test.go")
                    && std::fs::read_to_string(&p).is_ok_and(|t| {
                        t.lines().any(|l| l.split_whitespace().take(2).eq(["package", "main"]))
                            && go_built_here(&t)
                    })
            })
        })
    }
    fn walk(base: &Path, d: &Path, depth: usize, out: &mut Vec<String>) {
        const SKIP: &[&str] = &[
            "vendor", "testdata", "test", "tests", "example", "examples", "tools", "hack", "scripts", "script",
            "internal", "docs", "doc", "ci", "build", "e2e", "integration", "contrib", "fuzz", "node_modules",
        ];
        let Ok(rd) = std::fs::read_dir(d) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let n = e.file_name().to_string_lossy().to_lowercase();
            // Un go.mod più in basso è un altro modulo: si compila da solo.
            if !p.is_dir() || n.starts_with(['.', '_']) || SKIP.contains(&n.as_str()) || p.join("go.mod").exists() {
                continue;
            }
            if is_main(&p)
                && let Ok(r) = p.strip_prefix(base)
            {
                out.push(format!("./{}", r.display()));
            }
            if depth > 0 {
                walk(base, &p, depth - 1, out);
            }
        }
    }
    let mut out = Vec::new();
    if is_main(dir) {
        out.push(".".to_string());
    }
    if dir.join("cmd").is_dir() {
        walk(dir, &dir.join("cmd"), 1, &mut out);
        // «cmd» stessa può essere il programma (cmd/main.go).
        if is_main(&dir.join("cmd")) {
            out.push("./cmd".into());
        }
    }
    if out.is_empty() {
        walk(dir, dir, 3, &mut out);
    }
    out.sort();
    out
}

/// Dove finiscono i programmi Go compilati (relativa al sorgente).
pub const GO_BUILD: &str = "_build-ci/bin";
/// Collegamento finale fatto da gcc: i programmi collegati da Go stesso hanno una struttura che
/// strip e patchelf (usati per creare l'AppImage) rovinano, e poi non partono più.
const GO_LDFLAGS: &str = "-ldflags=-s -w -linkmode=external";

/// Progetto Python installabile con pip: setup.py/setup.cfg, o pyproject.toml con
/// `[project]` o `[build-system]` (non basta un pyproject con le sole opzioni di strumenti).
fn python_project(dir: &Path) -> bool {
    dir.join("setup.py").exists()
        // Da solo spesso contiene solo le regole dei controlli di stile.
        || std::fs::read_to_string(dir.join("setup.cfg")).is_ok_and(|t| t.lines().any(|l| l.trim() == "[options]"))
        || std::fs::read_to_string(dir.join("pyproject.toml")).is_ok_and(|t| {
            t.lines()
                .any(|l| matches!(l.trim(), "[project]" | "[build-system]"))
        })
}

/// setup.py o pyproject.toml descrivono solo una libreria (nessun comando, nessun dato) e il
/// programma lo installa il Makefile (Gaupol, BleachBit): con pip resterebbe fuori.
fn makefile_installs_program(dir: &Path) -> bool {
    let read = |f: &str| std::fs::read_to_string(dir.join(f)).ok();
    let declares = |t: &str| {
        ["entry_points", "entry-points", "console_scripts", "[project.scripts]", "[project.gui-scripts]", "data_files", "data-files", "script-files"]
            .iter()
            .any(|k| t.contains(k))
            || t.lines().any(|l| l.trim_start().strip_prefix("scripts").is_some_and(|r| r.trim_start().starts_with('=')))
    };
    if ["setup.py", "setup.cfg", "pyproject.toml"].iter().filter_map(|f| read(f)).any(|t| declares(&t)) {
        return false;
    }
    let Some(make) = ["GNUmakefile", "makefile", "Makefile"].iter().find_map(|f| read(f)) else { return false };
    let rules: Vec<&str> = make.lines().skip_while(|l| !l.starts_with("install:")).skip(1).filter(|l| l.starts_with('\t')).collect();
    rules.iter().any(|l| (l.contains("$(DESTDIR)") || l.contains("${DESTDIR}")) && ["bin/", "BINDIR", "bindir"].iter().any(|b| l.contains(b)))
}

/// Cosa c'è in cima a una cartella non riconosciuta, per il log: dal contenuto si capisce se è
/// incompleta o se il progetto è altrove.
pub fn top_contents(dir: &Path) -> String {
    let Ok(rd) = std::fs::read_dir(dir) else { return "non si può leggere".into() };
    let mut v: Vec<String> = rd
        .flatten()
        .filter(|e| e.file_name() != ".origine-copia-ci")
        .map(|e| format!("{}{}", e.file_name().to_string_lossy(), if e.path().is_dir() { "/" } else { "" }))
        .collect();
    v.sort_by_key(|n| (!n.ends_with('/'), n.to_lowercase()));
    if v.is_empty() {
        return "è vuota".into();
    }
    let more = v.len().saturating_sub(40);
    v.truncate(40);
    if more > 0 { format!("{} e altri {more}", v.join(", ")) } else { v.join(", ") }
}

/// Gli archivi contengono spesso un'unica cartella: scendo finché non trovo il progetto.
pub fn project_root(dir: &Path) -> PathBuf {
    let mut cur = dir.to_path_buf();
    for _ in 0..4 {
        if detect(&cur) != BuildSystem::Unknown {
            return cur;
        }
        let entries: Vec<_> = match std::fs::read_dir(&cur) {
            Ok(r) => r
                .flatten()
                .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
                .collect(),
            Err(_) => return cur,
        };
        if entries.len() == 1 && entries[0].path().is_dir() {
            cur = entries[0].path();
        } else if let Some(sub) = bundled_project(&cur, &entries) {
            // Archivi «tutto in uno» (progetto + strumenti accessori in cartelle sorelle,
            // con uno script proprio in cima): si compila il progetto principale.
            return sub;
        } else {
            // Un solo progetto, più in basso (UNetbootin: src/unetbootin).
            let mut subs = subprojects(&cur);
            return if subs.len() == 1 { subs.remove(0).0 } else { cur };
        }
    }
    cur
}

/// Cartella scelta dall'utente che non è un progetto ma ne contiene (sottocartelle con un
/// sistema di compilazione, anche più in basso dentro una catena di cartelle singole) o
/// contiene archivi di sorgenti: l'elenco da cui scegliere, con l'indice da proporre.
/// None se non c'è niente da chiedere: la cartella è già un progetto, contiene solo una
/// cartella (come un archivio estratto), oppure non contiene né progetti né archivi.
pub fn source_choices(dir: &Path) -> Option<(Vec<(PathBuf, String)>, usize)> {
    if detect(dir) != BuildSystem::Unknown {
        return None;
    }
    let entries: Vec<std::fs::DirEntry> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .collect();
    if entries.len() == 1 && entries[0].path().is_dir() {
        return None;
    }
    let mut out: Vec<(PathBuf, String)> = Vec::new();
    let mut paths: Vec<PathBuf> = entries.iter().map(|e| e.path()).collect();
    paths.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    for p in &paths {
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if p.is_dir() {
            let sys = detect(&project_root(p));
            if sys != BuildSystem::Unknown {
                out.push((p.clone(), format!("{name}  ({})", sys.label())));
            }
        } else if crate::source::archive_name(&name) {
            out.push((p.clone(), format!("{name}  (archivio)")));
        }
    }
    if out.is_empty() {
        return None;
    }
    // Il progetto principale di un archivio «tutto in uno» si propone solo se non ci sono
    // archivi accanto: altrimenti nessuna preferenza (prima voce).
    let only_dirs = out.iter().all(|(p, _)| p.is_dir());
    let preferred = bundled_project(dir, &entries)
        .filter(|_| only_dirs)
        .and_then(|b| out.iter().position(|(p, _)| *p == b))
        .unwrap_or(0);
    Some((out, preferred))
}

/// Sottocartelle (fino a 4 livelli) che hanno un sistema di compilazione, per i progetti che
/// contengono più programmi (riga di comando, interfaccia grafica, libreria) in cartelle diverse.
/// Si saltano test, esempi, documentazione e librerie incluse di terzi.
pub fn subprojects(dir: &Path) -> Vec<(PathBuf, BuildSystem)> {
    fn walk(d: &Path, depth: usize, out: &mut Vec<(PathBuf, BuildSystem)>) {
        if depth == 0 || out.len() >= 8 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(d) else { return };
        let mut subs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        subs.sort();
        for p in subs {
            let n = p.file_name().map(|f| f.to_string_lossy().to_lowercase()).unwrap_or_default();
            if n.starts_with('.')
                || ["test", "tests", "example", "examples", "doc", "docs", "documentation", "3rdparty", "thirdparty", "third_party", "vendor", "external", "debian"]
                    .contains(&n.as_str())
            {
                continue;
            }
            let sys = detect(&p);
            if sys != BuildSystem::Unknown {
                out.push((p, sys));
            } else {
                walk(&p, depth - 1, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, 4, &mut out);
    out
}

/// In una cartella senza sistema di compilazione riconosciuto, la sottocartella che ne ha uno.
/// Se sono più d'una, vale quella con la stessa versione della cartella che le contiene
/// (es. «pacchetto-tutto-3.4» → «progetto-3.4», non «accessorio-1.2»); se non si decide, nessuna.
fn bundled_project(dir: &Path, entries: &[std::fs::DirEntry]) -> Option<PathBuf> {
    let found: Vec<PathBuf> = entries
        .iter()
        .map(|e| e.path())
        .filter(|p| {
            let n = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
            !matches!(n.as_str(), "test" | "tests" | "doc" | "docs" | "example" | "examples" | "third_party" | "3rdparty" | "vendor")
        })
        .filter(|p| p.is_dir() && detect(p) != BuildSystem::Unknown)
        .collect();
    if found.len() == 1 {
        return found.into_iter().next();
    }
    let version = |p: &Path| {
        let n = p.file_name()?.to_string_lossy().to_string();
        let v = n.rsplit_once('-')?.1.to_string();
        v.starts_with(|c: char| c.is_ascii_digit()).then_some(v)
    };
    let parent = version(dir)?;
    let same: Vec<PathBuf> = found
        .into_iter()
        .filter(|p| version(p).as_deref() == Some(parent.as_str()))
        .collect();
    (same.len() == 1).then(|| same.into_iter().next()).flatten()
}

// ---------------------------------------------------------------------------------------------
// Opzioni di compilazione: processi in parallelo, ccache, linker veloce.

/// Memoria stimata per ogni processo di compilazione. I file C++ grandi (Ardour, Qt) arrivano
/// a 1-2 GB, quelli C restano sotto i 500 MB: 1 GiB è un compromesso che evita lo swap.
const MEM_PER_JOB: u64 = 1 << 30;

/// Core utilizzabili: quelli scelti nelle impostazioni (nel contenitore arrivano con
/// COMPILA_INSTALLA_CORE; 0 = tutti), mai più di quelli che ci sono. `available_parallelism`
/// rispetta già i limiti del contenitore e l'affinità della CPU.
pub fn cores() -> usize {
    let all = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2);
    let chosen = std::env::var("COMPILA_INSTALLA_CORE")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or_else(crate::cleanup::cores);
    let n = if chosen == 0 { all } else { chosen.min(all) };
    n.max(1)
}

/// Core su cui può girare il lavoro, su `all` disponibili: «Core per compilare» (0 = tutti).
/// «Uso massimo della CPU» non ne toglie: vale su ognuno (vedi `cpulimit`).
pub fn cores_limit(all: usize) -> usize {
    let chosen = crate::cleanup::cores();
    let n = if chosen == 0 { all } else { chosen.min(all) };
    n.max(1)
}

/// Core del PC (non quelli limitati: nel contenitore arrivano con COMPILA_INSTALLA_TUTTI_CORE).
pub fn all_cores() -> usize {
    std::env::var("COMPILA_INSTALLA_TUTTI_CORE")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|n| *n > 0)
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(2, |n| n.get()))
}

/// Memoria disponibile adesso (MemAvailable di /proc/meminfo), in byte.
pub fn mem_available() -> Option<u64> {
    parse_mem_available(&std::fs::read_to_string("/proc/meminfo").ok()?)
}

fn parse_mem_available(meminfo: &str) -> Option<u64> {
    let line = meminfo.lines().find(|l| l.starts_with("MemAvailable:"))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb * 1024)
}

/// Processi in parallelo: i core scelti, ma non più di quanti ne regge la RAM libera.
/// Troppi processi per la memoria mandano il PC in swap e la build dura molto di più
/// (o il sistema la interrompe).
pub fn jobs_for(cores: usize, mem: Option<u64>) -> usize {
    let by_ram = mem.map_or(cores, |m| (m / MEM_PER_JOB) as usize);
    cores.min(by_ram).max(1)
}

/// Processi in parallelo: tutti i core del PC (quanti ne regge la RAM), anche se il limite è
/// più basso. Il limite lo fa la scelta delle CPU su cui girano (vedi `runner::cpu_set`), che si
/// può cambiare a lavoro avviato: così alzare i core durante la compilazione serve davvero.
pub fn jobs_count() -> usize {
    jobs_for(all_cores(), mem_available())
}

pub fn jobs() -> String {
    jobs_count().to_string()
}

/// Riga per il log quando la RAM limita i processi in parallelo.
pub fn jobs_note() -> Option<String> {
    let (c, j) = (all_cores(), jobs_count());
    (j < c).then(|| {
        let gb = mem_available().unwrap_or(0) as f64 / (1u64 << 30) as f64;
        format!("  Compilo con {j} processi su {c} core: la RAM libera ({gb:.1} GB) non basta per tutti.")
    })
}

// ---------------------------------------------------------------------------------------------
// Profilo di architettura: per chi distribuisce (universale) o per chi vuole il massimo dal
// proprio PC. Solo su x86-64; altrove si usano le opzioni predefinite della distro.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ArchProfile {
    /// x86-64 di base, come i pacchetti delle distro: parte su qualsiasi PC a 64 bit.
    Universal,
    /// x86-64-v2 (SSE4.2, POPCNT): quasi tutti i PC dal 2009 circa.
    V2,
    /// x86-64-v3 (AVX2, FMA, BMI): PC dal 2013 circa (Intel Haswell, AMD Zen e successivi).
    Modern,
    /// -march=native: solo per il processore di questo PC.
    Native,
}

/// Variabile d'ambiente con cui il profilo arriva nel contenitore.
pub const ARCH_ENV: &str = "COMPILA_INSTALLA_ARCH";

impl ArchProfile {
    pub const ALL: [ArchProfile; 4] = [
        ArchProfile::Universal,
        ArchProfile::V2,
        ArchProfile::Modern,
        ArchProfile::Native,
    ];

    pub fn key(self) -> &'static str {
        match self {
            ArchProfile::Universal => "universale",
            ArchProfile::V2 => "v2",
            ArchProfile::Modern => "moderni",
            ArchProfile::Native => "nativo",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ArchProfile::Universal => "x86-64 (Universale, consigliato per distribuire)",
            ArchProfile::V2 => "x86-64-v2 (PC dal 2009 circa, SSE4.2)",
            ArchProfile::Modern => "x86-64-v3 (PC moderni dal 2013 circa, AVX2)",
            ArchProfile::Native => "native (Solo questo PC, il più veloce)",
        }
    }

    /// Spiegazione semplice per chi usa l'app: su quali PC parte e quando sceglierlo.
    pub fn description(self) -> &'static str {
        match self {
            ArchProfile::Universal => {
                "Parte su qualsiasi PC a 64 bit, anche molto vecchio. Scegli questo se il \
                 programma lo darai ad altri o non sai su che PC andrà: è la scelta sicura."
            }
            ArchProfile::V2 => {
                "Parte sui PC con Intel Core i3/i5/i7 dal 2009 circa o AMD dal 2011 circa in \
                 poi. Un po' più veloce di Universale. Non parte sui PC molto vecchi (per \
                 esempio Core 2 Duo, Athlon 64, Phenom): lì dà «Istruzione non permessa»."
            }
            ArchProfile::Modern => {
                "Parte sui PC con Intel Core dal 2013 circa (4ª generazione) o AMD Ryzen. \
                 Più veloce nei programmi che fanno molti calcoli (audio, video, grafica). \
                 Attenzione: molti Pentium, Celeron e Atom, anche recenti, non lo reggono."
            }
            ArchProfile::Native => {
                "Usa tutte le istruzioni del processore di questo PC: è il più veloce, ma il \
                 programma può non partire su altri PC, anche simili. Sceglilo solo per i \
                 programmi che userai qui. Sconsigliato per AppImage e pacchetti da condividere."
            }
        }
    }

    pub fn from_key(k: &str) -> ArchProfile {
        Self::ALL
            .into_iter()
            .find(|p| p.key() == k)
            .unwrap_or(ArchProfile::Universal)
    }

    /// Opzione per gcc/clang e target-cpu per Rust; None = opzioni predefinite.
    pub fn flags(self) -> Option<(&'static str, &'static str)> {
        if !cfg!(target_arch = "x86_64") {
            return None;
        }
        match self {
            ArchProfile::Universal => None,
            ArchProfile::V2 => Some(("-march=x86-64-v2", "x86-64-v2")),
            ArchProfile::Modern => Some(("-march=x86-64-v3", "x86-64-v3")),
            ArchProfile::Native => Some(("-march=native", "native")),
        }
    }
}

/// Profilo scelto (nel contenitore arriva con [`ARCH_ENV`]).
pub fn arch_profile() -> ArchProfile {
    let k = std::env::var(ARCH_ENV)
        .ok()
        .or_else(|| crate::config::get_str("architettura"))
        .unwrap_or_default();
    ArchProfile::from_key(&k)
}

pub fn set_arch_profile(p: ArchProfile) {
    crate::config::set_str("architettura", p.key());
}

/// CMake e meson leggono CFLAGS solo alla prima configurazione: se il profilo è cambiato
/// dall'ultima volta, la cartella di compilazione si rifà da capo (con ccache costa poco).
fn apply_arch_profile(sys: BuildSystem, dir: &Path) {
    if !matches!(sys, BuildSystem::CMake | BuildSystem::Meson) {
        return;
    }
    let build = dir.join(BUILD_DIR);
    let marker = build.join(".profilo-arch");
    let want = arch_profile().key();
    let have = std::fs::read_to_string(&marker).unwrap_or_default();
    let configured = is_configured(sys, dir);
    if configured && have.trim() != want && !(have.is_empty() && want == "universale") {
        let _ = std::fs::remove_file(build.join("CMakeCache.txt"));
        let _ = std::fs::remove_dir_all(build.join("CMakeFiles"));
        let _ = std::fs::remove_dir_all(build.join("meson-private"));
        let _ = std::fs::remove_dir_all(build.join("meson-info"));
    }
    if build.is_dir() {
        let _ = std::fs::write(&marker, want);
    }
}

/// Righe per il log: come verrà accelerata la compilazione.
pub fn speedup_notes(sys: BuildSystem) -> Vec<String> {
    let mut v: Vec<String> = jobs_note().into_iter().collect();
    match arch_profile() {
        ArchProfile::Universal => {}
        p if p.flags().is_none() => {}
        ArchProfile::V2 => v.push(
            "  Architettura x86-64-v2: il programma non parte sui PC più vecchi del 2009 circa.".into(),
        ),
        ArchProfile::Modern => v.push(
            "  Architettura x86-64-v3 (PC moderni): il programma non parte sui PC più vecchi del 2013 circa."
                .into(),
        ),
        ArchProfile::Native => v.push(
            "  Architettura native (Solo questo PC): il programma potrebbe non partire su altri PC."
                .into(),
        ),
    }
    if sys != BuildSystem::Cargo && sys != BuildSystem::Python {
        if ccache_enabled() {
            v.push("  ccache attivo: i file già compilati in passato si riusano.".into());
        }
        if let Some(l) = fast_linker() {
            v.push(format!("  Linker veloce: {l}."));
        } else if linker_mode() == LinkerMode::On {
            v.push(
                "  Linker veloce richiesto ma mold e lld non ci sono o il compilatore non li accetta: uso quello normale."
                    .into(),
            );
        }
    }
    v
}

/// ccache attivo? (Impostazione, accesa di default, e programma installato.)
pub fn ccache_enabled() -> bool {
    crate::config::get_bool("ccache", true) && which("ccache").is_some()
}

/// Cartella con i finti gcc/g++/cc di ccache (Debian/Ubuntu, Fedora/openSUSE, Arch).
fn ccache_masquerade() -> Option<PathBuf> {
    [
        "/usr/lib/ccache/bin",
        "/usr/lib/ccache",
        "/usr/lib64/ccache",
    ]
    .iter()
    .map(PathBuf::from)
    .find(|d| d.join("gcc").exists() || d.join("cc").exists())
}

/// Linker veloce scelto (mold, altrimenti lld), se l'opzione è attiva. Nel contenitore
/// l'opzione arriva con la variabile d'ambiente [`FAST_LINKER_ENV`].
pub const FAST_LINKER_ENV: &str = "COMPILA_INSTALLA_LINKER_VELOCE";

/// Nel contenitore la scelta «funzioni facoltative» arriva con questa variabile.
pub const OPTIONAL_ENV: &str = "COMPILA_INSTALLA_FACOLTATIVE";

/// Includere le funzioni facoltative (installando le loro librerie)? Predefinito: sì.
pub fn optional_features() -> bool {
    match std::env::var(OPTIONAL_ENV).as_deref() {
        Ok("1") => true,
        Ok("0") => false,
        _ => crate::config::get_bool("funzioni_facoltative", true),
    }
}

/// Linker veloce: «auto» (predefinito: lo usa se c'è e funziona col compilatore), «si», «no».
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkerMode {
    Auto,
    On,
    Off,
}

impl LinkerMode {
    pub fn key(self) -> &'static str {
        match self {
            LinkerMode::Auto => "auto",
            LinkerMode::On => "si",
            LinkerMode::Off => "no",
        }
    }
    fn from_key(k: &str) -> Option<LinkerMode> {
        match k {
            "auto" => Some(LinkerMode::Auto),
            "si" | "1" => Some(LinkerMode::On),
            "no" | "0" => Some(LinkerMode::Off),
            _ => None,
        }
    }
}

/// Scelta del linker: nel contenitore dalla variabile, altrimenti dalle impostazioni (la vecchia
/// casella «linker_veloce», se c'era, vale come scelta a mano).
pub fn linker_mode() -> LinkerMode {
    if let Some(m) = std::env::var(FAST_LINKER_ENV).ok().and_then(|v| LinkerMode::from_key(&v)) {
        return m;
    }
    if let Some(m) = crate::config::get_str("linker").and_then(|v| LinkerMode::from_key(&v)) {
        return m;
    }
    match crate::config::get_bool_opt("linker_veloce") {
        Some(true) => LinkerMode::On,
        Some(false) => LinkerMode::Off,
        None => LinkerMode::Auto,
    }
}

pub fn set_linker_mode(m: LinkerMode) {
    crate::config::set_str("linker", m.key());
}

/// Va installato mold con gli strumenti? (Automatico o scelto a mano.)
pub fn fast_linker_wanted() -> bool {
    linker_mode() != LinkerMode::Off
}

/// Linker veloce disattivato per questo lavoro perché non ha funzionato col progetto.
static LINKER_FAILED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Il compilatore C sa collegare con questo linker? (gcc vuole almeno la 12 per mold.)
fn links_with(linker: &str) -> bool {
    let dir = std::env::temp_dir().join(format!("ci-linker-{}", std::process::id()));
    if std::fs::create_dir_all(&dir).is_err() {
        return false;
    }
    let src = dir.join("t.c");
    let ok = std::fs::write(&src, "int main(void){return 0;}\n").is_ok()
        && std::process::Command::new("cc")
            .arg(format!("-fuse-ld={linker}"))
            .arg(&src)
            .arg("-o")
            .arg(dir.join("t"))
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
    let _ = std::fs::remove_dir_all(&dir);
    ok
}

pub fn fast_linker() -> Option<&'static str> {
    if linker_mode() == LinkerMode::Off || LINKER_FAILED.load(std::sync::atomic::Ordering::SeqCst) {
        return None;
    }
    // Una prova vera: installato e accettato dal compilatore. Il risultato buono si ricorda;
    // se non c'è si riprova la volta dopo (mold può arrivare con gli strumenti del lavoro).
    static FOUND: std::sync::Mutex<Option<&'static str>> = std::sync::Mutex::new(None);
    if let Some(l) = FOUND.lock().ok().and_then(|f| *f) {
        return Some(l);
    }
    let l = [("mold", "mold"), ("ld.lld", "lld")]
        .into_iter()
        .find(|(prog, name)| which(prog).is_some() && which("cc").is_some() && links_with(name))
        .map(|(_, name)| name);
    if let Ok(mut f) = FOUND.lock() {
        *f = l;
    }
    l
}

/// Inizio della segnalazione del linker veloce che non ha funzionato (la si ripete in fondo).
pub const LINKER_NOTE: &str = "⚠ Linker veloce";

/// Errore del linker veloce, non del progetto. Un simbolo che manca è una libreria che
/// manca (se ne occupa il ciclo delle dipendenze), non un problema del linker.
pub fn linker_failure(line: &str) -> bool {
    let l = line.trim_start_matches(['│', ' ']);
    if l.contains("undefined symbol") || l.contains("undefined reference") {
        return false;
    }
    l.starts_with("mold: ")
        || l.contains("mold: fatal")
        || l.contains("mold: error")
        || l.contains("ld.lld: error")
        || l.contains("collect2: fatal error: cannot find 'ld'")
        || (l.contains("-fuse-ld=") && (l.contains("unrecognized") || l.contains("unknown") || l.contains("invalid")))
}

/// Dopo un errore del linker veloce: lo si toglie per il resto del lavoro. Ritorna la riga
/// che spiega cosa fare, o None se non era attivo.
pub fn give_up_fast_linker() -> Option<String> {
    let l = fast_linker()?;
    LINKER_FAILED.store(true, std::sync::atomic::Ordering::SeqCst);
    Some(format!(
        "{LINKER_NOTE} ({l}) non funziona con questo progetto: ricompilo con il linker normale. \
         Se vuoi evitare il tentativo, metti «Linker veloce» su «Mai» nelle Impostazioni."
    ))
}

/// Generatore già scelto in una configurazione CMake esistente (non si può cambiare).
fn cmake_generator(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dir.join(BUILD_DIR).join("CMakeCache.txt")).ok()?;
    text.lines()
        .find_map(|l| l.strip_prefix("CMAKE_GENERATOR:INTERNAL="))
        .map(str::to_string)
}

/// Aggiunge ai passi (tutti da utente) ccache e linker veloce.
fn with_speedups(steps: Vec<Step>, sys: BuildSystem, dir: &Path) -> Vec<Step> {
    let ccache = ccache_enabled();
    let masq = if ccache { ccache_masquerade() } else { None };
    let linker = fast_linker();
    let arch = arch_profile().flags();
    steps
        .into_iter()
        .map(|mut st| {
            if ccache {
                // Percorsi relativi alla cartella del progetto: una nuova versione estratta in
                // un'altra cartella riusa comunque i file già compilati.
                st = st
                    .env("CCACHE_BASEDIR", &dir.display().to_string())
                    .env("CCACHE_NOHASHDIR", "1");
                // Meson usa ccache da solo; CMake con il «launcher»; gli altri dal PATH.
                if !matches!(
                    sys,
                    BuildSystem::Meson | BuildSystem::CMake | BuildSystem::Cargo
                ) && let Some(m) = &masq
                {
                    st = st.prepend_path(m.clone());
                }
            }
            if let Some((march, cpu)) = arch {
                let add = |var: &str, extra: &str| {
                    let mut f = std::env::var(var).unwrap_or_default();
                    if !f.is_empty() {
                        f.push(' ');
                    }
                    f.push_str(extra);
                    f
                };
                if sys == BuildSystem::Cargo {
                    st = st.env(
                        "RUSTFLAGS",
                        &add("RUSTFLAGS", &format!("-C target-cpu={cpu}")),
                    );
                } else {
                    // Autotools, make e waf: CFLAGS sostituisce il «-O2» predefinito, quindi
                    // lo rimettiamo. CMake e meson aggiungono da sé -O3 (release).
                    let flags = if matches!(sys, BuildSystem::CMake | BuildSystem::Meson) {
                        march.to_string()
                    } else {
                        format!("-O2 {march}")
                    };
                    st = st
                        .env("CFLAGS", &add("CFLAGS", &flags))
                        .env("CXXFLAGS", &add("CXXFLAGS", &flags));
                }
            }
            if let Some(l) = linker
                && !matches!(sys, BuildSystem::Cargo | BuildSystem::Go)
            {
                let mut flags = std::env::var("LDFLAGS").unwrap_or_default();
                if !flags.is_empty() {
                    flags.push(' ');
                }
                flags.push_str(&format!("-fuse-ld={l}"));
                st = st.env("LDFLAGS", &flags);
            }
            st
        })
        .collect()
}

/// Opzioni meson che disattivano i test, se il progetto le offre (meson_options.txt o
/// meson.options): booleane «tests», «build_tests», «enable_tests»… a false, «feature» a disabled.
pub fn meson_no_tests(dir: &Path) -> Vec<String> {
    let text = ["meson_options.txt", "meson.options"]
        .iter()
        .find_map(|f| std::fs::read_to_string(dir.join(f)).ok())
        .unwrap_or_default();
    let mut out = Vec::new();
    for chunk in text.split("option(").skip(1) {
        let body = chunk.split(')').next().unwrap_or("");
        let Some(name) = body.split(['\'', '"']).nth(1) else { continue };
        let n = name.to_lowercase().replace('-', "_");
        if !["tests", "test", "build_tests", "enable_tests", "with_tests", "unit_tests", "testing"].contains(&n.as_str()) {
            continue;
        }
        let compact: String = body.split_whitespace().collect();
        if compact.contains("type:'boolean'") || compact.contains("type:\"boolean\"") {
            out.push(format!("-D{name}=false"));
        } else if compact.contains("type:'feature'") || compact.contains("type:\"feature\"") {
            out.push(format!("-D{name}=disabled"));
        }
    }
    out
}

/// Argomenti di «waf configure». Se il progetto offre --freedesktop (Ardour), lo si
/// attiva: senza, non installa il file .desktop e l'app non compare nel menù.
fn waf_configure_args(dir: &Path) -> Vec<String> {
    let mut a = s(&["./waf", "configure", "--prefix=/usr/local"]);
    if waf_has_freedesktop(dir) {
        a.push("--freedesktop".into());
    }
    a
}

pub fn waf_has_freedesktop(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join("wscript"))
        .map(|t| t.contains("'--freedesktop'") || t.contains("\"--freedesktop\""))
        .unwrap_or(false)
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

/// Passi di configurazione + compilazione (come utente normale).
pub fn build_steps(sys: BuildSystem, dir: &Path) -> Vec<Step> {
    apply_arch_profile(sys, dir);
    let steps = base_build_steps(sys, dir);
    with_speedups(steps, sys, dir)
}

/// Interruttori del progetto che compilano le prove automatiche («option(ENABLE_DEVELOPER_TESTS
/// "Build the unit tests" ON)») e sono accesi di norma: a chi usa il programma non servono.
fn own_test_options(dir: &Path) -> Vec<String> {
    let mut files = vec![dir.join("CMakeLists.txt")];
    let mut dirs = vec![(dir.join("cmake"), 0), (dir.join("cMake"), 0), (dir.join("CMake"), 0)];
    while let Some((d, depth)) = dirs.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() && depth < 2 {
                dirs.push((p, depth + 1));
            } else if p.extension().is_some_and(|x| x == "cmake") {
                files.push(p);
            }
        }
    }
    let mut v: Vec<String> = files.iter().filter_map(|f| std::fs::read_to_string(f).ok()).flat_map(|t| test_options_on(&t)).collect();
    v.sort();
    v.dedup();
    v
}

/// «WITH_INSTALL_PORTABLE», accesa di norma: l'installazione metterebbe tutto in una cartella sola
/// invece che in bin, lib e share (Blender). Le distro la spengono, e così fa l'app: .deb, .rpm e
/// AppImage vogliono le cartelle solite. «PORTABLE» da solo riguarda spesso il processore, e resta.
fn portable_install(text: &str) -> Option<String> {
    crate::prescan::calls(text, "option", true).into_iter().find_map(|a| {
        let name = a.split_whitespace().next()?.to_string();
        let words: Vec<&str> = name.split('_').collect();
        (words.contains(&"PORTABLE") && words.contains(&"INSTALL") && a.trim_end().ends_with("ON")).then_some(name)
    })
}

fn test_options_on(text: &str) -> Vec<String> {
    cmake_options(text)
        .into_iter()
        .filter(|(name, on)| {
            // «…_TESTS», «UNITTESTS»: al singolare può essere una parte del programma.
            let last = name.rsplit('_').next().unwrap_or("");
            *on && (["TESTS", "UNITTESTS", "UNITTEST", "GTESTS", "AUTOTESTS"].contains(&last) || name.ends_with("UNIT_TEST"))
        })
        .map(|(name, _)| name)
        .collect()
}

/// Interruttori delle traduzioni spenti di norma («option(KICAD_BUILD_I18N "Build the translation
/// libraries." OFF)»): le distro li accendono, altrimenti il programma resta in inglese.
fn translation_options_off(text: &str) -> Vec<String> {
    const VERBS: [&str; 7] = ["BUILD", "ENABLE", "WITH", "USE", "INSTALL", "COMPILE", "GENERATE"];
    const WHAT: [&str; 6] = ["I18N", "L10N", "NLS", "TRANSLATIONS", "TRANSLATION", "LOCALIZATION"];
    cmake_options(text)
        .into_iter()
        .filter(|(name, on)| {
            let words: Vec<&str> = name.split('_').collect();
            !on && words.last().is_some_and(|w| WHAT.contains(w))
                && words.iter().any(|w| VERBS.contains(w))
                && !words.iter().any(|w| ["UPDATE", "DOWNLOAD", "FETCH", "TEST", "NO", "WITHOUT", "DISABLE", "SYSTEM"].contains(w))
        })
        .map(|(name, _)| name)
        .collect()
}

/// Gli interruttori dichiarati in un file di CMake, con il valore di partenza: l'ultima parola di
/// «option(NOME "…" ON)», anche su più righe, o la seconda di «set(NOME TRUE CACHE BOOL "…")».
fn cmake_options(text: &str) -> Vec<(String, bool)> {
    // Una parentesi nella descrizione («"… (default ON)"») non chiude la chiamata.
    let plain = |l: &str| {
        let mut quoted = false;
        l.chars()
            .map(|c| {
                quoted ^= c == '"';
                if quoted && matches!(c, '(' | ')') { ' ' } else { c }
            })
            .collect::<String>()
    };
    let code: String = text.lines().filter(|l| !l.trim_start().starts_with('#')).map(plain).collect::<Vec<_>>().join("\n");
    let options = crate::prescan::calls(&code, "option", true).into_iter().map(|a| {
        let value = a.trim_end().rsplit(['"', ' ', '\t', '\n']).next().unwrap_or("").to_string();
        (a, value)
    });
    let cached = crate::prescan::calls(&code, "set", true).into_iter().filter_map(|a| {
        let w: Vec<String> = a.split_whitespace().take(4).map(str::to_string).collect();
        (w.len() == 4 && w[2] == "CACHE" && w[3] == "BOOL").then(|| (a, w[1].clone()))
    });
    options
        .chain(cached)
        .filter_map(|(body, value)| {
            let name = body.trim_start().split([' ', '\t', '\n', '"']).next()?.to_string();
            let known = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
            // Senza valore l'opzione è spenta.
            known.then(|| (name, ["ON", "TRUE", "YES", "1"].contains(&value.as_str())))
        })
        .collect()
}

fn base_build_steps(sys: BuildSystem, dir: &Path) -> Vec<Step> {
    let j = jobs();
    let d = Some(dir.to_path_buf());
    let user =
        |title: &str, prog: &str, args: Vec<String>| Step::user(title, prog, args, d.clone());
    match sys {
        BuildSystem::Cargo => {
            let mut a = s(&["build", "--release", "-j", &j]);
            if dir.join("Cargo.lock").exists() {
                a.push("--locked".into());
            }
            vec![user("Compilazione (cargo)", "cargo", a)]
        }
        BuildSystem::Meson => {
            let mut setup = s(&[
                "setup",
                BUILD_DIR,
                "--prefix=/usr/local",
                "--buildtype=release",
            ]);
            // Configurazione già valida: si aggiorna e si tiene tutto il compilato
            // (--wipe ricompilerebbe da zero). Una non valida la toglie il ciclo automatico.
            if dir
                .join(BUILD_DIR)
                .join("meson-private/coredata.dat")
                .exists()
            {
                setup.push("--reconfigure".into());
            }
            // Per chi usa il programma i test non servono: spesso chiedono strumenti in più
            // (cram, valgrind, framework di test…) che bloccano la configurazione.
            setup.extend(meson_no_tests(dir));
            vec![
                user("Configurazione (meson)", "meson", setup),
                user(
                    "Compilazione (meson)",
                    "meson",
                    s(&["compile", "-C", BUILD_DIR, "-j", &j]),
                ),
            ]
        }
        BuildSystem::CMake => {
            let mut conf = s(&[
                "-S",
                ".",
                "-B",
                BUILD_DIR,
                "-DCMAKE_BUILD_TYPE=Release",
                "-DCMAKE_INSTALL_PREFIX=/usr/local",
                // Test non compilati (variabile standard di CTest): servono solo agli sviluppatori.
                "-DBUILD_TESTING=OFF",
            ]);
            // Molti progetti hanno un interruttore proprio, a volte acceso di norma (FreeCAD).
            conf.extend(own_test_options(dir).into_iter().map(|o| format!("-D{o}=OFF")));
            conf.extend(std::fs::read_to_string(dir.join("CMakeLists.txt")).ok().and_then(|t| portable_install(&t)).map(|o| format!("-D{o}=OFF")));
            conf.extend(std::fs::read_to_string(dir.join("CMakeLists.txt")).ok().iter().flat_map(|t| translation_options_off(t)).map(|o| format!("-D{o}=ON")));
            // Da Qt 6.10 le parti private (Qt6::GuiPrivate…) vanno chieste a parte: i progetti
            // scritti prima non lo fanno.
            if uses_qt_private(dir) {
                conf.push("-DQT_FIND_PRIVATE_MODULES=ON".into());
            }
            // Ninja se c'è, ma solo per una configurazione nuova: CMake non cambia generatore.
            if cmake_generator(dir).is_none() && !NO_NINJA.load(std::sync::atomic::Ordering::SeqCst) && which("ninja").is_some() && !cmake_calls_make(dir) {
                conf.extend(s(&["-G", "Ninja"]));
            }
            if ccache_enabled() {
                conf.extend(s(&[
                    "-DCMAKE_C_COMPILER_LAUNCHER=ccache",
                    "-DCMAKE_CXX_COMPILER_LAUNCHER=ccache",
                ]));
            }
            vec![
                user("Configurazione (cmake)", "cmake", conf),
                user(
                    "Compilazione (cmake)",
                    "cmake",
                    vec!["--build".into(), BUILD_DIR.into(), "-j".into(), j],
                ),
            ]
        }
        BuildSystem::Waf => vec![
            user("Configurazione (waf)", "python3", waf_configure_args(dir)),
            user(
                "Compilazione (waf)",
                "python3",
                vec!["./waf".into(), "build".into(), format!("-j{j}")],
            ),
        ],
        BuildSystem::Autotools => vec![
            user(
                "Configurazione (./configure)",
                &interpreter(dir, "configure"),
                s(&["./configure", "--prefix=/usr/local"]),
            ),
            user("Compilazione (make)", "make", vec![format!("-j{j}")]),
        ],
        BuildSystem::Autogen => {
            let generator = if dir.join("autogen.sh").exists() {
                user(
                    "Generazione di configure (autogen.sh)",
                    &interpreter(dir, "autogen.sh"),
                    s(&["./autogen.sh"]),
                )
                .env("NOCONFIGURE", "1")
            } else if let Some(script) = bootstrap_script(dir) {
                user(
                    "Generazione di configure (script del progetto)",
                    "sh",
                    vec!["-c".into(), BOOTSTRAP.into(), interpreter(dir, script), script.into(), version_from_dir(dir)],
                )
                .env("NOCONFIGURE", "1")
            } else {
                user(
                    "Generazione di configure (autoreconf)",
                    "autoreconf",
                    s(&["-fi"]),
                )
            };
            vec![
                generator,
                user(
                    "Configurazione (./configure)",
                    &interpreter(dir, "configure"),
                    s(&["./configure", "--prefix=/usr/local"]),
                ),
                user("Compilazione (make)", "make", vec![format!("-j{j}")]),
            ]
        }
        BuildSystem::Makefile => vec![user(
            "Compilazione (make)",
            "make",
            [vec![format!("-j{j}"), "PREFIX=/usr/local".into()], gnustep_args(dir), make_shell(dir), release_target(dir)].concat(),
        )],
        // pip prepara il programma con le sue dipendenze Python in una cartella privata;
        // il pacchetto la installa in /usr/local/lib/<nome>/python con i comandi in /usr/local/bin.
        BuildSystem::Python => [vec![user(
            "Compilazione (pip)",
            "sh",
            vec![
                "-c".into(),
                // pip della distro può essere vecchio o avere difetti (Ubuntu 22.04: pip 22 con
                // l'isolamento rotto). Si usa un pip aggiornato in un ambiente privato; se non
                // si può (niente rete o python3-venv), quello della distro.
                format!(
                    "P=python3; V=$(mktemp -d)/pyenv; trap 'rm -rf \"${{V%/pyenv}}\"' EXIT; \
                     if [ -n \"$CI_PY_SENZA_RICERCA\" ]; then \
                        L=$(for i in */__init__.py; do d=${{i%%/*}}; case $d in '*'|test|tests|doc|docs|example|examples|build|debian) ;; *) printf '%s, %s.*, ' $d $d;; esac; done); \
                        if [ -n \"$L\" ]; then printf '[options]\\npackages = find_namespace:\\npy_modules =\\n[options.packages.find]\\ninclude = %s\\n[options.package_data]\\n* = *\\n' \"${{L%, }}\"; \
                        else printf '[options]\\npackages =\\npy_modules =\\n'; fi > _build-ci/setuptools.cfg; \
                        export DIST_EXTRA_CONFIG=\"$PWD/_build-ci/setuptools.cfg\"; fi; \
                     if python3 -m venv --clear ${{CI_PIP_SISTEMA:+--system-site-packages}} $V >/dev/null 2>&1 && \
                        $V/bin/python -m pip install -q -U pip --disable-pip-version-check >/dev/null 2>&1; \
                     then P=$V/bin/python; fi; \
                     echo \"Uso $($P -m pip --version 2>/dev/null | cut -d' ' -f1-2)\"; \
                     if [ -n \"$CI_PY_PREPARA\" ]; then python3 setup.py build || exit 1; fi; \
                     D=.; W=$PWD/_build-ci/ruota; C=$PWD/_build-ci/vincoli.txt; rm -rf \"$W\" \"$C\"; \
                     if $P -m pip wheel --no-deps -w \"$W\" ${{CI_PIP_SISTEMA:+--no-build-isolation}} --disable-pip-version-check --no-input .; then \
                        D=$(echo \"$W\"/*.whl); \
                        if [ -n \"$CI_PY_VERSIONI$CI_PY_TOGLI\" ]; then python3 -c \"$CI_PY_RICHIESTE\" \"$D\"; fi; \
                        python3 -c \"$CI_PY_EPOCA\" \"$D\" \"$C\" 2>/dev/null; else exit 1; fi; \
                     installa() {{ rm -rf {PY} && $P -m pip install --target {PY} --no-compile \
                     ${{CI_PIP_SISTEMA:+--no-build-isolation}} \
                     --disable-pip-version-check --no-warn-script-location --no-input \"$@\" \"$D\"; }}; \
                     R=$PWD/_build-ci/requisiti.txt; rm -f \"$R\" \"$R.minimi\"; \
                     python3 -c \"$CI_PY_REQUISITI\" \"$D\" \"$R\" 2>/dev/null; \
                     if [ -s \"$R\" ]; then echo 'Librerie da requirements.txt (setup.py non le dichiara)'; \
                        [ -s \"$R.minimi\" ] || cp \"$R\" \"$R.minimi\"; \
                        installa --only-binary :all: -r \"$R\" || installa --prefer-binary -r \"$R.minimi\" || installa -r \"$R\"; \
                        [ $? = 0 ] && exit 0; fi; \
                     if [ -s \"$C\" ]; then installa -c \"$C\" && exit 0; \
                        echo 'Con le versioni dell epoca del progetto non riesce: uso le più recenti'; fi; \
                     installa",
                    PY = PYTHON_BUILD
                ),
            ],
        )
        .env("CI_PY_EPOCA", PERIOD_LIMITS)
        .env("CI_PY_RICHIESTE", LOOSEN_PINS)
        .env("CI_PY_REQUISITI", REQUIREMENTS)
        .envs(git_version_env(dir))], qt_forms_step(dir).map(|(t, p, a)| user(t, p, a)).into_iter().collect()].concat(),
        BuildSystem::QMake => {
            let (qt, other) = if qmake_qt(dir) == 6 { (6, 5) } else { (5, 6) };
            let pro = qmake_project(dir).unwrap_or_else(|| dir.to_path_buf());
            let pro = pro.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            vec![
                // Compilazione fuori dai sorgenti non sempre prevista dai .pro: si fa dentro.
                user(
                    "Configurazione (qmake)",
                    "sh",
                    vec![
                        "-c".into(),
                        format!(
                            "for q in $(command -v qmake{qt}) /usr/lib/qt{qt}/bin/qmake $(command -v qmake-qt{qt}) \
                                      $(command -v qmake{other}) /usr/lib/qt{other}/bin/qmake $(command -v qmake); do \
                               [ -x \"$q\" ] || continue; \
                               echo \"Uso $q (Qt $($q -query QT_VERSION))\"; \
                               exec \"$q\" \"$1\" PREFIX=/usr/local CONFIG+=release CONFIG-=debug \
                                 QMAKE_CFLAGS+=\"$CFLAGS\" QMAKE_CXXFLAGS+=\"$CXXFLAGS\" QMAKE_LFLAGS+=\"$LDFLAGS\"; \
                             done; echo 'qmake: command not found' >&2; exit 127"
                        ),
                        "qmake".into(),
                        pro,
                    ],
                )
                // I .pro chiamano per nome lrelease, moc…: quelli della stessa versione di Qt
                // (QT_SELECT per qtchooser).
                .env("QT_SELECT", &qt.to_string())
                .prepend_path(PathBuf::from(format!("/usr/lib/qt{qt}/bin"))),
                user("Compilazione (make)", "make", vec![format!("-j{j}")])
                    .env("QT_SELECT", &qt.to_string())
                    .prepend_path(PathBuf::from(format!("/usr/lib/qt{qt}/bin"))),
            ]
        }
        BuildSystem::Go => {
            let mut a = s(&["build", "-trimpath", GO_LDFLAGS, "-p", &j, "-o", &format!("{GO_BUILD}/")]);
            a.extend(go_programs(dir));
            let _ = std::fs::create_dir_all(dir.join(GO_BUILD));
            vec![
                user("Compilazione (go)", "go", a)
                    // Se il progetto chiede un Go più recente di quello installato, go lo
                    // scarica da sé (dal servizio ufficiale, con impronta verificata).
                    .env("GOTOOLCHAIN", "auto")
                    .env("GOFLAGS", "-buildvcs=false"),
            ]
        }
        BuildSystem::Unknown => vec![],
    }
}

/// «make» da solo in certi progetti compila la versione per gli sviluppatori (lenta, con i
/// controlli della memoria) e quella per tutti si fa con «make release». Si usa solo se il
/// bersaglio compila davvero: altrove «release» prepara un archivio o lo pubblica.
fn release_target(dir: &Path) -> Vec<String> {
    let text = ["GNUmakefile", "makefile", "Makefile"].iter().find_map(|f| std::fs::read_to_string(dir.join(f)).ok()).unwrap_or_default();
    let mut lines = text.lines().skip_while(|l| l.split(':').next().is_none_or(|t| t.trim() != "release") || l.contains(":="));
    let Some(head) = lines.next() else { return vec![] };
    let body: Vec<&str> = lines.take_while(|l| l.starts_with('\t') || l.trim().is_empty()).collect();
    let all = format!("{head}\n{}", body.join("\n")).to_lowercase();
    let builds = ["=release", "debug=0", "debug=no", "ndebug", "-o2", "-o3"].iter().any(|w| all.contains(w));
    let publishes = ["git ", "tar ", "zip", "curl", "gh ", "scp", "rsync", "upload", "dpkg", "docker", "goreleaser", "version"].iter().any(|w| all.contains(w));
    if builds && !publishes { vec!["release".into()] } else { vec![] }
}

/// Il progetto CMake usa parti private di Qt («Qt6::GuiPrivate», «Qt${QT_VERSION_MAJOR}::CorePrivate»)?
fn uses_qt_private(dir: &Path) -> bool {
    cmake_line(dir, &|l| l.split_whitespace().any(|w| w.contains("Qt") && w.contains("::") && w.trim_end_matches(')').ends_with("Private")))
}

/// Finestre disegnate con Qt Designer («about.ui», «icone.qrc») che il progetto Python trasforma
/// in moduli solo durante il suo rilascio: nei sorgenti mancano, e il programma si fermerebbe
/// con «No module named …». Si generano nella cartella installata da pip, se non ci sono già.
const QT_FORMS: &str = r#"
import os, re, shutil, subprocess, sys
T = sys.argv[1]
env = dict(os.environ, PYTHONPATH=os.path.abspath(T))
def command(ui, src, out):
    here = ['--from-imports'] if ui else []
    lib = os.path.join(T, 'PySide6/Qt/libexec', 'uic' if ui else 'rcc')
    if os.path.exists(lib):
        return [lib, '-g', 'python', *here, src, '-o', out]
    for n in ('6', '5'):
        if n == '6' and not ui: continue
        if subprocess.call([sys.executable, '-c', f'import PyQt{n}.uic'], env=env, stderr=subprocess.DEVNULL) == 0:
            return [sys.executable, '-m', f'PyQt{n}.uic.pyuic' if ui else 'PyQt5.pyrcc_main', *(here if n == '5' else []), src, '-o', out]
    for n in ('6', '2'):
        tool = shutil.which(f'pyside{n}-' + ('uic' if ui else 'rcc'))
        if tool: return [tool, *here, src, '-o', out]
def walk():
    for r, dirs, files in os.walk('.'):
        dirs[:] = [d for d in dirs if not d.startswith(('.', '_')) and d not in ('build', 'dist', 'tests')]
        yield r, r.split('/')[1:], sorted(files)
# I moduli che il programma importa, con il loro percorso: dicono nome e posto del file da
# generare («from ..views.Preferences_ui import» per views/forms/Preferences.ui).
wanted = {}
for r, parts, files in walk():
    for f in files:
        if not f.endswith('.py'): continue
        for m in re.finditer(r'^[ \t]*(?:from[ \t]+(\.*)([\w.]*)[ \t]+import[ \t]+\(?([\w, \t]*)|import[ \t]+([\w.]+))', open(os.path.join(r, f), errors='replace').read(), re.M):
            dots, mod, names, plain = m.groups()
            mod = [x for x in (mod or plain or '').split('.') if x]
            if dots and len(dots) - 1 > len(parts): continue
            base = parts[:len(parts) - len(dots) + 1] if dots else []
            for path in [base + mod] + [base + mod + [n.split()[0]] for n in (names or '').split(',') if n.split()]:
                if path: wanted.setdefault(path[-1], path)
for r, parts, files in walk():
    pkg = next((p for p in (os.path.join(T, *parts[i:]) for i in range(len(parts))) if os.path.isdir(p)), None)
    for f in files:
        stem, ext = os.path.splitext(f)
        if ext not in ('.ui', '.qrc'): continue
        out = pkg and os.path.join(pkg, stem + ('_rc' if ext == '.qrc' else '') + '.py')
        kinds = (stem + '_ui', 'ui_' + stem, 'Ui_' + stem, stem) if ext == '.ui' else (stem + '_rc', 'rc_' + stem)
        path = next((wanted[n] for n in kinds if n in wanted), None)
        if path:
            i = next((i for i in range(len(path) - 1) if os.path.isdir(os.path.join(T, path[i]))), None)
            if i is not None: out = os.path.join(T, *path[i:]) + '.py'
        src = os.path.join(r, f)
        if not out or os.path.exists(out) or ext == '.ui' and '<ui version=' not in open(src, errors='replace').read(400): continue
        cmd = command(ext == '.ui', src, out)
        if not cmd: continue
        print('Genero', out)
        os.makedirs(os.path.dirname(out), exist_ok=True)
        if subprocess.call(cmd, env=env) != 0 and os.path.exists(out): os.remove(out)
"#;

/// Il passo che genera le finestre, se il progetto ne ha (titolo, programma, argomenti).
fn qt_forms_step(dir: &Path) -> Option<(&'static str, &'static str, Vec<String>)> {
    let has = crate::package::list_files(dir).iter().any(|f| {
        f.extension().is_some_and(|e| e == "ui")
            && !f.starts_with(BUILD_DIR)
            && !f.starts_with("_pkg-ci")
            && std::fs::read(dir.join(f)).is_ok_and(|b| String::from_utf8_lossy(&b[..b.len().min(400)]).contains("<ui version="))
    });
    has.then(|| ("Generazione delle finestre Qt", "python3", vec!["-c".into(), QT_FORMS.into(), PYTHON_BUILD.into()]))
}

/// Progetto CMake che durante l'installazione chiama make da sé
/// («install(CODE "execute_process(COMMAND make man)")»): serve make, dalla cartella di compilazione.
pub fn cmake_calls_make(dir: &Path) -> bool {
    cmake_line(dir, &|l| {
        let l = l.to_lowercase();
        !l.trim_start().starts_with('#') && l.contains("install") && l.contains("code") && l.contains("execute_process") && l.contains("command make ")
    })
}

/// Una riga dei file di CMake del progetto risponde alla condizione?
fn cmake_line(dir: &Path, wanted: &dyn Fn(&str) -> bool) -> bool {
    fn walk(d: &Path, depth: usize, wanted: &dyn Fn(&str) -> bool) -> bool {
        let Ok(rd) = std::fs::read_dir(d) else { return false };
        rd.flatten().any(|e| {
            let n = e.file_name().to_string_lossy().to_string();
            let p = e.path();
            if n == "CMakeLists.txt" || n.ends_with(".cmake") {
                std::fs::read_to_string(&p).is_ok_and(|t| t.lines().any(wanted))
            } else {
                depth > 0 && !n.starts_with(['.', '_']) && e.file_type().is_ok_and(|t| t.is_dir()) && walk(&p, depth - 1, wanted)
            }
        })
    }
    walk(dir, 5, wanted)
}

/// La configurazione è già stata fatta (per esempio prima di uno spegnimento)?
pub fn is_configured(sys: BuildSystem, dir: &Path) -> bool {
    match sys {
        BuildSystem::Meson => dir
            .join(BUILD_DIR)
            .join("meson-private/coredata.dat")
            .exists(),
        BuildSystem::CMake => dir.join(BUILD_DIR).join("CMakeCache.txt").exists(),
        BuildSystem::Waf => dir.join("build/c4che/_cache.py").exists(),
        BuildSystem::QMake => dir.join("Makefile").exists(),
        BuildSystem::Autotools | BuildSystem::Autogen => {
            dir.join("config.status").exists() && dir.join("Makefile").exists()
        }
        _ => false,
    }
}

/// Passi per riprendere una compilazione interrotta: se la configurazione c'è già si salta,
/// e la compilazione riparte da dove era arrivata (make, ninja e waf rifanno solo il resto).
pub fn resume_steps(sys: BuildSystem, dir: &Path) -> Vec<Step> {
    let steps = build_steps(sys, dir);
    if !is_configured(sys, dir) {
        return steps;
    }
    steps
        .into_iter()
        .filter(|s| !(s.title.starts_with("Configurazione") || s.title.starts_with("Generazione")))
        .collect()
}

/// Comando che installa i file nel sistema (da eseguire come root).
pub fn install_command(sys: BuildSystem, dir: &Path) -> Result<Vec<String>, String> {
    Ok(match sys {
        BuildSystem::Cargo => {
            // Gli eseguibili si conoscono solo dopo la compilazione: lo script li cerca da sé.
            // (Uno script su file evita i problemi di virgolette con checkinstall.)
            let script = dir.join(".compila-installa-cargo.sh");
            std::fs::write(&script, CARGO_INSTALL_SCRIPT)
                .map_err(|e| format!("non posso scrivere {}: {e}", script.display()))?;
            vec!["sh".into(), script.display().to_string()]
        }
        BuildSystem::Meson => s(&["meson", "install", "-C", BUILD_DIR, "--no-rebuild"]),
        BuildSystem::CMake => s(&["cmake", "--install", BUILD_DIR]),
        BuildSystem::Waf => s(&["python3", "./waf", "install"]),
        BuildSystem::Autotools | BuildSystem::Autogen => s(&["make", "install"]),
        BuildSystem::Makefile => s(&["make", "install", "PREFIX=/usr/local"]),
        // INSTALL_ROOT vuoto: qmake installa nei percorsi scritti nel progetto.
        BuildSystem::QMake => s(&["make", "install"]),
        BuildSystem::Go => s(&[
            "sh",
            "-c",
            "for f in _build-ci/bin/*; do install -Dm755 \"$f\" \"/usr/local/bin/$(basename \"$f\")\"; done",
        ]),
        BuildSystem::Python | BuildSystem::Unknown => {
            return Err("nessun comando di installazione di sistema".into());
        }
    })
}

const CARGO_INSTALL_SCRIPT: &str = r#"#!/bin/sh
set -e
n=0
for f in target/release/*; do
  [ -f "$f" ] && [ -x "$f" ] || continue
  case "$f" in *.so|*.d|*.rlib|*.a) continue ;; esac
  install -Dm755 "$f" "/usr/local/bin/$(basename "$f")"
  echo "installato /usr/local/bin/$(basename "$f")"
  n=$((n+1))
done
[ "$n" -gt 0 ] || { echo "nessun eseguibile in target/release" >&2; exit 1; }
"#;

/// Indovina nome e versione dal Cargo.toml, da git o dal nome della cartella.
pub fn guess_name_version(dir: &Path, sys: BuildSystem) -> (String, String) {
    let folder = dir
        .file_name()
        .map(|f| f.to_string_lossy().to_string())
        .unwrap_or_else(|| "programma".into());
    // Un archivio che contiene solo «git/» o «src/»: il nome è quello della cartella sopra.
    const GENERIC: [&str; 10] = ["git", "src", "source", "sources", "code", "trunk", "master", "main", "release", "project"];
    let folder = match dir.parent().and_then(|p| p.file_name()) {
        Some(up) if GENERIC.contains(&folder.to_lowercase().as_str()) || from_commit(&folder, &up.to_string_lossy()) => up.to_string_lossy().trim_end_matches(".orig").replacen('_', "-", 1),
        _ => folder,
    };
    let (mut name, mut version) = split_name_version(&folder);

    if sys == BuildSystem::Cargo
        && let Ok(text) = std::fs::read_to_string(dir.join("Cargo.toml"))
        && let Ok(doc) = text.parse::<toml::Table>()
        && let Some(p) = doc.get("package")
    {
        if let Some(n) = p.get("name").and_then(|v| v.as_str()) {
            name = n.to_string();
        }
        if let Some(v) = p.get("version").and_then(|v| v.as_str()) {
            version = Some(v.to_string());
        }
    }
    // Nome scritto nel progetto (meson, CMake, debian/control…) al posto di quello della
    // cartella, che negli archivi di GitHub ha il ramo o il tag («timeshift-master.mint27»).
    if sys != BuildSystem::Cargo
        && let Some(n) = declared_names(dir).into_iter().next()
    {
        name = desktop_program(dir, &n).unwrap_or(n);
    }
    // Il numero nel nome della cartella è quello di chi l'ha chiamata così.
    let named = version.is_some() && sys != BuildSystem::Cargo;
    if version.is_none() {
        version = declared_version(dir);
    }
    if !named
        && dir.join(".git").exists()
        && let Some(v) = crate::gitversion::version(dir, version.as_deref())
    {
        version = Some(v);
    }
    let version = version.map(|v| crate::gitversion::prerelease(&v));
    (
        sanitize_pkgname(&name),
        sanitize_version(&version.unwrap_or_else(|| "1.0".into())),
    )
}

/// Versione da «git describe»: «v1.2-3-gabc» → «1.2+3+gabc»; i tag possono avere un nome davanti
/// («release-5.8.0», «krita/6.0.5»); senza tag resta l'identificativo del commit.
pub(crate) fn git_version(d: &str) -> Option<String> {
    let commit = d.len() >= 7 && d.chars().all(|c| c.is_ascii_hexdigit());
    // «final-4_4_1», «REL_18_1»: i numeri separati da «_».
    let under = d.find(|c: char| c.is_ascii_digit()).and_then(|i| {
        let v = d[i..].split(['-', '+']).next()?;
        let good = i > 0 && v.contains('_') && v.split('_').all(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
        good.then(|| format!("{}{}{}", &d[..i], v.replace('_', "."), &d[i + v.len()..]))
    });
    let d = under.as_deref().unwrap_or(d);
    let number = d.find(|c: char| c.is_ascii_digit()).filter(|i| {
        d[..*i].chars().all(|c| c.is_ascii_alphabetic() || "-_/".contains(c)) && d[*i..].split(['-', '+']).next().is_some_and(|v| *i == 0 || v.contains('.'))
    });
    match number {
        Some(i) if !commit => Some(d[i..].replace('-', "+")),
        _ => (!d.is_empty()).then(|| format!("0.0+git{d}")),
    }
}

#[cfg(test)]
mod tests_prove_del_progetto {
    #[test]
    fn installazione_portatile_spenta() {
        let t = "if(UNIX)\n  option(WITH_INSTALL_PORTABLE \"\\\nInstall into CMAKE_INSTALL_PREFIX \\\n(otherwise use a system directory layout)\"\n    ON\n  )\nendif()\n";
        assert_eq!(super::portable_install(t).as_deref(), Some("WITH_INSTALL_PORTABLE"));
        assert_eq!(super::portable_install("option(PORTABLE \"build a portable binary\" ON)\n"), None);
        assert_eq!(super::portable_install("option(INSTALL_PORTABLE \"x\" OFF)\n"), None);
    }

    #[test]
    fn interruttori_accesi() {
        let t = "    option(ENABLE_DEVELOPER_TESTS \"Build the FreeCAD unit tests suit\" ON)\n\
                 option(BUILD_TEST \"Build the FreeCAD test module\" ON)\nOPTION (WITH_UNIT_TESTS \"x (y\" ON )\n\
                 option(WITH_GTESTS \"Enable GTest unit testing\" OFF)\noption(KEEP_TESTS \"\\\n# option(NO_TESTS \"\" ON)\n";
        assert_eq!(super::test_options_on(t), ["ENABLE_DEVELOPER_TESTS", "WITH_UNIT_TESTS"]);
        let t = "option( KICAD_BUILD_QA_TESTS\n    \"Build unit tests (default ON)\"\n    ON )\noption( ALTRE_TESTS\n \"x (default ON)\" OFF )\nset (ENABLE_TESTS TRUE CACHE BOOL \"Build unit tests?\")\nset(MY_TESTS TRUE)\n# option(VECCHIE_TESTS \"\" ON)\n";
        assert_eq!(super::test_options_on(t), ["KICAD_BUILD_QA_TESTS", "ENABLE_TESTS"]);
    }

    #[test]
    fn traduzioni_spente_di_norma() {
        let t = "option( KICAD_BUILD_I18N\n \"Build the translation libraries.\"\n OFF )\noption( KICAD_I18N_UNIX_STRICT_PATH \"x (default OFF)\" OFF )\n\
                 option(ENABLE_NLS \"x\" ON)\noption(UPDATE_TRANSLATIONS \"x\")\noption(WITH_TRANSLATIONS \"x\")\noption(BUILD_WITHOUT_NLS \"\" OFF)\n";
        assert_eq!(super::translation_options_off(t), ["KICAD_BUILD_I18N", "WITH_TRANSLATIONS"]);
    }
}

#[cfg(test)]
mod tests_versione_git {
    #[test]
    fn versione_dai_tag() {
        let v = |d: &str| super::git_version(d).unwrap();
        assert_eq!(v("v1.2-3-gabcdef0"), "1.2+3+gabcdef0");
        assert_eq!(v("release-5.8.0"), "5.8.0");
        assert_eq!(v("krita/6.0.5"), "6.0.5");
        assert_eq!(v("26.3"), "26.3");
        assert_eq!(v("final-4_4_1"), "4.4.1");
        assert_eq!(v("REL_18_1-2-gabc"), "18.1+2+gabc");
        assert_eq!(v("a1b2c3d"), "0.0+gita1b2c3d");
        assert_eq!(v("1234567"), "0.0+git1234567");
        assert_eq!(v("weekly-2"), "0.0+gitweekly-2");
        assert_eq!(super::git_version(""), None);
    }
}

/// Il nome dichiarato è quello di una libreria del progetto (pyproject «aeidon» in Gaupol): il
/// programma è quello che l'unico file .desktop avvia, se il progetto ha una cartella o uno script
/// con quel nome e nessuno script con quello dichiarato.
fn desktop_program(dir: &Path, declared: &str) -> Option<String> {
    let mut programs: Vec<String> = Vec::new();
    for sub in ["", "data"] {
        for e in std::fs::read_dir(dir.join(sub)).into_iter().flatten().flatten() {
            let f = e.file_name().to_string_lossy().into_owned();
            if !(f.ends_with(".desktop") || f.ends_with(".desktop.in")) {
                continue;
            }
            let text = std::fs::read_to_string(e.path()).unwrap_or_default();
            let exec = text.lines().find_map(|l| l.strip_prefix("Exec="))?.split_whitespace().next()?;
            let program = exec.rsplit('/').next()?.to_lowercase();
            if !programs.contains(&program) {
                programs.push(program);
            }
        }
    }
    let [program] = programs.as_slice() else { return None };
    let has = |n: &str| ["", ".py", ".in"].iter().any(|x| dir.join("bin").join(format!("{n}{x}")).is_file());
    let sane = program.len() >= 2 && program.chars().all(|c| c.is_ascii_alphanumeric() || "-_.+".contains(c));
    (sane && program != declared && dir.join(declared).is_dir() && !has(declared) && (has(program) || dir.join(program).is_dir())).then(|| program.clone())
}

/// Cartella «autore-programma-1a2b3c4» degli archivi che GitHub fa da un commit, dentro la cartella
/// dell'archivio, che ha nome e versione veri («smplayer_25.6.0»).
fn from_commit(folder: &str, up: &str) -> bool {
    let hash = folder.rsplit_once('-').is_some_and(|(_, h)| (7..=40).contains(&h.len()) && h.chars().all(|c| c.is_ascii_hexdigit()));
    let (name, version) = split_name_version(&up.trim_end_matches(".orig").replacen('_', "-", 1));
    hash && version.is_some() && name.len() > 1 && folder.to_lowercase().contains(&name.to_lowercase())
}

/// Nomi che il progetto dà a se stesso nei suoi file, dal più affidabile: Source di
/// debian/control, project() di meson e CMake, AC_INIT di configure.ac, name di Cargo e
/// pyproject. Minuscoli, solo nomi plausibili.
pub fn declared_names(dir: &Path) -> Vec<String> {
    let read = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap_or_default();
    let mut out: Vec<String> = Vec::new();
    let mut add = |n: &str| {
        let n = n.trim().trim_matches(|c| c == '"' || c == '\'' || c == '[' || c == ']' || c == '(' || c == ')').trim().to_lowercase();
        if n.len() >= 2
            && n.len() <= 64
            && n.chars().all(|c| c.is_ascii_alphanumeric() || "-_.+".contains(c))
            && !n.starts_with('$')
            && !out.contains(&n)
        {
            out.push(n);
        }
    };
    if let Some(v) = read("debian/control").lines().find_map(|l| l.strip_prefix("Source:")) {
        add(v);
    }
    // meson: «project('timeshift', 'vala', 'c', …)»
    let meson = read("meson.build");
    if let Some(i) = meson.find("project(") {
        let rest = &meson[i + 8..];
        if let Some(n) = rest.trim_start().strip_prefix(['\'', '"']).and_then(|r| r.split(['\'', '"']).next()) {
            add(n);
        }
    }
    // CMake: «project(Okular VERSION …)», «project (foo)»
    let cmake = read("CMakeLists.txt");
    for l in cmake.lines() {
        let t = l.trim_start().to_ascii_lowercase();
        if let Some(r) = t.strip_prefix("project").map(str::trim_start)
            && let Some(r) = r.strip_prefix('(')
        {
            let orig = &l.trim_start()[l.trim_start().len() - r.len()..];
            if let Some(w) = orig.split(|c: char| c.is_whitespace() || c == ')').find(|w| !w.is_empty()) {
                add(w);
            }
            break;
        }
    }
    // AC_INIT([nome], [versione], …)
    let ac = read("configure.ac") + &read("configure.in");
    if let Some(i) = ac.find("AC_INIT(")
        && let Some(w) = ac[i + 8..].split(',').next()
    {
        add(w);
    }
    // qmake: «TARGET = programma»; Go: ultima parte del modulo («github.com/x/programma/v2»).
    if let Some(p) = qmake_project(dir) {
        let t = std::fs::read_to_string(&p).unwrap_or_default();
        if let Some(v) = t.lines().find_map(|l| {
            l.trim().strip_prefix("TARGET").map(str::trim_start).and_then(|r| r.strip_prefix('='))
        }) {
            add(v);
        }
        if let Some(n) = p.file_stem() {
            add(&n.to_string_lossy());
        }
    }
    if let Some(m) = read("go.mod").lines().find_map(|l| l.strip_prefix("module ")) {
        let parts: Vec<&str> = m.trim().split('/').collect();
        let is_ver = |p: &str| p.len() > 1 && p.starts_with('v') && p[1..].chars().all(|c| c.is_ascii_digit());
        if let Some(n) = parts.iter().rev().find(|p| !is_ver(p)) {
            add(n);
        }
    }
    for f in ["Cargo.toml", "pyproject.toml"] {
        if let Ok(doc) = read(f).parse::<toml::Table>() {
            for sec in ["package", "project"] {
                if let Some(n) = doc.get(sec).and_then(|p| p.get("name")).and_then(|v| v.as_str()) {
                    add(n);
                }
            }
        }
    }
    out
}

/// Versione scritta dal progetto nei suoi file: pyproject/setup.cfg, meson.build, CMakeLists,
/// configure.ac, o `__version__` nei moduli Python (versioni «dinamiche»).
fn declared_version(dir: &Path) -> Option<String> {
    let read = |f: &str| std::fs::read_to_string(dir.join(f)).ok();
    let plausible = |v: &str| {
        let v = v.trim().trim_matches(|c| c == '"' || c == '\'' || c == '[' || c == ']');
        (v.starts_with(|c: char| c.is_ascii_digit())
            && v.chars().all(|c| c.is_ascii_alphanumeric() || ".+-~_".contains(c)))
        .then(|| v.to_string())
    };
    // Valore dopo «chiave =» o «chiave:» sulla stessa riga.
    let after = |line: &str, key: &str| -> Option<String> {
        let rest = line.trim().strip_prefix(key)?.trim_start();
        let rest = rest.strip_prefix('=').or_else(|| rest.strip_prefix(':'))?;
        plausible(rest.split('#').next()?.trim().trim_end_matches(','))
    };
    if let Some(t) = read("pyproject.toml") {
        let mut in_project = false;
        for l in t.lines() {
            let l = l.trim();
            if l.starts_with('[') {
                in_project = matches!(l, "[project]" | "[tool.poetry]");
            } else if in_project && let Some(v) = after(l, "version") {
                return Some(v);
            }
        }
    }
    if let Some(t) = read("setup.cfg")
        && let Some(v) = t.lines().find_map(|l| after(l, "version"))
    {
        return Some(v);
    }
    if let Some(t) = read("meson.build") {
        // project('nome', 'c', version: '1.2.3', …) anche su più righe
        let head: String = t.chars().take(2000).collect();
        if let Some(i) = head.find("version")
            && let Some(v) = head[i + 7..].split(',').next().and_then(|r| {
                plausible(r.trim().trim_start_matches(':').trim().trim_end_matches(')'))
            })
        {
            return Some(v);
        }
    }
    if let Some(t) = read("CMakeLists.txt") {
        let low = t.to_lowercase();
        if let Some(i) = low.find("project(") {
            let call = &t[i..t[i..].find(')').map_or(t.len(), |e| i + e)];
            let words: Vec<&str> = call.split_whitespace().collect();
            if let Some(p) = words.iter().position(|w| *w == "VERSION")
                && let Some(v) = words.get(p + 1).and_then(|w| plausible(w))
            {
                return Some(v);
            }
        }
        // «set(INKSCAPE_VERSION_MAJOR 1)», poi _MINOR, _PATCH e _SUFFIX: solo se la variabile ha il
        // nome del progetto, le altre sono versioni di librerie.
        let set: Vec<(&str, &str)> = t
            .lines()
            .filter_map(|l| {
                let l = l.trim().strip_prefix("set")?.trim_start().strip_prefix('(')?;
                let (name, value) = l.trim().split_once(char::is_whitespace)?;
                Some((name, value.split([')', ' ']).find(|w| !w.is_empty())?.trim_matches('"')))
            })
            .collect();
        let own = declared_names(dir);
        let numeric = |v: &str| !v.is_empty() && v.chars().all(|c| c.is_ascii_digit());
        let part = |stem: &str, end: &str| set.iter().find(|(n, _)| n.strip_prefix(stem) == Some(end)).map(|(_, v)| *v);
        let stems = set.iter().filter_map(|(n, _)| n.strip_suffix("MAJOR"));
        if let Some(stem) = stems.into_iter().find(|s| {
            let name = s.to_lowercase();
            let name = name.trim_end_matches('_').trim_end_matches("version").trim_end_matches('_');
            name.is_empty() || name == "project" || own.iter().any(|o| o.replace('-', "_") == name)
        }) && let (Some(major), Some(minor)) = (part(stem, "MAJOR"), part(stem, "MINOR"))
            && numeric(major)
            && numeric(minor)
        {
            let patch = part(stem, "PATCH").filter(|p| numeric(p)).map_or_else(String::new, |p| format!(".{p}"));
            let suffix = part(stem, "SUFFIX").unwrap_or("");
            return plausible(&format!("{major}.{minor}{patch}{suffix}")).or_else(|| plausible(&format!("{major}.{minor}{patch}")));
        }
    }
    for f in ["configure.ac", "configure.in"] {
        if let Some(t) = read(f)
            && let Some(i) = t.find("AC_INIT(")
        {
            let args: Vec<&str> = t[i + 8..].split(',').take(2).collect();
            if let Some(v) = args.get(1).and_then(|a| plausible(a.trim())).or_else(|| crate::gitversion::autoconf(&t)) {
                return Some(v);
            }
        }
    }
    // Python con versione dinamica: <pacchetto>/version.py o _version.py o __init__.py.
    if python_project(dir)
        && let Ok(rd) = std::fs::read_dir(dir)
    {
        for e in rd.flatten().filter(|e| e.path().is_dir()) {
            for f in ["version.py", "_version.py", "__init__.py"] {
                if let Ok(t) = std::fs::read_to_string(e.path().join(f))
                    && let Some(v) = t.lines().find_map(|l| after(l, "__version__"))
                {
                    return Some(v);
                }
            }
        }
    }
    // Makefile, qmake, setup.py e il file «VERSION», che molti progetti leggono mentre si compilano.
    let dotted = |v: &String| v.contains('.');
    let pro = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().to_string()).find(|n| n.ends_with(".pro"));
    for (f, key) in [("GNUmakefile", "VERSION"), ("Makefile", "VERSION"), ("makefile", "VERSION"), (pro.as_deref().unwrap_or("-"), "VERSION"), ("setup.py", "version")] {
        if let Some(t) = read(f)
            && let Some(v) = t.lines().find_map(|l| after(&l.replacen(":=", "=", 1).replacen("?=", "=", 1), key)).filter(dotted)
        {
            return Some(v);
        }
    }
    ["VERSION", "VERSION.txt", "version.txt", ".version"].iter().find_map(|f| plausible(read(f)?.lines().next()?.trim_start_matches('v')).filter(dotted))
}

fn split_name_version(folder: &str) -> (String, Option<String>) {
    // es. "htop-3.3.0" -> ("htop", "3.3.0")
    if let Some(pos) = folder
        .char_indices()
        .filter(|(_, c)| *c == '-' || *c == '_')
        .map(|(i, _)| i)
        .find(|&i| {
            folder[i + 1..].starts_with(|c: char| c.is_ascii_digit())
                || (folder[i + 1..].starts_with('v')
                    && folder[i + 2..].starts_with(|c: char| c.is_ascii_digit()))
        })
    {
        let v = folder[pos + 1..].trim_start_matches('v').to_string();
        return (folder[..pos].to_string(), Some(v));
    }
    (folder.to_string(), None)
}

pub fn sanitize_pkgname(n: &str) -> String {
    let mut out: String = n
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "+-.".contains(c) {
                c
            } else {
                '-'
            }
        })
        .collect();
    out = out
        .trim_matches(|c: char| !c.is_ascii_alphanumeric())
        .to_string();
    if out.len() < 2 {
        out = format!("pkg-{out}");
    }
    out
}

pub fn sanitize_version(v: &str) -> String {
    // «abe-1.1.orig» è la cartella dell'archivio preso da una distro.
    let mut out: String = v
        .trim_end_matches(".orig")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || ".+~".contains(c) {
                c
            } else {
                '.'
            }
        })
        .collect();
    if !out.starts_with(|c: char| c.is_ascii_digit()) {
        out = format!("0.{out}");
    }
    out
}

/// Dei pacchetti indicati, quelli non ancora installati (secondo dpkg).
pub fn missing_packages(pkgs: &[String]) -> Vec<String> {
    if pkgs.is_empty() {
        return vec![];
    }
    // dpkg-query esce con errore se un pacchetto è sconosciuto: leggiamo comunque l'output.
    let installed: Vec<String> = std::process::Command::new("dpkg-query")
        .args(["-W", "-f", "${db:Status-Abbrev} ${Package}\n", "--"])
        .args(pkgs)
        .env("LC_ALL", "C")
        .stderr(std::process::Stdio::null())
        .output()
        .map(|o| installed_from_query(&String::from_utf8_lossy(&o.stdout)))
        .unwrap_or_default();
    pkgs.iter()
        .filter(|p| !installed.iter().any(|i| i == *p))
        .cloned()
        .collect()
}

fn installed_from_query(out: &str) -> Vec<String> {
    out.lines()
        .filter_map(|l| {
            let (status, name) = l.split_once(' ')?;
            // Il nome può avere l'architettura (es. libfoo:amd64).
            status
                .starts_with("ii")
                .then(|| name.trim().split(':').next().unwrap_or("").to_string())
        })
        .collect()
}

pub fn which(prog: &str) -> Option<PathBuf> {
    let mut paths: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    if let Some(home) = std::env::var_os("HOME") {
        paths.push(PathBuf::from(&home).join(".cargo/bin"));
        paths.push(PathBuf::from(&home).join(".local/bin"));
    }
    paths
        .into_iter()
        .map(|p| p.join(prog))
        .find(|p| p.is_file())
}

/// Il progetto non dichiara le sue librerie in setup.py/pyproject ma le elenca in
/// requirements.txt («pip install -r requirements.txt» del README): si leggono da lì, senza gli
/// strumenti per sviluppatori. Nel secondo file le versioni esatte diventano minime.
const REQUIREMENTS: &str = r#"
import os, re, sys, zipfile
whl, out = sys.argv[1:3]
with zipfile.ZipFile(whl) as z:
    meta = next(z.read(n).decode('utf-8', 'replace') for n in z.namelist() if n.endswith('.dist-info/METADATA'))
# Con delle funzioni facoltative dichiarate, le librerie obbligatorie sono davvero nessuna.
if re.search(r'^Requires-Dist:(?!.*extra)|^Provides-Extra: *(?!dev|test|doc|lint|build)', meta, re.M) or not os.path.isfile('requirements.txt'):
    sys.exit()
via = set('pytest pytest-cov pytest-qt coverage tox nox flake8 pylint black ruff mypy isort sphinx sphinx-rtd-theme pyinstaller cx-freeze briefcase build wheel twine setuptools pip cython pre-commit codecov bandit autopep8 yapf pyqt-distutils nuitka py2exe py2app dmgbuild fbs'.split())
via |= set(os.environ.get('CI_PY_TOGLI', '').lower().replace('_', '-').split())
righe = []
for l in open('requirements.txt', encoding='utf-8', errors='replace'):
    l = l.split(' #')[0].strip()
    m = re.match(r'[A-Za-z0-9][\w.-]*', l)
    if m and '://' not in l and m[0].lower().replace('_', '-') not in via:
        righe.append(l)
if righe:
    open(out, 'w').write('\n'.join(righe) + '\n')
    # Stessa versione principale: le più vecchie spesso non sono pronte per il Python di oggi.
    def minima(m):
        p = re.match(r'\d+', m[2])
        return '>=%s' % m[2] + (',<%d' % (int(p[0]) + 1) if p and 0 < int(p[0]) < 1900 else '')
    minimi = [re.sub(r'(===?|~=)\s*([\w.!+]+)(\.\*)?', minima, r) for r in righe]
    if minimi != righe:
        open(out + '.minimi', 'w').write('\n'.join(minimi) + '\n')
"#;

/// Le librerie Python richieste senza un limite («SQLAlchemy») si prendono della versione
/// principale che c'era quando il progetto è stato scritto, o di quella con cui la distro fornisce
/// lo stesso programma: una versione principale nuova cambia le funzioni e il programma non parte.
/// Scrive i limiti («sqlalchemy<2») nel file indicato; se manca qualcosa non ne mette.
const PERIOD_LIMITS: &str = r#"
import json, os, re, subprocess, sys, sysconfig, time, urllib.request, zipfile
from concurrent.futures import ThreadPoolExecutor
from importlib import metadata
whl, out = sys.argv[1:3]
with zipfile.ZipFile(whl) as z:
    meta = next(z.read(n).decode('utf-8', 'replace') for n in z.namelist() if n.endswith('.dist-info/METADATA'))
def data():
    try:
        return int(subprocess.run(['git', 'log', '-1', '--format=%ct'], capture_output=True, text=True, check=True).stdout)
    except Exception:
        t = [os.path.getmtime(os.path.join(d, f)) for d, s, ff in os.walk('.') if '_build-ci' not in d for f in ff if f.endswith(('.py', '.toml', '.cfg'))]
        return max(t) if t else time.time()
quando = data() + 60 * 86400
tag = 'cp%d%d' % sys.version_info[:2]
def principale(v):
    m = re.match(r'(\d+)(?:\.\d+)*$', v)
    return int(m[1]) if m else None
def limite(nome):
    try:
        with urllib.request.urlopen('https://pypi.org/pypi/%s/json' % nome, timeout=10) as r:
            rel = json.load(r)['releases']
    except Exception:
        return None
    buone = {}
    for v, ff in rel.items():
        p = principale(v)
        ff = [f for f in ff if not f['yanked']]
        if p is not None and ff:
            pronte = any(f['packagetype'] == 'bdist_wheel' and (re.search(r'-(py3|py2\.py3|cp3\d+-abi3)', f['filename']) or '-%s-' % tag in f['filename']) for f in ff)
            buone.setdefault(p, []).append((min(f['upload_time_iso_8601'] for f in ff), pronte))
    if not buone:
        return None
    ultima = max(buone)
    data = time.strftime('%Y-%m-%dT%H:%M:%S', time.gmtime(quando))
    scelte = [p for p, l in buone.items() if min(l)[0] <= data]
    massima = max(scelte) if scelte else ultima
    if os.environ.get('CI_PY_DISTRO'):
        try:
            massima = min(massima, principale(metadata.version(nome)))
        except Exception:
            pass
    # Numeri che sono anni: non dicono niente. Versioni senza pacchetto pronto per questo Python:
    # andrebbero compilate e di solito non si compilano.
    if massima >= ultima or ultima > 1900 or massima not in buone:
        return None
    if not any(p for _, p in buone[massima]) and any(p for _, p in buone[ultima]):
        return None
    return '%s<%d' % (nome, massima + 1)
nomi = set()
for l in meta.split('\n\n')[0].split('\n'):
    m = re.match(r'Requires-Dist:\s*([\w.-]+)\s*(\[[^\]]*\])?\s*\(?([^;)]*)', l)
    if m and 'extra' not in l.partition(';')[2] and not re.search(r'<|==|~=|@', m[3]):
        nomi.add(m[1])
with ThreadPoolExecutor(8) as ex:
    limiti = sorted(x for x in ex.map(limite, sorted(nomi)) if x)
if limiti:
    print('Librerie Python della stessa epoca del progetto: ' + ', '.join(limiti), flush=True)
    with open(out, 'w') as f:
        f.write('\n'.join(limiti) + '\n')
"#;

/// Riscrive nel pacchetto del progetto le versioni esatte delle librerie («pygame==2.0.1») come
/// minime («>=»): quelle vecchie spesso non esistono per il Python di oggi e non si compilano.
/// Quelle in CI_PY_TOGLI non si chiedono più a pip: le dà la distro.
const LOOSEN_PINS: &str = r#"
import os, re, sys, zipfile
f = sys.argv[1]; t = f + '.nuovo'
via = os.environ.get('CI_PY_TOGLI', '').lower().replace('_', '-').split()
with zipfile.ZipFile(f) as a, zipfile.ZipFile(t, 'w', zipfile.ZIP_DEFLATED) as b:
    for i in a.infolist():
        d = a.read(i)
        if i.filename.endswith('.dist-info/METADATA'):
            out = []
            for l in d.decode('utf-8', 'surrogateescape').split('\n'):
                if l.startswith('Requires-Dist:'):
                    r, s, m = l.partition(';')
                    if re.match(r'[\w.-]+', r[14:].strip())[0].lower().replace('_', '-') in via: continue
                    if not os.environ.get('CI_PY_VERSIONI'):
                        out.append(l); continue
                    n = re.sub(r'(===?|~=)\s*([\w.!+]+)(\.\*)?', r'>=\2', r)
                    if n != r: print('  ' + r[14:].strip() + ' -> ' + n[14:].strip())
                    l = n + s + m
                out.append(l)
            d = '\n'.join(out).encode('utf-8', 'surrogateescape')
        b.writestr(i, d)
os.replace(t, f)
"#;

/// Il programma che esegue uno script del progetto, secondo la sua prima riga: ci sono
/// «configure» scritti in Perl, Python o per bash, che «sh» non capisce.
fn interpreter(dir: &Path, script: &str) -> String {
    let text = std::fs::read(dir.join(script)).unwrap_or_default();
    let first = String::from_utf8_lossy(&text[..text.len().min(200)]).lines().next().unwrap_or("").to_string();
    let Some(rest) = first.strip_prefix("#!") else {
        return "sh".into();
    };
    rest.split_whitespace()
        .map(|w| w.rsplit('/').next().unwrap_or(w))
        .find(|w| !w.is_empty() && *w != "env" && !w.starts_with('-'))
        .filter(|w| ["bash", "perl", "python3", "zsh", "ksh"].contains(w))
        .unwrap_or("sh")
        .to_string()
}

/// Lo script del progetto che genera configure, quando non si chiama autogen.sh. Spesso crea
/// anche altri file (elenchi dei sorgenti, versione): «autoreconf» da solo non basterebbe.
fn bootstrap_script(dir: &Path) -> Option<&'static str> {
    ["bootstrap", "bootstrap.sh", "autogen", "buildconf", "buildconf.sh"].into_iter().find(|n| {
        std::fs::read_to_string(dir.join(n))
            .is_ok_and(|t| t.starts_with("#!") && ["autoreconf", "AUTORECONF", "autoconf", "aclocal"].iter().any(|w| t.contains(w)))
    })
}

/// Esegue lo script ($0 = interprete, $1 = script, $2 = versione). Se chiede la versione a git
/// ma i sorgenti vengono da un archivio, gli si dà un deposito provvisorio con quella versione.
/// Se lo script non riesce resta la strada normale, autoreconf.
const BOOTSTRAP: &str = r#"
if [ ! -e .git ] && grep -q "git describe" "$1" && command -v git >/dev/null; then
    d=$(mktemp -d)
    GIT_DIR=$d/git; GIT_WORK_TREE=$PWD; export GIT_DIR GIT_WORK_TREE
    git init -q && git -c user.name=ci -c user.email=ci@localhost commit -q --allow-empty -m "$2" && git tag "$2"
fi
"$0" "./$1" && [ -e configure ] && exit 0
unset GIT_DIR GIT_WORK_TREE
echo "Lo script $1 non ha creato configure: provo con autoreconf"
exec autoreconf -fi
"#;

/// Progetti Python che leggono la loro versione da git (setuptools-scm, hatch-vcs, pbr…): in un
/// archivio scaricato git non c'è, e pip si ferma. La versione si dice con le loro variabili.
fn git_version_env(dir: &Path) -> Vec<(String, String)> {
    if dir.join(".git").exists() || dir.join("PKG-INFO").exists() {
        return vec![];
    }
    let read = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap_or_default();
    let py = read("pyproject.toml");
    let all = format!("{py}\n{}\n{}", read("setup.py"), read("setup.cfg"));
    let has = |k: &str| all.contains(k);
    // «0.7.4-pre1», «prog_1.2.3.orig»: bastano i numeri iniziali.
    let numbers = |v: &str| -> Option<String> {
        let v = v.trim_start_matches('v');
        let v: String = v.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
        let v = v.trim_matches('.').to_string();
        (v.contains('.') || !v.is_empty()).then_some(v)
    };
    let from_names = dir.ancestors().take(2).filter_map(|d| d.file_name()?.to_str()).find_map(|n| {
        n.match_indices(['-', '_']).filter_map(|(i, _)| numbers(&n[i + 1..])).find(|v| v.contains('.'))
    });
    let version = declared_version(dir).and_then(|v| numbers(&v)).or(from_names).unwrap_or_else(|| "0.0.1".into());
    let mut vars: Vec<String> = Vec::new();
    if has("setuptools_scm") || has("setuptools-scm") {
        let name = py
            .lines()
            .find_map(|l| l.trim().strip_prefix("name")?.trim_start().strip_prefix('=').map(|v| v.trim().trim_matches(['"', '\'']).to_string()));
        match name.filter(|n| !n.is_empty()) {
            Some(n) => {
                let n: String = n.to_uppercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
                vars.push(format!("SETUPTOOLS_SCM_PRETEND_VERSION_FOR_{n}"));
            }
            None => vars.push("SETUPTOOLS_SCM_PRETEND_VERSION".into()),
        }
    }
    if has("hatch-vcs") {
        vars.push("SETUPTOOLS_SCM_PRETEND_VERSION".into());
    }
    if has("pbr") {
        vars.push("PBR_VERSION".into());
    }
    if has("poetry-dynamic-versioning") {
        vars.push("POETRY_DYNAMIC_VERSIONING_BYPASS".into());
    }
    if has("uv-dynamic-versioning") {
        vars.push("UV_DYNAMIC_VERSIONING_BYPASS".into());
    }
    if has("pdm-backend") || has("pdm.backend") {
        vars.push("PDM_BUILD_SCM_VERSION".into());
    }
    vars.into_iter().map(|v| (v, version.clone())).collect()
}

/// La versione scritta nel nome della cartella («tpm2-tools-5.8» → «5.8»), altrimenti «0».
fn version_from_dir(dir: &Path) -> String {
    dir.file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.rsplit(['-', '_']).next())
        .map(|v| v.trim_start_matches('v'))
        .filter(|v| v.starts_with(|c: char| c.is_ascii_digit()) && v.chars().all(|c| c.is_ascii_alphanumeric() || c == '.'))
        .unwrap_or("0")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versione_presa_da_git() {
        let d = std::env::temp_dir().join(format!("ci-scm-{}", std::process::id())).join("prova-saver_0.7.4-pre1.orig").join("git");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("pyproject.toml"), "[build-system]\nrequires=['setuptools-scm']\n[project]\nname='Prova-Saver'\ndynamic=['version']\n").unwrap();
        assert_eq!(git_version_env(&d), [("SETUPTOOLS_SCM_PRETEND_VERSION_FOR_PROVA_SAVER".to_string(), "0.7.4".to_string())]);
        std::fs::create_dir_all(d.join(".git")).unwrap();
        assert!(git_version_env(&d).is_empty());
        let _ = std::fs::remove_dir_all(d.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn script_del_progetto_per_configure() {
        let d = std::env::temp_dir().join(format!("ci-boot-{}", std::process::id())).join("prova-5.8");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("configure"), "#!/usr/bin/perl -w\n").unwrap();
        assert_eq!(interpreter(&d, "configure"), "perl");
        std::fs::write(d.join("configure"), "#! /usr/bin/env bash\n").unwrap();
        assert_eq!(interpreter(&d, "configure"), "bash");
        std::fs::write(d.join("configure"), "#! /bin/sh\n").unwrap();
        assert_eq!(interpreter(&d, "configure"), "sh");
        assert_eq!(bootstrap_script(&d), None);
        std::fs::write(d.join("bootstrap"), "#!/bin/sh\ngit describe\nautoreconf -i\n").unwrap();
        assert_eq!(bootstrap_script(&d), Some("bootstrap"));
        assert_eq!(version_from_dir(&d), "5.8");
        let _ = std::fs::remove_dir_all(d.parent().unwrap());
    }

    #[test]
    fn make_release() {
        let d = std::env::temp_dir().join(format!("ci-release-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let t = |m: &str| {
            std::fs::write(d.join("Makefile"), m).unwrap();
            release_target(&d)
        };
        assert_eq!(t("all:\n\tscons\n\nrelease:\n\tscons mode=release\n\nx:\n\tgit push\n"), ["release"]);
        assert!(t("all:\n\tcc a.c\nrelease:\n\tgit tag v1\n\ttar czf a.tgz -O2\n").is_empty());
        assert!(t("all:\n\tcc a.c\n").is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn parti_private_di_qt() {
        let d = std::env::temp_dir().join(format!("ci-qtpriv-{}", std::process::id()));
        std::fs::create_dir_all(d.join("src")).unwrap();
        std::fs::write(d.join("CMakeLists.txt"), "target_link_libraries(a PRIVATE Qt6::Gui)\n").unwrap();
        assert!(!uses_qt_private(&d));
        std::fs::write(d.join("src/CMakeLists.txt"), "target_link_libraries(a\n Qt${QT_VERSION_MAJOR}::WaylandClientPrivate)\n").unwrap();
        assert!(uses_qt_private(&d));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn libreria_python_e_programma_nel_makefile() {
        let d = std::env::temp_dir().join(format!("ci-aeidon-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("pyproject.toml"), "[build-system]\nrequires = []\n[project]\nname = \"aeidon\"\n").unwrap();
        std::fs::write(d.join("Makefile"), "check:\n\ttrue\n\ninstall:\n\tpip install --root=$(DESTDIR) .\n").unwrap();
        assert_eq!(detect(&d), BuildSystem::Python);
        std::fs::write(d.join("Makefile"), "BINDIR = /usr/bin\ninstall:\n\tcp gaupol $(DESTDIR)$(BINDIR)/gaupol\n").unwrap();
        assert_eq!(detect(&d), BuildSystem::Makefile);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn python_con_parti_compilate() {
        let d = std::env::temp_dir().join(format!("ci-mesonpy-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("meson.build"), "project('x', 'c')\n").unwrap();
        std::fs::write(d.join("pyproject.toml"), "[build-system]\nbuild-backend = \"mesonpy\"\n").unwrap();
        assert_eq!(detect(&d), BuildSystem::Meson);
        std::fs::write(d.join("pyproject.toml"), "[build-system]\nbuild-backend = \"mesonpy\"\n[project.scripts]\nx = \"x:main\"\n").unwrap();
        assert_eq!(detect(&d), BuildSystem::Python);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn programma_go_con_libreria_rust() {
        let d = std::env::temp_dir().join(format!("ci-go-rust-{}", std::process::id()));
        std::fs::create_dir_all(d.join("cmd/prog")).unwrap();
        std::fs::create_dir_all(d.join("nss/src")).unwrap();
        std::fs::write(d.join("Cargo.toml"), "[workspace]\nmembers = [\"nss\"]\n").unwrap();
        std::fs::write(d.join("nss/Cargo.toml"), "[package]\nname = \"nss\"\n").unwrap();
        std::fs::write(d.join("nss/src/lib.rs"), "").unwrap();
        std::fs::write(d.join("go.mod"), "module x\n").unwrap();
        std::fs::write(d.join("cmd/prog/main.go"), "package main\nfunc main() {}\n").unwrap();
        for (c, yes) in [("ignore", false), ("tools", false), ("linux && !android", true), ("windows || linux", true), ("windows", false), ("!windows", true)] {
            assert_eq!(go_built_here(&format!("//go:build {c}\n\npackage main\n")), yes, "{c}");
        }
        assert!(go_built_here("// +build linux darwin\npackage main") && !go_built_here("// +build ignore\npackage main"));
        assert_eq!(detect(&d), BuildSystem::Go);
        std::fs::write(d.join("nss/src/main.rs"), "").unwrap();
        assert_eq!(detect(&d), BuildSystem::Cargo);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn nomi_dichiarati() {
        let t = std::env::temp_dir().join(format!("ci-nomi-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(t.join("debian")).unwrap();
        std::fs::write(t.join("meson.build"), "project('timeshift', 'vala', 'c', version: '26.11.3')\n").unwrap();
        assert_eq!(declared_names(&t), vec!["timeshift".to_string()]);
        std::fs::write(t.join("debian/control"), "Source: timeshift-src\nBuild-Depends: valac\n").unwrap();
        std::fs::write(t.join("CMakeLists.txt"), "cmake_minimum_required(VERSION 3.16)\nproject (MX-Snapshot VERSION 1.0)\n").unwrap();
        assert_eq!(declared_names(&t), vec!["timeshift-src".to_string(), "timeshift".to_string(), "mx-snapshot".to_string()]);
        let _ = std::fs::remove_dir_all(&t);
    }

    #[test]
    fn scelta_del_progetto_nella_cartella() {
        let t = std::env::temp_dir().join(format!("ci-scelta-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(t.join("btrfs-assistant-main")).unwrap();
        std::fs::write(t.join("btrfs-assistant-main/CMakeLists.txt"), "project(x)\n").unwrap();
        std::fs::write(t.join("ktorrent-master.zip"), "").unwrap();
        std::fs::write(t.join("note.txt"), "").unwrap();
        std::fs::create_dir_all(t.join("foto")).unwrap();
        // Un progetto e un archivio: si chiede, non si prende il progetto da solo.
        let (list, pref) = source_choices(&t).unwrap();
        let names: Vec<String> = list.iter().map(|(p, _)| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, vec!["btrfs-assistant-main", "ktorrent-master.zip"]);
        assert_eq!(pref, 0);
        // Il progetto stesso, o una sola cartella dentro (archivio estratto): niente domanda.
        assert!(source_choices(&t.join("btrfs-assistant-main")).is_none());
        std::fs::remove_file(t.join("ktorrent-master.zip")).unwrap();
        std::fs::remove_file(t.join("note.txt")).unwrap();
        std::fs::remove_dir_all(t.join("foto")).unwrap();
        assert!(source_choices(&t).is_none());
        let _ = std::fs::remove_dir_all(&t);
    }

    #[test]
    fn profili_architettura() {
        for p in ArchProfile::ALL {
            assert_eq!(ArchProfile::from_key(p.key()), p);
        }
        assert_eq!(ArchProfile::from_key("boh"), ArchProfile::Universal);
        assert_eq!(ArchProfile::Universal.flags(), None);
        if cfg!(target_arch = "x86_64") {
            assert_eq!(
                ArchProfile::V2.flags(),
                Some(("-march=x86-64-v2", "x86-64-v2"))
            );
            assert_eq!(ArchProfile::Native.flags().unwrap().1, "native");
        }
    }

    #[test]
    fn processi_secondo_la_ram() {
        let gb = 1u64 << 30;
        // 8 core e 16 GB liberi: tutti i core.
        assert_eq!(jobs_for(8, Some(16 * gb)), 8);
        // 8 core e 3,5 GB liberi: 3 processi.
        assert_eq!(jobs_for(8, Some(3 * gb + gb / 2)), 3);
        // Pochissima RAM: almeno 1.
        assert_eq!(jobs_for(8, Some(gb / 4)), 1);
        // /proc/meminfo illeggibile: si usano i core.
        assert_eq!(jobs_for(4, None), 4);
        let mi = "MemTotal:  16000000 kB\nMemFree:  1000 kB\nMemAvailable:   4194304 kB\n";
        assert_eq!(parse_mem_available(mi), Some(4 * gb));
    }

    #[test]
    fn meson_tiene_la_compilazione() {
        let d = std::env::temp_dir().join(format!("ci-meson-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("_build-ci/meson-private")).unwrap();
        let setup = |d: &Path| base_build_steps(BuildSystem::Meson, d)[0].args.clone();
        // Nessuna configurazione valida: niente --wipe né --reconfigure.
        let a = setup(&d);
        assert!(!a.contains(&"--wipe".to_string()) && !a.contains(&"--reconfigure".to_string()));
        // Configurazione valida: --reconfigure, mai --wipe.
        std::fs::write(d.join("_build-ci/meson-private/coredata.dat"), "x").unwrap();
        let a = setup(&d);
        assert!(a.contains(&"--reconfigure".to_string()) && !a.contains(&"--wipe".to_string()));
        // meson compile riceve -j.
        let c = base_build_steps(BuildSystem::Meson, &d)[1].args.clone();
        assert!(c.contains(&"-j".to_string()));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn cmake_non_cambia_generatore() {
        let d = std::env::temp_dir().join(format!("ci-cmake-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("_build-ci")).unwrap();
        std::fs::write(
            d.join("_build-ci/CMakeCache.txt"),
            "CMAKE_GENERATOR:INTERNAL=Unix Makefiles\n",
        )
        .unwrap();
        assert_eq!(cmake_generator(&d).as_deref(), Some("Unix Makefiles"));
        let a = base_build_steps(BuildSystem::CMake, &d)[0].args.clone();
        assert!(!a.contains(&"-G".to_string()));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn detects_waf() {
        let d = std::env::temp_dir().join(format!("ci-waf-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let inner = d.join("Ardour-9.11.0");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(inner.join("wscript"), "").unwrap();
        std::fs::write(inner.join("waf"), "").unwrap();
        // L'archivio contiene un'unica cartella: il progetto è lì dentro.
        assert_eq!(project_root(&d), inner);
        assert_eq!(detect(&inner), BuildSystem::Waf);
        let (n, v) = guess_name_version(&inner, BuildSystem::Waf);
        assert_eq!((n.as_str(), v.as_str()), ("ardour", "9.11.0"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn dpkg_query_status() {
        let out = "ii  git\nun  checkinstall\nii  libfoo:amd64\nrc  meson\n";
        assert_eq!(installed_from_query(out), vec!["git", "libfoo"]);
    }

    #[test]
    fn name_version() {
        assert_eq!(
            split_name_version("htop-3.3.0"),
            ("htop".into(), Some("3.3.0".into()))
        );
        assert_eq!(
            split_name_version("foo-bar-v1.2"),
            ("foo-bar".into(), Some("1.2".into()))
        );
        assert_eq!(split_name_version("foo-bar"), ("foo-bar".into(), None));
        assert_eq!(sanitize_pkgname("My_App"), "my-app");
        assert_eq!(sanitize_version("abc123"), "0.abc123");
        assert_eq!(sanitize_version("1.1.orig"), "1.1");
    }

    #[test]
    fn waf_freedesktop() {
        let d = std::env::temp_dir().join(format!("ci-waf-fd-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            d.join("wscript"),
            "opt.add_option('--freedesktop', action='store_true')\n",
        )
        .unwrap();
        assert!(waf_configure_args(&d).contains(&"--freedesktop".to_string()));
        std::fs::write(d.join("wscript"), "def configure(conf): pass\n").unwrap();
        assert!(!waf_configure_args(&d).contains(&"--freedesktop".to_string()));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn meson_senza_test() {
        let d = std::env::temp_dir().join(format!("ci-mt-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            d.join("meson_options.txt"),
            "option('tests',\n    type : 'boolean',\n    value : true)\noption('docs', type: 'boolean', value: true)\noption('build-tests', type: 'feature', value: 'auto')\n",
        )
        .unwrap();
        assert_eq!(meson_no_tests(&d), vec!["-Dtests=false", "-Dbuild-tests=disabled"]);
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod tests_radice {
    use super::*;

    #[test]
    fn archivio_tutto_in_uno() {
        let base = std::env::temp_dir().join(format!("ci-radice-{}", std::process::id()));
        let top = base.join("tutto-in-uno-3.41");
        for d in ["prog-3.41", "accessorio-3.109", "strumenti"] {
            std::fs::create_dir_all(top.join(d)).unwrap();
        }
        std::fs::write(top.join("build.py"), "").unwrap();
        std::fs::write(top.join("prog-3.41/CMakeLists.txt"), "").unwrap();
        // Una sola sottocartella riconosciuta.
        assert_eq!(project_root(&base), top.join("prog-3.41"));
        // Due riconosciute: decide la versione uguale a quella della cartella in cima.
        std::fs::write(top.join("accessorio-3.109/meson.build"), "").unwrap();
        assert_eq!(project_root(&base), top.join("prog-3.41"));
        // Nessun modo di scegliere: resta la cartella in cima.
        std::fs::write(top.join("strumenti/configure"), "").unwrap();
        std::fs::rename(top.join("prog-3.41"), top.join("prog")).unwrap();
        assert_eq!(project_root(&base), top);
        // Più programmi in sottocartelle profonde: si elencano per farli scegliere.
        let deep = base.join("profondo/Progetto");
        std::fs::create_dir_all(deep.join("Project/GNU/CLI")).unwrap();
        std::fs::create_dir_all(deep.join("Project/Qt")).unwrap();
        std::fs::create_dir_all(deep.join("tests/x")).unwrap();
        std::fs::write(deep.join("Project/GNU/CLI/configure.ac"), "").unwrap();
        std::fs::write(deep.join("Project/Qt/CMakeLists.txt"), "").unwrap();
        std::fs::write(deep.join("tests/x/meson.build"), "").unwrap();
        let subs: Vec<PathBuf> = subprojects(&deep).into_iter().map(|(p, _)| p).collect();
        assert_eq!(subs, vec![deep.join("Project/GNU/CLI"), deep.join("Project/Qt")]);
        let _ = std::fs::remove_dir_all(&base);
    }
}

#[cfg(test)]
mod tests_versione_dichiarata {
    use super::*;

    #[test]
    fn versione_dai_file_del_progetto() {
        let base = std::env::temp_dir().join(format!("ci-ver-{}", std::process::id()));
        let check = |name: &str, files: &[(&str, &str)], want: Option<&str>| {
            let d = base.join(name);
            for (f, t) in files {
                let p = d.join(f);
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(p, t).unwrap();
            }
            assert_eq!(declared_version(&d).as_deref(), want, "{name}");
        };
        check("py", &[("pyproject.toml", "[build-system]\nrequires=[]\n[project]\nname = \"x\"\nversion = \"2.1.0\"\n")], Some("2.1.0"));
        check("pydin", &[("pyproject.toml", "[project]\ndynamic = [\"version\"]\n"), ("pkg/version.py", "__version__ = '2025.10.22'\n")], Some("2025.10.22"));
        check("meson", &[("meson.build", "project('x', 'c',\n  version : '0.9.1',\n  license: 'MIT')\n")], Some("0.9.1"));
        check("cmake", &[("CMakeLists.txt", "cmake_minimum_required(VERSION 3.16)\nproject(Foo VERSION 4.2 LANGUAGES CXX)\n")], Some("4.2"));
        check("ac", &[("configure.ac", "AC_INIT([foo], [1.3.5], [bug@x])\n")], Some("1.3.5"));
        check("macro", &[("configure.ac", "AC_INIT([foo], m4_esyscmd([./ver]))\n")], None);
        let _ = std::fs::remove_dir_all(&base);
    }
}


#[cfg(test)]
mod tests_linker {
    #[test]
    fn errori_del_linker_veloce() {
        assert!(super::linker_failure("│ mold: fatal: unknown command line option: -z,foo"));
        assert!(super::linker_failure("ld.lld: error: unknown argument '--no-undefined-version'"));
        assert!(super::linker_failure("gcc: error: unrecognized command-line option '-fuse-ld=mold'"));
        // Una libreria che manca non è colpa del linker.
        assert!(!super::linker_failure("mold: error: undefined symbol: png_read_info"));
        assert!(!super::linker_failure("main.c:(.text+0x5): undefined reference to `foo'"));
        assert!(!super::linker_failure("collect2: error: ld returned 1 exit status"));
    }
}

#[cfg(test)]
mod tests_linker_vero {
    /// Prova manuale: CI_DIR = progetto CMake che mold rifiuta; deve riuscire col linker normale.
    #[test]
    fn cartella_dal_nome_generico() {
        let g = |d: &str| super::guess_name_version(super::Path::new(d), super::BuildSystem::Python);
        assert_eq!(g("/nessuna/nanovna-saver_0.7.3.orig/git"), ("nanovna-saver".to_string(), "0.7.3".to_string()));
        assert_eq!(g("/nessuna/smplayer_25.6.0+ds.orig/smplayer-dev-smplayer-b62faa9").0, "smplayer");
        assert!(g("/nessuna/smplayer_25.6.0+ds.orig/smplayer-dev-smplayer-b62faa9").1.starts_with("25.6.0"));
        assert_eq!(g("/nessuna/foo-1.2").0, "foo");
    }

    #[test]
    fn cmake_che_chiama_make() {
        let d = std::env::temp_dir().join(format!("ci-chiama-make-{}", std::process::id()));
        std::fs::create_dir_all(d.join("cmake")).unwrap();
        std::fs::write(d.join("CMakeLists.txt"), "add_custom_command(TARGET x COMMAND make package)\n").unwrap();
        assert!(!super::cmake_calls_make(&d));
        std::fs::write(d.join("cmake/Man.cmake"), "  INSTALL(CODE \"EXECUTE_PROCESS(COMMAND make man)\")\n").unwrap();
        assert!(super::cmake_calls_make(&d));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn versione_a_pezzi_in_cmake() {
        let d = std::env::temp_dir().join(format!("ci-versione-pezzi-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let t = "set(BOOST_VERSION_MAJOR 9)\nset(BOOST_VERSION_MINOR 9)\nset(DISEGNO_VERSION_MAJOR  1)\nset(DISEGNO_VERSION_MINOR  5)\nset(DISEGNO_VERSION_PATCH  0)\nset(DISEGNO_VERSION_SUFFIX \"-dev\")\nproject(disegno)\n";
        std::fs::write(d.join("CMakeLists.txt"), t).unwrap();
        assert_eq!(super::declared_version(&d).as_deref(), Some("1.5.0-dev"));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn nome_del_programma_e_non_della_libreria() {
        let d = std::env::temp_dir().join(format!("ci-nome-libreria-{}", std::process::id())).join("gaupol-2.0");
        for s in ["aeidon", "gaupol", "data", "bin"] {
            std::fs::create_dir_all(d.join(s)).unwrap();
        }
        std::fs::write(d.join("pyproject.toml"), "[project]\nname = \"aeidon\"\n").unwrap();
        std::fs::write(d.join("data/io.gaupol.desktop.in"), "[Desktop Entry]\nExec=gaupol %F\n").unwrap();
        assert_eq!(super::guess_name_version(&d, super::BuildSystem::Makefile).0, "gaupol");
        std::fs::write(d.join("bin/aeidon"), "").unwrap();
        assert_eq!(super::guess_name_version(&d, super::BuildSystem::Makefile).0, "aeidon");
        std::fs::remove_dir_all(d.parent().unwrap()).unwrap();
    }

    #[test]
    #[ignore]
    fn ripiego_sul_linker_normale() {
        let dir = std::path::PathBuf::from(std::env::var("CI_DIR").unwrap());
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = crate::runner::Ctx::new(tx, std::sync::Arc::default());
        let printer = std::thread::spawn(move || {
            for m in rx {
                if let crate::runner::Msg::Line(l) = m {
                    println!("{l}");
                }
            }
        });
        println!("LINKER {:?}", super::fast_linker());
        let ok = crate::auto_build(&dir, super::BuildSystem::CMake, &ctx, false);
        drop(ctx);
        let _ = printer.join();
        println!("RISULTATO {ok}");
        assert!(ok);
    }
}
