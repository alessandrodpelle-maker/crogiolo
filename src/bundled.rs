//! Librerie che il progetto può portare con sé: opzioni come «USE_BUNDLED_FOO» o
//! «USE_SYSTEM_FOO» (CMake) e «system-foo» (meson). Si usano quando nessun pacchetto della
//! distro fornisce la libreria: il progetto compila la sua copia.

use crate::deps::Missing;
use crate::detect::BuildSystem;
use std::path::{Path, PathBuf};

/// Solo lettere e cifre minuscole, senza «lib» all'inizio né versione in fondo.
fn plain(n: &str) -> String {
    let s: String = n.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_lowercase();
    let s = s.strip_prefix("lib").unwrap_or(&s);
    s.trim_end_matches(|c: char| c.is_ascii_digit()).to_string()
}

/// L'opzione sceglie tra la copia del progetto e quella del sistema? Ritorna il valore che
/// dà la copia del progetto e il nome della libreria scritto nell'opzione.
fn choice(option: &str) -> Option<(bool, String)> {
    let words: Vec<String> = option.split(['_', '-']).map(str::to_lowercase).collect();
    // Le prove («WITH_SYSTEM_PYTHON_TESTS») non sono una copia della libreria.
    if words.iter().any(|w| ["test", "tests", "testing"].contains(&w.as_str())) {
        return None;
    }
    let own = ["bundled", "internal", "vendored", "embedded", "bundle", "vendor"];
    let system = ["system", "external"];
    let on = if words.iter().any(|w| own.contains(&w.as_str())) {
        true
    } else if words.iter().any(|w| system.contains(&w.as_str())) {
        false
    } else {
        return None;
    };
    let skip = ["use", "with", "enable", "build", "prefer", "force", "libs", "lib", "libraries", "deps", "dependencies", "all"];
    let rest: String = words
        .iter()
        .filter(|w| !own.contains(&w.as_str()) && !system.contains(&w.as_str()) && !skip.contains(&w.as_str()))
        .cloned()
        .collect();
    Some((on, plain(&rest)))
}

/// Opzioni di configurazione che fanno usare al progetto la sua copia di quello che manca.
pub fn options(dir: &Path, sys: BuildSystem, missing: &[Missing]) -> Vec<String> {
    let names: Vec<(&str, String)> = missing
        .iter()
        .filter(|m| !matches!(m, Missing::Program(_) | Missing::PyModule(_) | Missing::Gir(_)))
        .map(|m| (m.name(), plain(m.name().rsplit('/').next().unwrap_or("").trim_end_matches(".h"))))
        .filter(|(_, p)| p.len() > 1)
        .collect();
    if names.is_empty() {
        return vec![];
    }
    let mut out: Vec<String> = Vec::new();
    match sys {
        BuildSystem::CMake => {
            for f in crate::prescan::build_files(dir, &["CMakeLists.txt"]) {
                let Ok(text) = std::fs::read_to_string(&f) else { continue };
                for args in crate::prescan::calls(&text, "option", true).into_iter().chain(crate::prescan::calls(&text, "cmake_dependent_option", true)) {
                    let Some(opt) = args.split_whitespace().next() else { continue };
                    let Some((on, lib)) = choice(opt) else { continue };
                    if matches(&lib, opt, &names, &text) {
                        push(&mut out, format!("-D{opt}={}", if on { "ON" } else { "OFF" }));
                    }
                }
            }
        }
        BuildSystem::Meson => {
            for f in ["meson_options.txt", "meson.options"] {
                let Ok(text) = std::fs::read_to_string(dir.join(f)) else { continue };
                for args in crate::prescan::calls(&text, "option", false) {
                    let Some(opt) = args.split(['\'', '"']).nth(1) else { continue };
                    let Some((on, lib)) = choice(opt) else { continue };
                    if args.contains("boolean") && matches(&lib, opt, &names, "") {
                        push(&mut out, format!("-D{opt}={on}"));
                    }
                }
            }
        }
        _ => {}
    }
    out
}

