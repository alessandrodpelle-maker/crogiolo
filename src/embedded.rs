//! Programmi compilati (C, C++, Vala) che eseguono anche codice Python: plugin caricati con
//! libpeas (gli editor e i visori di GNOME e di Linux Mint) o la libreria di Python collegata al
//! programma. Linuxdeploy non vede né l'interprete né il caricatore dei plugin: su un altro PC il
//! programma parte, ma i suoi plugin no.

use std::path::{Path, PathBuf};

use crate::glibdata::links;
use crate::runner::Ctx;

/// Il file .plugin (libpeas) chiede il caricatore Python?
fn python_plugin(text: &str) -> bool {
    text.lines().filter_map(|l| l.split_once('=')).any(|(k, v)| k.trim() == "Loader" && v.trim().trim_start_matches('"').starts_with("python"))
}

/// Tra i file installati c'è un plugin libpeas scritto in Python?
fn has_python_plugins(appdir: &Path) -> bool {
    crate::package::list_files(appdir)
        .iter()
        .filter(|f| f.extension().is_some_and(|e| e == "plugin"))
        .any(|f| std::fs::read_to_string(appdir.join(f)).is_ok_and(|t| python_plugin(&t)))
}

/// Versione di libpeas usata («1.0», «2»): dà il nome alla cartella dei caricatori.
fn peas_version(linked: &[PathBuf]) -> Option<&'static str> {
    if links(linked, "libpeas-1.0.so") {
        Some("1.0")
    } else {
        links(linked, "libpeas-2.so").then_some("2")
    }
}

/// Tra le cartelle del programma ci sono script Python che avvia lui, uno per plugin (GIMP:
/// «usr/lib/…/gimp/3.0/plug-ins/foggify/foggify.py», eseguibile e con «#!/usr/bin/env python3»)?
/// Con il Python del PC non vanno: userebbe i suoi moduli con le librerie dell'AppImage.
fn has_python_scripts(appdir: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    crate::package::list_files(appdir).iter().any(|f| {
        let s = f.to_string_lossy();
        let place = s.starts_with("usr/lib") || s.contains("plug-in") || s.contains("plugin");
        let p = appdir.join(f);
        // I programmi in usr/bin sono comandi a parte; in usr/lib/python3 ci sono moduli.
        place
            && !s.contains("/python3")
            && !s.contains("/gdb/")
            && std::fs::metadata(&p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            && crate::package::is_python_script(&p)
    })
}

/// Il programma compilato esegue Python e gli serve l'interprete dentro l'AppImage?
pub fn runs_python(appdir: &Path, linked: &[PathBuf]) -> bool {
    links(linked, "libpython3") || has_python_scripts(appdir) || (peas_version(linked).is_some() && has_python_plugins(appdir))
}

/// Cartelle con il caricatore Python di libpeas.
fn loader_dirs(version: &str) -> Vec<PathBuf> {
    let mut bases = vec![PathBuf::from("/usr/lib"), PathBuf::from("/usr/lib64")];
    bases.extend(std::fs::read_dir("/usr/lib").into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.to_string_lossy().ends_with("-linux-gnu")));
    bases
        .into_iter()
        .map(|b| b.join(format!("libpeas-{version}/loaders")))
        .filter(|d| std::fs::read_dir(d).is_ok_and(|r| r.flatten().any(|e| e.file_name().to_string_lossy().contains("python"))))
        .collect()
}

/// I caricatori di plugin da mettere nell'AppImage; si installano se mancano.
pub fn peas_loaders(appdir: &Path, linked: &[PathBuf], ctx: &Ctx) -> Vec<PathBuf> {
    let Some(version) = peas_version(linked).filter(|_| has_python_plugins(appdir)) else { return vec![] };
    let mut dirs = loader_dirs(version);
    if dirs.is_empty() && crate::pkgmgr::current() == crate::pkgmgr::Pm::Apt {
        let names: Vec<String> = crate::runner::capture("apt-cache", &["pkgnames", &format!("libpeas-{version}")])
            .unwrap_or_default()
            .lines()
            .filter(|n| n.contains("python3") && n.contains("loader"))
            .map(String::from)
            .collect();
        let pm = crate::pkgmgr::current();
        let missing = pm.missing(&pm.available(&names));
        if !missing.is_empty() {
            crate::install_missing(missing, "Installazione del caricatore dei plugin Python", ctx);
            dirs = loader_dirs(version);
        }
    }
    if dirs.is_empty() {
        ctx.line("  ⚠ Il programma ha plugin in Python, ma la distro non ha il loro caricatore: non funzioneranno.");
    }
    dirs
}

/// Librerie GObject che servono a libpeas per dialogare con i plugin.
pub fn peas_namespaces(linked: &[PathBuf]) -> Vec<(String, Option<String>)> {
    match peas_version(linked) {
        Some("1.0") => {
            let mut v = vec![("Peas".to_string(), Some("1.0".to_string()))];
            if links(linked, "libpeas-gtk-1.0") {
                v.push(("PeasGtk".into(), Some("1.0".into())));
            }
            v
        }
        Some(_) => vec![("Peas".into(), Some("2".into()))],
        None => vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_libpeas() {
        assert!(python_plugin("[Plugin]\nLoader=python3\nModule=textsize\n"));
        assert!(python_plugin("Loader = python\n"));
        assert!(!python_plugin("[Plugin]\nLoader=C\nModule=docinfo\nDescription=python\n"));
        let l = |s: &str| vec![PathBuf::from("/usr/lib/x86_64-linux-gnu").join(s)];
        assert_eq!(peas_version(&l("libpeas-1.0.so.0")), Some("1.0"));
        assert_eq!(peas_version(&l("libpeas-2.so.0")), Some("2"));
        assert_eq!(peas_namespaces(&l("libgtk-3.so.0")), vec![]);
        assert!(runs_python(Path::new("/non-esiste"), &l("libpython3.12.so.1.0")));
    }

    #[test]
    fn plugin_avviati_come_script() {
        use std::os::unix::fs::PermissionsExt;
        let d = std::env::temp_dir().join(format!("ci-plugin-py-{}", std::process::id()));
        let p = d.join("usr/lib/x/gimp/3.0/plug-ins/foggify/foggify.py");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "#!/usr/bin/env python3\nimport gi\n").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!runs_python(&d, &[]));
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(runs_python(&d, &[]));
        let _ = std::fs::remove_dir_all(&d);
    }
}
