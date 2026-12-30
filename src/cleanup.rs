//! Spazio e pulizia: quanto occupano i file dell'app e come toglierli.
//!
//! L'app scrive solo nella sua cache (`~/.cache/crogiolo`) e, quando compili una tua
//! cartella, nelle sottocartelle `_build-ci` e `_pkg-ci` di quel progetto. I pacchetti salvati
//! in «Salva in» e le app installate non vengono mai toccati.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::source::cache_dir;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    Sources,
    Downloads,
    BuildDirs,
    Index,
    Container,
    Tools,
    Logs,
}

impl Category {
    pub const ALL: [Category; 7] = [
        Category::Sources,
        Category::Downloads,
        Category::BuildDirs,
        Category::Index,
        Category::Container,
        Category::Tools,
        Category::Logs,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Category::Sources => "Sorgenti scaricati ed estratti",
            Category::Downloads => "Archivi scaricati",
            Category::BuildDirs => {
                "Cartelle di compilazione nei tuoi progetti (_build-ci, _build-ci-altro, _pkg-ci)"
            }
            Category::Index => "Indice delle dipendenze (si ricrea quando serve)",
            Category::Container => "Contenitore per le AppImage (immagini e cache)",
            Category::Tools => "linuxdeploy (si riscarica quando serve)",
            Category::Logs => "Cronologia dei lavori (log salvati, al massimo 200)",
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Impostazioni

fn get_bool(key: &str) -> bool {
    crate::config::get_bool(key, false)
}

fn set_bool(key: &str, on: bool) {
    crate::config::set_bool(key, on)
}

/// Dopo un pacchetto creato con successo, togli sorgente e cartelle di compilazione.
pub fn clean_after_success() -> bool {
    get_bool("pulisci_dopo_successo")
}
pub fn set_clean_after_success(on: bool) {
    set_bool("pulisci_dopo_successo", on)
}

/// All'avvio cancella sorgenti e archivi non usati da più di [`MAX_AGE_DAYS`] giorni.
pub fn clean_old() -> bool {
    get_bool("pulisci_vecchi")
}
pub fn set_clean_old(on: bool) {
    set_bool("pulisci_vecchi", on)
}

pub const MAX_AGE_DAYS: u64 = 30;

/// Limite predefinito: 8 GB, cioè un contenitore (1,3 GB) con la cache del compilatore (2 GB) e le
/// dipendenze di un programma grande (Blender 4 GB), oppure due o tre contenitori con quelle dei
/// programmi normali. Si controlla a lavoro finito: una compilazione può superarlo e arriva in fondo.
const DEFAULT_LIMIT_GB: u64 = 8;

/// Limite di spazio dei contenitori in GB (0 = nessun limite).
pub fn container_limit_gb() -> u64 {
    crate::config::get_int("limite_contenitore_gb")
        .map(|n| n.max(0) as u64)
        .unwrap_or(DEFAULT_LIMIT_GB)
}

pub fn set_container_limit_gb(gb: u64) {
    crate::config::set_int("limite_contenitore_gb", gb as i64)
}

/// Core da usare per compilare (0 = tutti).
pub fn cores() -> usize {
    crate::config::get_int("core")
        .map(|n| n.max(0) as usize)
        .unwrap_or(0)
}
pub fn set_cores(n: usize) {
    crate::config::set_int("core", n as i64);
}

/// Uso massimo della CPU in percentuale (10–100; 100 = nessun limite).
pub fn cpu_max() -> u32 {
    crate::config::get_int("cpu_massima")
        .map(|n| n.clamp(10, 100) as u32)
        .unwrap_or(100)
}
pub fn set_cpu_max(pct: u32) {
    crate::config::set_int("cpu_massima", pct.clamp(10, 100) as i64);
}

/// Compila con priorità bassa (nice/ionice), così il PC resta usabile. Predefinito: sì.
pub fn low_priority() -> bool {
    crate::config::get_bool("priorita_bassa", true)
}
pub fn set_low_priority(on: bool) {
    set_bool("priorita_bassa", on);
}

/// Notifica sul desktop alla fine di una compilazione. Predefinito: sì.
pub fn notify_end() -> bool {
    crate::config::get_bool("notifica_fine", true)
}
pub fn set_notify_end(on: bool) {
    set_bool("notifica_fine", on);
}

/// Lingua dell'interfaccia: «auto», «it» o «en».
pub fn language() -> String {
    crate::config::get_str("lingua").unwrap_or_else(|| "auto".into())
}
pub fn set_language(l: &str) {
    crate::config::set_str("lingua", l);
}

/// Sotto questo spazio libero il disco si considera quasi pieno.
const LOW_DISK: u64 = 5_000_000_000;

/// Byte che mancano per non avere il disco quasi pieno (cache dell'app e immagini di podman).
fn disk_shortage() -> u64 {
    [cache_dir(), podman_storage()]
        .into_iter()
        .filter_map(|p| free_space(&p))
        .min()
        .map_or(0, |free| LOW_DISK.saturating_sub(free))
}

/// Pulizia automatica dopo ogni lavoro nel contenitore. Il contenitore di lavoro è già
/// temporaneo (si cancella da solo); immagini e pacchetti scaricati restano, così non si
/// riscarica nulla. Si interviene solo oltre il limite di spazio scelto o con il disco quasi
/// pieno, togliendo prima quello che costa meno rifare, e solo finché serve:
/// 1. le versioni superate dei pacchetti .deb in cache, poi le dipendenze salvate (delle famiglie e
///    dei progetti) usate meno di recente, che si rifanno con i pacchetti in cache;
/// 2. i pacchetti .deb in cache usati meno di recente, di tutte le basi;
/// 3. gli elenchi delle altre release e le librerie scaricate da cargo, go, pip e npm;
/// 4. gli altri contenitori, dal meno usato di recente (mai quello in uso);
/// 5. solo oltre il limite, se non basta, anche quello in uso (si ricrea alla prossima AppImage).
///
/// I contenitori fermi da più di 30 giorni li toglie [`crate::container::steps`].
pub fn container_auto() -> Vec<String> {
    let mut log = Vec::new();
    remove_stale_tmp(&crate::container::cache().join("tmp"));
    if crate::detect::which("podman").is_some() {
        let _ = std::process::Command::new("podman")
            .args([
                "image",
                "prune",
                "-f",
                "--filter",
                "label=io.github.compila_installa",
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    let limit = container_limit_gb() * 1_000_000_000;
    let over = |total: u64| if limit == 0 { 0 } else { total.saturating_sub(limit) };
    let mut total = size(Category::Container);
    let mut need = over(total).max(disk_shortage());
    if need == 0 {
        return log;
    }
    let why = if over(total) > 0 {
        format!("il contenitore occupa {}, il limite è {}", human(total), human(limit))
    } else {
        "il disco è quasi pieno".to_string()
    };
    log.push(format!("  Libero spazio: {why}."));
    // Versioni superate dei pacchetti: non servono più a niente.
    let old = superseded_debs(&cached_debs(&crate::container::cache().join("basi")));
    let old: Vec<u64> = old.iter().filter(|(p, _)| std::fs::remove_file(p).is_ok()).map(|(_, len)| *len).collect();
    if !old.is_empty() {
        let freed: u64 = old.iter().sum();
        log.push(format!("  🗑 {} versioni superate di pacchetti in cache ({})", old.len(), human(freed)));
        total = total.saturating_sub(freed);
        need = over(total).max(disk_shortage());
    }
    // Dipendenze salvate, tranne quelle usate per ultime.
    let mut projects = project_images_lru(&podman_images());
    let last = projects.pop();
    for img in projects {
        if need == 0 {
            break;
        }
        if remove_project_image(&img) {
            log.push(format!("  🗑 dipendenze salvate usate meno di recente ({img})"));
            total = size(Category::Container);
            need = over(total).max(disk_shortage());
        }
    }
    // Pacchetti in cache dal meno usato al più recente.
    let (mut freed, mut n) = (0u64, 0usize);
    if need > 0 {
        for (_, p, len) in cached_debs(&crate::container::cache().join("basi")) {
            if freed >= need {
                break;
            }
            if std::fs::remove_file(&p).is_ok() {
                freed += len;
                n += 1;
            }
        }
        total = total.saturating_sub(freed);
        need = over(total).max(disk_shortage());
    }
    if n > 0 {
        log.push(format!("  🗑 {n} pacchetti in cache usati meno di recente ({})", human(freed)));
    }
    for (dir, what) in [
        (crate::container::shared_lists(), "elenchi dei sorgenti delle altre release"),
        (crate::container::language_cache(), "librerie scaricate da cargo, go, pip e npm"),
    ] {
        let len = if need > 0 { size_of(&dir) } else { 0 };
        if len > 1_000_000 && remove_tree(&dir).is_ok() {
            log.push(format!("  🗑 {what} ({})", human(len)));
            total = total.saturating_sub(len);
            need = over(total).max(disk_shortage());
        }
    }
    for tag in if need > 0 { crate::container::other_bases_lru() } else { vec![] } {
        if need == 0 {
            break;
        }
        if crate::container::remove_base(&tag) {
            log.push(format!(
                "  🗑 contenitore {}, il meno usato di recente",
                crate::container::tag_label(&tag)
            ));
            total = size(Category::Container);
            need = over(total).max(disk_shortage());
        }
    }
    // Le dipendenze di un programma enorme (FreeCAD, 5,5 GB) da sole possono non starci: si tolgono
    // quelle, non il contenitore con la cache del compilatore, che servono a tutti i programmi.
    if over(total) > 0
        && let Some(img) = last.filter(|i| remove_project_image(i))
    {
        log.push(format!("  🗑 dipendenze salvate dell'ultimo lavoro ({img}): da sole non stanno nel limite, la prossima volta si reinstallano"));
        total = size(Category::Container);
    }
    if over(total) > 0 {
        log.push(format!(
            "  Il contenitore occupa ancora {} (limite {}): elimino l'immagine, si ricrea alla prossima AppImage.",
            human(total),
            human(limit)
        ));
        log.extend(clean(Category::Container));
    }
    log
}

/// Toglie un'immagine con le dipendenze salvate e il segno del suo ultimo uso.
fn remove_project_image(img: &str) -> bool {
    let ok = std::process::Command::new("podman")
        .args(["rmi", "-f", img])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if ok {
        let _ = std::fs::remove_file(crate::container::project_stamp(img));
    }
    ok
}

/// Cartelle temporanee di lavori finiti male (PC spento, app chiusa a metà): quelle normali
/// spariscono da sole. Dopo un giorno nessun lavoro le usa più.
fn remove_stale_tmp(tmp: &Path) {
    for e in std::fs::read_dir(tmp).into_iter().flatten().flatten() {
        let old = e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|d| d.as_secs() > 86_400));
        if old {
            let _ = remove_tree(&e.path());
        }
    }
}

/// Le versioni superate dei pacchetti in cache: di ogni pacchetto resta il file più recente. Le
/// distro che cambiano di continuo ne accumulano una a ogni aggiornamento.
fn superseded_debs(debs: &[(std::time::SystemTime, PathBuf, u64)]) -> Vec<(PathBuf, u64)> {
    let key = |p: &Path| {
        let name = p.file_name()?.to_str()?.strip_suffix(".deb")?;
        let (pkg, rest) = name.split_once('_')?;
        Some((p.parent()?.to_path_buf(), pkg.to_string(), rest.rsplit_once('_')?.1.to_string()))
    };
    // Data del file: apt gli dà quella di pubblicazione.
    let date = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let mut newest = std::collections::HashMap::new();
    for (_, p, _) in debs {
        if let Some(k) = key(p) {
            let best = newest.entry(k).or_insert(p);
            if date(p) > date(best) {
                *best = p;
            }
        }
    }
    debs.iter()
        .filter(|(_, p, _)| key(p).is_some_and(|k| newest.get(&k).is_some_and(|b| *b != p)))
        .map(|(_, p, len)| (p.clone(), *len))
        .collect()
}

/// I pacchetti .deb in cache di tutte le basi, dal meno usato di recente.
fn cached_debs(bases: &Path) -> Vec<(std::time::SystemTime, PathBuf, u64)> {
    let mut v: Vec<_> = std::fs::read_dir(bases)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|b| std::fs::read_dir(b.path().join("apt")).ok())
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "deb"))
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            let t = m.accessed().or_else(|_| m.modified()).ok()?;
            Some((t, e.path(), m.len()))
        })
        .collect();
    v.sort();
    v
}

