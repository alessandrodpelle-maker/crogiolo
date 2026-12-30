//! Traduzioni delle librerie incluse nell'AppImage. I testi comuni a molti programmi (menù e
//! finestre di KDE, «Apri» e «Salva» di GTK, messaggi di GLib e di Qt) non stanno nelle traduzioni
//! del programma ma in quelle delle librerie, che nella distro sono file a parte: senza, il
//! programma si apre tradotto a metà.
//!
//! I file si prendono dai pacchetti delle librerie collegate e dai loro pacchetti di dati. Nei
//! contenitori possono mancare per tre motivi: l'immagine di Ubuntu li scarta quando installa, il
//! pacchetto è solo consigliato, oppure Ubuntu li tiene nei pacchetti delle lingue.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use crate::runner::{self, Ctx};

/// Lingue di chi usa l'app («it», «pt_BR»), dal PC al contenitore.
pub const LANG_ENV: &str = "COMPILA_INSTALLA_LINGUE";
/// Oltre questa dimensione (del .deb) un pacchetto non si scarica.
const MAX_DEB: u64 = 30 << 20;

/// Nomi di lingue, paesi e monete tradotti: GTK 4 e altre librerie ne usano una parte.
const ISO: &str = "iso-codes";

/// Lingue nelle variabili del sistema, senza ripetizioni. L'inglese non ha bisogno di traduzioni.
pub fn system_languages() -> String {
    let vars = ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"].map(|k| std::env::var(k).unwrap_or_default());
    languages(&vars).join(":")
}

fn languages(vars: &[String]) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for l in vars.iter().flat_map(|s| s.split(':')) {
        let l = l.split(['.', '@']).next().unwrap_or("");
        let ok = l.len() >= 2 && l != "POSIX" && !l.starts_with("en") && l.chars().all(|c| c.is_ascii_alphabetic() || c == '_');
        if ok && !v.iter().any(|x| x == l) {
            v.push(l.to_string());
        }
    }
    v
}

/// Pacchetti di Ubuntu con le traduzioni delle librerie per queste lingue.
fn language_packs(langs: &[String]) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for l in langs {
        let code = match l.as_str() {
            "zh_TW" | "zh_HK" => "zh-hant",
            l if l.starts_with("zh") => "zh-hans",
            l => l.split('_').next().unwrap_or(l),
        };
        for p in [format!("language-pack-gnome-{code}-base"), format!("language-pack-{code}-base")] {
            if !v.contains(&p) {
                v.push(p);
            }
        }
    }
    v
}

/// Pacchetto con i dati di una libreria?
fn is_data_package(name: &str) -> bool {
    name == ISO || ["-data", "-common", "-l10n", "-i18n", "-lang", "-locales", "-translations"].iter().any(|s| name.ends_with(s))
}

/// Nome senza versioni e segni, uguale per libreria, pacchetto e traduzione: «libgtk-4.so.1»,
/// «gtk40» → «gtk»; «libgstreamer-plugins-base1.0-0», «gst-plugins-base-1.0» → «gstpluginsbase».
fn stem(name: &str) -> String {
    let n = name.split(".so").next().unwrap_or(name).to_lowercase().replace("gstreamer", "gst");
    let n: String = n.chars().filter(|c| c.is_ascii_alphabetic()).collect();
    n.strip_prefix("lib").unwrap_or(&n).to_string()
}

/// La traduzione è di una di queste librerie? («gcr» anche per «libgcr-base-3»)
fn belongs(domain: &str, stems: &HashSet<String>) -> bool {
    let d = stem(domain);
    d.len() >= 3 && stems.iter().any(|s| s.starts_with(&d))
}