/// La funzione che ha bisogno di questa libreria è facoltativa per il progetto stesso, anche se è
/// accesa in partenza: «set(WITH_PDAL TRUE CACHE BOOL …)» e «if(WITH_PDAL) find_package(PDAL REQUIRED)»
/// (QGIS). Le opzioni CMake che la spengono.
pub fn optional_off(dir: &Path, missing: &[Missing]) -> Vec<String> {
    let names: Vec<&str> = missing.iter().filter(|m| matches!(m, Missing::CMake(_) | Missing::PkgConfig(_))).map(Missing::name).collect();
    if names.is_empty() {
        return vec![];
    }
    let texts: Vec<String> = crate::prescan::build_files(dir, &["CMakeLists.txt"]).iter().filter_map(|f| std::fs::read_to_string(f).ok()).collect();
    let mut switches: Vec<String> = Vec::new();
    for t in &texts {
        switches.extend(crate::prescan::calls(t, "option", true).iter().filter_map(|a| a.split_whitespace().next().map(str::to_string)));
        switches.extend(crate::prescan::calls(t, "set", true).iter().filter_map(|a| {
            let w: Vec<&str> = a.split_whitespace().take(4).collect();
            matches!(w.as_slice(), [_, "TRUE" | "ON" | "1", "CACHE", "BOOL"]).then(|| w[0].to_string())
        }));
    }
    let mut out = Vec::new();
    for t in &texts {
        for v in guards(t, &names).into_iter().filter(|v| switches.contains(v)) {
            push(&mut out, format!("-D{v}=OFF"));
        }
    }
    out
}

/// Per ogni ricerca di una di queste librerie, la variabile del «if(VAR)» più vicino che la racchiude.
fn guards(text: &str, names: &[&str]) -> Vec<String> {
    let mut open: Vec<Option<String>> = Vec::new();
    let mut out = Vec::new();
    for l in text.lines().map(|l| l.split('#').next().unwrap_or("").trim()) {
        let Some((word, args)) = l.split_once('(') else { continue };
        let args: Vec<&str> = args.split([' ', ')', '\t']).filter(|w| !w.is_empty()).collect();
        match word.trim().to_lowercase().as_str() {
            // Solo «if(VAR)» e «if(VAR AND …)»: spegnere VAR toglie di sicuro quel pezzo.
            "if" => open.push(match args.as_slice() {
                [v] | [v, "AND", ..] if !args.contains(&"OR") => Some(v.to_string()),
                _ => None,
            }),
            "else" | "elseif" => {
                if let Some(x) = open.last_mut() {
                    *x = None;
                }
            }
            "endif" => {
                open.pop();
            }
            "find_package" | "pkg_check_modules" | "pkg_search_module" | "pkg_check_imported_targets" => {
                let asked = |w: &&str| names.contains(&w.split(['>', '=', '<']).next().unwrap_or(w));
                if args.iter().any(asked)
                    && let Some(v) = open.iter().rev().flatten().next()
                {
                    push(&mut out, v.clone());
                }
            }
            _ => {}
        }
    }
    out
}

/// Il pacchetto è installato, ma la distro mette il suo «NomeConfig.cmake» dove CMake non guarda
/// (OpenColorIO su Ubuntu sta in /usr/share/cmake, senza la sua cartella): «-DNome_DIR=cartella».
pub fn config_dirs(missing: &[Missing], roots: &[&Path]) -> Vec<String> {
    let names: Vec<&str> = missing.iter().filter_map(|m| if let Missing::CMake(n) = m { Some(n.as_str()) } else { None }).collect();
    if names.is_empty() {
        return vec![];
    }
    let mut out = Vec::new();
    for root in roots {
        for f in crate::package::list_files(root).into_iter().map(|f| root.join(f)) {
            let (Some(file), Some(dir)) = (f.file_name().and_then(|n| n.to_str()), f.parent()) else { continue };
            for n in &names {
                if file == format!("{n}Config.cmake") || file == format!("{}-config.cmake", n.to_lowercase()) {
                    let prefix = format!("-D{n}_DIR=");
                    if !out.iter().any(|o: &String| o.starts_with(&prefix)) {
                        push(&mut out, format!("{prefix}{}", dir.display()));
                    }
                }
            }
        }
    }
    out
}