// ---------------------------------------------------------------------------------------------
// Cartelle dei tuoi progetti compilate dall'app (per ritrovare _build-ci e _pkg-ci)

fn projects_file() -> PathBuf {
    cache_dir().join("cartelle-progetti.txt")
}

fn projects() -> Vec<PathBuf> {
    std::fs::read_to_string(projects_file())
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(PathBuf::from)
        .collect()
}

/// Ricorda una cartella di progetto fuori dalla cache (scelta dall'utente).
pub fn remember_project(dir: &Path) {
    if dir.starts_with(cache_dir()) {
        return;
    }
    let mut v = projects();
    if !v.iter().any(|p| p == dir) {
        v.push(dir.to_path_buf());
        let _ = std::fs::create_dir_all(cache_dir());
        let text: Vec<String> = v.iter().map(|p| p.display().to_string()).collect();
        let _ = std::fs::write(projects_file(), text.join("\n") + "\n");
    }
}

const BUILD_SUBDIRS: [&str; 3] = [
    crate::detect::BUILD_DIR,
    "_pkg-ci",
    crate::resume::PARKED_DIR,
];

fn build_dirs() -> Vec<PathBuf> {
    projects()
        .into_iter()
        .flat_map(|p| BUILD_SUBDIRS.map(|s| p.join(s)))
        .filter(|p| p.is_dir())
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Dimensioni

/// Spazio occupato sul disco da un file o da una cartella (senza seguire i collegamenti). Non è
/// la somma delle lunghezze: ogni file occupa blocchi interi, e in una home cifrata con eCryptfs
/// almeno 12 KB, quindi migliaia di file piccoli pesano molto più del loro contenuto.
pub fn size_of(p: &Path) -> u64 {
    sum_files(p, &|m| std::os::unix::fs::MetadataExt::blocks(m) * 512)
}

/// Somma delle lunghezze dei file: serve a vedere se crescono.
pub fn length_of(p: &Path) -> u64 {
    sum_files(p, &std::fs::Metadata::len)
}

fn sum_files(p: &Path, f: &dyn Fn(&std::fs::Metadata) -> u64) -> u64 {
    let Ok(m) = std::fs::symlink_metadata(p) else {
        return 0;
    };
    if m.is_dir() {
        std::fs::read_dir(p)
            .map(|rd| rd.flatten().map(|e| sum_files(&e.path(), f)).sum())
            .unwrap_or(0)
    } else {
        f(&m)
    }
}

/// Dove podman (senza root) tiene le immagini.
pub fn podman_storage() -> PathBuf {
    let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
    data.or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_default()
        .join("containers")
}

/// Spazio vero delle immagini, dalle cartelle dei loro strati (quelli in comune si contano una
/// volta). podman dice solo la somma delle lunghezze dei file, che in una home cifrata con
/// eCryptfs è meno di quanto occupano: misurato il 25% in più. La misura legge tutti i
/// file, quindi si fa solo lì e si rifà solo quando le immagini cambiano.
fn images_on_disk(imgs: &[Image]) -> Option<u64> {
    type Measured = (Vec<(String, Vec<String>)>, u64);
    static LAST: std::sync::Mutex<Option<Measured>> = std::sync::Mutex::new(None);
    if imgs.is_empty() || !crate::longnames::is_ecryptfs(&podman_storage()) {
        return None;
    }
    let key: Vec<(String, Vec<String>)> = imgs.iter().map(|i| (i.name.clone(), i.layers.clone())).collect();
    if let Ok(l) = LAST.lock()
        && let Some((k, n)) = l.as_ref()
        && *k == key
    {
        return Some(*n);
    }
    let names = imgs.iter().map(|i| i.name.as_str());
    let args: Vec<&str> = ["image", "inspect", "--format", "{{range $k, $v := .GraphDriver.Data}}{{$v}}:{{end}}"].into_iter().chain(names).collect();
    let mut dirs = layer_dirs(&crate::runner::capture("podman", &args)?);
    dirs.retain(|d| Path::new(d).is_dir());
    if dirs.is_empty() {
        return None;
    }
    // «unshare»: alcune cartelle delle immagini le può leggere solo l'utente che è root lì dentro.
    let args: Vec<&str> = ["unshare", "du", "-sk", "--"].into_iter().chain(dirs.iter().map(String::as_str)).collect();
    let kb: u64 = crate::runner::capture("podman", &args)?.lines().filter_map(|l| l.split_whitespace().next()?.parse::<u64>().ok()).sum();
    if let Ok(mut l) = LAST.lock() {
        *l = Some((key, kb * 1024));
    }
    Some(kb * 1024)
}

/// Cartelle «diff» degli strati nominate da «podman image inspect», senza ripetizioni.
fn layer_dirs(text: &str) -> Vec<String> {
    let mut v: Vec<String> = text.split([':', '\n']).map(str::trim).filter(|d| d.starts_with('/') && d.ends_with("/diff")).map(String::from).collect();
    v.sort();
    v.dedup();
    v
}

/// Un'immagine di podman: nome, dimensione e strati di cui è fatta, dal primo.
struct Image {
    name: String,
    size: u64,
    layers: Vec<String>,
}

fn podman_images() -> Vec<Image> {
    if crate::detect::which("podman").is_none() {
        return vec![];
    }
    let names = crate::runner::capture(
        "podman",
        &["image", "ls", "--filter", "reference=localhost/compila-installa-*", "--format", "{{.Repository}}:{{.Tag}}"],
    )
    .unwrap_or_default();
    let names: Vec<&str> = names.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if names.is_empty() {
        return vec![];
    }
    let mut args = vec!["image", "inspect", "--format", "{{.VirtualSize}}{{range .RootFS.Layers}} {{.}}{{end}}"];
    args.extend(&names);
    crate::runner::capture("podman", &args)
        .unwrap_or_default()
        .lines()
        .zip(&names)
        .map(|(l, n)| {
            let mut w = l.split_whitespace();
            Image {
                name: n.to_string(),
                size: w.next().and_then(|s| s.parse().ok()).unwrap_or(0),
                layers: w.map(String::from).collect(),
            }
        })
        .collect()
}

/// Spazio delle immagini. Quella di compilazione è fatta sopra il PC pulito, e quelle con le
/// dipendenze sopra quella di compilazione: di ognuna si conta solo la parte in più rispetto alla
/// più grande che contiene, altrimenti gli stessi strati si conterebbero più volte.
fn images_size(imgs: &[Image]) -> u64 {
    imgs.iter()
        .enumerate()
        .map(|(n, i)| {
            let below = imgs
                .iter()
                .enumerate()
                .filter(|(m, b)| {
                    i.layers.starts_with(&b.layers) && !b.layers.is_empty() && (b.layers.len() < i.layers.len() || *m < n)
                })
                .map(|(_, b)| b.size)
                .max();
            i.size.saturating_sub(below.unwrap_or(0))
        })
        .sum()
}

/// Immagini dei progetti dalla meno usata di recente.
fn project_images_lru(imgs: &[Image]) -> Vec<String> {
    let mut v: Vec<(std::time::SystemTime, String)> = imgs
        .iter()
        .map(|i| &i.name)
        .filter(|n| crate::container::is_project_image(n))
        .map(|n| {
            let t = std::fs::metadata(crate::container::project_stamp(n))
                .and_then(|m| m.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            (t, n.clone())
        })
        .collect();
    v.sort();
    v.into_iter().map(|(_, n)| n).collect()
}

fn paths(c: Category) -> Vec<PathBuf> {
    let cache = cache_dir();
    match c {
        Category::Sources => vec![cache.join("sorgenti")],
        Category::Downloads => vec![cache.join("download")],
        Category::BuildDirs => build_dirs(),
        Category::Index => std::fs::read_dir(&cache)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.path())
                    .filter(|p| {
                        p.file_name()
                            .is_some_and(|n| n.to_string_lossy().starts_with("indice-"))
                    })
                    .collect()
            })
            .unwrap_or_default(),
        Category::Container => vec![crate::container::cache(), cache.join("debian12")],
        Category::Tools => vec![cache.join("strumenti")],
        Category::Logs => vec![crate::joblog::dir()],
    }
}

