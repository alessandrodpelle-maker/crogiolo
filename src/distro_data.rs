//! Dati di un programma che i suoi sorgenti non contengono (suoni e livelli di un gioco, ROM
//! libere, icone tolte dall'archivio): la distro li mette in un pacchetto a parte («foo-data»,
//! «foo-common»), che si installa nel contenitore e si copia nell'AppImage. Si usa solo se il
//! programma da solo non parte, o se è stato compilato con le opzioni della distro che lo dicono.

use crate::builddep;
use crate::pkgmgr;
use crate::runner::{self, Ctx};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// Il programma è compilato per cercare i dati in una cartella della distro.
pub static WANTED: AtomicBool = AtomicBool::new(false);

const SUFFIXES: [&str; 11] = ["-data", "-common", "-assets", "-music", "-levels", "-sounds", "-maps", "-roms", "-graphics", "-resources", "-files"];

fn is_data(name: &str) -> bool {
    SUFFIXES.iter().any(|s| name.ends_with(s))
}

/// Pacchetti di dati chiesti dal programma stesso, da aggiungere e già aggiunti.
static ASKED: Mutex<(Vec<String>, Vec<String>)> = Mutex::new((Vec::new(), Vec::new()));

/// «cannot find kmahjongg resources. Is kdegames-mahjongg-data installed?»: il pacchetto di dati
/// che il programma chiede in un messaggio.
pub fn named_in(text: &str) -> Option<String> {
    text.lines().filter(|l| l.contains(" installed") || l.contains("install ")).find_map(|l| {
        l.split(|c: char| !(c.is_ascii_alphanumeric() || "-+.".contains(c)))
            .map(|w| w.trim_matches('.'))
            .find(|w| SUFFIXES.iter().any(|s| w.ends_with(s)) && w.starts_with(|c: char| c.is_ascii_lowercase()))
            .map(String::from)
    })
}

/// Il pacchetto chiesto si può aggiungere (anche con un nome un po' cambiato: «…-data-kf6»)?
/// Vero finché `install` non l'ha fatto.
pub fn ask(name: &str) -> bool {
    let pm = pkgmgr::current();
    if !crate::container::inside() || pm != pkgmgr::Pm::Apt {
        return false;
    }
    let mut all: Vec<String> = runner::capture("apt-cache", &["pkgnames", name]).unwrap_or_default().lines().map(String::from).collect();
    all.sort_by_key(|n| n.len());
    let Some(pkg) = pm.available(&all).into_iter().next() else { return false };
    let Ok(mut a) = ASKED.lock() else { return false };
    if a.1.contains(&pkg) {
        return false;
    }
    if !a.0.contains(&pkg) {
        a.0.push(pkg);
    }
    true
}

/// Il programma ha chiesto un pacchetto non ancora aggiunto.
pub fn asked() -> bool {
    ASKED.lock().is_ok_and(|a| !a.0.is_empty())
}

/// Pacchetti di dati nominati in un campo Depends («foo-data (= 1.0), a-basic | b-roms»). Di
/// quelli generici («adduser-common») non ci si fida: devono somigliare al programma o essere ROM.
fn data_depends(depends: &str, program: &str) -> Vec<String> {
    let root = program.split(['-', '.']).next().unwrap_or(program);
    depends
        .split([',', '|'])
        .filter_map(|d| d.split_whitespace().next())
        .map(|d| d.split(':').next().unwrap_or(d).to_string())
        .filter(|d| is_data(d) && (d.starts_with(root) || d.ends_with("-roms")))
        .collect()
}

/// Le cartelle più in alto, sotto quelle comuni a tutti i programmi, che contengono questi file.
fn top_dirs(files: &[String]) -> Vec<PathBuf> {
    const SHARED: [&str; 15] = [
        "doc", "man", "lintian", "applications", "icons", "pixmaps", "locale", "metainfo", "appdata", "bash-completion", "zsh", "fish", "menu",
        "mime", "bug",
    ];
    let mut out: Vec<PathBuf> = Vec::new();
    for f in files {
        let Some(rel) = f.strip_prefix("/usr/share/") else { continue };
        let parts: Vec<&str> = rel.split('/').collect();
        let deep = if parts[0] == "games" { 2 } else { 1 };
        if parts.len() <= deep || SHARED.contains(&parts[0]) {
            continue;
        }
        let d = Path::new("/usr/share").join(parts[..deep].join("/"));
        if !out.contains(&d) {
            out.push(d);
        }
    }
    out
}

