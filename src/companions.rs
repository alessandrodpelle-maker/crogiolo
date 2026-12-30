//! Pacchetti che il programma dichiara di usare mentre gira (campo Depends del suo
//! debian/control, o del pacchetto della distro) e che la compilazione non vede: raccolte di
//! icone, dati in /usr/share, piccoli comandi. Su un PC senza quei pacchetti il programma si apre,
//! ma con icone vuote o funzioni che non rispondono. Si scaricano senza installarli e si copia
//! solo ciò che il programma o le sue librerie nominano davvero.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

use crate::pkgmgr::{self, Pm};
use crate::runner::{self, Ctx};

/// Oltre questa dimensione (del .deb) un pacchetto non si scarica: non sono dati di contorno.
const MAX_DEB: u64 = 30 << 20;

/// Parti del sistema: servizi e strumenti che nel PC di chi usa l'AppImage ci sono già, o che
/// presi da un'altra distro non andrebbero.
const SYSTEM: [&str; 31] = [
    "adduser", "apt", "bash", "coreutils", "cron", "dbus", "dbus-x11", "dconf-gsettings-backend", "debconf", "default-dbus-session-bus",
    "dbus-session-bus", "dbus-user-session", "desktop-file-utils", "dpkg", "init-system-helpers", "libc-bin", "passwd", "pkexec",
    "policykit-1", "polkitd", "procps", "python3", "python3-minimal", "sudo", "systemd", "ucf", "udev", "util-linux", "x11-utils",
    "x11-xserver-utils", "xdg-utils",
];

/// Cartelle di /usr/share con file per l'ambiente grafico o per lo sviluppo: il nome compare
/// in molti programmi senza che ne usino i dati.
const DESKTOP: [&str; 14] = [
    "autostart", "bug", "doc-base", "gettext", "gir-1.0", "gtk-doc", "lintian", "menu", "mime-packages", "pam-configs", "thumbnailers",
    "GConf", "gsettings-data-convert", "xml",
];

/// I nomi in un campo Depends o Recommends. Librerie, moduli Python e typelib li tratta già il
/// resto dell'app.
fn names(field: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for group in field.split(',') {
        // Tra più alternative basta la prima.
        let Some(d) = group.split('|').next() else { continue };
        let n = d.trim().split([' ', '(', ':', '[', '<']).next().unwrap_or("");
        let skip = n.is_empty()
            || n.contains('$')
            || SYSTEM.contains(&n)
            || n.starts_with("gir1.2-")
            || n.starts_with("python3-")
            || (n.starts_with("lib") && !n.ends_with("-common") && !n.ends_with("-data") && !n.ends_with("-bin"));
        if !skip && !out.iter().any(|o| o == n) {
            out.push(n.to_string());
        }
    }
    out
}

/// I campi Depends e Recommends di un debian/control, e i pacchetti che produce.
fn control_fields(text: &str) -> (String, Vec<String>) {
    fields_named(text, &["Depends:", "Recommends:"])
}

fn fields_named(text: &str, keys: &[&str]) -> (String, Vec<String>) {
    let (mut fields, mut own, mut inside) = (String::new(), Vec::new(), false);
    for l in text.lines() {
        if l.starts_with('#') {
            continue;
        }
        if let Some(p) = l.strip_prefix("Package:") {
            own.push(p.trim().to_string());
        }
        if !l.starts_with([' ', '\t']) {
            inside = keys.iter().any(|k| l.starts_with(k));
            if inside {
                fields.push(',');
                fields.push_str(l.split_once(':').map_or("", |(_, v)| v));
            }
        } else if inside {
            fields.push_str(l);
        }
    }
    (fields, own)
}

/// Librerie C che il progetto dichiara tra le dipendenze, tutte le alternative comprese: servono a
/// chi le apre da sé per nome (ctypes), dove nessun collegamento le mostra.
pub fn declared_libraries(dir: &Path) -> Vec<String> {
    let Ok(t) = std::fs::read_to_string(dir.join("debian/control")) else { return vec![] };
    let mut v: Vec<String> = control_fields(&t)
        .0
        .split([',', '|'])
        .map(|d| d.trim().split([' ', '(', ':', '[', '<']).next().unwrap_or("").to_string())
        .filter(|n| n.starts_with("lib") && !n.contains('$'))
        .collect();
    v.dedup();
    v
}