/// Byte liberi per chi usa il PC nel disco che contiene `p`.
pub fn free_space(p: &std::path::Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(p.as_os_str().as_bytes()).ok()?;
    let mut s = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: percorso terminato da zero e struttura riempita da statvfs quando ritorna 0.
    unsafe {
        if libc::statvfs(c.as_ptr(), s.as_mut_ptr()) != 0 {
            return None;
        }
        let s = s.assume_init();
        // A 32 bit i campi sono più piccoli: la conversione serve lì.
        #[allow(clippy::unnecessary_cast)]
        Some(s.f_bavail as u64 * s.f_frsize as u64)
    }
}

/// Cancella una cartella anche quando contiene file che l'utente non può togliere da solo:
/// - file creati nel contenitore rootless da utenti secondari (_apt, root del contenitore…),
///   che sull'host appartengono ai subuid: si cancellano con «podman unshare»;
/// - cartelle senza permesso di scrittura (cache di Go, file di sola lettura dei progetti):
///   si ridà il permesso al proprietario e si riprova.
pub fn remove_tree(p: &Path) -> std::io::Result<()> {
    let first = match std::fs::remove_dir_all(p) {
        Ok(()) => return Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => e,
    };
    let quiet = |cmd: &mut std::process::Command| {
        cmd.stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    };
    let _ = quiet(std::process::Command::new("chmod").arg("-R").arg("u+rwX").arg(p));
    if std::fs::remove_dir_all(p).is_ok() || !p.exists() {
        return Ok(());
    }
    if crate::detect::which("podman").is_some()
        && quiet(
            std::process::Command::new("podman")
                .args(["unshare", "rm", "-rf", "--"])
                .arg(p),
        )
        && !p.exists()
    {
        return Ok(());
    }
    Err(first)
}