/// File di traduzione: (percorso sotto usr/share/locale, nome con cui la libreria lo chiede).
/// «usr/share/locale/it/LC_MESSAGES/gtk30.mo» → («it/LC_MESSAGES/gtk30.mo», «gtk30»).
fn catalog(path: &str) -> Option<(String, String)> {
    let p = path.trim_start_matches('/');
    let rel = p.strip_prefix("usr/share/locale/").or_else(|| p.strip_prefix("usr/share/locale-langpack/"))?;
    let parts: Vec<&str> = rel.split('/').collect();
    let domain = match parts[..] {
        [_, "LC_MESSAGES", f] => f.strip_suffix(".mo").or_else(|| f.strip_suffix(".qm"))?,
        // Regole di KDE per i casi particolari di una lingua.
        [_, "LC_SCRIPTS", d, _, ..] => d,
        // Nome della lingua («kf6_entry.desktop»), per le finestre in cui la si sceglie.
        [_, f] if f.ends_with(".desktop") => f,
        _ => return None,
    };
    // Descrizioni delle proprietà per chi sviluppa interfacce: nessun programma le mostra.
    (!domain.ends_with("-properties")).then(|| (rel.to_string(), domain.to_string()))
}

/// Quali dei nomi sono scritti da soli in un file che usa gettext da sé: sono quelli che chiede.
/// Per i programmi di KDE non basterebbe, perché il compilatore spezza i nomi corti nel codice.
fn bound_in(data: &[u8], names: &HashSet<String>, found: &mut HashSet<String>) {
    if !crate::glibdata::contains(data, b"bindtextdomain") {
        return;
    }
    for w in data.split(|b| *b == 0) {
        if let Ok(w) = std::str::from_utf8(w)
            && names.contains(w)
            && !found.contains(w)
        {
            found.insert(w.to_string());
        }
    }
}

/// Riga di «apt-get download --print-uris»: nome del file nella cache di apt e dimensione.
fn uri_line(line: &str) -> Option<(String, u64)> {
    let mut f = line.strip_prefix('\'')?.split_once("' ")?.1.split_whitespace();
    let name = f.next()?;
    let size = f.next()?.parse().ok()?;
    (!name.contains('/')).then(|| (name.to_string(), size))
}

/// Nome del .deb e dimensione di più pacchetti con una domanda sola: ogni avvio di apt-get rilegge
/// tutti gli elenchi e, con cento pacchetti, le traduzioni duravano più della compilazione.
fn uris(pkgs: &[String]) -> BTreeMap<String, (String, u64)> {
    let ask = |list: &[String]| {
        let mut args = vec!["download", "--print-uris"];
        args.extend(list.iter().map(String::as_str));
        runner::capture("apt-get", &args)
    };
    if pkgs.is_empty() {
        return BTreeMap::new();
    }
    // Basta un nome che la distro non ha più e apt-get non risponde: allora uno per volta.
    let text = ask(pkgs).unwrap_or_else(|| pkgs.iter().filter_map(|p| ask(std::slice::from_ref(p))).collect());
    text.lines().filter_map(uri_line).filter_map(|(f, n)| Some((f.split_once('_')?.0.to_string(), (f, n)))).collect()
}

/// File di un pacchetto installato, dagli elenchi di dpkg (dpkg-query rilegge tutto ogni volta).
fn installed_files(pkg: &str) -> Option<String> {
    const INFO: &str = "/var/lib/dpkg/info";
    std::fs::read_to_string(format!("{INFO}/{pkg}.list"))
        .or_else(|_| std::fs::read_to_string(format!("{INFO}/{pkg}:{}.list", deb_arch())))
        .ok()
        .or_else(|| runner::capture("dpkg-query", &["-L", pkg]))
}

fn deb_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        a => a,
    }
}

/// Cartella dei pacchetti aperti: resta finché si prova a creare l'AppImage, perché ogni tentativo
/// li richiede tutti. La toglie [`clean`].
fn store_dir() -> PathBuf {
    std::env::temp_dir().join(format!("compila-installa-traduzioni-{}", std::process::id()))
}

pub fn clean() {
    let _ = std::fs::remove_dir_all(store_dir());
}