/// I file generati da CMake ricordano la cartella per cui sono stati scritti e da lì calcolano i
/// percorsi: se la distro li ha spostati, intestazioni e librerie risultano altrove («/include»).
/// Li copia nella cartella giusta, se è libera, e la ritorna.
pub fn back_in_place(dir: &Path) -> Option<PathBuf> {
    let files: Vec<PathBuf> = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).filter(|f| f.extension().is_some_and(|e| e == "cmake")).collect();
    let to = files.iter().filter_map(|f| std::fs::read_to_string(f).ok()).find_map(|t| written_for(&t))?;
    if to == dir || to.exists() || std::fs::create_dir_all(&to).is_err() {
        return None;
    }
    files.iter().all(|f| f.file_name().is_some_and(|n| std::fs::copy(f, to.join(n)).is_ok())).then_some(to)
}

fn written_for(text: &str) -> Option<PathBuf> {
    let (_, rest) = text.split_once("get_filename_component(_realOrig \"")?;
    let dir = rest.split('"').next().filter(|d| d.starts_with("/usr/"))?;
    Some(PathBuf::from(dir))
}

/// «Imported target "X" includes non-existent path "/usr/include/opencv4"»: le cartelle.
pub fn missing_includes(output: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for (i, l) in output.iter().enumerate().filter(|(_, l)| l.contains("includes non-existent path")) {
        let path = std::iter::once(l.rsplit("path").next().unwrap_or("")).chain(output[i + 1..].iter().take(3).map(String::as_str)).find_map(|l| {
            let p = l.trim().strip_prefix('"')?.strip_suffix('"')?;
            (p.starts_with("/usr/") && !p.contains("..")).then(|| p.to_string())
        });
        if let Some(p) = path {
            push(&mut out, p);
        }
    }
    out
}

/// «file INSTALL cannot find "/usr/lib/python3/dist-packages/Cython"»: file del sistema che
/// l'installazione del progetto copia nel programma e che qui non ci sono.
pub fn uninstallable(output: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for i in (0..output.len()).filter(|i| output[*i].contains("INSTALL cannot find")) {
        let path = output[i..].iter().take(4).find_map(|l| l.split('"').nth(1)).filter(|p| p.starts_with("/usr/") && !p.contains(".."));
        if let Some(p) = path {
            push(&mut out, p.to_string());
        }
    }
    out
}

/// Il programma non parte e ha dentro due copie della stessa libreria: la sua, compilata nel
/// programma, e quella della distro, portata da un'altra libreria («flag 'v' was defined more than
/// once», Blender con glog). Le opzioni che gli fanno usare solo quella della distro. `libs`: nomi
/// dei file delle librerie nell'AppImage.
pub fn system_copies(dir: &Path, sys: BuildSystem, libs: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    if sys != BuildSystem::CMake {
        return out;
    }
    let present: Vec<String> = libs.iter().filter_map(|l| l.split_once(".so")).map(|(n, _)| plain(n)).collect();
    let text = std::fs::read_to_string(dir.join("CMakeLists.txt")).unwrap_or_default();
    for args in crate::prescan::calls(&text, "option", true) {
        let Some(opt) = args.split_whitespace().next() else { continue };
        let Some((own, lib)) = choice(opt) else { continue };
        let uses_own = args.trim_end().ends_with(if own { "ON" } else { "OFF" });
        if uses_own && lib.len() > 2 && present.contains(&lib) {
            push(&mut out, format!("-D{opt}={}", if own { "OFF" } else { "ON" }));
        }
    }
    out
}