/// Spazio occupato da una categoria, in byte.
pub fn size(c: Category) -> u64 {
    let files: u64 = paths(c).iter().map(|p| size_of(p)).sum();
    if c == Category::Container {
        let imgs = podman_images();
        files + images_on_disk(&imgs).unwrap_or_else(|| images_size(&imgs))
    } else {
        files
    }
}

/// Svuota una categoria. Ritorna le righe per il log.
pub fn clean(c: Category) -> Vec<String> {
    let mut log = Vec::new();
    for p in paths(c) {
        if !p.exists() {
            continue;
        }
        // Sicurezza: solo la cache dell'app o le nostre sottocartelle nei progetti.
        let ours = p.starts_with(cache_dir())
            || p == crate::joblog::dir()
            || p.file_name()
                .is_some_and(|n| BUILD_SUBDIRS.contains(&n.to_string_lossy().as_ref()));
        if !ours {
            continue;
        }
        let r = if p.is_dir() {
            remove_tree(&p)
        } else {
            std::fs::remove_file(&p)
        };
        match r {
            Ok(()) => log.push(format!("  🗑 {}", p.display())),
            Err(e) => log.push(format!("  ⚠ {}: {e}", p.display())),
        }
    }
    if c == Category::Container {
        for Image { name: img, .. } in podman_images() {
            let ok = std::process::Command::new("podman")
                .args(["rmi", "-f", &img])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            log.push(if ok {
                format!("  🗑 immagine {img}")
            } else {
                format!("  ⚠ immagine {img} non rimossa")
            });
        }
    }
    log
}