/// Apre insieme i pacchetti chiesti. Quelli che non si trovano non sono nella risposta.
fn open_packages(pkgs: &[String], store: &Path, downloaded: &AtomicU64) -> BTreeMap<String, PathBuf> {
    let ask: Vec<String> = pkgs.iter().filter(|p| !store.join(p).is_dir()).cloned().collect();
    let known = uris(&ask);
    let next = AtomicUsize::new(0);
    let done = Mutex::new(BTreeMap::new());
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get()).min(8);
    std::thread::scope(|s| {
        for _ in 0..threads.min(pkgs.len()) {
            s.spawn(|| {
                while let Some(p) = pkgs.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if let Some(at) = open_package(p, known.get(p), store, downloaded) {
                        done.lock().unwrap_or_else(|e| e.into_inner()).insert(p.clone(), at);
                    }
                }
            });
        }
    });
    done.into_inner().unwrap_or_else(|e| e.into_inner())
}

/// Apre un pacchetto della distro senza installarlo e ritorna la cartella con i suoi file. Il .deb
/// resta nella cache condivisa: la volta dopo non si riscarica.
fn open_package(pkg: &str, uri: Option<&(String, u64)>, store: &Path, downloaded: &AtomicU64) -> Option<PathBuf> {
    const CACHE: &str = "/var/cache/apt/archives";
    let at = store.join(pkg);
    if at.is_dir() {
        return Some(at);
    }
    let (file, size) = uri.cloned()?;
    if size > MAX_DEB {
        return None;
    }
    let cached = Path::new(CACHE).join(&file);
    let get = store.join(format!("{pkg}.scarico"));
    let deb = if std::fs::metadata(&cached).is_ok_and(|m| m.len() == size) {
        cached
    } else {
        std::fs::create_dir_all(&get).ok()?;
        let ok = std::process::Command::new("apt-get")
            .args(["download", "-q", pkg])
            .current_dir(&get)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        let got = std::fs::read_dir(&get).ok()?.flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|e| e == "deb"));
        let got = got.filter(|_| ok)?;
        downloaded.fetch_add(size, Ordering::Relaxed);
        // Prima con un altro nome: un altro lavoro non deve trovarlo scritto a metà.
        let part = Path::new(CACHE).join(format!("{file}.ci-{}-{pkg}", std::process::id()));
        if std::fs::copy(&got, &part).is_ok() && std::fs::rename(&part, &cached).is_ok() {
            let _ = std::fs::remove_file(&got);
            cached
        } else {
            let _ = std::fs::remove_file(&part);
            got
        }
    };
    // Con un nome provvisorio: una cartella lasciata a metà non deve sembrare un pacchetto aperto.
    let part = store.join(format!("{pkg}.apro"));
    let _ = std::fs::remove_dir_all(&part);
    std::fs::create_dir_all(&part).ok()?;
    let ok = std::process::Command::new("dpkg-deb").arg("-x").arg(&deb).arg(&part).status().is_ok_and(|s| s.success())
        && std::fs::rename(&part, &at).is_ok();
    if deb.starts_with(&get) {
        let _ = std::fs::remove_file(&deb);
    }
    if !ok {
        let _ = std::fs::remove_dir_all(&part);
        return None;
    }
    Some(at)
}

/// Pacchetto → tutti i pacchetti di dati che nomina tra dipendenze e consigliati, installati o no.
fn data_packages(owners: &BTreeSet<String>) -> BTreeSet<String> {
    let table = runner::capture("dpkg-query", &["-W", "-f", "${Package}\t${Depends}, ${Recommends}\n"]).unwrap_or_default();
    table
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .filter(|(p, _)| owners.contains(*p))
        .flat_map(|(_, d)| d.split([',', '|']))
        .filter_map(|d| d.split_whitespace().next())
        .map(|d| d.split(':').next().unwrap_or(d).to_string())
        .filter(|d| is_data_package(d))
        // Descrizioni delle tastiere: le mostrano solo le impostazioni del sistema.
        .filter(|d| d != "xkb-data")
        .collect()
}