/// Pacchetti di moduli che una libreria carica mentre il programma gira (uscite audio e MIDI,
/// formati…): il programma non vi è collegato, solo il pacchetto della distro li nomina.
fn module_depends(depends: &str) -> Vec<String> {
    const WORDS: [&str; 8] = ["plugin", "plugins", "backend", "backends", "module", "modules", "driver", "drivers"];
    let mut out: Vec<String> = Vec::new();
    for d in depends.split([',', '|']).filter_map(|d| d.split_whitespace().next()) {
        let d = d.split(':').next().unwrap_or(d);
        if d.split('-').skip(1).any(|w| WORDS.contains(&w)) && !out.iter().any(|o| o == d) {
            out.push(d.to_string());
        }
    }
    out
}

/// Le cartelle di moduli (.so in una sottocartella di /usr/lib/<architettura>) tra questi file.
fn module_dirs(files: &[String]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for f in files.iter().filter(|f| f.ends_with(".so")) {
        let Some(d) = Path::new(f).parent() else { continue };
        if module_rel(d).is_some() && !out.iter().any(|o| o == d) {
            out.push(d.to_path_buf());
        }
    }
    out
}

/// «drumstick2» per /usr/lib/x86_64-linux-gnu/drumstick2.
fn module_rel(dir: &Path) -> Option<PathBuf> {
    let rel = dir.strip_prefix("/usr/lib").ok()?;
    let mut parts = rel.components();
    let first = parts.next()?;
    let rel = if first.as_os_str().to_string_lossy().contains("-linux-gnu") { parts.as_path() } else { rel };
    (!rel.as_os_str().is_empty()).then(|| rel.to_path_buf())
}

/// Quello che un pacchetto della distro dichiara di usare.
fn depends(p: &str) -> String {
    runner::capture("apt-cache", &["show", "--no-all-versions", p])
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.strip_prefix("Depends: ").or_else(|| l.strip_prefix("Recommends: ")))
        .collect::<Vec<_>>()
        .join(", ")
}

/// I pacchetti di plugin di GStreamer in un campo Depends. Non quelli legati alla scheda grafica
/// del PC. Chi nomina PipeWire (la cattura dello schermo sotto Wayland) vuole anche il suo plugin.
fn gstreamer_depends(depends: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for d in depends.split([',', '|']).filter_map(|d| d.split_whitespace().next()) {
        let d = match d.split(':').next().unwrap_or(d) {
            "pipewire" => "gstreamer1.0-pipewire",
            d => d,
        };
        let skip = ["vaapi", "tools", "doc", "nvcodec"].iter().any(|s| d.contains(s));
        if d.starts_with("gstreamer1.0-") && !skip && !out.iter().any(|o| o == d) {
            out.push(d.to_string());
        }
    }
    out
}

/// Un programma che usa GStreamer si apre anche senza i plugin, ma formati e codec mancano
/// (vokoscreenNG non poteva registrare) e nessun messaggio lo dice. Si installano quelli che la
/// distro gli dà, o quelli di base se non lo conosce: la prova di avvio poi li mette nell'AppImage.
pub fn gstreamer_plugins(ctx: &Ctx) {
    let pm = pkgmgr::current();
    if !crate::container::inside() || pm != pkgmgr::Pm::Apt {
        return;
    }
    let mut named = match builddep::current() {
        Some(src) => {
            let own = src.binaries.iter().filter(|b| !["-dev", "-doc", "-dbg", "-dbgsym"].iter().any(|s| b.ends_with(s)));
            gstreamer_depends(&own.take(12).map(|b| depends(b)).collect::<Vec<_>>().join(", "))
        }
        None => vec!["gstreamer1.0-plugins-good".to_string()],
    };
    if named.is_empty() {
        return;
    }
    named.insert(0, "gstreamer1.0-plugins-base".into());
    let missing = pm.missing(&pm.available(&named));
    if !missing.is_empty() {
        crate::install_missing(missing, "Formati audio e video del programma (GStreamer)", ctx);
    }
}