/// Dopo un pacchetto riuscito: togli le cartelle di compilazione del progetto e, se il
/// sorgente era stato scaricato nella cache, anche quello e il suo archivio.
pub fn after_success(dir: &Path) -> Vec<String> {
    let mut log = Vec::new();
    for s in BUILD_SUBDIRS {
        let p = dir.join(s);
        if p.is_dir() && remove_tree(&p).is_ok() {
            log.push(format!("  🗑 {}", p.display()));
        }
    }
    let src_root = cache_dir().join("sorgenti");
    if let Ok(rel) = dir.strip_prefix(&src_root)
        && let Some(top) = rel.components().next()
    {
        // Le copie dei progetti con spazi nel percorso stanno in «copie/<nome>»: si toglie
        // solo quella del progetto, non le altre.
        let mut p = src_root.join(top);
        if top.as_os_str() == "copie" {
            match rel.components().nth(1) {
                Some(second) => p = p.join(second),
                None => return log,
            }
        }
        if remove_tree(&p).is_ok() {
            log.push(format!("  🗑 {}", p.display()));
        }
    }
    let _ = remove_tree(&cache_dir().join("download"));
    log
}

/// Sorgenti e archivi non toccati da più di [`MAX_AGE_DAYS`] giorni.
pub fn remove_old() -> Vec<String> {
    let max = Duration::from_secs(MAX_AGE_DAYS * 86_400);
    let mut log = Vec::new();
    // Una compilazione interrotta da riprendere non si tocca.
    let keep = crate::resume::protected_dir();
    for d in [cache_dir().join("sorgenti"), cache_dir().join("download")] {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let old = e
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age > max);
            let p = e.path();
            if old && !keep.as_ref().is_some_and(|k| k.starts_with(&p)) {
                let r = if p.is_dir() {
                    remove_tree(&p)
                } else {
                    std::fs::remove_file(&p)
                };
                if r.is_ok() {
                    log.push(format!("  🗑 {}", p.display()));
                }
            }
        }
    }
    log
}

