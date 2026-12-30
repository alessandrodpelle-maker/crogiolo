//! Ripresa di una compilazione interrotta (spegnimento, crash, chiusura forzata).
//!
//! All'avvio di un lavoro l'app scrive su disco cosa sta facendo; alla fine (riuscito,
//! fallito o annullato) lo cancella. Se al riavvio il file c'è ancora, il lavoro si è
//! interrotto: l'app propone di riprenderlo. Configurazione già fatta e file già compilati
//! restano nella cartella di compilazione, quindi si riparte da dove si era arrivati.

use std::path::{Path, PathBuf};

use crate::detect::BuildSystem;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pending {
    pub source: String,
    pub dir: PathBuf,
    pub sys: BuildSystem,
    pub name: String,
    pub version: String,
    /// Indice in Format::ALL.
    pub format: u32,
    /// "build", "install" o "all".
    pub job: String,
    pub install_after: bool,
    pub in_container: bool,
    pub auto_deps: bool,
}

fn path() -> PathBuf {
    crate::source::cache_dir().join("lavoro-in-corso.toml")
}

pub fn save(p: &Pending) {
    let mut t = toml::Table::new();
    let s = |v: &str| toml::Value::String(v.into());
    t.insert("sorgente".into(), s(&p.source));
    t.insert("cartella".into(), s(&p.dir.display().to_string()));
    t.insert("sistema".into(), s(p.sys.id()));
    t.insert("nome".into(), s(&p.name));
    t.insert("versione".into(), s(&p.version));
    t.insert("formato".into(), toml::Value::Integer(p.format as i64));
    t.insert("lavoro".into(), s(&p.job));
    t.insert("installa".into(), toml::Value::Boolean(p.install_after));
    t.insert("contenitore".into(), toml::Value::Boolean(p.in_container));
    t.insert("dipendenze".into(), toml::Value::Boolean(p.auto_deps));
    crate::config::save_file(&path(), &t);
}

pub fn clear() {
    let _ = std::fs::remove_file(path());
}

/// Lavoro interrotto, se c'è e la sua cartella esiste ancora.
pub fn load() -> Option<Pending> {
    let t: toml::Table = std::fs::read_to_string(path()).ok()?.parse().ok()?;
    let s = |k: &str| t.get(k).and_then(|v| v.as_str()).map(str::to_string);
    let b = |k: &str| t.get(k).and_then(|v| v.as_bool()).unwrap_or(false);
    let p = Pending {
        source: s("sorgente").unwrap_or_default(),
        dir: PathBuf::from(s("cartella")?),
        sys: BuildSystem::from_id(&s("sistema")?)?,
        name: s("nome").unwrap_or_default(),
        version: s("versione").unwrap_or_default(),
        format: t.get("formato").and_then(|v| v.as_integer()).unwrap_or(0) as u32,
        job: s("lavoro")?,
        install_after: b("installa"),
        in_container: b("contenitore"),
        auto_deps: b("dipendenze"),
    };
    if p.dir.is_dir() {
        Some(p)
    } else {
        clear();
        None
    }
}

/// Cartella usata da un lavoro interrotto (la pulizia automatica non la tocca).
pub fn protected_dir() -> Option<PathBuf> {
    load().map(|p| p.dir)
}

// ---------------------------------------------------------------------------------------------
// Chi ha compilato la cartella: il sistema o il contenitore. Mescolare le due cose darebbe
// file compilati con librerie diverse, quindi al cambio si riparte da zero.

/// Cartella dove si mettono da parte le compilazioni dell'altra origine.
pub const PARKED_DIR: &str = "_build-ci-altro";

/// Dove sta il segno «sistema»/«contenitore». Waf compila in build/ (non in _build-ci, che la
/// pulizia può cancellare): il segno va accanto alla sua compilazione.
fn origin_file(dir: &Path, sys: BuildSystem) -> PathBuf {
    if sys == BuildSystem::Waf {
        dir.join("build").join(".origine-ci")
    } else {
        dir.join(crate::detect::BUILD_DIR).join(".origine")
    }
}

/// Segno del contenitore con la sua distro (es. «contenitore-ubuntu-22.04»): una compilazione
/// fatta con un'altra base usa altre librerie e non va riusata.
pub fn container_label() -> String {
    let text = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    let field = |k: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(&format!("{k}=")))
            .map(|v| v.trim_matches('"').to_string())
            .unwrap_or_default()
    };
    let (id, ver) = (field("ID"), field("VERSION_ID"));
    if id.is_empty() {
        "contenitore".into()
    } else {
        format!("contenitore-{id}-{ver}")
    }
}