/// Parole che possono essere nomi di icone, dati o comandi: anche con un pezzo variabile
/// («goa-account-%s»).
fn words(bytes: &[u8], out: &mut HashSet<String>) {
    for w in bytes.split(|b| !(b.is_ascii_alphanumeric() || b"-_.%".contains(b))) {
        if (2..100).contains(&w.len())
            && let Ok(s) = std::str::from_utf8(w)
        {
            out.insert(s.trim_matches('.').to_string());
        }
    }
}

/// Il nome è tra le parole, intero o secondo uno schema con «%s» che ne fissa almeno 5 lettere?
fn named(words: &HashSet<String>, patterns: &[(String, String)], name: &str) -> bool {
    words.contains(name) || patterns.iter().any(|(a, b)| name.len() > a.len() + b.len() && name.starts_with(a) && name.ends_with(b))
}

fn patterns(words: &HashSet<String>) -> Vec<(String, String)> {
    words
        .iter()
        .filter_map(|w| w.split_once("%s"))
        .filter(|(a, b)| a.len() >= 5 && a.ends_with(['-', '_']) && !a.contains('%') && !b.contains('%'))
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
}

/// Cosa si prende da un pacchetto scaricato.
#[derive(Debug, Default, PartialEq)]
struct Useful {
    icons: Vec<PathBuf>,
    data: BTreeSet<PathBuf>,
    programs: Vec<PathBuf>,
}

/// `files`: percorsi relativi alla radice del pacchetto («usr/share/icons/…»). `engine`: nome del
/// pacchetto, se il programma ne dipende per forza (non è solo consigliato).
fn useful(files: &[PathBuf], words: &HashSet<String>, engine: Option<&str>) -> Useful {
    let pats = patterns(words);
    let mut u = Useful::default();
    // Un'applicazione vera e propria (il visore che il programma sa aprire) non si copia: quella
    // del PC, se c'è, va bene, e da sola qui non funzionerebbe. Tranne il programma che dà il nome
    // a un pacchetto indispensabile: è il motore di un'interfaccia (mpv per SMPlayer).
    let application = files.iter().any(|f| f.starts_with("usr/share/applications"));
    for f in files {
        let stem = f.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let name = f.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        if let Ok(rel) = f.strip_prefix("usr/share") {
            let first = rel.components().next().map(|c| c.as_os_str().to_string_lossy().to_string()).unwrap_or_default();
            if first == "icons" {
                if (name.ends_with(".svg") || name.ends_with(".png")) && named(words, &pats, &stem) {
                    u.icons.push(f.clone());
                }
            } else if !application && rel.components().count() > 1 && !crate::package::is_common_share(&first) && !DESKTOP.contains(&first.as_str()) && words.contains(&first) {
                u.data.insert(Path::new("usr/share").join(first));
            }
        } else if (!application || engine == Some(name.as_str())) && f.parent().is_some_and(|d| ["usr/bin", "bin", "usr/sbin", "sbin"].iter().any(|p| d == Path::new(p))) && words.contains(&name) {
            u.programs.push(f.clone());
        }
    }
    u
}

/// Dimensione del .deb, dall'elenco della distro.
fn small(pkg: &str) -> bool {
    runner::capture("apt-cache", &["show", "--no-all-versions", pkg])
        .unwrap_or_default()
        .lines()
        .find_map(|l| l.strip_prefix("Size: ")?.trim().parse::<u64>().ok())
        .is_some_and(|s| s <= MAX_DEB)
}

/// Un pacchetto presente in ogni sistema (grep, tar, sed).
fn basic(pkg: &str) -> bool {
    runner::capture("apt-cache", &["show", "--no-all-versions", pkg])
        .unwrap_or_default()
        .lines()
        .any(|l| ["Essential: yes", "Priority: required", "Priority: important"].contains(&l.trim()))
}

/// Comandi che un programma in Rust o in Go avvia per nome, con il pacchetto che li ha: (comando,
/// pacchetto). Fuori le parti del sistema e le applicazioni vere e proprie, che si usano dal PC.
pub fn called(dir: &Path) -> Vec<(String, String)> {
    let commands = crate::beside::called_commands(dir);
    if commands.is_empty() || !crate::container::inside() || pkgmgr::current() != Pm::Apt {
        return vec![];
    }
    let owners = crate::index::owners_of_files(&commands.iter().map(|c| format!("/usr/bin/{c}")).collect::<Vec<_>>());
    commands
        .into_iter()
        .filter_map(|c| owners.get(&format!("/usr/bin/{c}")).map(|p| (c, p.clone())))
        // Di x11-utils qui serve proprio il comando: non tutti i desktop lo installano.
        .filter(|(_, p)| (!SYSTEM.contains(&p.as_str()) || p.starts_with("x11-")) && small(p) && !basic(p))
        .take(12)
        .collect()
}