/// Il progetto CMake cerca una versione precisa di Python, scritta in una variabile che si può
/// cambiare («set(PYTHON_VERSION 3.13 CACHE STRING …)», Blender), e qui c'è un'altra: l'opzione con
/// quella giusta, come fanno le distro, e la versione che il progetto si aspettava.
pub fn python_version(dir: &Path, missing: &[Missing], here: &str) -> Option<(String, String)> {
    if here.is_empty() || !missing.iter().any(|m| m.name().to_lowercase().contains("python")) {
        return None;
    }
    let mut files = crate::prescan::build_files(dir, &["CMakeLists.txt"]);
    files.extend(crate::package::list_files(&dir.join("cmake")).into_iter().map(|f| dir.join("cmake").join(f)));
    files.extend(crate::package::list_files(&dir.join("build_files")).into_iter().map(|f| dir.join("build_files").join(f)));
    files.retain(|f| f.file_name().is_some_and(|n| n == "CMakeLists.txt" || n.to_string_lossy().ends_with(".cmake")));
    files.iter().filter_map(|f| std::fs::read_to_string(f).ok()).find_map(|t| asked_python(&t)).filter(|(_, v)| v != here).map(|(name, v)| (format!("-D{name}={here}"), v))
}

fn asked_python(text: &str) -> Option<(String, String)> {
    let sets = crate::prescan::calls(text, "set", true);
    let words = |a: &str| a.split_whitespace().map(|w| w.trim_matches('"').to_string()).collect::<Vec<_>>();
    let sets: Vec<Vec<String>> = sets.iter().map(|a| words(a)).collect();
    let ask = sets.iter().find(|w| w.len() > 2 && w[0].to_uppercase().ends_with("PYTHON_VERSION") && w[2] == "CACHE")?;
    let value = match ask[1].strip_prefix("${").and_then(|v| v.strip_suffix('}')) {
        Some(var) => sets.iter().find(|w| w.len() == 2 && w[0] == var)?[1].clone(),
        None => ask[1].clone(),
    };
    value.starts_with("3.").then(|| (ask[0].clone(), value))
}

/// Opzioni accese di base ma pensate per una versione precisa della distro, che non è questa
/// («ubuntu-bionic-patched-vte»): si spengono.
pub fn other_release(dir: &Path, sys: BuildSystem, codename: &str) -> Vec<String> {
    const RELEASES: &[&str] = &[
        "trusty", "xenial", "bionic", "focal", "jammy", "noble", "jessie", "stretch", "buster", "bullseye", "bookworm", "trixie",
    ];
    let other = |opt: &str| opt.to_lowercase().split(['_', '-']).any(|w| RELEASES.contains(&w) && w != codename);
    let mut out: Vec<String> = Vec::new();
    match sys {
        BuildSystem::CMake => {
            let text = std::fs::read_to_string(dir.join("CMakeLists.txt")).unwrap_or_default();
            for args in crate::prescan::calls(&text, "option", true) {
                if let Some(opt) = args.split_whitespace().next().filter(|o| other(o) && args.trim_end().ends_with("ON")) {
                    push(&mut out, format!("-D{opt}=OFF"));
                }
            }
        }
        BuildSystem::Meson => {
            for f in ["meson_options.txt", "meson.options"] {
                let Ok(text) = std::fs::read_to_string(dir.join(f)) else { continue };
                for args in crate::prescan::calls(&text, "option", false) {
                    let on = args.contains("boolean") && !args.split("value").nth(1).is_some_and(|v| v.trim_start_matches([' ', ':']).starts_with("false"));
                    if let Some(opt) = args.split(['\'', '"']).nth(1).filter(|o| on && other(o)) {
                        push(&mut out, format!("-D{opt}=false"));
                    }
                }
            }
        }
        _ => {}
    }
    out
}

fn push(out: &mut Vec<String>, o: String) {
    if !out.contains(&o) {
        out.push(o);
    }
}