/// Installa i pacchetti di moduli nominati dal pacchetto del programma e ritorna le cartelle.
pub fn modules(version: &str, ctx: &Ctx) -> Vec<PathBuf> {
    let pm = pkgmgr::current();
    if !crate::container::inside() || pm != pkgmgr::Pm::Apt {
        return vec![];
    }
    let Some(src) = builddep::current().filter(|s| !other_series(version, &s.version)) else { return vec![] };
    let named: Vec<String> = src
        .binaries
        .iter()
        .filter(|b| !["-dev", "-doc", "-dbg", "-dbgsym"].iter().any(|s| b.ends_with(s)))
        .take(12)
        .flat_map(|b| module_depends(&depends(b)))
        .collect();
    let wanted = pm.available(&named);
    let missing = pm.missing(&wanted);
    if !missing.is_empty() {
        crate::install_missing(missing, "Moduli che il programma carica mentre gira", ctx);
    }
    let files: Vec<String> =
        wanted.iter().flat_map(|p| runner::capture("dpkg", &["-L", p]).unwrap_or_default().lines().map(String::from).collect::<Vec<_>>()).collect();
    module_dirs(&files)
}

/// Il programma della distro è di un'altra serie (QGIS 3 con Qt 5, i sorgenti sono la 4 con Qt 6):
/// mescolare i suoi moduli e dati con quelli compilati fa danni. Senza un numero noto, no.
fn other_series(ours: &str, distro: &str) -> bool {
    let major = |v: &str| v.split(|c: char| !c.is_ascii_digit()).next().and_then(|n| n.parse::<u32>().ok()).filter(|n| *n > 0);
    matches!((major(ours), major(&builddep::upstream_version(distro))), (Some(a), Some(b)) if a != b)
}

/// Le librerie cercano i moduli anche accanto a sé: un rinvio alla copia in usr/lib/<nome> e, se
/// il progetto installa in usr/lib/x86_64-linux-gnu, anche lì (Audacious).
pub fn link_modules(appdir: &Path, mirror: &str, dirs: &[PathBuf]) {
    for d in dirs {
        let (Some(rel), Ok(full)) = (module_rel(d), d.strip_prefix("/")) else { continue };
        let mut places = vec![PathBuf::from("usr/lib").join(&rel)];
        if full != places[0]
            && let Some(arch) = full.components().nth(2)
            && appdir.join("usr/lib").join(arch).is_dir()
        {
            places.push(full.to_path_buf());
        }
        for place in places {
            let link = appdir.join(&place);
            let up = "../".repeat(place.components().count() - 1);
            if !link.exists()
                && let Some(parent) = link.parent()
                && std::fs::create_dir_all(parent).is_ok()
            {
                let _ = std::os::unix::fs::symlink(Path::new(&up).join(mirror).join(full), &link);
            }
        }
    }
}

/// La distro di questa base non ha il programma, una più nuova sì: si prendono i suoi dati.
fn from_newer(program: &str, version: &str, ctx: &Ctx) -> Vec<PathBuf> {
    let debs = crate::newer::data_packages(&program.to_lowercase(), version, is_data, ctx);
    if debs.is_empty() {
        return vec![];
    }
    let names: Vec<&str> = debs.iter().map(|(n, _)| n.as_str()).collect();
    ctx.line(format!("  I dati del programma stanno in un pacchetto a parte di una release più nuova della distro: li aggiungo ({})", names.join(", ")));
    let list = std::env::temp_dir().join(format!("compila-installa-dati-{}", std::process::id()));
    let script = "cd \"$(mktemp -d)\" && for u in \"$@\"; do curl -fsSL --retry 2 -o d.deb \"$u\" && dpkg -x d.deb / && dpkg-deb --fsys-tarfile d.deb | tar -t || exit 1; done > \"$0\"";
    let mut cmd = vec!["sh".to_string(), "-c".into(), script.into(), list.display().to_string()];
    cmd.extend(debs.into_iter().map(|(_, u)| u));
    let ok = runner::run_steps(&[runner::Step::root("Dati del programma dalla distro", cmd, None)], ctx);
    let mut files: Vec<String> = std::fs::read_to_string(&list).unwrap_or_default().lines().map(|l| l.trim_start_matches('.').to_string()).collect();
    let _ = std::fs::remove_file(&list);
    if !ok {
        return vec![];
    }
    files.retain(|f| Path::new(f).is_file());
    top_dirs(&files).into_iter().filter(|d| d.is_dir()).collect()
}