pub fn human(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1e9 {
        format!("{:.1} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.0} MB", b / 1e6)
    } else if b >= 1e3 {
        format!("{:.0} kB", b / 1e3)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spazio_di_piu_contenitori() {
        let img = |name: &str, size, layers: &str| Image {
            name: format!("localhost/compila-installa-{name}"),
            size,
            layers: layers.split(' ').map(String::from).collect(),
        };
        let imgs = [
            // Separate, come fino alla 0.2.10.
            img("pulito-ubuntu-22.04:r1", 500, "a b"),
            img("ubuntu-22.04:r1", 1000, "a c"),
            img("progetto-aa:ubuntu-22.04-r1", 1200, "a c d"),
            // Il contenitore sopra il PC pulito, e la famiglia che cresce.
            img("pulito-debian-testing:r2", 700, "x y"),
            img("debian-testing:r2", 1400, "x y z"),
            img("progetto-famiglia-kde6:debian-testing-r2", 2600, "x y z k j"),
            img("progetto-bb:debian-testing-r2", 2600, "x y z k j"),
        ];
        assert_eq!(images_size(&imgs), 500 + 1000 + 200 + 700 + 700 + 1200);
    }

    #[test]
    fn deb_di_tutte_le_basi() {
        let d = std::env::temp_dir().join(format!("ci-debs-{}", std::process::id()));
        for (b, n) in [("ubuntu-22.04", "a.deb"), ("debian-testing", "b.deb"), ("debian-testing", "lock")] {
            std::fs::create_dir_all(d.join(b).join("apt")).unwrap();
            std::fs::write(d.join(b).join("apt").join(n), "123").unwrap();
        }
        assert_eq!(cached_debs(&d).len(), 2);
        // Due versioni dello stesso pacchetto: è superata quella con il file più vecchio.
        let apt = d.join("debian-testing/apt");
        for (n, secs) in [("libx_1.9-1_amd64.deb", 1000), ("libx_1.10-1_amd64.deb", 2000), ("libx_1.8-1_i386.deb", 10)] {
            let f = std::fs::File::create(apt.join(n)).unwrap();
            f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs)).unwrap();
        }
        let old = superseded_debs(&cached_debs(&d));
        assert_eq!(old.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>(), [apt.join("libx_1.9-1_amd64.deb")]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn strati_delle_immagini_una_volta_sola() {
        let t = "/s/overlay/b/diff:/s/overlay/a/diff:/s/overlay/b/merged:/s/overlay/b/work:\n/s/overlay/a/diff:/s/overlay/c/diff:\n";
        assert_eq!(layer_dirs(t), ["/s/overlay/a/diff", "/s/overlay/b/diff", "/s/overlay/c/diff"]);
    }

    #[test]
    fn sizes_and_cleanup() {
        let d = std::env::temp_dir().join(format!("ci-clean-{}", std::process::id()));
        let _ = remove_tree(&d);
        std::fs::create_dir_all(d.join("_build-ci/sub")).unwrap();
        std::fs::write(d.join("_build-ci/sub/a.o"), vec![0u8; 1000]).unwrap();
        std::fs::write(d.join("main.c"), "x").unwrap();
        assert_eq!(length_of(&d), 1001);
        // Sul disco un file di un byte occupa un blocco intero (sync: prima non è ancora assegnato).
        std::fs::File::open(d.join("main.c")).unwrap().sync_all().unwrap();
        std::fs::File::open(d.join("_build-ci/sub/a.o")).unwrap().sync_all().unwrap();
        assert!(size_of(&d) >= 1024, "{}", size_of(&d));
        let log = after_success(&d);
        assert_eq!(log.len(), 1);
        assert!(!d.join("_build-ci").exists());
        assert!(d.join("main.c").exists(), "il sorgente dell'utente resta");
        let _ = remove_tree(&d);
        assert_eq!(human(1_500_000), "2 MB");
        assert_eq!(human(2_300_000_000), "2.3 GB");
    }
}

#[cfg(test)]
mod tests_remove_tree {
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn cartella_di_sola_lettura() {
        // Caso tipico: cache di Go o file di progetto senza permesso di scrittura.
        let d = std::env::temp_dir().join(format!("ci-rt-{}", std::process::id()));
        let sub = d.join("a/b");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("f"), "x").unwrap();
        std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o555)).unwrap();
        std::fs::set_permissions(d.join("a"), std::fs::Permissions::from_mode(0o555)).unwrap();
        super::remove_tree(&d).unwrap();
        assert!(!d.exists());
        super::remove_tree(&d).unwrap(); // già sparita: nessun errore
    }
}

#[cfg(test)]
mod tests_remove_tree_real {
    /// Prova manuale con un utente che ha i subuid: CI_RT_DIR = cartella con file del contenitore.
    #[test]
    #[ignore]
    fn cartella_con_file_dei_subuid() {
        let d = std::path::PathBuf::from(std::env::var("CI_RT_DIR").unwrap());
        super::remove_tree(&d).unwrap();
        assert!(!d.exists());
    }
}

#[cfg(test)]
mod tests_automatica_real {
    /// Prova manuale: la pulizia automatica con i contenitori veri di questo PC (usare
    /// XDG_CACHE_HOME e XDG_CONFIG_HOME di prova).
    #[test]
    #[ignore]
    fn pulizia_automatica() {
        println!("PRIMA {}", super::human(super::size(super::Category::Container)));
        for l in super::container_auto() {
            println!("{l}");
        }
        println!("DOPO {}", super::human(super::size(super::Category::Container)));
    }
}