/// L'opzione riguarda una delle librerie che mancano? Per nome, oppure perché il progetto la
/// cerca nel blocco «if(OPZIONE) … endif()» (mtxclient si cerca con il nome MatrixClient).
fn matches(lib: &str, opt: &str, names: &[(&str, String)], text: &str) -> bool {
    if lib.is_empty() {
        // Opzione unica per tutte le librerie (USE_SYSTEM_LIBS).
        return true;
    }
    if names.iter().any(|(_, p)| p == lib || (lib.len() > 3 && p.contains(lib)) || (p.len() > 3 && lib.contains(p.as_str()))) {
        return true;
    }
    let lines: Vec<&str> = text.lines().collect();
    lines.iter().enumerate().any(|(i, l)| {
        let l = l.trim();
        l.to_lowercase().starts_with("if")
            && l.contains(opt)
            && lines[i + 1..]
                .iter()
                .take(40)
                .take_while(|x| !x.trim().to_lowercase().starts_with("endif"))
                .any(|x| {
                    let x = x.trim().to_lowercase();
                    (x.starts_with("find_package") || x.starts_with("pkg_"))
                        && names.iter().any(|(n, _)| {
                            x.split(|c: char| !(c.is_ascii_alphanumeric() || "-_.+".contains(c))).any(|w| w == n.to_lowercase())
                        })
                })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn due_copie_della_stessa_libreria() {
        let d = std::env::temp_dir().join(format!("ci-due-copie-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("CMakeLists.txt"), "option(WITH_SYSTEM_GLOG \"Use system-wide Glog\" OFF)\noption(WITH_SYSTEM_BULLET \"x\" OFF)\noption(WITH_SYSTEM_FREETYPE \"x\" ON)\n").unwrap();
        let libs = ["libglog.so.2", "libfreetype.so.6"].map(String::from);
        assert_eq!(super::system_copies(&d, BuildSystem::CMake, &libs), ["-DWITH_SYSTEM_GLOG=ON"]);
        std::fs::remove_dir_all(&d).unwrap();
        let log = ["  file INSTALL cannot find \"/usr/lib/python3/dist-packages/Cython\": No such".to_string()];
        assert!(crate::deps::is_relevant(&log[0]));
        assert_eq!(super::uninstallable(&log), ["/usr/lib/python3/dist-packages/Cython"]);
    }

    #[test]
    fn librerie_della_distro_con_percorsi_sbagliati() {
        let t = "get_filename_component(_realOrig \"/usr/lib/x86_64-linux-gnu/cmake/OpenColorIO\" REALPATH)\n";
        assert_eq!(super::written_for(t), Some("/usr/lib/x86_64-linux-gnu/cmake/OpenColorIO".into()));
        let log: Vec<String> = ["  Imported target \"O::O\" includes non-existent path", "", "    \"/usr/include/opencv4\"", "", "  Imported target \"C::C\" includes non-existent path", "", "    \"/include\""]
            .map(String::from)
            .to_vec();
        // Come nel lavoro vero: arrivano solo le righe tenute in memoria.
        let log: Vec<String> = log.into_iter().filter(|l| crate::deps::is_relevant(l)).collect();
        assert_eq!(super::missing_includes(&log), ["/usr/include/opencv4"]);
    }

    #[test]
    fn configurazione_dove_cmake_non_guarda() {
        let d = std::env::temp_dir().join(format!("ci-config-cmake-{}", std::process::id()));
        std::fs::create_dir_all(d.join("cmake")).unwrap();
        std::fs::write(d.join("cmake/OpenColorIOConfig.cmake"), "").unwrap();
        let missing = [crate::deps::Missing::CMake("OpenColorIO".into()), crate::deps::Missing::CMake("OSL".into())];
        assert_eq!(super::config_dirs(&missing, &[&d]), [format!("-DOpenColorIO_DIR={}", d.join("cmake").display())]);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn versione_di_python() {
        let t = "set(_PYTHON_VERSION_SUPPORTED 3.13)\nset(PYTHON_VERSION ${_PYTHON_VERSION_SUPPORTED} CACHE STRING \"Python Version (major)\")\n";
        assert_eq!(super::asked_python(t), Some(("PYTHON_VERSION".into(), "3.13".into())));
        assert_eq!(super::asked_python("set(PYTHON_VERSION 3.13)\n"), None);
        assert_eq!(super::choice("WITH_SYSTEM_PYTHON_TESTS"), None);
    }

    #[test]
    fn opzioni_per_le_librerie_del_progetto() {
        let d = std::env::temp_dir().join(format!("ci-bundled-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            d.join("CMakeLists.txt"),
            "option(USE_BUNDLED_MTXCLIENT \"copia\" OFF)\noption(USE_SYSTEM_SPDLOG \"\" ON)\n\
             option(USE_BUNDLED_CMARK \"\" OFF)\noption(BUILD_DOCS \"\" ON)\n\
             if(USE_BUNDLED_MTXCLIENT)\n  FetchContent_Declare(x)\nelse()\n  find_package(MatrixClient 0.10 REQUIRED)\nendif()\n",
        )
        .unwrap();
        let o = |m: Missing| options(&d, BuildSystem::CMake, &[m]);
        assert_eq!(o(Missing::CMake("MatrixClient".into())), ["-DUSE_BUNDLED_MTXCLIENT=ON"]);
        assert_eq!(o(Missing::CMake("spdlog".into())), ["-DUSE_SYSTEM_SPDLOG=OFF"]);
        assert_eq!(o(Missing::PkgConfig("libcmark".into())), ["-DUSE_BUNDLED_CMARK=ON"]);
        assert!(o(Missing::CMake("Qt6Svg".into())).is_empty());
        std::fs::write(d.join("meson_options.txt"), "option('system-fmt', type: 'boolean', value: true)\noption('docs', type: 'boolean')\n").unwrap();
        assert_eq!(options(&d, BuildSystem::Meson, &[Missing::PkgConfig("fmt".into())]), ["-Dsystem-fmt=false"]);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn funzione_facoltativa_senza_libreria() {
        let d = std::env::temp_dir().join(format!("ci-facoltativa-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let t = "set (WITH_PDAL TRUE CACHE BOOL \"Determines whether\")\noption(WITH_X \"x\" ON)\nif (WITH_CORE)\n  if (WITH_PDAL)\n    if (NOT MSVC)\n      find_package(ZSTD REQUIRED)\n    endif()\n    find_package(PDAL REQUIRED) # provider\n  endif()\n  if(WITH_X)\n  else()\n    find_package(Altra REQUIRED)\n  endif()\n  find_package(Proj REQUIRED)\nendif()\n";
        std::fs::write(d.join("CMakeLists.txt"), t).unwrap();
        let f = |n: &str| optional_off(&d, &[Missing::CMake(n.into())]);
        assert_eq!(f("PDAL"), ["-DWITH_PDAL=OFF"]);
        assert_eq!(f("ZSTD"), ["-DWITH_PDAL=OFF"]);
        assert!(f("Altra").is_empty());
        // WITH_CORE non è un'opzione dichiarata.
        assert!(f("Proj").is_empty());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn opzioni_di_un_altra_versione() {
        let d = std::env::temp_dir().join(format!("ci-altra-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let t = "option ('ubuntu-bionic-patched-vte', type : 'boolean', value : true)\noption ('jammy-x', type : 'boolean', value : false)\noption ('with-gpg', type : 'boolean', value : true)";
        std::fs::write(d.join("meson_options.txt"), t).unwrap();
        assert_eq!(other_release(&d, BuildSystem::Meson, "noble"), ["-Dubuntu-bionic-patched-vte=false"]);
        assert!(other_release(&d, BuildSystem::Meson, "bionic").is_empty());
        let _ = std::fs::remove_dir_all(d);
    }
}