/// Installa i pacchetti di quei comandi (servono anche le loro librerie) e copia i comandi nell'AppDir.
fn add_called(dir: &Path, appdir: &Path, ctx: &Ctx) -> Vec<PathBuf> {
    let found = called(dir);
    let pm = pkgmgr::current();
    let mut packages: Vec<String> = found.iter().map(|(_, p)| p.clone()).collect();
    packages.sort();
    packages.dedup();
    let missing = pm.missing(&packages);
    if !missing.is_empty() {
        runner::run_steps(&[runner::Step::root("Comandi che il programma avvia", pm.install_only_cmd(&missing), None)], ctx);
    }
    let (mut names, mut programs) = (Vec::new(), Vec::new());
    for (c, _) in found {
        let to = appdir.join("usr/bin").join(&c);
        // Uno script vorrebbe il suo interprete e i suoi moduli.
        let real = std::fs::canonicalize(Path::new("/usr/bin").join(&c)).unwrap_or_default();
        if !to.exists() && crate::package::is_elf(&real) && std::fs::create_dir_all(appdir.join("usr/bin")).is_ok() && std::fs::copy(&real, &to).is_ok() {
            programs.push(to);
            names.push(c);
        }
    }
    if !names.is_empty() {
        ctx.line(format!("  Comandi che il programma avvia, inclusi perché su un altro PC potrebbero mancare: {}", names.join(", ")));
    }
    programs
}