/// Copia nell'AppDir le traduzioni delle librerie collegate. Ritorna true se ne ha messe: allora
/// serve la libreria dei percorsi, che le fa trovare.
pub fn add(appdir: &Path, linked: &[PathBuf], ctx: &Ctx) -> bool {
    let owned = crate::package::dpkg_owned(linked);
    if owned.is_empty() {
        return false;
    }
    let owners: BTreeSet<String> = owned.into_iter().map(|(_, p)| p).collect();
    // Fuori dal contenitore si usa solo ciò che il PC ha già.
    let fetch = crate::container::inside();
    let store = store_dir();
    let downloaded = AtomicU64::new(0);
    let mut missing: Vec<String> = Vec::new();
    // Per ogni percorso: nome chiesto, dove sta il file adesso, se va preso solo quando un
    // file incluso lo nomina (i pacchetti con le traduzioni di molti programmi).
    let mut files: BTreeMap<String, (String, PathBuf, bool)> = BTreeMap::new();
    let mut qt: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut take = |path: &str, from: PathBuf, ask: bool| {
        if let Some((rel, domain)) = catalog(path) {
            files.entry(rel).or_insert((domain, from, ask));
        } else if let Some(name) = qt_catalog(path) {
            qt.entry(name).or_insert(from);
        }
    };
    let data = data_packages(&owners);
    let mut to_open: Vec<(String, Vec<String>)> = Vec::new();
    for pkg in owners.iter().chain(data.iter().filter(|d| !owners.contains(*d))) {
        let listed = installed_files(pkg);
        let wanted: Vec<String> = listed
            .as_deref()
            .unwrap_or("")
            .lines()
            .filter(|l| catalog(l).is_some() || qt_catalog(l).is_some())
            .map(String::from)
            .collect();
        // Installato e completo: i file sono già qui. dpkg elenca anche quelli scartati.
        if listed.is_some() && wanted.iter().all(|f| Path::new(f).exists()) {
            wanted.iter().for_each(|f| take(f, PathBuf::from(f), pkg == ISO));
        } else {
            to_open.push((pkg.clone(), wanted));
        }
    }
    let asked: Vec<String> = if fetch { to_open.iter().map(|(p, _)| p.clone()).collect() } else { Vec::new() };
    let opened = open_packages(&asked, &store, &downloaded);
    for (pkg, wanted) in &to_open {
        match opened.get(pkg) {
            Some(at) => crate::package::list_files(at).iter().for_each(|f| take(&f.to_string_lossy(), at.join(f), pkg == ISO)),
            None => {
                missing.push(pkg.clone());
                wanted.iter().filter(|f| Path::new(f).exists()).for_each(|f| take(f, PathBuf::from(f), pkg == ISO));
            }
        }
    }
    // Ubuntu toglie le traduzioni dai pacchetti principali (GTK, GLib, libadwaita…) e le mette in
    // quelli delle lingue. Si prende solo la lingua di chi usa l'app: tutte sarebbero quasi 100 MB.
    // Per le altre valgono quelle del PC, se le ha.
    let langs: Vec<String> = std::env::var(LANG_ENV).unwrap_or_default().split(':').filter(|l| !l.is_empty()).map(String::from).collect();
    let ubuntu = std::fs::read_to_string("/etc/os-release").is_ok_and(|t| t.lines().any(|l| l == "ID=ubuntu"));
    let gnome = ["libgtk-", "libgstreamer-", "libgdk_pixbuf"].iter().any(|l| crate::glibdata::links(linked, l));
    let mut packs = Vec::new();
    let file_name = |l: &PathBuf| l.file_name().map(|n| n.to_string_lossy().to_string());
    let stems: HashSet<String> = owners.iter().cloned().chain(linked.iter().filter_map(file_name)).map(|n| stem(&n)).collect();
    if ubuntu && gnome {
        let packages = language_packs(&langs);
        let opened = if fetch { open_packages(&packages, &store, &downloaded) } else { BTreeMap::new() };
        for p in packages {
            match opened.get(&p) {
                Some(at) => {
                    for f in crate::package::list_files(at) {
                        if catalog(&f.to_string_lossy()).is_some_and(|(_, d)| belongs(&d, &stems)) {
                            take(&f.to_string_lossy(), at.join(&f), true);
                        }
                    }
                    packs.push(p);
                }
                None => missing.push(p),
            }
        }
    }
    let names: HashSet<String> = files.values().filter(|f| f.2).map(|f| f.0.clone()).collect();
    let mut found = HashSet::new();
    if !names.is_empty() {
        let inside = crate::package::list_files(appdir).into_iter().map(|f| appdir.join(f)).filter(|f| crate::package::is_elf(f));
        for f in linked.iter().filter(|l| !l.to_string_lossy().contains("/libc.so")).cloned().chain(inside) {
            if std::fs::metadata(&f).is_ok_and(|m| m.len() < 200 << 20)
                && let Ok(b) = std::fs::read(&f)
            {
                bound_in(&b, &names, &mut found);
            }
        }
    }
    let locale = appdir.join("usr/share/locale");
    let (mut domains, mut spoken, mut bytes) = (BTreeSet::new(), BTreeSet::new(), 0);
    for (rel, (domain, from, _)) in files.iter().filter(|(_, (d, _, ask))| !ask || found.contains(d)) {
        // Quelle installate dal progetto restano le sue.
        if let Some(n) = put(from, &locale.join(rel)) {
            bytes += n;
            domains.insert(domain.as_str());
            spoken.insert(rel.split('/').next().unwrap_or(""));
        }
    }
    let mut qt_files = 0;
    if crate::glibdata::links(linked, "libQt") {
        for (name, from) in &qt {
            if let Some(n) = put(from, &appdir.join("usr/translations").join(name)) {
                bytes += n;
                qt_files += 1;
            }
        }
    }
    if !domains.is_empty() {
        ctx.line(format!(
            "  Traduzioni delle librerie incluse, in {} lingue: {}",
            spoken.len(),
            domains.iter().copied().collect::<Vec<_>>().join(", ")
        ));
    }
    if qt_files > 0 {
        ctx.line(format!("  Traduzioni di Qt incluse: {qt_files} file"));
    }
    if bytes > 0 {
        ctx.line(format!("  Spazio delle traduzioni prima della compressione: {:.1} MB; scaricati {:.1} MB", mb(bytes), mb(downloaded.into_inner())));
    }
    if !packs.is_empty() {
        ctx.line(format!("  Su Ubuntu le traduzioni di GTK e GNOME stanno nei pacchetti delle lingue; presi solo per la tua: {}", packs.join(", ")));
    } else if ubuntu && gnome && langs.is_empty() {
        ctx.line("  Su Ubuntu le traduzioni di GTK e GNOME stanno nei pacchetti delle lingue: si useranno quelle del PC");
    }
    if !missing.is_empty() {
        ctx.line(format!("  ⚠ Traduzioni non trovate, alcuni testi potrebbero restare in inglese: {}", missing.join(", ")));
    }
    !domains.is_empty()
}