/// Base del contenitore con cui è stata fatta la compilazione della cartella
/// («contenitore-ubuntu-26.04» → «ubuntu-26.04»), se c'è.
pub fn build_base_key(dir: &Path, sys: BuildSystem) -> Option<String> {
    let t = std::fs::read_to_string(origin_file(dir, sys)).ok()?;
    let k = t.trim().strip_prefix("contenitore-")?.to_string();
    (!k.is_empty()).then_some(k)
}

/// C'è una compilazione configurata fatta nel contenitore? Solo allora «Crea pacchetto»
/// nel contenitore può rifare solo il pacchetto.
pub fn is_container_build(dir: &Path, sys: BuildSystem) -> bool {
    crate::detect::is_configured(sys, dir)
        && std::fs::read_to_string(origin_file(dir, sys)).is_ok_and(|t| t.trim() == container_label())
}

/// qmake, autotools e make compilano in mezzo ai sorgenti: al cambio di distro i file compilati
/// (e i Makefile che qmake ha scritto con i percorsi di un'altra Qt) si tolgono.
fn clean_in_source(dir: &Path, sys: BuildSystem) {
    use crate::detect::BuildSystem as B;
    if !matches!(sys, B::QMake | B::Autotools | B::Autogen | B::Makefile) || !["Makefile", "GNUmakefile", "makefile"].iter().any(|f| dir.join(f).is_file()) {
        return;
    }
    let quiet = |target: &str| {
        std::process::Command::new("timeout")
            .args(["60", "make", "-s", target])
            .current_dir(dir)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    };
    // Nei Makefile scritti a mano «distclean» a volte toglie anche file dei sorgenti.
    if sys == B::Makefile || !quiet("distclean") {
        quiet("clean");
    }
    if sys == B::QMake {
        clean_qmake(dir, true);
    }
}

/// Toglie i Makefile scritti da qmake in tutte le cartelle del progetto (rilanciandolo, qmake
/// rifà solo il primo) e, con `objects`, anche ciò che quei Makefile hanno compilato: un file
/// di moc fatto con un'altra versione di Qt non si compila più.
pub fn clean_qmake(dir: &Path, objects: bool) {
    let _ = std::fs::remove_file(dir.join(".qmake.stash"));
    for pro in crate::detect::qmake_files(dir) {
        let Some(d) = pro.parent() else { continue };
        let Ok(text) = std::fs::read_to_string(d.join("Makefile")) else { continue };
        if !text.contains("Generated by qmake") {
            continue;
        }
        if objects {
            for f in qmake_products(&text) {
                let _ = std::fs::remove_file(d.join(f));
            }
        }
        for m in ["Makefile", "Makefile.Release", "Makefile.Debug", ".qmake.stash"] {
            let _ = std::fs::remove_file(d.join(m));
        }
    }
}