/// La distro completa il programma con dati di un altro progetto (le icone del menù di RetroArch
/// stanno in «retroarch-assets»): il programma parte lo stesso, ma con meno grafica. Chi usa
/// l'AppImage deve saperlo, perché i sorgenti non li contengono. Nome e MB da scaricare.
pub fn elsewhere() -> Vec<(String, u64)> {
    if !crate::container::inside() || pkgmgr::current() != pkgmgr::Pm::Apt {
        return vec![];
    }
    let Some(src) = builddep::current().filter(|s| s.binaries.contains(&s.name)) else { return vec![] };
    let show = |p: &str| runner::capture("apt-cache", &["show", "--no-all-versions", p]).unwrap_or_default();
    let needed = show(&src.name).lines().filter_map(|l| l.strip_prefix("Depends: ")).collect::<Vec<_>>().join(", ");
    let mut names = data_depends(&needed, &src.name);
    names.retain(|n| !src.binaries.contains(n));
    names.sort();
    names.dedup();
    names
        .into_iter()
        .filter_map(|n| {
            let size: u64 = show(&n).lines().find_map(|l| l.strip_prefix("Size: "))?.trim().parse().ok()?;
            Some((n, size.div_ceil(1_000_000)))
        })
        .collect()
}

/// Installa i pacchetti di dati del programma e ritorna le loro cartelle.
pub fn install(program: &str, version: &str, ctx: &Ctx) -> Vec<PathBuf> {
    let pm = pkgmgr::current();
    if !crate::container::inside() || pm != pkgmgr::Pm::Apt {
        return vec![];
    }
    let asked: Vec<String> = ASKED.lock().map(|mut a| {
        let v = std::mem::take(&mut a.0);
        a.1.extend(v.iter().cloned());
        v
    }).unwrap_or_default();
    if !asked.is_empty() {
        return add(asked, ctx);
    }
    let Some(src) = builddep::current() else { return from_newer(program, version, ctx) };
    if other_series(version, &src.version) {
        ctx.line(format!("  La distro ha «{program}» {}: i suoi dati e moduli non sono di questa versione ({version}), non li uso", builddep::upstream_version(&src.version)));
        return vec![];
    }
    let mut wanted: Vec<String> = Vec::new();
    let mut queue: Vec<String> = src.binaries.iter().filter(|b| !["-dev", "-doc", "-dbg", "-dbgsym"].iter().any(|s| b.ends_with(s))).cloned().collect();
    queue.truncate(12);
    wanted.extend(queue.iter().filter(|b| is_data(b)).cloned());
    for _ in 0..2 {
        let mut next = Vec::new();
        for p in &queue {
            for d in data_depends(&depends(p), &src.name) {
                if !wanted.contains(&d) {
                    wanted.push(d.clone());
                    next.push(d);
                }
            }
        }
        queue = next;
    }
    let wanted = pm.available(&wanted);
    if wanted.is_empty() {
        return from_newer(program, version, ctx);
    }
    add(wanted, ctx)
}

/// Scarica questi pacchetti di dati e ritorna le loro cartelle.
fn add(wanted: Vec<String>, ctx: &Ctx) -> Vec<PathBuf> {
    let missing = pkgmgr::current().missing(&wanted);
    let list = std::env::temp_dir().join(format!("compila-installa-dati-{}", std::process::id()));
    if !missing.is_empty() {
        ctx.line(format!("  I dati del programma stanno in un pacchetto a parte della distro: li aggiungo ({})", missing.join(", ")));
        // Senza dipendenze: servono i file, non i programmi che li usano.
        let mut cmd = vec!["sh".to_string(), "-c".into(), "cd \"$(mktemp -d)\" && apt-get download \"$@\" && for d in *.deb; do dpkg -x \"$d\" /; dpkg-deb --fsys-tarfile \"$d\" | tar -t; done > \"$0\"".into(), list.display().to_string()];
        cmd.extend(missing.iter().cloned());
        if !runner::run_steps(&[runner::Step::root("Dati del programma dalla distro", cmd, None)], ctx) {
            return vec![];
        }
    }
    // «dpkg -x» non lascia traccia in dpkg: l'elenco è quello del pacchetto scaricato.
    let mut files: Vec<String> = std::fs::read_to_string(&list).unwrap_or_default().lines().map(|l| l.trim_start_matches('.').to_string()).collect();
    let _ = std::fs::remove_file(&list);
    for p in wanted.iter().filter(|p| !missing.contains(p)) {
        files.extend(runner::capture("dpkg", &["-L", p]).unwrap_or_default().lines().map(String::from));
    }
    files.retain(|f| Path::new(f).is_file());
    top_dirs(&files).into_iter().filter(|d| d.is_dir()).collect()
}