/// Traduzione di Qt («qtbase_it.qm»), tranne quelle dei suoi strumenti di sviluppo. «qt_it.qm»
/// richiama le altre e senza una di loro Qt non la carica: si prendono tutte.
fn qt_catalog(path: &str) -> Option<String> {
    let p = path.trim_start_matches('/');
    let name = p.strip_prefix("usr/share/qt6/translations/").or_else(|| p.strip_prefix("usr/share/qt5/translations/"))?;
    (name.starts_with("qt") && name.ends_with(".qm")).then(|| name.to_string())
}

/// Copia un file (il contenuto, se è un collegamento) dove non c'è già. Ritorna i byte copiati.
fn put(from: &Path, to: &Path) -> Option<u64> {
    if to.exists() || std::fs::create_dir_all(to.parent()?).is_err() {
        return None;
    }
    std::fs::copy(from, to).ok()
}

fn mb(n: u64) -> f64 {
    n as f64 / 1e6
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lingue_e_pacchetti() {
        let v = |a: &[&str]| languages(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(v(&["it:en", "", "", "it_IT.UTF-8"]), ["it", "it_IT"]);
        assert_eq!(v(&["", "C.UTF-8", "POSIX", "en_US.UTF-8"]), Vec::<String>::new());
        assert_eq!(v(&["", "", "", "sr_RS@latin"]), ["sr_RS"]);
        assert_eq!(language_packs(&v(&["it:en", "it_IT.UTF-8"])), ["language-pack-gnome-it-base", "language-pack-it-base"]);
        assert_eq!(language_packs(&["zh_TW".into()])[0], "language-pack-gnome-zh-hant-base");
    }

    #[test]
    fn nomi_dei_file() {
        let c = |p| catalog(p).map(|(r, d)| format!("{r} {d}"));
        assert_eq!(c("/usr/share/locale/it/LC_MESSAGES/kio6.mo").as_deref(), Some("it/LC_MESSAGES/kio6.mo kio6"));
        assert_eq!(c("usr/share/locale-langpack/it/LC_MESSAGES/gtk30.mo").as_deref(), Some("it/LC_MESSAGES/gtk30.mo gtk30"));
        assert_eq!(c("/usr/share/locale/it/LC_SCRIPTS/ki18n6/ki18n6.js").as_deref(), Some("it/LC_SCRIPTS/ki18n6/ki18n6.js ki18n6"));
        assert_eq!(c("/usr/share/locale/it/kf6_entry.desktop").as_deref(), Some("it/kf6_entry.desktop kf6_entry.desktop"));
        assert_eq!(c("/usr/share/locale/it/LC_MESSAGES/gtk30-properties.mo"), None);
        assert_eq!(c("/usr/share/locale/it/LC_MESSAGES"), None);
        assert_eq!(qt_catalog("/usr/share/qt6/translations/qtbase_it.qm").as_deref(), Some("qtbase_it.qm"));
        assert_eq!(qt_catalog("/usr/share/qt6/translations/designer_it.qm"), None);
        assert_eq!(uri_line("'http://a/x_1%3a2_all.deb' x_1%3a2_all.deb 50240 SHA512:88"), Some(("x_1%3a2_all.deb".into(), 50240)));
        assert!(is_data_package("libkf6xmlgui-data") && is_data_package("qt6-translations-l10n") && !is_data_package("libgtk-3-bin"));
    }

    #[test]
    fn solo_nomi_interi() {
        let names: HashSet<String> = ["kio6", "gtk30", "make"].map(String::from).into();
        let mut found = HashSet::new();
        bound_in(b"\0make\0kio6\0", &names, &mut found);
        assert!(found.is_empty());
        bound_in(b"\0gtk30\0/bin/make\0bindtextdomain\0", &names, &mut found);
        assert_eq!(found.into_iter().collect::<Vec<_>>(), ["gtk30"]);
        let stems: HashSet<String> =
            ["libgtk-4.so.1", "libglib2.0-0t64", "libgdk_pixbuf-2.0.so.0", "libwebkit2gtk-4.1.so.0", "libgstreamer-plugins-base1.0-0", "libgcr-base-3.so.1"]
                .map(stem)
                .into();
        for d in ["gtk40", "glib20", "gdk-pixbuf", "WebKit2GTK-4.1", "gst-plugins-base-1.0", "gstreamer-1.0", "gcr"] {
            assert!(belongs(d, &stems), "{d}");
        }
        for d in ["bash", "make", "hello", "gst-plugins-good-1.0", "ld"] {
            assert!(!belongs(d, &stems), "{d}");
        }
    }
}