/// Copia nell'AppDir ciò che il programma usa dei pacchetti dichiarati. Ritorna i comandi copiati
/// (di cui linuxdeploy deve mettere le librerie) e aggiunge a `data` le cartelle di dati.
pub fn add(dir: &Path, appdir: &Path, name: &str, linked: &[PathBuf], ctx: &Ctx) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let pm = pkgmgr::current();
    if !crate::container::inside() || pm != Pm::Apt {
        return (vec![], vec![]);
    }
    let nothing = (add_called(dir, appdir, ctx), vec![]);
    let control = std::fs::read_to_string(dir.join("debian/control")).unwrap_or_default();
    let (mut fields, mut own) = control_fields(&control);
    let mut needed = fields_named(&control, &["Depends:"]).0;
    if own.is_empty()
        && let Some(src) = crate::builddep::current()
    {
        own.clone_from(&src.binaries);
        for b in src.binaries.iter().filter(|b| !["-dev", "-doc", "-dbg", "-dbgsym"].iter().any(|s| b.ends_with(s))).take(12) {
            let t = runner::capture("apt-cache", &["show", "--no-all-versions", b]).unwrap_or_default();
            fields.push_str(&control_fields(&t).0);
            needed.push_str(&fields_named(&t, &["Depends:"]).0);
        }
    }
    let needed = names(&needed);
    let wanted: Vec<String> = names(&fields).into_iter().filter(|n| n != name && !own.contains(n)).collect();
    let wanted: Vec<String> = pm.available(&wanted).into_iter().filter(|p| small(p)).take(25).collect();
    if wanted.is_empty() {
        return nothing;
    }
    let mut seen = HashSet::new();
    let files = crate::package::list_files(appdir).into_iter().filter(|r| !r.starts_with("usr/share/locale") && !r.starts_with("usr/share/icons"));
    for f in files.map(|r| appdir.join(r)).chain(linked.iter().filter(|l| !crate::package::is_elf(l) || !l.to_string_lossy().contains("/libc.so")).cloned()) {
        if std::fs::metadata(&f).is_ok_and(|m| m.is_file() && m.len() < 100 << 20)
            && let Ok(b) = std::fs::read(&f)
        {
            words(&b, &mut seen);
        }
    }
    let store = std::env::temp_dir().join(format!("compila-installa-compagni-{}", std::process::id()));
    let mut taken: Vec<String> = Vec::new();
    let (mut programs, mut data) = nothing;
    for p in &wanted {
        let at = store.join(p);
        if !at.is_dir() {
            // Senza installarli: i loro script e le loro dipendenze qui non servono.
            // Il pacchetto può avere solo i collegamenti, e i programmi in quello «-bin» da cui
            // dipende (glxinfo: mesa-utils e mesa-utils-bin).
            let bin = format!("{p}-bin");
            let shown = runner::capture("apt-cache", &["show", "--no-all-versions", p]).unwrap_or_default();
            let split = names(&fields_named(&shown, &["Depends:"]).0).contains(&bin) && small(&bin);
            let ok = std::fs::create_dir_all(&at).is_ok()
                && std::process::Command::new("sh")
                    .args(["-c", "cd \"$1\" && shift && apt-get download -q \"$@\" && for d in *.deb; do dpkg-deb -x \"$d\" . && rm -f \"$d\"; done", "sh"])
                    .arg(&at)
                    .arg(p)
                    .args(split.then_some(&bin))
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success());
            if !ok {
                // A metà sembrerebbe un pacchetto già aperto al tentativo dopo.
                let _ = std::fs::remove_dir_all(&at);
                continue;
            }
        }
        let u = useful(&crate::package::list_files(&at), &seen, needed.contains(p).then_some(p.as_str()));
        let mut n = 0;
        let mut put = |rel: &Path, to: &Path| -> bool {
            let to = appdir.join(to);
            let ok = !to.exists() && to.parent().is_some_and(|d| std::fs::create_dir_all(d).is_ok()) && std::fs::copy(at.join(rel), &to).is_ok();
            n += usize::from(ok);
            ok
        };
        for f in &u.icons {
            put(f, f);
        }
        for f in &u.programs {
            // Il collegamento a un altro pacchetto (alternative di Debian) resta fuori.
            let Some(base) = f.file_name() else { continue };
            let to = Path::new("usr/bin").join(base);
            // Solo programmi veri: uno script (yt-dlp) senza i suoi moduli coprirebbe quello del PC.
            let real = std::fs::canonicalize(at.join(f)).unwrap_or_default();
            if real.starts_with(&at) && crate::package::is_elf(&real) && put(f, &to) {
                programs.push(appdir.join(to));
            }
        }
        for d in &u.data {
            // Al percorso della distro: la libreria dei percorsi li fa trovare lì.
            let sys = Path::new("/").join(d);
            if !sys.exists() {
                let ok = sys.parent().is_some_and(|p| std::fs::create_dir_all(p).is_ok())
                    && std::process::Command::new("cp").arg("-a").arg(at.join(d)).arg(&sys).status().is_ok_and(|s| s.success());
                if !ok {
                    continue;
                }
            }
            n += 1;
            data.push(sys);
        }
        if n > 0 {
            taken.push(p.clone());
        }
    }
    let theme = appdir.join("usr/share/icons/hicolor/index.theme");
    if theme.parent().is_some_and(Path::is_dir) && !theme.exists() {
        let _ = std::fs::copy("/usr/share/icons/hicolor/index.theme", theme);
    }
    if !taken.is_empty() {
        ctx.line(format!("  Icone, dati e comandi che il programma usa da altri pacchetti, inclusi: {}", taken.join(", ")));
    }
    (programs, data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dipendenze_da_control() {
        let t = "Source: a\nBuild-Depends: meson\n\nPackage: goa-gtk\nDepends:\n gnome-online-accounts (>= 3.50),\n ${misc:Depends},\n libmpv2 | libmpv1, 7zip, python3-gi, libgsf-bin\nRecommends: yt-dlp,\nDescription: x\n Depends: no\n";
        let (f, own) = control_fields(t);
        assert_eq!(own, ["goa-gtk"]);
        assert_eq!(names(&f), ["gnome-online-accounts", "7zip", "libgsf-bin", "yt-dlp"]);
    }

    #[test]
    fn solo_cio_che_e_nominato() {
        let mut w = HashSet::new();
        words(b"goa-account-%s\0/usr/share/circle-flags-svg/x\0\"7z\"\0%s-a\0", &mut w);
        let f = [
            "usr/share/icons/hicolor/scalable/apps/goa-account-google.svg",
            "usr/share/icons/hicolor/scalable/apps/other.svg",
            "usr/share/circle-flags-svg/it.svg",
            "usr/share/doc/circle-flags-svg/copyright",
            "usr/bin/7z",
            "usr/bin/7zr",
        ]
        .map(PathBuf::from);
        let u = useful(&f, &w, None);
        assert_eq!(u.icons, [f[0].clone()]);
        assert_eq!(u.data.into_iter().collect::<Vec<_>>(), [PathBuf::from("usr/share/circle-flags-svg")]);
        assert_eq!(u.programs, [f[4].clone()]);
        assert_eq!(useful(&["usr/sbin/7z".into()], &w, None).programs, [PathBuf::from("usr/sbin/7z")]);
        // Un'applicazione intera no.
        let mut g = f.to_vec();
        g.push("usr/share/applications/7z.desktop".into());
        assert!(useful(&g, &w, None).programs.is_empty());
        // Il motore di un'interfaccia sì.
        assert_eq!(useful(&g, &w, Some("7z")).programs.len(), 1);
    }
}