/// Copia i dati nell'AppDir: allo stesso percorso della distro e in usr/share, per chi li cerca
/// con il prefisso /usr/local.
pub fn copy_into(appdir: &Path, mirror: &str, dirs: &[PathBuf]) {
    fn walk(from: &Path, to: &Path, mark: bool, overwrite: bool) {
        if std::fs::create_dir_all(to).is_err() {
            return;
        }
        if mark {
            let _ = std::fs::write(to.join(".ci-copia"), "");
        }
        for e in std::fs::read_dir(from).into_iter().flatten().flatten() {
            let (p, t) = (e.path(), to.join(e.file_name()));
            if p.is_dir() {
                walk(&p, &t, mark, overwrite);
            } else if overwrite || !t.exists() {
                let _ = std::fs::copy(&p, &t);
            }
        }
    }
    for d in dirs {
        let Ok(rel) = d.strip_prefix("/") else { continue };
        walk(d, &appdir.join(mirror).join(rel), true, true);
        walk(d, &appdir.join(rel), false, false);
    }
}

pub fn wanted() -> bool {
    WANTED.load(Ordering::SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programma_di_un_altra_serie() {
        assert!(super::other_series("4.4.1", "3.40.15+dfsg-1"));
        assert!(!super::other_series("4.4.1", "1:4.2.0-1") && !super::other_series("0.0+gitabc", "3.40-1") && !super::other_series("0.9", "1.2-1"));
    }

    #[test]
    fn dati_dalla_distro() {
        assert_eq!(data_depends("abe-data (= 1.1), libc6 (>= 2.38), adwaita-icon-common", "abe"), ["abe-data"]);
        assert_eq!(data_depends("opense-basic | spectrum-roms", "fuse-emulator"), ["spectrum-roms"]);
        assert_eq!(named_in("C: cannot find kmahjongg resources. Is kdegames-mahjongg-data installed?").as_deref(), Some("kdegames-mahjongg-data"));
        assert_eq!(named_in("Is gnuplot installed?"), None);
        assert_eq!(module_depends("libc6 (>= 2.38), libdrumstick-rt-backends, plugin-x, foo-modulesx"), ["libdrumstick-rt-backends"]);
        assert_eq!(
            gstreamer_depends("libc6, gstreamer1.0-plugins-good (>= 1.0) | gstreamer1.0-x, gstreamer1.0-vaapi, gstreamer1.0-libav, pipewire"),
            ["gstreamer1.0-plugins-good", "gstreamer1.0-x", "gstreamer1.0-libav", "gstreamer1.0-pipewire"]
        );
        let m = ["/usr/lib/x86_64-linux-gnu/drumstick2/a.so", "/usr/lib/x86_64-linux-gnu/libz.so", "/usr/lib/foo/b.so"].map(String::from);
        assert_eq!(module_dirs(&m), [PathBuf::from("/usr/lib/x86_64-linux-gnu/drumstick2"), PathBuf::from("/usr/lib/foo")]);
        let f = ["/usr/share/games/abe/sounds/a.wav", "/usr/share/doc/abe/copyright", "/usr/share/din/factory/x", "/usr/share/games/abe/maps/b"].map(String::from);
        assert_eq!(top_dirs(&f), [PathBuf::from("/usr/share/games/abe"), PathBuf::from("/usr/share/din")]);
    }

    #[test]
    fn rinvii_ai_moduli() {
        let t = std::env::temp_dir().join(format!("ci-moduli-{}", std::process::id()));
        let full = "usr/lib/x86_64-linux-gnu/audacious/Output";
        std::fs::create_dir_all(t.join("specchio").join(full)).unwrap();
        std::fs::write(t.join("specchio").join(full).join("alsa.so"), "x").unwrap();
        link_modules(&t, "specchio", &[Path::new("/").join(full)]);
        assert!(t.join("usr/lib/audacious/Output/alsa.so").is_file() && !t.join(full).exists());
        std::fs::create_dir_all(t.join("usr/lib/x86_64-linux-gnu")).unwrap();
        link_modules(&t, "specchio", &[Path::new("/").join(full)]);
        assert!(t.join(full).join("alsa.so").is_file());
        let _ = std::fs::remove_dir_all(&t);
    }
}