/// File compilati nominati da un Makefile di qmake: oggetti, sorgenti di moc e rcc, intestazioni
/// precompilate (fatte con un altro compilatore non valgono più).
fn qmake_products(makefile: &str) -> Vec<&str> {
    let mut v: Vec<&str> = makefile
        .split_whitespace()
        .filter(|t| {
            let name = t.rsplit('/').next().unwrap_or(t);
            let made = (t.ends_with(".o") && !t.contains('*')) || t.contains(".gch/") || (name.starts_with("moc_") || name.starts_with("qrc_")) && (name.ends_with(".cpp") || name.ends_with(".h"));
            made && !t.starts_with('/') && !t.contains("..") && !t.contains('$')
        })
        .collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// Prepara la cartella per una compilazione «sul sistema» o «nel contenitore».
/// Ritorna true se ha dovuto cancellare una compilazione fatta dall'altra parte.
pub fn claim_build_dir(dir: &Path, sys: BuildSystem, in_container: bool) -> bool {
    let want_owned = if in_container {
        container_label()
    } else {
        "sistema".to_string()
    };
    let want = want_owned.as_str();
    let marker = origin_file(dir, sys);
    let have = std::fs::read_to_string(&marker).unwrap_or_default();
    let have = have.trim();
    let configured = crate::detect::is_configured(sys, dir);
    // Senza segno: sul sistema si tiene tutto (compilazioni di versioni precedenti, la
    // configurazione si rifà e la compilazione riprende). Nel contenitore invece una
    // compilazione senza segno viene dal sistema (il contenitore il segno lo scrive sempre):
    // riusarla vorrebbe dire ricompilare con le librerie sbagliate.
    let foreign = if have.is_empty() {
        in_container && configured
    } else {
        have != want
    };
    let mut wiped = false;
    if foreign {
        // CMake, meson e waf compilano in una cartella a parte: quella dell'altra origine si
        // mette da parte e si riprende quando si torna lì (niente ricompilazione da zero).
        let movable: &[&str] = match sys {
            BuildSystem::Waf => &["build"],
            BuildSystem::CMake | BuildSystem::Meson => &[crate::detect::BUILD_DIR],
            _ => &[],
        };
        if movable.is_empty() {
            clean_in_source(dir, sys);
            let _ = crate::cleanup::remove_tree(&dir.join(crate::detect::BUILD_DIR));
        } else {
            let have_label = if have.is_empty() { "sistema" } else { have };
            let parked_have = dir.join(PARKED_DIR).join(have_label);
            let parked_want = dir.join(PARKED_DIR).join(want);
            let _ = crate::cleanup::remove_tree(&parked_have);
            let _ = std::fs::create_dir_all(&parked_have);
            for m in movable {
                if dir.join(m).exists() {
                    let _ = std::fs::rename(dir.join(m), parked_have.join(m));
                }
                if parked_want.join(m).exists() {
                    let _ = std::fs::rename(parked_want.join(m), dir.join(m));
                }
            }
            let _ = crate::cleanup::remove_tree(&parked_want);
        }
        if matches!(sys, BuildSystem::Autotools | BuildSystem::Autogen) {
            let _ = std::fs::remove_file(dir.join("config.status"));
        }
        // «Ricomincio da capo» solo se non c'era una compilazione messa da parte da riprendere.
        wiped = std::fs::read_to_string(&marker).map_or(true, |t| t.trim() != want);
    }
    let _ = std::fs::create_dir_all(dir.join(crate::detect::BUILD_DIR));
    if let Some(p) = marker.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    let _ = std::fs::write(&marker, want);
    wiped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_compilati_da_qmake() {
        let m = "OBJECTS = .obj/main.o \\\n\t\t.obj/moc_win.o\nx: .moc/moc_win.cpp src/main.cpp /usr/lib/crt1.o ../a.o $(OBJ)/b.o\n\t-$(DEL_FILE) *.o";
        assert_eq!(super::qmake_products(m), [".moc/moc_win.cpp", ".obj/main.o", ".obj/moc_win.o"]);
    }

    #[test]
    fn origin_switch_wipes() {
        let d = std::env::temp_dir().join(format!("ci-resume-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("_build-ci")).unwrap();
        std::fs::write(d.join("_build-ci/CMakeCache.txt"), "x").unwrap();
        // Prima volta sul sistema: si tiene tutto.
        assert!(!claim_build_dir(&d, BuildSystem::CMake, false));
        assert!(d.join("_build-ci/CMakeCache.txt").exists());
        // Stessa origine: si riprende.
        assert!(!claim_build_dir(&d, BuildSystem::CMake, false));
        // Passaggio al contenitore: la compilazione del sistema si mette da parte.
        assert!(claim_build_dir(&d, BuildSystem::CMake, true));
        assert!(
            d.join("_build-ci-altro/sistema/_build-ci/CMakeCache.txt")
                .exists()
        );
        assert!(!d.join("_build-ci/CMakeCache.txt").exists());
        let ctr = container_label();
        std::fs::write(d.join("_build-ci/CMakeCache.txt"), "contenitore").unwrap();
        // Ritorno al sistema: si riprende quella messa da parte.
        assert!(!claim_build_dir(&d, BuildSystem::CMake, false));
        assert_eq!(
            std::fs::read_to_string(d.join("_build-ci/CMakeCache.txt")).unwrap(),
            "x"
        );
        assert!(
            d.join("_build-ci-altro").join(&ctr).join("_build-ci/CMakeCache.txt")
                .exists()
        );
        // E di nuovo nel contenitore: si riprende quella del contenitore.
        assert!(!claim_build_dir(&d, BuildSystem::CMake, true));
        assert_eq!(
            std::fs::read_to_string(d.join("_build-ci/CMakeCache.txt")).unwrap(),
            "contenitore"
        );
        let _ = std::fs::remove_dir_all(d.join("_build-ci-altro"));
        // Cartella senza segno sul sistema (versioni vecchie dell'app): si tiene.
        std::fs::write(d.join("_build-ci/CMakeCache.txt"), "x").unwrap();
        let _ = std::fs::remove_file(d.join("_build-ci/.origine"));
        assert!(!claim_build_dir(&d, BuildSystem::CMake, false));
        assert!(d.join("_build-ci/CMakeCache.txt").exists());
        // Senza segno nel contenitore: viene dal sistema, si riparte da zero.
        let _ = std::fs::remove_file(d.join("_build-ci/.origine"));
        assert!(claim_build_dir(&d, BuildSystem::CMake, true));
        assert!(!d.join("_build-ci/CMakeCache.txt").exists());
        assert!(
            d.join("_build-ci-altro/sistema/_build-ci/CMakeCache.txt")
                .exists()
        );
        assert!(!is_container_build(&d, BuildSystem::CMake));
        let _ = std::fs::remove_dir_all(&d);
    }
}
