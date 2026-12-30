//! Librerie troppo vecchie nel contenitore: invece di fermarsi, l'app prende la versione più
//! nuova della stessa libreria dalle release successive della distro (backports compresi),
//! la ricompila dentro il contenitore con le regole della distro (dpkg-buildpackage) e la
//! installa lì. L'AppImage poi la include come ogni altra libreria (glibc esclusa).
//!
//! Vale per qualsiasi libreria pacchettizzata da Debian/Ubuntu e per qualsiasi progetto:
//! - gli elenchi delle release successive stanno in una configurazione apt separata, così il
//!   sistema del contenitore e l'elenco ufficiale dei sorgenti restano quelli della sua release;
//! - apt verifica firme e somme di controllo di tutto ciò che scarica;
//! - le dipendenze di compilazione troppo vecchie della libreria si risolvono allo stesso modo,
//!   fino a [`MAX_DEPTH`] livelli.
//!
//! Solo nel contenitore: sul sistema dell'utente non si sostituiscono mai librerie.

use crate::runner::{Ctx, Step, run_steps};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Quanti livelli di dipendenze «troppo vecchie» si risolvono a catena.
const MAX_DEPTH: usize = 3;
/// Configurazione apt separata con i sorgenti delle release successive.
const APT_DIR: &str = "/var/lib/compila-installa/apt-nuove";
/// Dove si scaricano e compilano le librerie (dentro il contenitore).
const WORK_DIR: &str = "/var/cache/compila-installa-librerie";
/// In [`WORK_DIR`]: le librerie aggiornate finora in questo contenitore.
const UPDATED: &str = "aggiornate.txt";

/// Nel contenitore ci sono librerie più nuove di quelle della sua distro.
pub fn installed_some() -> bool {
    Path::new(WORK_DIR).join(UPDATED).exists()
}


/// Release di una distro, in ordine, dal file di distro-info-data (aggiornato dalla distro).
#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub codename: String,
    pub created: String,
    pub released: String,
    pub eol: String,
}

/// Legge ubuntu.csv / debian.csv: «version,codename,series,created,release,eol[,…]».
pub fn parse_distro_info(csv: &str) -> Vec<Release> {
    let mut lines = csv.lines();
    let Some(head) = lines.next() else { return vec![] };
    let cols: Vec<&str> = head.split(',').collect();
    let idx = |n: &str| cols.iter().position(|c| *c == n);
    let (Some(s), Some(r), Some(e)) = (idx("series"), idx("release"), idx("eol")) else {
        return vec![];
    };
    lines
        .filter_map(|l| {
            let f: Vec<&str> = l.split(',').collect();
            Some(Release {
                codename: f.get(s)?.to_string(),
                created: idx("created").and_then(|c| f.get(c)).unwrap_or(&"").to_string(),
                released: f.get(r).unwrap_or(&"").to_string(),
                eol: f.get(e).unwrap_or(&"").to_string(),
            })
        })
        .collect()
}

/// Release successive a `current`, ancora supportate o di sviluppo, dalla più vecchia; in
/// fondo l'alias della release in sviluppo (Ubuntu «devel», Debian «unstable»), che ha le
/// versioni più recenti. Prima di tutto i backports della release attuale.
pub fn newer_suites(all: &[Release], current: &str, today: &str, ubuntu: bool) -> Vec<String> {
    let mut v = vec![format!("{current}-backports")];
    if let Some(i) = all.iter().position(|r| r.codename == current) {
        for r in &all[i + 1..] {
            // Già uscita e fuori supporto: i suoi elenchi spariscono dagli archivi.
            if !r.released.is_empty() && r.released.as_str() <= today && !r.eol.is_empty() && r.eol.as_str() < today {
                continue;
            }
            // «sid» è unstable, che si aggiunge qui sotto: si scaricherebbe due volte.
            if !ubuntu && r.codename == "sid" {
                continue;
            }
            // Non ancora aperta: negli archivi non c'è.
            if r.created.as_str() > today {
                continue;
            }
            v.push(r.codename.clone());
        }
    }
    // «devel» è un altro nome della release in sviluppo: se c'è già con il suo, si scaricherebbe
    // due volte la stessa cosa.
    let in_progress = all.last().is_some_and(|r| r.released.as_str() > today && v.contains(&r.codename));
    if !ubuntu {
        v.push("unstable".into());
    } else if !in_progress {
        v.push("devel".into());
    }
    v.dedup();
    v
}

pub fn os_release(key: &str) -> String {
    std::fs::read_to_string("/etc/os-release")
        .unwrap_or_default()
        .lines()
        .find_map(|l| l.strip_prefix(&format!("{key}=")))
        .map(|v| v.trim_matches('"').to_string())
        .unwrap_or_default()
}

fn today() -> String {
    Command::new("date")
        .arg("+%Y-%m-%d")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

/// Indirizzo dell'archivio usato dal contenitore (dagli elenchi apt già scaricati).
fn mirror() -> Option<String> {
    let rd = std::fs::read_dir("/var/lib/apt/lists").ok()?;
    let mut names: Vec<String> = rd.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
    names.sort();
    names.iter().find(|n| n.contains("_dists_") && !n.contains("security")).and_then(|n| {
        let (uri, _) = n.split_once("_dists_")?;
        Some(format!("http://{}", uri.replace('_', "/")))
    })
}

/// distro-info-data dice quali release esistono e fino a quando sono supportate.
fn distro_info(ctx: &Ctx) -> String {
    let csv_path = format!("/usr/share/distro-info/{}.csv", os_release("ID"));
    if !Path::new(&csv_path).exists() {
        let _ = run_steps(
            &[Step::root(
                "Elenco delle release della distro",
                [crate::pkgmgr::apt_lock_prefix(), vec!["apt-get".into(), "install".into(), "-y".into(), "distro-info-data".into()]].concat(),
                None,
            )],
            ctx,
        );
    }
    std::fs::read_to_string(&csv_path).unwrap_or_default()
}

/// Elenchi dei sorgenti delle altre release: una cartella sola per tutti i contenitori e tutti i
/// progetti (montata da [`crate::container::steps`]). Prima stavano dentro ogni contenitore e si
/// riscaricavano, oltre 100 MB, per ogni progetto e per ogni base provata.
pub const SHARED_LISTS: &str = "/var/lib/compila-installa/elenchi";

/// Scrive la configurazione apt `dir` con `list` e aggiorna gli elenchi condivisi, se per queste
/// `suites` non è già stato fatto negli ultimi `days` giorni. Vero se gli elenchi ci sono.
fn refresh_lists(dir: &str, list: &str, suites: &[String], days: u64, title: &str, ctx: &Ctx) -> bool {
    let lists = Path::new(SHARED_LISTS);
    if std::fs::create_dir_all(lists.join("partial")).is_err()
        || std::fs::create_dir_all(Path::new(dir).join("cache/archives/partial")).is_err()
        || std::fs::write(Path::new(dir).join("sources.list"), list).is_err()
    {
        return false;
    }
    let have = || {
        std::fs::read_dir(lists).is_ok_and(|rd| {
            has_sources_of(&rd.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect::<Vec<_>>(), suites)
        })
    };
    let stamp = lists.join(format!(".pronto-{}-{}", os_release("ID"), suites.join("-")));
    let fresh = std::fs::metadata(&stamp)
        .and_then(|m| m.modified())
        .is_ok_and(|t| t.elapsed().is_ok_and(|d| d.as_secs() < days * 86_400));
    if fresh && have() {
        return true;
    }
    // In fila: due lavori insieme usano la stessa cartella.
    let mut cmd: Vec<String> = ["flock", "-w", "3600"].map(String::from).to_vec();
    cmd.push(lists.join(".fila").display().to_string());
    cmd.push("apt-get".into());
    cmd.extend(apt_opts_in(dir));
    cmd.push("update".into());
    // Una release in elenco può non esistere ancora o più: apt continua con le altre.
    let _ = run_steps(&[Step::root(title, cmd, None)], ctx);
    let ok = have();
    if ok {
        let _ = std::fs::write(&stamp, "");
    }
    ok
}

/// Tra questi file di apt c'è l'elenco dei sorgenti di almeno una di queste release?
fn has_sources_of(names: &[String], suites: &[String]) -> bool {
    names.iter().any(|n| n.contains("_Sources") && suites.iter().any(|s| n.contains(&format!("_dists_{s}_"))))
}

fn apt_opts() -> Vec<String> {
    apt_opts_in(APT_DIR)
}

fn apt_opts_in(dir: &str) -> Vec<String> {
    let name = Path::new(dir).file_name().unwrap_or_default().to_string_lossy();
    vec![
        "-o".into(),
        format!("Dir::Etc::SourceList={dir}/sources.list"),
        "-o".into(),
        "Dir::Etc::SourceParts=/nonexistent".into(),
        "-o".into(),
        format!("Dir::State::Lists={SHARED_LISTS}"),
        "-o".into(),
        format!("Dir::Cache={dir}/cache"),
        // File di lavoro di questa configurazione, fuori dall'immagine salvata come quelli di apt
        // (vedi container::save_space).
        "-o".into(),
        format!("Dir::Cache::pkgcache=/tmp/.{name}-pkgcache.bin"),
        "-o".into(),
        format!("Dir::Cache::srcpkgcache=/tmp/.{name}-srcpkgcache.bin"),
        "-o".into(),
        "APT::Get::List-Cleanup=0".into(),
    ]
}

/// Prepara (una volta) gli elenchi dei sorgenti delle release successive. Vero se pronti.
fn prepare(ctx: &Ctx) -> bool {
    let id = os_release("ID");
    let ubuntu = id == "ubuntu";
    if !ubuntu && id != "debian" {
        return false;
    }
    let csv = distro_info(ctx);
    let suites = newer_suites(&parse_distro_info(&csv), &os_release("VERSION_CODENAME"), &today(), ubuntu);
    let Some(uri) = mirror() else { return false };
    let comps = if ubuntu { "main universe" } else { "main" };
    let keyring = format!("/usr/share/keyrings/{id}-archive-keyring.gpg");
    let signed = if Path::new(&keyring).exists() { format!("[signed-by={keyring}] ") } else { String::new() };
    let list: String = suites.iter().map(|s| format!("deb-src {signed}{uri} {s} {comps}\n")).collect();
    ctx.line(format!("  Cerco versioni più nuove in: {}", suites.join(", ")));
    refresh_lists(APT_DIR, &list, &suites, 7, "Elenchi delle versioni più nuove", ctx)
}

/// Un pacchetto uguale per tutte le architetture («Architecture: all») di una release più nuova.
#[derive(Debug, PartialEq)]
pub struct DataDeb {
    pub name: String,
    pub path: String,
}

/// I pacchetti di dati del programma nelle release successive, per la stessa versione: su questa
/// base il programma non c'è, ma i dati (non compilati) vanno bene lo stesso.
pub fn data_packages(program: &str, version: &str, is_data: fn(&str) -> bool, ctx: &Ctx) -> Vec<(String, String)> {
    if !prepare(ctx) {
        return vec![];
    }
    let Some(uri) = mirror() else { return vec![] };
    for src in [program.to_string(), format!("{program}-data")] {
        let out = Command::new("apt-cache").args(apt_opts()).args(["showsrc", &src]).output().map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
        let found = parse_data_debs(&out, &src, version, is_data);
        if !found.is_empty() {
            return found.into_iter().map(|d| (d.name, format!("{}/{}", uri.trim_end_matches('/'), d.path))).collect();
        }
    }
    vec![]
}

fn parse_data_debs(showsrc: &str, src: &str, version: &str, is_data: fn(&str) -> bool) -> Vec<DataDeb> {
    for block in showsrc.split("\n\n") {
        let field = |n: &str| block.lines().find_map(|l| l.strip_prefix(n)?.strip_prefix(':')).map(str::trim).unwrap_or_default();
        let (ver, dir) = (field("Version"), field("Directory"));
        if field("Package") != src || dir.is_empty() || !crate::builddep::same_upstream(version, ver) {
            continue;
        }
        let plain = ver.split_once(':').map_or(ver, |(_, v)| v);
        let v: Vec<DataDeb> = block
            .lines()
            .filter(|l| l.starts_with(' ') && l.contains(" deb ") && l.contains("arch=all"))
            .filter_map(|l| l.split_whitespace().next())
            .filter(|n| is_data(n))
            .map(|n| DataDeb { name: n.to_string(), path: format!("{dir}/{n}_{plain}_all.deb") })
            .collect();
        if !v.is_empty() {
            return v;
        }
    }
    vec![]
}

/// Versioni disponibili di un pacchetto sorgente nelle release successive (dalla più vecchia).
fn source_versions(src: &str) -> Vec<String> {
    showsrc(src).into_iter().filter(|(p, _)| p == src).map(|(_, v)| v).collect()
}

/// Sorgente che nelle release successive produce questo pacchetto binario (anche quando
/// nella release attuale non esiste: una libreria nuova, come libdovi per libplacebo 7).
fn source_providing(binary: &str) -> Option<String> {
    showsrc(binary).into_iter().map(|(p, _)| p).next()
}

/// «apt-cache showsrc» sulle release successive: coppie (sorgente, versione), dalla più vecchia.
/// apt accetta sia il nome del sorgente sia quello di un suo pacchetto binario.
fn showsrc(name: &str) -> Vec<(String, String)> {
    let mut cmd = Command::new("apt-cache");
    cmd.args(apt_opts()).args(["showsrc", name]);
    let out = cmd.output().map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
    parse_showsrc(&out, name)
}

pub fn parse_showsrc(out: &str, name: &str) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = Vec::new();
    for stanza in out.split("\n\n") {
        let field = |k: &str| stanza.lines().find_map(|l| l.strip_prefix(k)).map(|x| x.trim().to_string());
        let (Some(pkg), Some(ver)) = (field("Package: "), field("Version: ")) else { continue };
        let binaries = field("Binary: ").unwrap_or_default();
        let matches = pkg == name || binaries.split(',').any(|b| b.trim() == name);
        if matches && !v.iter().any(|(p, x)| *p == pkg && *x == ver) {
            v.push((pkg, ver));
        }
    }
    v.sort_by(|a, b| crate::builddep::version_cmp(&a.1, &b.1));
    v
}

/// Pacchetto sorgente di un pacchetto binario della release attuale, con la sua versione.
pub fn source_of(binary: &str) -> Option<(String, String)> {
    let out = Command::new("apt-cache").args(["show", "--no-all-versions", binary]).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let version = text.lines().find_map(|l| l.strip_prefix("Version: "))?.trim().to_string();
    let src = text
        .lines()
        .find_map(|l| l.strip_prefix("Source: "))
        .map(|s| s.split_whitespace().next().unwrap_or(s).to_string())
        .unwrap_or_else(|| binary.to_string());
    // «Source: ffmpeg (7:4.4.2-0ubuntu1)»: la versione del sorgente può essere diversa.
    let src_ver = text
        .lines()
        .find_map(|l| l.strip_prefix("Source: "))
        .and_then(|s| s.split_once('(').map(|(_, v)| v.trim_end_matches(')').to_string()))
        .unwrap_or(version);
    Some((src, src_ver))
}

/// Sceglie la versione da compilare: la più vecchia tra quelle più nuove dell'attuale che
/// soddisfa la richiesta, quando la numerazione del pacchetto è quella della libreria; se la
/// libreria ha una numerazione sua (libavcodec 60 = ffmpeg 6.1), semplicemente la successiva.
pub fn pick_version(candidates: &[String], current: &str, need: Option<&str>, same_numbering: bool) -> Option<String> {
    let newer = candidates
        .iter()
        .filter(|c| crate::builddep::version_cmp(c, current) == std::cmp::Ordering::Greater);
    if same_numbering && let Some(need) = need {
        let mut fit = newer
            .clone()
            .filter(|c| !crate::versions::older(&crate::builddep::upstream_version(c), need));
        // Se nessuna basta è inutile compilarne una: il progetto si fermerebbe allo stesso punto.
        return fit.next().cloned();
    }
    let here = crate::builddep::upstream_version(current);
    newer.into_iter().find(|c| crate::builddep::upstream_version(c) != here).cloned()
}

/// Una libreria da aggiornare: il pacchetto binario che la fornisce e, se nota, la versione minima.
#[derive(Debug, Clone)]
pub struct Want {
    pub binary: String,
    pub need: Option<String>,
    /// La versione chiesta usa la stessa numerazione del pacchetto (pkg-config = pacchetto).
    pub same_numbering: bool,
    /// La release attuale non ha proprio questo pacchetto (non solo una versione vecchia).
    pub absent: bool,
}

/// Pacchetto da aggiornare per una libreria troppo vecchia trovata nei log (nome pkg-config
/// o CMake, anche in maiuscolo come «LCMS2»).
pub fn want_for(t: &crate::versions::TooOld) -> Option<Want> {
    if t.what.eq_ignore_ascii_case("python") {
        return None;
    }
    // Già il nome del pacchetto (vedi [`older_than_project`]).
    if t.what.ends_with("-dev") {
        return Some(Want { binary: t.what.clone(), need: Some(t.need.clone()), same_numbering: true, absent: false });
    }
    let lower = t.what.to_lowercase();
    let bare = lower.strip_prefix("lib").unwrap_or(&lower).to_string();
    // La versione vecchia è installata: il pacchetto giusto è quello che possiede il suo file
    // di configurazione (CMake «ECMConfig.cmake», pkg-config «foo.pc»). Più preciso dei nomi:
    // «ECM» di KDE non è «libecm» di gmp-ecm.
    let owner = if t.have.is_some() && !cfg!(test) { installed_owner(&t.what) } else { None };
    let pkg = owner.into_iter().chain([
        crate::deps::Missing::PkgConfig(t.what.clone()),
        crate::deps::Missing::PkgConfig(lower.clone()),
        crate::deps::Missing::PkgConfig(bare.clone()),
        crate::deps::Missing::CMake(t.what.clone()),
        crate::deps::Missing::Lib(bare),
    ]
    .iter()
    .filter_map(|m| {
        crate::deps::resolve(std::slice::from_ref(m))
            .into_iter()
            .filter(|s| s.selected)
            .find_map(|s| s.packages.into_iter().next())
    }))
    // Un pacchetto che ha già la versione richiesta non è quello giusto (nome simile).
    .find(|p| {
        let v = crate::versions::available(crate::pkgmgr::current(), p)
            .map(|v| crate::builddep::upstream_version(&v))
            .unwrap_or_default();
        // Un nome che la distro non ha (tabelle di nomi generiche) non serve a niente.
        cfg!(test) || (!v.is_empty() && (t.have.is_none() || crate::versions::older(&v, &t.need)))
    })
    // Modulo Python usato dagli script di compilazione («glad» → python3-glad).
    .or_else(|| {
        let py = format!("python3-{lower}");
        let pm = crate::pkgmgr::current();
        (!cfg!(test) && !pm.available(std::slice::from_ref(&py)).is_empty()).then_some(py)
    })?;
    // Stessa numerazione se la versione della libreria e quella del pacchetto iniziano uguali.
    let pm = crate::pkgmgr::current();
    let pkg_ver = crate::versions::available(pm, &pkg).map(|v| crate::builddep::upstream_version(&v)).unwrap_or_default();
    let same = t.have.as_deref().is_none_or(|h| h.split('.').next() == pkg_ver.split('.').next());
    Some(Want { binary: pkg, need: Some(t.need.clone()), same_numbering: same, absent: false })
}

/// Pacchetto installato che contiene il file di configurazione di `what` per CMake o
/// pkg-config.
fn installed_owner(what: &str) -> Option<String> {
    let lower = what.to_lowercase();
    let patterns = [
        format!("*/{what}Config.cmake"),
        format!("*/{lower}-config.cmake"),
        format!("*/pkgconfig/{what}.pc"),
        format!("*/pkgconfig/{lower}.pc"),
        // Programma usato per compilare (blueprint-compiler, gperf…).
        format!("/usr/bin/{what}"),
    ];
    for pat in patterns {
        let out = Command::new("dpkg-query").args(["-S", &pat]).output().ok()?;
        if !out.status.success() {
            continue;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        if let Some(pkg) = text
            .lines()
            .filter_map(|l| l.split_once(": ").map(|(p, _)| p))
            .flat_map(|p| p.split(", "))
            .map(|p| p.split(':').next().unwrap_or(p).trim().to_string())
            .find(|p| !p.is_empty())
        {
            return Some(pkg);
        }
    }
    None
}

/// Pacchetto installato che contiene proprio questo file.
fn owner_of_file(path: &str) -> Option<String> {
    let out = Command::new("dpkg-query").args(["-S", path]).output().ok().filter(|o| o.status.success())?;
    let text = String::from_utf8_lossy(&out.stdout);
    let pkg = text.lines().find_map(|l| l.split_once(": "))?.0.split([',', ':']).next()?.trim().to_string();
    (!pkg.is_empty()).then_some(pkg)
}

/// Librerie il cui codice è più vecchio di quello del progetto di almeno un anno, tra quelle a cui
/// appartengono le intestazioni indicate dal compilatore: il progetto è scritto per una versione
/// più nuova, anche se non lo dichiara (Blender con Eigen). Le date dei file sono quelle dei
/// sorgenti originali, che i pacchetti conservano.
pub fn older_than_project(headers: &[String], project: std::time::SystemTime, ctx: &Ctx) -> Vec<crate::versions::TooOld> {
    let year = std::time::Duration::from_secs(365 * 24 * 3600);
    let mut out: Vec<String> = Vec::new();
    for h in headers {
        let Ok(date) = std::fs::metadata(h).and_then(|m| m.modified()) else { continue };
        if project.duration_since(date).is_ok_and(|d| d > year)
            && let Some(binary) = owner_of_file(h)
            && !["libc6-dev", "linux-libc-dev", "libstdc++", "libgcc", "libcrypt-dev"].iter().any(|p| binary.starts_with(p))
            && !is_heavy(&binary)
            && !out.contains(&binary)
        {
            out.push(binary);
        }
    }
    if out.is_empty() || !prepare(ctx) {
        return vec![];
    }
    // La versione che serve non è scritta da nessuna parte: si prova con la prima dopo questa.
    out.into_iter()
        .filter_map(|what| {
            let (src, current) = source_of(&what)?;
            let need = pick_version(&source_versions(&src), &current, None, true)?;
            let plain = |v: &str| crate::builddep::upstream_version(v);
            Some(crate::versions::TooOld { what, need: plain(&need), have: Some(plain(&current)) })
        })
        .collect()
}

/// Basi del contenitore offerte dall'app la cui distro ha già `src` almeno alla versione
/// `need` (da «apt-cache madison» sugli elenchi delle release successive).
pub fn bases_with(src: &str, need: &str) -> Vec<String> {
    let all = crate::container::all_bases();
    base_keys_with(src, need)
        .iter()
        .filter_map(|k| all.iter().find(|b| &b.key == k).map(|b| b.name.clone()))
        .collect()
}

/// Come `bases_with`, ma le chiavi delle basi («ubuntu-26.04»), dalla glibc più vecchia.
pub fn base_keys_with(src: &str, need: &str) -> Vec<String> {
    let id = os_release("ID");
    let csv = std::fs::read_to_string(format!("/usr/share/distro-info/{id}.csv")).unwrap_or_default();
    let out = Command::new("apt-cache")
        .args(apt_opts())
        .args(["madison", src])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    let current = if id == "ubuntu" {
        format!("ubuntu-{}", os_release("VERSION_ID"))
    } else {
        os_release("VERSION_CODENAME")
    };
    let all = crate::container::all_bases();
    let today = crate::container::today();
    let supported = crate::container::supported_bases(&all, today);
    let mut names: Vec<String> = Vec::new();
    for b in bases_matching(&out, &csv, &id, need) {
        if b == current {
            continue;
        }
        if let Some(base) = supported.iter().find(|x| x.key == b || x.image.ends_with(&format!(":{b}")))
            && !names.contains(&base.key)
        {
            names.push(base.key.clone());
        }
    }
    supported.iter().map(|b| b.key.clone()).filter(|k| names.contains(k)).collect()
}

/// Elenchi dei sorgenti delle release PIÙ VECCHIE della stessa distro tra le basi
/// dell'automatismo, a parte da quelli delle più nuove (così la ricerca delle librerie
/// nuove non pesca mai versioni vecchie).
const APT_OLDER: &str = "/var/lib/compila-installa/apt-vecchie";

/// Codename (noble, bookworm) di una base, da distro-info.
fn codename_of(base: &crate::container::Base, rows: &[Vec<String>], head: &[String]) -> Option<String> {
    let col = |n: &str| head.iter().position(|c| c == n);
    let (vi, si) = (col("version")?, col("series")?);
    let ver = base.key.rsplit('-').next()?;
    rows.iter()
        .find(|r| r.get(vi).is_some_and(|v| v.split_whitespace().next() == Some(ver)))
        .and_then(|r| r.get(si).cloned())
}

/// Basi dell'automatismo più vecchie di quella in uso, con il codename, dalla più nuova.
fn older_bases(ctx: &Ctx) -> Vec<(crate::container::Base, String)> {
    let mut csv = distro_info(ctx);
    // Da Debian Testing le basi più vecchie sono quelle Ubuntu: stesso pacchetto, un altro elenco.
    if os_release("ID") != "ubuntu" {
        csv = std::fs::read_to_string("/usr/share/distro-info/ubuntu.csv").unwrap_or_default();
    }
    let mut lines = csv.lines();
    let head: Vec<String> = lines.next().unwrap_or("").split(',').map(str::to_string).collect();
    let rows: Vec<Vec<String>> = lines.map(|l| l.split(',').map(str::to_string).collect()).collect();
    let current = os_release("VERSION_CODENAME");
    let mut out = Vec::new();
    for b in crate::container::auto_bases() {
        let Some(code) = codename_of(&b, &rows, &head) else { continue };
        if code == current {
            break;
        }
        out.push((b, code));
    }
    out.reverse();
    out
}

fn prepare_older(codes: &[String], ctx: &Ctx) -> bool {
    let ubuntu = os_release("ID") == "ubuntu";
    let uri = if ubuntu { mirror() } else { Some("http://archive.ubuntu.com/ubuntu".to_string()) };
    let Some(uri) = uri else { return false };
    let comps = "main universe";
    let keyring = "/usr/share/keyrings/ubuntu-archive-keyring.gpg";
    if !ubuntu && !Path::new(keyring).exists() {
        let install = ["apt-get", "install", "-y", "--no-install-recommends", "ubuntu-archive-keyring"].map(String::from).to_vec();
        let _ = run_steps(&[Step::root("Chiavi dell'archivio Ubuntu", [crate::pkgmgr::apt_lock_prefix(), install].concat(), None)], ctx);
        if !Path::new(keyring).exists() {
            return false;
        }
    }
    let signed = if Path::new(keyring).exists() { format!("[signed-by={keyring}] ") } else { String::new() };
    let list: String = codes
        .iter()
        .flat_map(|c| [c.clone(), format!("{c}-updates")])
        .map(|s| format!("deb-src {signed}{uri} {s} {comps}\n"))
        .collect();
    ctx.line(format!("  Cerco le dipendenze anche nelle versioni precedenti: {}", codes.join(", ")));
    refresh_lists(APT_OLDER, &list, codes, 7, "Elenchi delle versioni precedenti", ctx)
}

/// Release (codename) in cui un pacchetto binario esiste, dagli elenchi di `dir`:
/// le versioni del sorgente che lo producono («showsrc») e dove stanno («madison»).
fn suites_with_binary(dir: &str, binary: &str) -> Vec<String> {
    let run = |args: &[&str]| {
        Command::new("apt-cache")
            .args(apt_opts_in(dir))
            .args(args)
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
            .unwrap_or_default()
    };
    let mut out = Vec::new();
    let pairs: Vec<(String, String)> = parse_showsrc(&run(&["showsrc", binary]), binary);
    for (src, ver) in &pairs {
        out.extend(suites_of_version(&run(&["madison", src]), ver));
    }
    out.sort();
    out.dedup();
    out
}

/// Dalle righe di «madison» («src | ver | uri suite/comp Sources»): le release con quella
/// versione, senza -updates/-security.
pub fn suites_of_version(madison: &str, ver: &str) -> Vec<String> {
    let mut out = Vec::new();
    for l in madison.lines() {
        let f: Vec<&str> = l.split('|').map(str::trim).collect();
        if f.len() < 3 || !f[2].ends_with("Sources") || f[1] != ver {
            continue;
        }
        let suite = f[2].split_whitespace().nth(1).unwrap_or("").split('/').next().unwrap_or("");
        let code = suite.split('-').next().unwrap_or(suite).to_string();
        if !code.is_empty() && !out.contains(&code) {
            out.push(code);
        }
    }
    out
}

/// La distro in uso non ha il programma, ma un'altra sua release (o Debian Testing) sì: i suoi
/// Build-Depends dicono i nomi giusti delle librerie. Ritorna versione e Build-Depends della più nuova.
pub fn build_depends_elsewhere(program: &str, ctx: &Ctx) -> Option<(String, String)> {
    let find = |d: &str| {
        let o = Command::new("apt-cache").args(apt_opts_in(d)).args(["showsrc", "--only-source", program]).output().ok()?;
        newest_build_depends(&String::from_utf8_lossy(&o.stdout), program)
    };
    let codes: Vec<String> = older_bases(ctx).into_iter().map(|(_, c)| c).collect();
    let newer = prepare(ctx).then(|| find(APT_DIR)).flatten();
    // Debian Testing prima delle release vecchie: la sua ricetta è più vicina alla versione da compilare.
    newer
        .or_else(|| prepare_testing(ctx).then(|| find(APT_TESTING)).flatten())
        .or_else(|| (!codes.is_empty() && prepare_older(&codes, ctx)).then(|| find(APT_OLDER)).flatten())
}

/// Dalle schede di «showsrc»: versione più nuova del sorgente e i suoi Build-Depends.
fn newest_build_depends(showsrc: &str, program: &str) -> Option<(String, String)> {
    showsrc
        .split("\n\n")
        .filter_map(|b| {
            let field = |n: &str| -> Option<String> {
                let mut lines = b.lines().skip_while(|l| !l.strip_prefix(n).is_some_and(|r| r.starts_with(':')));
                let first = lines.next()?.split_once(':')?.1.to_string();
                Some(lines.take_while(|l| l.starts_with([' ', '\t'])).fold(first, |a, l| a + l).trim().to_string())
            };
            if field("Package")? != program {
                return None;
            }
            let deps: Vec<String> = ["Build-Depends", "Build-Depends-Arch", "Build-Depends-Indep"].iter().filter_map(|n| field(n)).collect();
            Some((field("Version")?, deps.join(", ")))
        })
        .max_by(|a, b| crate::builddep::version_cmp(&a.0, &b.0))
}

/// Pacchetti che la distro della base in uso non ha più (tolti dalla release): la base più
/// recente dell'automatismo, tra le più vecchie, che li ha ancora tutti. None se nessuna.
pub fn older_base_with(packages: &[String], ctx: &Ctx) -> Option<crate::container::Base> {
    if packages.is_empty() {
        return None;
    }
    let older = older_bases(ctx);
    if older.is_empty() {
        return None;
    }
    let codes: Vec<String> = older.iter().map(|(_, c)| c.clone()).collect();
    if !prepare_older(&codes, ctx) {
        return None;
    }
    let found: Vec<Vec<String>> = packages.iter().map(|p| suites_with_binary(APT_OLDER, p)).collect();
    older
        .into_iter()
        .find(|(_, code)| found.iter().all(|s| s.contains(code)))
        .map(|(b, _)| b)
}

/// Librerie troppo nuove qui: la base più recente, tra le più vecchie, che ne ha una versione
/// accettata dal progetto. None se una non si trova o ha una numerazione diversa dal pacchetto.
pub fn older_base_fitting(list: &[crate::versions::TooNew], ctx: &Ctx) -> Option<crate::container::Base> {
    let mut older = older_bases(ctx);
    if list.is_empty() || older.is_empty() {
        return None;
    }
    if let [t] = list
        && t.what == "Python"
    {
        return older.into_iter().map(|(b, _)| b).find(|b| python_of(&b.key).is_some_and(|v| t.fits(v)));
    }
    let codes: Vec<String> = older.iter().map(|(_, c)| c.clone()).collect();
    if !prepare_older(&codes, ctx) {
        return None;
    }
    for t in list {
        let pkg = installed_owner(&t.what)?;
        let (src, version) = source_of(&pkg)?;
        // La libreria e il pacchetto devono contare le versioni allo stesso modo.
        if crate::builddep::upstream_version(&version).split('.').next() != t.have.split('.').next() {
            return None;
        }
        let out = Command::new("apt-cache").args(apt_opts_in(APT_OLDER)).args(["madison", &src]).output().ok()?;
        let good = suites_fitting(&String::from_utf8_lossy(&out.stdout), |v| t.fits(v));
        older.retain(|(_, code)| good.contains(code));
    }
    older.into_iter().next().map(|(b, _)| b)
}

/// Una libreria della distro più recente del progetto che la usa.
#[derive(Clone, Debug, PartialEq)]
pub struct Newer {
    pub package: String,
    pub source: String,
    pub version: String,
}

/// Tra le librerie a cui appartengono queste intestazioni, la prima pubblicata dopo il progetto:
/// è lei ad aver cambiato modo di essere usata. Le date dei file sono quelle dei sorgenti originali.
pub fn newer_than_project(headers: &[String], project: std::time::SystemTime) -> Option<Newer> {
    headers.iter().find_map(|h| {
        let package = owner_of_file(h).filter(|p| !["libc6-dev", "linux-libc-dev", "libstdc++", "libgcc"].iter().any(|b| p.starts_with(b)))?;
        // Un'intestazione può non cambiare da anni: vale la più recente del pacchetto.
        let list = Command::new("dpkg-query").args(["-L", &package]).output().ok()?;
        let date = String::from_utf8_lossy(&list.stdout)
            .lines()
            .filter(|f| f.starts_with("/usr/include/"))
            .filter_map(|f| std::fs::metadata(f).ok().filter(|m| m.is_file())?.modified().ok())
            .max()?;
        let (source, version) = source_of(&package)?;
        (date > project).then(|| Newer { package, source, version: crate::builddep::upstream_version(&version) })
    })
}

/// Il pacchetto che dovrebbe avere questa intestazione è installato, ne ha altre nella stessa
/// cartella ma non più questa: la libreria è cambiata.
pub fn without_header(package: &str, header: &str) -> Option<Newer> {
    let (folder, _) = header.split_once('/')?;
    let list = Command::new("dpkg-query").args(["-L", package]).output().ok().filter(|o| o.status.success())?;
    header_gone(&String::from_utf8_lossy(&list.stdout), folder, header).then_some(())?;
    let (source, version) = source_of(package)?;
    Some(Newer { package: package.to_string(), source, version: crate::builddep::upstream_version(&version) })
}

fn header_gone(files: &str, folder: &str, header: &str) -> bool {
    let inside = format!("/{folder}/");
    let mut mine = files.lines().filter(|f| f.starts_with("/usr/include/") && f.contains(&inside)).peekable();
    mine.peek().is_some() && !mine.any(|f| f.ends_with(&format!("/{header}")))
}

/// Gli altri pacchetti «-dev» dello stesso sorgente, non installati: una libreria può essere divisa
/// in più parti (wxWidgets tiene a parte la vista web e i suoni) e CMake dice solo che ne manca una.
pub fn sibling_parts(package: &str) -> Vec<String> {
    let Some((source, version)) = source_of(package) else { return vec![] };
    let Ok(out) = Command::new("apt-cache").arg("dumpavail").output() else { return vec![] };
    let mut v = siblings(&String::from_utf8_lossy(&out.stdout), package, &source, &version);
    // Alcune parti si escludono a vicenda (libcurl4-openssl-dev e -gnutls-dev).
    v.retain(|p| {
        Command::new("apt-get").args(["install", "-s", "--no-install-recommends", p]).output().is_ok_and(|o| {
            o.status.success() && !String::from_utf8_lossy(&o.stdout).lines().any(|l| l.starts_with("Remv "))
        })
    });
    v
}

fn siblings(avail: &str, package: &str, source: &str, version: &str) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for block in avail.split("\n\n") {
        let field = |k: &str| block.lines().find_map(|l| l.strip_prefix(k)).map(str::trim);
        let Some(name) = field("Package: ").filter(|n| n.ends_with("-dev") && *n != package) else { continue };
        let own = field("Source: ").and_then(|s| s.split_whitespace().next()).unwrap_or(name);
        if own == source && field("Version: ").is_some_and(|x| x == version) && !v.iter().any(|x| x == name) {
            v.push(name.to_string());
        }
    }
    // Un sorgente con decine di pacchetti (Boost, LLVM) non è una libreria divisa in parti.
    if v.len() > 6 { vec![] } else { v }
}

/// La base più recente, tra le più vecchie di questa, con una versione precedente della libreria.
pub fn older_base_before(lib: &Newer, ctx: &Ctx) -> Option<crate::container::Base> {
    let older = older_bases(ctx);
    let codes: Vec<String> = older.iter().map(|(_, c)| c.clone()).collect();
    if codes.is_empty() || !prepare_older(&codes, ctx) {
        return None;
    }
    let out = Command::new("apt-cache").args(apt_opts_in(APT_OLDER)).args(["madison", &lib.source]).output().ok()?;
    let good = suites_fitting(&String::from_utf8_lossy(&out.stdout), |v| crate::builddep::version_cmp(v, &lib.version).is_lt());
    older.into_iter().find(|(_, code)| good.contains(code)).map(|(b, _)| b)
}

/// Dalle righe di «madison»: le release con una versione che va bene.
fn suites_fitting(madison: &str, fits: impl Fn(&str) -> bool) -> Vec<String> {
    let mut versions: Vec<String> = madison.lines().filter_map(|l| l.split('|').nth(1)).map(|v| v.trim().to_string()).collect();
    versions.dedup();
    versions.retain(|v| fits(&crate::builddep::upstream_version(v)));
    versions.iter().flat_map(|v| suites_of_version(madison, v)).collect()
}

/// Il Python di ogni base si sa già: niente elenchi da scaricare.
fn python_of(key: &str) -> Option<&'static str> {
    match key {
        "ubuntu-22.04" => Some("3.10"),
        "ubuntu-24.04" => Some("3.12"),
        "ubuntu-26.04" => Some("3.14"),
        _ => None,
    }
}

/// Base più vecchia (glibc) tra quelle dell'automatismo che ha già tutte le versioni
/// richieste, senza compilare niente. None se una sola delle librerie non c'è in nessuna:
/// allora si resta qui e si compila quella più nuova.
pub fn best_base(list: &[crate::versions::TooOld], ctx: &Ctx) -> Option<crate::container::Base> {
    if let [t] = list
        && t.what == "Python"
    {
        let has = |key: &str| python_of(key).unwrap_or("3.14");
        return crate::container::auto_bases().into_iter().find(|b| !crate::versions::older(has(&b.key), &t.need));
    }
    if list.is_empty() || !prepare(ctx) {
        return None;
    }
    let wants: Option<Vec<(String, String)>> =
        list.iter().map(|t| want_for(t).map(|w| (w.binary, t.need.clone()))).collect();
    base_with(&wants?, ctx)
}

/// Nessuna base ha già le versioni richieste e vanno compilate: si fa nella base Ubuntu più
/// recente, che ha quasi tutto il resto. Su una vecchia servirebbe ricompilare anche le
/// librerie da cui dipendono (Qt, GTK…), con molto tempo e poche speranze.
pub fn base_to_compile(list: &[crate::versions::TooOld], ctx: &Ctx) -> Option<crate::container::Base> {
    let key = format!("{}-{}", os_release("ID"), os_release("VERSION_ID"));
    let auto = crate::container::auto_bases();
    let here = auto.iter().position(|b| b.key == key)?;
    let (i, last) = auto.iter().enumerate().rfind(|(_, b)| b.key != crate::container::TESTING_KEY)?;
    if i <= here || list.is_empty() || !prepare(ctx) {
        return None;
    }
    list.iter()
        .all(|t| {
            want_for(t).is_some_and(|w| {
                source_of(&w.binary).is_some_and(|(src, cur)| {
                    pick_version(&source_versions(&src), &cur, w.need.as_deref(), w.same_numbering).is_some()
                })
            })
        })
        .then(|| last.clone())
}

/// Nessuna base ha tutto, nemmeno da compilare: tra quelle più recenti di questa, quella che ha già
/// il maggior numero di versioni richieste (a parità la più vecchia), e che cosa ha. Restare su una
/// vecchia vorrebbe dire compilare anche ciò che altrove è già pronto (Blender).
pub fn base_with_most(list: &[crate::versions::TooOld], ctx: &Ctx) -> Option<(crate::container::Base, Vec<String>)> {
    let key = format!("{}-{}", os_release("ID"), os_release("VERSION_ID"));
    let auto = crate::container::auto_bases();
    let here = auto.iter().position(|b| b.key == key)?;
    if list.len() < 2 || !prepare(ctx) {
        return None;
    }
    let testing = prepare_testing(ctx);
    let has: Vec<(String, Vec<String>)> = list
        .iter()
        .filter_map(|t| {
            let w = want_for(t)?;
            let mut keys = base_keys_with(&w.binary, &t.need);
            if testing && in_testing(&w.binary, &t.need) {
                keys.push(crate::container::TESTING_KEY.into());
            }
            Some((t.what.clone(), keys))
        })
        .collect();
    let later: Vec<String> = auto[here + 1..].iter().map(|b| b.key.clone()).collect();
    let (best, what) = most_complete(&later, &has)?;
    auto.into_iter().find(|b| b.key == best).map(|b| (b, what))
}

/// `has`: per ogni libreria, le basi che hanno la versione richiesta. A parità la prima di `bases`.
fn most_complete(bases: &[String], has: &[(String, Vec<String>)]) -> Option<(String, Vec<String>)> {
    let mut best: Option<(String, Vec<String>)> = None;
    for b in bases {
        let what: Vec<String> = has.iter().filter(|(_, k)| k.contains(b)).map(|(w, _)| w.clone()).collect();
        if what.len() > best.as_ref().map_or(0, |(_, w)| w.len()) {
            best = Some((b.clone(), what));
        }
    }
    best
}

/// Base più recente di questa che ha dei pacchetti che qui non esistono (librerie entrate
/// nella distro dopo).
pub fn base_having(packages: &[String], ctx: &Ctx) -> Option<crate::container::Base> {
    if packages.is_empty() || !prepare(ctx) {
        return None;
    }
    let wants: Vec<(String, String)> = packages.iter().map(|p| (p.clone(), "0".to_string())).collect();
    base_with(&wants, ctx)
}

fn base_with(wants: &[(String, String)], ctx: &Ctx) -> Option<crate::container::Base> {
    let auto = crate::container::auto_bases();
    let mut common: Vec<String> = auto.iter().map(|b| b.key.clone()).collect();
    for (binary, need) in wants {
        let keys = base_keys_with(binary, need);
        common.retain(|k| keys.contains(k));
    }
    if let Some(b) = auto.iter().find(|b| common.contains(&b.key)) {
        return Some(b.clone());
    }
    // Ultima scelta: Debian Testing, se ha già tutte le versioni. Viene prima della
    // ricompilazione delle librerie: pacchetti fatti dalla distro e provati insieme, e molto
    // più veloce; si ricompila solo quello che nemmeno Testing ha.
    let testing = auto.into_iter().find(|b| b.key == crate::container::TESTING_KEY)?;
    if os_release("VERSION_CODENAME") == testing_codename() || !prepare_testing(ctx) {
        return None;
    }
    wants
        .iter()
        .all(|(bin, need)| in_testing(bin, need))
        .then_some(testing)
}

/// La prima di queste basi che ha già il programma `src` almeno in questa versione: la distro
/// lo compila con le sue librerie, quindi lì ci sono tutte e nelle versioni giuste.
pub fn base_building(src: &str, version: &str, bases: &[crate::container::Base], ctx: &Ctx) -> Option<crate::container::Base> {
    if bases.is_empty() || !prepare(ctx) {
        return None;
    }
    let keys = base_keys_with(src, version);
    if let Some(b) = bases.iter().find(|b| keys.contains(&b.key)) {
        return Some(b.clone());
    }
    let testing = bases.iter().find(|b| b.key == crate::container::TESTING_KEY)?;
    (prepare_testing(ctx) && in_testing(src, version)).then(|| testing.clone())
}

/// Debian Testing ha questo pacchetto almeno alla versione `need`?
fn in_testing(name: &str, need: &str) -> bool {
    let out = Command::new("apt-cache")
        .args(apt_opts_in(APT_TESTING))
        .args(["madison", name])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    !bases_matching(&out, "", "debian", need).is_empty()
}

/// Elenchi dei sorgenti di Debian Testing (letti anche da un contenitore Ubuntu).
const APT_TESTING: &str = "/var/lib/compila-installa/apt-debian-testing";

/// Codename di Testing visto da dentro il contenitore Testing stesso (forky…): lo si
/// riconosce perché il contenitore non ha VERSION_ID.
fn testing_codename() -> String {
    if os_release("ID") == "debian" && os_release("VERSION_ID").is_empty() {
        os_release("VERSION_CODENAME")
    } else {
        "-".into()
    }
}

fn prepare_testing(ctx: &Ctx) -> bool {
    let keyring = "/usr/share/keyrings/debian-archive-keyring.gpg";
    if !Path::new(keyring).exists() {
        let _ = run_steps(
            &[Step::root(
                "Chiavi dell'archivio Debian",
                [crate::pkgmgr::apt_lock_prefix(), vec!["apt-get".into(), "install".into(), "-y".into(), "debian-archive-keyring".into()]].concat(),
                None,
            )],
            ctx,
        );
    }
    if !Path::new(keyring).exists() {
        return false;
    }
    // Le chiavi aggiornate preparate da un lavoro precedente (sotto), nella cache di apt.
    let saved = "/var/cache/apt/archives/.compila-installa-debian.gpg";
    let signed = if Path::new(saved).exists() { saved } else { keyring };
    let list = format!("deb-src [signed-by={signed}] https://deb.debian.org/debian testing main\n");
    ctx.line("  Nessuna base Ubuntu ha librerie abbastanza nuove: guardo in Debian Testing.");
    let read = || refresh_lists(APT_TESTING, &list, &["testing".to_string()], 1, "Elenchi di Debian Testing", ctx);
    let mut ok = read();
    // Le chiavi di una release vecchia non conoscono ancora quelle di Testing: si prende il
    // pacchetto delle chiavi più nuovo, firmato dalla distro di qui.
    if !ok && !ctx.cancel.load(std::sync::atomic::Ordering::SeqCst) {
        let keys = Want { binary: "debian-archive-keyring".into(), need: Some("2023.3".into()), same_numbering: true, absent: false };
        ok = solve(&[keys], ctx) && read();
        if ok {
            let _ = std::fs::copy(keyring, saved);
        }
    }
    ok
}

/// Da «madison» e distro-info: chiavi delle basi («ubuntu-26.04») o codename Debian
/// («trixie») delle release con una versione sufficiente.
pub fn bases_matching(madison: &str, csv: &str, id: &str, need: &str) -> Vec<String> {
    let mut lines = csv.lines();
    let head: Vec<&str> = lines.next().unwrap_or("").split(',').collect();
    let col = |n: &str| head.iter().position(|c| *c == n);
    let (vi, si) = (col("version"), col("series"));
    let rows: Vec<Vec<&str>> = lines.map(|l| l.split(',').collect()).collect();
    let mut out: Vec<String> = Vec::new();
    for l in madison.lines() {
        let f: Vec<&str> = l.split('|').map(str::trim).collect();
        if f.len() < 3 || !f[2].ends_with("Sources") {
            continue;
        }
        let ver = crate::builddep::upstream_version(f[1]);
        if crate::versions::older(&ver, need) {
            continue;
        }
        let suite = f[2].split_whitespace().nth(1).unwrap_or("").split('/').next().unwrap_or("");
        let code = suite.split('-').next().unwrap_or(suite);
        let key = if id == "ubuntu" {
            rows.iter()
                .find(|r| si.and_then(|i| r.get(i)).is_some_and(|c| *c == code))
                .and_then(|r| vi.and_then(|i| r.get(i)))
                .map(|v| format!("ubuntu-{}", v.split_whitespace().next().unwrap_or(v)))
        } else {
            Some(code.to_string())
        };
        if let Some(k) = key
            && !out.contains(&k)
        {
            out.push(k);
        }
    }
    out
}

/// Dipendenze di compilazione che apt non può soddisfare con questa release:
/// «Depends: libvulkan-dev (>= 1.3.250) but 1.3.204.1-2 is to be installed»,
/// «Depends: debhelper-compat (= 14) but it is not installable».
pub fn unmet_build_deps(apt_output: &str) -> Vec<Want> {
    let mut v: Vec<Want> = Vec::new();
    for l in apt_output.lines() {
        let Some(rest) = l.split("Depends: ").nth(1) else { continue };
        // apt 3 (Ubuntu 26.04, Debian 13) scrive solo « …/sorgente : Depends: debhelper-compat (= 14)»
        // e spiega sotto che non c'è scelta.
        let bare = l.contains(" : Depends: ") && !rest.contains(" but ");
        if !(bare || l.contains("is to be installed") || l.contains("not installable") || l.contains("not going to be installed")) {
            continue;
        }
        let name = rest.split_whitespace().next().unwrap_or("").to_string();
        let need = rest
            .split_once('(')
            .and_then(|(_, r)| r.split_once(')'))
            .map(|(c, _)| c.trim_start_matches(['>', '=', ' ']).trim().to_string());
        if !name.is_empty() && !v.iter().any(|w| w.binary == name) {
            let absent = l.contains("not installable");
            v.push(Want { binary: name, need, same_numbering: true, absent });
        }
    }
    v
}

/// Dipendenze di compilazione che mancano davvero. apt 3, quando ne manca una, elenca anche
/// altre che ci sono già: si tolgono quelle che la release offre in una versione sufficiente.
fn missing_build_deps(tree: &Path) -> Vec<Want> {
    let mut v = unmet_build_deps(&simulate_build_dep(tree));
    v.retain(|w| {
        let out = crate::runner::capture("apt-cache", &["policy", &w.binary]).unwrap_or_default();
        !candidate(&out).is_some_and(|c| {
            w.need.as_deref().is_none_or(|need| {
                Command::new("dpkg").args(["--compare-versions", &c, "ge", need]).status().is_ok_and(|s| s.success())
            })
        })
    });
    v
}

/// Versione installabile secondo «apt-cache policy».
fn candidate(policy: &str) -> Option<String> {
    let c = policy.lines().find_map(|l| l.trim().strip_prefix("Candidate:"))?.trim();
    (!c.is_empty() && c != "(none)").then(|| c.to_string())
}

/// In inglese: le righe si riconoscono dal testo.
fn simulate_build_dep(tree: &Path) -> String {
    Command::new("apt-get")
        .env("LC_ALL", "C")
        .args(["build-dep", "-s", "--no-install-recommends"])
        .arg(tree)
        .output()
        .map(|o| format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
        .unwrap_or_default()
}

/// Alcune librerie grandi (embree) chiedono «--no-parallel» per risparmiare memoria ai computer
/// della distro: qui i processi sono già quanti ne regge la RAM. Solo con CMake e Meson, che sanno
/// l'ordine giusto dei file; un Makefile scritto a mano può averne davvero bisogno.
fn allow_parallel(tree: &Path) -> bool {
    let rules = tree.join("debian/rules");
    let Ok(text) = std::fs::read_to_string(&rules) else { return false };
    let safe = tree.join("CMakeLists.txt").exists() || tree.join("meson.build").exists();
    safe && text.contains("--no-parallel") && std::fs::write(&rules, text.replace("--no-parallel", "")).is_ok()
}

/// Compila i pacchetti con le regole della distro, senza test né documentazione.
/// `ignore_deps`: senza controllare le dipendenze di compilazione (alcune mancano apposta).
fn dpkg_build(src: &str, ver: &str, tree: &Path, ignore_deps: bool, ctx: &Ctx, depth: usize, done: &mut Vec<String>) -> bool {
    if allow_parallel(tree) {
        ctx.line(format!("  La distro compila «{src}» un file per volta: uso {} processi.", crate::detect::jobs()));
    }
    let mut args = vec!["dpkg-buildpackage".to_string(), "-b".into(), "-uc".into(), "-us".into()];
    if ignore_deps {
        args.push("-d".into());
    }
    let mut build = Step::root(
        &format!("Compilazione di {src} {} (regole della distro)", crate::builddep::upstream_version(ver)),
        args,
        Some(tree.to_path_buf()),
    );
    build.env.push(("DEB_BUILD_OPTIONS".into(), format!("nocheck nodoc noautodbgsym parallel={}", crate::detect::jobs())));
    // Ricompilata in un'altra release, una libreria esporta simboli un po' diversi da quelli
    // registrati dalla distro (funzioni facoltative): il controllo non deve fermare tutto.
    build.env.push(("DPKG_GENSYMBOLS_CHECK_LEVEL".into(), "0".into()));
    let mut tried = Vec::new();
    // Ogni giro corregge una causa diversa; ci si ferma quando nessuna correzione si applica.
    for _ in 0..6 {
        let _ = ctx.take_output();
        if run_steps(std::slice::from_ref(&build), ctx) {
            return true;
        }
        if ctx.cancel.load(std::sync::atomic::Ordering::SeqCst) {
            return false;
        }
        let lines = ctx.take_output();
        // Strumento di compilazione troppo vecchio (meson, cmake…): se ne installa uno più nuovo.
        if crate::tools::fix(&lines, &mut tried, ctx) {
            continue;
        }
        // La configurazione della libreria chiede un'altra libreria più nuova di quella della
        // release (debian/control della release successiva non lo dice): si aggiorna anche quella.
        let too_old = crate::versions::from_log(&lines);
        let wants: Vec<Want> = too_old.iter().filter_map(want_for).collect();
        if !wants.is_empty() && depth < MAX_DEPTH {
            ctx.line(format!(
                "  «{src}» chiede anche {} più recenti di quelle di {}: provo ad aggiornarle.",
                wants.iter().map(|w| w.binary.as_str()).collect::<Vec<_>>().join(", "),
                crate::versions::distro_name()
            ));
            let mut progress = false;
            for w in &wants {
                progress |= solve_one(w, ctx, depth + 1, done);
            }
            if progress {
                continue;
            }
        }
        // Non si possono avere: se le regole della distro le attivano apposta, si disattivano.
        let names: Vec<String> = too_old.iter().map(|t| t.what.clone()).collect();
        let off = disable_in_rules(tree, &names);
        if !off.is_empty() {
            ctx.line(format!(
                "  Non posso avere {}: disattivo nelle regole di compilazione {} e riprovo.",
                names.join(", "),
                off.join(", ")
            ));
            continue;
        }
        // Errore di compilazione in un file che porta il nome di una funzione facoltativa
        // attivata dalle regole (es. libavcodec/libsvtav1.c con «--enable-libsvtav1»): la
        // libreria esterna di questa release ha un'interfaccia diversa; si disattiva.
        let files = error_file_stems(&lines);
        let off = disable_in_rules(tree, &files);
        if !off.is_empty() {
            ctx.line(format!(
                "  Errore nel codice per {} (libreria esterna di {} troppo diversa): disattivo {} e riprovo.",
                files.join(", "),
                crate::versions::distro_name(),
                off.join(", ")
            ));
            continue;
        }
        return false;
    }
    false
}

/// Nomi (senza estensione) dei file sorgente con errori di compilazione:
/// «src/libavcodec/libsvtav1.c:262:14: error: …» → «libsvtav1».
pub fn error_file_stems(lines: &[String]) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for l in lines {
        let t = l.trim_start_matches(['│', ' ']);
        let Some((path, _)) = t.split_once(": error:") else { continue };
        let file = path.split(':').next().unwrap_or("");
        let name = file.rsplit('/').next().unwrap_or("");
        let Some((stem, ext)) = name.rsplit_once('.') else { continue };
        if ["c", "cc", "cpp", "cxx", "h", "hpp"].contains(&ext) && stem.len() >= 3 && !v.iter().any(|x| x == stem) {
            v.push(stem.to_string());
        }
    }
    v
}

/// Toglie da tutti i campi di dipendenza di debian/control le voci che nominano i pacchetti
/// da saltare (un'alternativa sola sparisce; un gruppo «a | b» perde solo quella voce).
fn drop_from_control(tree: &Path, skip: &[String], relax: &[String]) {
    let path = tree.join("debian/control");
    if let Ok(text) = std::fs::read_to_string(&path) {
        let compat = if relax.iter().any(|r| r == "debhelper-compat") { debhelper_compat_max() } else { None };
        let _ = std::fs::write(&path, relax_deps(&text, skip, relax, compat));
    }
}

#[cfg(test)]
pub fn strip_deps(control: &str, skip: &[String]) -> String {
    relax_deps(control, skip, &[], None)
}

/// Come [`strip_deps`]; in più toglie il vincolo di versione ai pacchetti di `relax` (gli
/// strumenti di compilazione si usano nella versione della release) e, se dato, porta
/// «debhelper-compat (= N)» al livello che la release ha.
pub fn relax_deps(control: &str, skip: &[String], relax: &[String], compat: Option<u32>) -> String {
    // Si lavora per campo intero (le righe di continuazione iniziano con uno spazio).
    let mut fields: Vec<String> = Vec::new();
    for l in control.split_inclusive('\n') {
        // Righe di commento: dpkg le ignora, anche in mezzo a un campo.
        if l.starts_with('#') {
            continue;
        }
        if (l.starts_with(' ') || l.starts_with('\t')) && let Some(last) = fields.last_mut() {
            last.push_str(l);
        } else {
            fields.push(l.to_string());
        }
    }
    let dep_field = |f: &str| {
        let k = f.split(':').next().unwrap_or("");
        k.ends_with("Depends") || k.ends_with("Depends-Arch") || k.ends_with("Depends-Indep") || k == "Recommends" || k == "Suggests"
    };
    let named = |item: &str| {
        let n = item.trim().split([' ', '(', '[', '<', ':']).next().unwrap_or("");
        skip.iter().any(|s| s == n)
    };
    let mut out = String::new();
    for f in fields {
        if !f.contains(':') || f.starts_with(' ') || !dep_field(&f) {
            out.push_str(&f);
            continue;
        }
        let (key, val) = f.split_once(':').unwrap_or((&f, ""));
        let items: Vec<String> = val
            .split(',')
            .filter_map(|group| {
                let alts: Vec<String> = group
                    .split('|')
                    .filter(|a| !named(a))
                    .map(|a| relax_item(a, relax, compat))
                    .collect();
                if alts.iter().all(|a| a.trim().is_empty()) {
                    return None;
                }
                Some(alts.join(" |").trim().to_string())
            })
            .collect();
        out.push_str(&format!("{key}: {}\n", items.join(",\n ")));
    }
    out
}

/// Librerie enormi (ore di compilazione): se quella della distro è un po' più vecchia di come
/// la chiede il pacchetto di un'altra libreria, si prova con quella che c'è.
fn is_heavy(binary: &str) -> bool {
    const HEAVY: &[&str] = &[
        "qt6-", "qtbase-opensource-src", "qtdeclarative-opensource-src", "qtwebengine", "gtk4", "gtk+3.0", "webkit2gtk", "llvm",
        "gcc-", "rustc", "icu", "boost", "python3", "glibc", "systemd", "mesa", "firebird", "mysql", "mariadb", "postgresql",
        "opencv", "vtk", "openjdk", "nodejs",
    ];
    let src = source_of(binary).map(|(s, _)| s).unwrap_or_else(|| binary.to_string());
    HEAVY.iter().any(|h| src.starts_with(h))
}

fn relax_item(item: &str, relax: &[String], compat: Option<u32>) -> String {
    let t = item.trim();
    let name = t.split([' ', '(', '[', '<', ':']).next().unwrap_or("");
    if name == "debhelper-compat"
        && let Some(c) = compat
        && t.contains('(')
    {
        let rest = t.split_once(')').map_or("", |(_, r)| r).trim();
        return format!(" debhelper-compat (= {c}){}{rest}", if rest.is_empty() { "" } else { " " });
    }
    if relax.iter().any(|r| r == name)
        && let (Some(a), Some(b)) = (t.find('('), t.find(')'))
        && a < b
    {
        let joined = format!("{}{}", &t[..a], &t[b + 1..]);
        return format!(" {}", joined.split_whitespace().collect::<Vec<_>>().join(" "));
    }
    format!(" {t}")
}

/// Nomi con cui le regole di compilazione chiamano la funzione di un pacchetto: da
/// «librav1e-dev» → «librav1e», «rav1e»; da «libjxl-dev» → «libjxl», «jxl».
fn feature_stems(pkg: &str) -> Vec<String> {
    let base = pkg.trim_end_matches("-dev");
    // Versione in coda al nome («libfoo-1.0-dev»): via; le cifre attaccate al nome restano
    // (libsvtav1, liblcms2).
    let base = match base.rsplit_once('-') {
        Some((head, tail)) if !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit() || c == '.') => head,
        _ => base,
    };
    let mut v = vec![base.to_string()];
    match base.strip_prefix("lib") {
        Some(b) if b.len() >= 3 => v.push(b.to_string()),
        Some(_) => {}
        None => v.push(format!("lib{base}")),
    }
    v
}

/// Disattiva in debian/rules le funzioni legate ai pacchetti saltati (autotools/configure,
/// meson, CMake). Ritorna le opzioni cambiate.
fn disable_in_rules(tree: &Path, skip: &[String]) -> Vec<String> {
    let path = tree.join("debian/rules");
    let Ok(text) = std::fs::read_to_string(&path) else { return vec![] };
    let (out, changed) = disable_features(&text, skip);
    if !changed.is_empty() {
        let _ = std::fs::write(&path, out);
    }
    changed
}

pub fn disable_features(text: &str, skip: &[String]) -> (String, Vec<String>) {
    let mut out = text.to_string();
    let mut changed = Vec::new();
    for pkg in skip {
        for stem in feature_stems(pkg) {
            let up = stem.to_uppercase().replace('-', "_");
            let pairs = [
                (format!("--enable-{stem}"), format!("--disable-{stem}")),
                (format!("--with-{stem}"), format!("--without-{stem}")),
                (format!("-D{stem}=enabled"), format!("-D{stem}=disabled")),
                (format!("-D{stem}=true"), format!("-D{stem}=false")),
                (format!("-DWITH_{up}=ON"), format!("-DWITH_{up}=OFF")),
                (format!("-DENABLE_{up}=ON"), format!("-DENABLE_{up}=OFF")),
                (format!("-DUSE_{up}=ON"), format!("-DUSE_{up}=OFF")),
            ];
            for (from, to) in pairs {
                // Solo l'opzione intera (non «--enable-libjxl-foo» per «--enable-libjxl»).
                let mut res = String::new();
                let mut rest = out.as_str();
                let mut hit = false;
                while let Some(i) = rest.find(&from) {
                    let after = &rest[i + from.len()..];
                    let whole = after.chars().next().is_none_or(|c| !(c.is_alphanumeric() || c == '-' || c == '_'));
                    res.push_str(&rest[..i]);
                    res.push_str(if whole { &to } else { &from });
                    hit |= whole;
                    rest = after;
                }
                res.push_str(rest);
                if hit {
                    out = res;
                    changed.push(to);
                }
            }
        }
    }
    (out, changed)
}

/// Strumenti di compilazione (non librerie): se la release ne ha una versione più vecchia
/// di quella chiesta non si ricompilano (dpkg, debhelper, compilatori, cmake, meson…), si
/// usa la versione della release. Si ricompilano solo librerie, intestazioni e protocolli.
pub fn is_tool(name: &str) -> bool {
    const TOOLCHAIN: &[&str] = &["libc6-dev", "linux-libc-dev", "dpkg-dev", "libdpkg-dev", "libtool"];
    if TOOLCHAIN.contains(&name)
        || name.starts_with("libstdc++")
        || name.starts_with("libgcc")
        || name.starts_with("libc++")
    {
        return true;
    }
    // Moduli Python (python3-glad, python3-jinja2…): usati dagli script di compilazione,
    // si ricompilano facilmente dalla release successiva, come le librerie.
    !(name.ends_with("-dev") || name.contains("protocols") || name.contains("headers") || name.starts_with("python3-"))
}

/// Livello di compatibilità di debhelper più alto che la release ha («debhelper-compat (= 13)»).
fn debhelper_compat_max() -> Option<u32> {
    let out = Command::new("apt-cache").args(["showpkg", "debhelper-compat"]).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let rp = text.split("Reverse Provides:").nth(1)?;
    rp.lines()
        .filter_map(|l| l.split("(= ").nth(1)?.split(')').next()?.trim().parse::<u32>().ok())
        .max()
}

/// Dipendenze d'uso di un programma interpretato (Python, GJS) scritte in debian/control: moduli
/// Python e librerie GObject, con le alternative e la versione minima («3.0.0», vuota se non c'è).
/// Le librerie C non servono: di quelle si accorge la compilazione.
fn control_runtime(text: &str) -> Vec<Vec<(String, String)>> {
    let own: Vec<&str> = text.lines().filter_map(|l| l.strip_prefix("Package:")).map(str::trim).collect();
    let mut field = String::new();
    let mut inside = false;
    for l in text.lines().filter(|l| !l.starts_with('#')) {
        if l.starts_with([' ', '\t']) {
            if inside {
                field.push_str(l);
            }
            continue;
        }
        inside = l.starts_with("Depends:");
        if inside {
            field.push(',');
            field.push_str(&l["Depends:".len()..]);
        }
    }
    let mut out: Vec<Vec<(String, String)>> = Vec::new();
    for group in field.split(',') {
        let alts: Vec<(String, String)> = group
            .split('|')
            .map(|a| {
                let name = a.trim().split([' ', '(', ':', '[', '<']).next().unwrap_or("").to_string();
                let need = a.split_once(">=").and_then(|(_, r)| r.split(')').next()).unwrap_or("").trim().to_string();
                (name, if need.contains('$') { String::new() } else { need })
            })
            .collect();
        let interpreted = alts.iter().all(|(n, _)| n.starts_with("python3-") || n.starts_with("gir1.2-"));
        if interpreted && !alts.iter().any(|(n, _)| own.contains(&n.as_str())) && !out.contains(&alts) {
            out.push(alts);
        }
    }
    out
}

/// Dipendenze d'uso dichiarate dal progetto che questa distro non ha, o ha troppo vecchie:
/// (pacchetto, versione minima, versione qui). La compilazione riesce lo stesso, ma il programma
/// poi non parte.
pub fn runtime_unmet(dir: &Path) -> Vec<(String, String, Option<String>)> {
    let Ok(text) = std::fs::read_to_string(dir.join("debian/control")) else { return vec![] };
    let mut out = Vec::new();
    for alts in control_runtime(&text) {
        let mut first = None;
        let ok = alts.iter().any(|(n, need)| {
            let have = candidate(&crate::runner::capture("apt-cache", &["policy", n]).unwrap_or_default());
            let ok = have.as_ref().is_some_and(|h| need.is_empty() || !crate::versions::older(&crate::builddep::upstream_version(h), need));
            first.get_or_insert((n.clone(), need.clone(), have));
            ok
        });
        if !ok {
            out.extend(first);
        }
    }
    out
}

/// La base più vecchia che ha tutte queste dipendenze d'uso. Quelle che nessuna base ha non
/// contano: restano da risolvere, ma non impediscono di avere almeno le altre.
pub fn base_for_runtime(list: &[(String, String, Option<String>)], ctx: &Ctx) -> Option<crate::container::Base> {
    if list.is_empty() || !prepare(ctx) {
        return None;
    }
    let need = |v: &String| if v.is_empty() { "0".to_string() } else { v.clone() };
    let wants: Vec<(String, String)> = list.iter().map(|(n, v, _)| (n.clone(), need(v))).collect();
    base_with(&wants, ctx).or_else(|| {
        let some: Vec<(String, String)> = wants.iter().filter(|(n, v)| !base_keys_with(n, v).is_empty()).cloned().collect();
        if some.is_empty() || some.len() == wants.len() { None } else { base_with(&some, ctx) }
    })
}

/// Dipendenze di compilazione scritte in debian/control (Build-Depends, -Arch, -Indep), per
/// ogni gruppo la prima alternativa disponibile, senza quelle da saltare.
fn control_build_deps(tree: &Path, skip: &[String]) -> Vec<String> {
    let text = std::fs::read_to_string(tree.join("debian/control")).unwrap_or_default();
    let source = text.split("\n\n").next().unwrap_or("");
    let mut field = String::new();
    let mut collecting = false;
    for l in source.lines() {
        if l.starts_with('#') {
            continue;
        }
        if l.starts_with(' ') || l.starts_with('\t') {
            if collecting {
                field.push(' ');
                field.push_str(l.trim());
            }
            continue;
        }
        collecting = ["Build-Depends:", "Build-Depends-Arch:", "Build-Depends-Indep:"].iter().any(|k| l.starts_with(k));
        if collecting {
            field.push_str(", ");
            field.push_str(l.split_once(':').map_or("", |(_, v)| v).trim());
        }
    }
    parse_build_deps(&field, skip)
}

pub fn parse_build_deps(field: &str, skip: &[String]) -> Vec<String> {
    let pm = crate::pkgmgr::current();
    let mut out: Vec<String> = Vec::new();
    for group in field.split(',') {
        let alts: Vec<String> = group
            .split('|')
            .filter_map(|a| {
                let a = a.trim();
                // Profili «<!nocheck>», «<!nodoc>»: con nocheck/nodoc non servono.
                if a.contains("<!nocheck>") || a.contains("<!nodoc>") || a.contains("<cross>") {
                    return None;
                }
                let name = a.split([' ', '(', '[', '<']).next()?.split(':').next()?.to_string();
                (!name.is_empty() && !skip.contains(&name)).then_some(name)
            })
            .collect();
        if alts.is_empty() {
            continue;
        }
        let pick = if cfg!(test) {
            alts.first().cloned()
        } else {
            // Pacchetti virtuali («debhelper-compat»): chi li fornisce.
            pm.available(&alts).into_iter().next().or_else(|| alts.iter().find_map(|a| provider(a)))
        };
        if let Some(p) = pick
            && !out.contains(&p)
        {
            out.push(p);
        }
    }
    out
}

/// Pacchetto che fornisce un pacchetto virtuale («Reverse Provides» di apt-cache showpkg).
fn provider(name: &str) -> Option<String> {
    let out = Command::new("apt-cache").args(["showpkg", name]).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let rp = text.split("Reverse Provides:").nth(1)?;
    rp.lines().find_map(|l| l.split_whitespace().next().map(str::to_string))
}

/// Nomi da provare come pacchetto sorgente per un pacchetto che non ha un sorgente con
/// lo stesso nome (pacchetti virtuali come «debhelper-compat»): il nome e i suoi prefissi.
fn source_candidates(binary: &str) -> Vec<String> {
    let mut v = vec![binary.to_string()];
    let mut n = binary;
    while let Some((head, _)) = n.rsplit_once('-') {
        v.push(head.to_string());
        n = head;
    }
    v
}

/// Ricompila nel contenitore le librerie richieste, prendendole dalle release successive.
/// Vero se ha installato almeno una versione più nuova (il progetto va riconfigurato).
pub fn solve(wants: &[Want], ctx: &Ctx) -> bool {
    if !crate::container::inside() || crate::pkgmgr::current() != crate::pkgmgr::Pm::Apt {
        return false;
    }
    ctx.line("");
    ctx.line(format!(
        "▶ Alcune librerie di {} sono troppo vecchie: cerco le stesse librerie più nuove (backports e \
         release successive) per compilarle qui nel contenitore e includerle nell'AppImage.",
        crate::versions::distro_name()
    ));
    if !prepare(ctx) {
        ctx.line("  ✘ Non riesco a leggere gli elenchi delle release successive.");
        return false;
    }
    let mut done: Vec<String> = Vec::new();
    let mut any = false;
    for w in wants {
        any |= solve_one(w, ctx, 0, &mut done);
    }
    any
}

/// Una libreria chiesta dal progetto è più nuova di quella di ogni release (anche di sviluppo):
/// passare a un'altra base non servirebbe.
pub static NOWHERE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Toglie la cartella quando il lavoro finisce, comunque vada: sorgenti e pacchetti di una libreria
/// (centinaia di MB) resterebbero nell'immagine salvata del contenitore, e nessuno li rilegge.
struct RemoveOnDrop(PathBuf);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn solve_one(w: &Want, ctx: &Ctx, depth: usize, done: &mut Vec<String>) -> bool {
    if depth > MAX_DEPTH || ctx.cancel.load(std::sync::atomic::Ordering::SeqCst) {
        return false;
    }
    // Sorgente e versione attuale; per i pacchetti virtuali (nessun binario con quel nome)
    // si prova il nome stesso e i suoi prefissi come sorgente.
    let (mut src, current) = match source_of(&w.binary) {
        Some(x) => x,
        None => match source_providing(&w.binary)
            .or_else(|| source_candidates(&w.binary).into_iter().find(|s| !source_versions(s).is_empty()))
        {
            Some(s) => (s, "0".into()),
            None => {
                ctx.line(format!("  ✘ «{}»: non trovo il suo sorgente.", w.binary));
                return false;
            }
        },
    };
    if done.contains(&src) {
        return false;
    }
    done.push(src.clone());
    // Con «Automatico» la base la sceglie già l'app: il consiglio confonderebbe.
    if depth == 0
        && !w.binary.ends_with("-keyring")
        && !crate::container::may_switch()
        && let Some(need) = w.need.as_deref()
    {
        let mut bases = bases_with(&src, need);
        // Il pacchetto può venire da un sorgente con un altro nome nelle release successive
        // (extra-cmake-modules → kf6-extra-cmake-modules): si cerca anche per nome del binario.
        for b in bases_with(&w.binary, need) {
            if !bases.contains(&b) {
                bases.push(b);
            }
        }
        if !bases.is_empty() {
            ctx.line(format!(
                "  ➜ Soluzione più semplice: scegli il contenitore {} nelle Impostazioni: la sua distro ha già «{src}» {need} o più recente, e non serve compilarlo.",
                bases.join(" o ")
            ));
        }
    }
    let mut candidates = source_versions(&src);
    // Nessuna versione sufficiente con lo stesso sorgente: forse nelle release successive il
    // pacchetto viene da un sorgente rinominato.
    if let Some(need) = w.need.as_deref()
        && w.same_numbering
        && !candidates.iter().any(|c| !crate::versions::older(&crate::builddep::upstream_version(c), need))
        && let Some((other, _)) = showsrc(&w.binary).into_iter().find(|(p, v)| {
            *p != src && !crate::versions::older(&crate::builddep::upstream_version(v), need)
        })
        && !done.contains(&other)
    {
        ctx.line(format!("  «{src}» nelle release successive si chiama «{other}»: uso quello."));
        done.push(other.clone());
        candidates = source_versions(&other);
        src = other;
    }
    let Some(ver) = pick_version(&candidates, &current, w.need.as_deref(), w.same_numbering) else {
        ctx.line(format!(
            "  ✘ «{src}»: nessuna release successiva ha una versione più nuova della {}{}.",
            crate::builddep::upstream_version(&current),
            w.need.as_deref().map(|n| format!(" che arrivi alla {n}")).unwrap_or_default()
        ));
        if depth == 0 && w.need.is_some() && w.same_numbering {
            NOWHERE.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        return false;
    };
    ctx.line(format!(
        "  «{src}»: compilo la versione {} (qui c'è la {}).",
        crate::builddep::upstream_version(&ver),
        crate::builddep::upstream_version(&current)
    ));
    let work = PathBuf::from(WORK_DIR).join(format!("{src}-{}", ver.replace(':', "_")));
    let _ = std::fs::remove_dir_all(&work);
    if std::fs::create_dir_all(&work).is_err() {
        return false;
    }
    let _tidy = RemoveOnDrop(work.clone());
    // apt-get source verifica firma degli elenchi e somme di controllo dei file; dpkg-source
    // applica le correzioni della distro.
    let mut get = vec!["apt-get".to_string()];
    get.extend(apt_opts());
    get.extend(["source".into(), "--download-only".into(), format!("{src}={ver}")]);
    if !run_steps(&[Step::root(&format!("Download di {src} {ver}"), get, Some(work.clone()))], ctx) {
        return false;
    }
    let Some(dsc) = std::fs::read_dir(&work).ok().and_then(|rd| {
        rd.flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|x| x == "dsc"))
    }) else {
        return false;
    };
    let tree = work.join("sorgente");
    let extract = vec!["dpkg-source".into(), "--no-check".into(), "-x".into(), dsc.display().to_string(), tree.display().to_string()];
    if !run_steps(&[Step::root(&format!("Estrazione di {src}"), extract, Some(work.clone()))], ctx) {
        return false;
    }
    // Dipendenze di compilazione. Quelle che la release ha ma troppo vecchie si aggiornano
    // prima (a catena); quelle che la release non ha proprio sono spesso facoltative per la
    // libreria: si prova a compilare senza, e solo se non basta si cercano anche quelle.
    let control_orig = std::fs::read_to_string(tree.join("debian/control")).ok();
    let rules_orig = std::fs::read_to_string(tree.join("debian/rules")).ok();
    let mut skip: Vec<String> = Vec::new();
    let mut relax: Vec<String> = Vec::new();
    let mut absent_tried = false;
    for attempt in 0..2 {
        for _ in 0..3 {
            let unmet: Vec<Want> = missing_build_deps(&tree)
                .into_iter()
                .filter(|u| {
                    if is_tool(&u.binary) || (!u.absent && is_heavy(&u.binary)) {
                        if !relax.contains(&u.binary) {
                            relax.push(u.binary.clone());
                        }
                        false
                    } else {
                        true
                    }
                })
                .collect();
            let old: Vec<&Want> = unmet.iter().filter(|u| !u.absent && !skip.contains(&u.binary)).collect();
            let mut progress = false;
            for u in &old {
                progress |= solve_one(u, ctx, depth + 1, done);
            }
            if !progress {
                skip = unmet.iter().map(|u| u.binary.clone()).collect();
                break;
            }
        }
        let built = if skip.is_empty() && relax.is_empty() {
            let mut bd = crate::pkgmgr::apt_lock_prefix();
            bd.extend(["apt-get".into(), "build-dep".into(), "-y".into(), "--no-install-recommends".into(), tree.display().to_string()]);
            run_steps(&[Step::root(&format!("Dipendenze per compilare {src}"), bd, None)], ctx) && dpkg_build(&src, &ver, &tree, false, ctx, depth, done)
        } else {
            if !skip.is_empty() {
                ctx.line(format!(
                    "  {} non ha {}: provo a compilare «{src}» senza (spesso sono facoltative).",
                    crate::versions::distro_name(),
                    skip.join(", ")
                ));
            }
            if !relax.is_empty() {
                ctx.line(format!(
                    "  Pacchetti più vecchi del richiesto ({}): uso quelli di {} (non si ricompilano).",
                    relax.join(", "),
                    crate::versions::distro_name()
                ));
            }
            // Si tolgono anche da debian/control: i pacchetti prodotti non devono chiederle.
            drop_from_control(&tree, &skip, &relax);
            // Le regole della distro spesso attivano apposta quelle funzioni
            // («--enable-librav1e», «-Djpeg-xl=enabled»): si disattivano.
            let off = disable_in_rules(&tree, &skip);
            if !off.is_empty() {
                ctx.line(format!("  Disattivo nelle regole di compilazione: {}", off.join(", ")));
            }
            let pkgs = control_build_deps(&tree, &skip);
            let mut inst = crate::pkgmgr::apt_lock_prefix();
            inst.extend(["apt-get".into(), "install".into(), "-y".into(), "--no-install-recommends".into()]);
            inst.extend(pkgs);
            run_steps(&[Step::root(&format!("Dipendenze per compilare {src}"), inst, None)], ctx) && dpkg_build(&src, &ver, &tree, true, ctx, depth, done)
        };
        if built {
            break;
        }
        // Senza quelle non va: si cercano anche loro nelle release successive (una volta).
        // debian/control torna com'era (le dipendenze saltate erano state tolte).
        if let Some(orig) = &control_orig {
            let _ = std::fs::write(tree.join("debian/control"), orig);
        }
        if let Some(orig) = &rules_orig {
            let _ = std::fs::write(tree.join("debian/rules"), orig);
        }
        let mut absent: Vec<Want> = missing_build_deps(&tree).into_iter().filter(|u| u.absent).collect();
        for b in skip.iter().filter(|b| !is_tool(b)) {
            if !absent.iter().any(|a| &a.binary == b) {
                absent.push(Want { binary: b.clone(), need: None, same_numbering: true, absent: true });
            }
        }
        if attempt == 1 || absent_tried || absent.is_empty() {
            ctx.line(format!("  ✘ Non riesco a compilare «{src}» {ver}."));
            return false;
        }
        absent_tried = true;
        let mut progress = false;
        for u in &absent {
            progress |= solve_one(u, ctx, depth + 1, done);
        }
        if !progress {
            ctx.line(format!(
                "  ✘ «{src}» {ver} chiede: {}, che non riesco a preparare.",
                absent.iter().map(|u| u.binary.as_str()).collect::<Vec<_>>().join(", ")
            ));
            return false;
        }
        skip.clear();
    }
    // Si installano i pacchetti prodotti (non quelli di debug o di documentazione).
    let debs: Vec<String> = std::fs::read_dir(&work)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == "deb"))
                .filter(|p| {
                    let n = p.file_name().unwrap_or_default().to_string_lossy().to_string();
                    !(n.contains("-dbgsym_") || n.contains("-dbg_") || n.contains("-doc_"))
                })
                .map(|p| p.display().to_string())
                .collect()
        })
        .unwrap_or_default();
    // Varianti alternative dello stesso pacchetto (es. libavcodec-extra60 «Conflicts:
    // libavcodec60»): si tiene quella normale, cioè si scarta chi dichiara il conflitto.
    let field = |deb: &str, f: &str| -> String {
        Command::new("dpkg-deb")
            .args(["-f", deb, f])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default()
    };
    let names: Vec<String> = debs.iter().map(|d| field(d, "Package")).collect();
    let debs: Vec<String> = debs
        .iter()
        .zip(&names)
        .filter(|(d, me)| {
            let conflicts = field(d, "Conflicts");
            !conflicts.split(',').any(|c| {
                let n = c.trim().split([' ', '(']).next().unwrap_or("");
                !n.is_empty() && n != me.as_str() && names.iter().any(|x| x == n)
            })
        })
        .map(|(d, _)| d.clone())
        .collect();
    if debs.is_empty() {
        return false;
    }
    let mut inst = crate::pkgmgr::apt_lock_prefix();
    inst.extend(["apt-get".into(), "install".into(), "-y".into(), "--allow-downgrades".into()]);
    inst.extend(debs.iter().cloned());
    let ok = run_steps(&[Step::root(&format!("Installazione di {src} nel contenitore"), inst, None)], ctx);
    if ok {
        ctx.line(format!("  ✔ {src} {} installata nel contenitore.", crate::builddep::upstream_version(&ver)));
        // Nota per il log e per i lavori successivi: quali librerie sono state aggiornate.
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(Path::new(WORK_DIR).join(UPDATED))
            .and_then(|mut f| std::io::Write::write_all(&mut f, format!("{src} {ver}\n").as_bytes()));
    }
    ok
}

#[cfg(test)]
mod tests_basi {
    #[test]
    fn base_con_piu_librerie() {
        let v = |x: &[&str]| x.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let has = [("ocio".to_string(), v(&["b", "c"])), ("oiio".to_string(), v(&["c"])), ("osl".to_string(), v(&[]))];
        assert_eq!(super::most_complete(&v(&["a", "b", "c", "d"]), &has), Some(("c".into(), v(&["ocio", "oiio"]))));
        assert_eq!(super::most_complete(&v(&["b", "c"]), &has[..1]), Some(("b".into(), v(&["ocio"]))));
        assert_eq!(super::most_complete(&v(&["a"]), &has), None);
    }

    #[test]
    fn librerie_un_file_per_volta() {
        let t = std::env::temp_dir().join(format!("parallelo-{}", std::process::id()));
        std::fs::create_dir_all(t.join("debian")).unwrap();
        let rules = "%:\n\tdh $@ --buildsystem=cmake --no-parallel\n";
        std::fs::write(t.join("debian/rules"), rules).unwrap();
        assert!(!super::allow_parallel(&t));
        std::fs::write(t.join("CMakeLists.txt"), "").unwrap();
        assert!(super::allow_parallel(&t));
        assert!(!std::fs::read_to_string(t.join("debian/rules")).unwrap().contains("parallel"));
        assert!(!super::allow_parallel(&t));
        std::fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn dipendenze_da_un_altra_release() {
        let t = "Package: freecad\nBinary: freecad\nVersion: 0.19.2+dfsg1-3\nBuild-Depends: cmake, libocct-foundation-dev,\n libcoin-dev\nDirectory: x\n\nPackage: freecad\nVersion: 1.0.0+dfsg-2\nBuild-Depends: cmake, libocct-data-exchange-dev\nBuild-Depends-Indep: doxygen\n\nPackage: altro\nVersion: 9\nBuild-Depends: x\n";
        assert_eq!(super::newest_build_depends(t, "freecad").unwrap(), ("1.0.0+dfsg-2".to_string(), "cmake, libocct-data-exchange-dev, doxygen".to_string()));
        let (_, old) = super::newest_build_depends(t.split("\n\n").next().unwrap(), "freecad").unwrap();
        assert!(old.contains("libocct-foundation-dev") && old.contains("libcoin-dev"));
        assert_eq!(super::newest_build_depends(t, "krita"), None);
    }

    #[test]
    fn dati_da_una_release_nuova() {
        use super::{DataDeb, parse_data_debs};
        let t = "Package: foo\nBinary: foo, foo-data\nVersion: 1:1.0.3-4build1\nPackage-List:\n foo deb games optional arch=any\n foo-data deb games optional arch=all\nDirectory: pool/universe/f/foo\n";
        let d = |n: &str| n.ends_with("-data");
        assert_eq!(parse_data_debs(t, "foo", "1.0.3", d), [DataDeb { name: "foo-data".into(), path: "pool/universe/f/foo/foo-data_1.0.3-4build1_all.deb".into() }]);
        assert!(parse_data_debs(t, "foo", "1.1", d).is_empty());
    }

    #[test]
    fn candidata() {
        use super::candidate;
        assert_eq!(candidate("libxss-dev:\n  Installed: (none)\n  Candidate: 1:1.2.3-1build4\n").as_deref(), Some("1:1.2.3-1build4"));
        assert_eq!(candidate("x:\n  Installed: (none)\n  Candidate: (none)\n"), None);
    }

    #[test]
    fn basi_con_la_versione_richiesta() {
        let madison = "extra-cmake-modules | 5.115.0-0ubuntu1 | http://archive.ubuntu.com/ubuntu noble/universe Sources\n\
                       extra-cmake-modules | 6.13.0-0ubuntu1 | http://archive.ubuntu.com/ubuntu resolute/universe Sources\n";
        let csv = "version,codename,series,created,release,eol\n24.04 LTS,Noble Numbat,noble,2023-10-26,2024-04-25,2029-05-31\n26.04 LTS,Resolute Raccoon,resolute,2025-10-16,2026-04-23,2031-05-29\n";
        assert_eq!(super::bases_matching(madison, csv, "ubuntu", "6.5.0"), vec!["ubuntu-26.04".to_string()]);
        assert_eq!(super::bases_matching(madison, csv, "ubuntu", "5.100"), vec!["ubuntu-24.04".to_string(), "ubuntu-26.04".to_string()]);
        let deb = "foo | 2.0-1 | http://deb.debian.org/debian trixie/main Sources\n";
        assert_eq!(super::bases_matching(deb, "", "debian", "1.5"), vec!["trixie".to_string()]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_successive() {
        let csv = "version,codename,series,created,release,eol,eol-server\n\
                   22.04 LTS,Jammy Jellyfish,jammy,2021-10-14,2022-04-21,2027-06-01,2027-06-01\n\
                   24.10,Oracular Oriole,oracular,2024-04-25,2024-10-10,2025-07-10\n\
                   26.04 LTS,Resolute Raccoon,resolute,2025-10-16,2026-04-23,2031-05-29\n\
                   27.04,Tenacious,tenacious,2026-10-15,2027-04-22,2028-01-20\n";
        let all = parse_distro_info(csv);
        assert_eq!(all.len(), 4);
        assert_eq!(
            newer_suites(&all, "jammy", "2026-12-18", true),
            vec!["jammy-backports", "resolute", "tenacious"]
        );
    }

    /// Da Testing: «duke» non è ancora aperta e «sid» è unstable con un altro nome.
    #[test]
    fn debian_senza_doppioni() {
        let csv = "version,codename,series,created,release,eol\n14,Forky,forky,2025-08-09,,\n15,Duke,duke,2027-08-01,,\n,Sid,sid,1993-08-16,,\n,Experimental,rc-buggy,1993-08-16,,\n";
        assert_eq!(newer_suites(&parse_distro_info(csv), "forky", "2026-12-27", false), vec!["forky-backports", "rc-buggy", "unstable"]);
    }

    #[test]
    fn devel_solo_se_serve() {
        // Elenco delle release non aggiornato: la release in sviluppo si raggiunge solo con «devel».
        let r = |c: &str, d: &str| Release { codename: c.into(), created: String::new(), released: d.into(), eol: String::new() };
        let all = [r("jammy", "2022-04-21"), r("resolute", "2026-04-23")];
        assert_eq!(newer_suites(&all, "jammy", "2026-12-24", true), vec!["jammy-backports", "resolute", "devel"]);
    }

    #[test]
    fn elenchi_di_una_release() {
        let n = vec!["archive.ubuntu.com_ubuntu_dists_noble_universe_source_Sources.lz4".to_string()];
        assert!(has_sources_of(&n, &["jammy".into(), "noble".into()]));
        assert!(!has_sources_of(&n, &["testing".into()]));
    }

    #[test]
    fn scelta_della_versione() {
        let c: Vec<String> = ["6.338.2-2", "7.349.0-3", "7.360.0-3", "7.387.0-2ubuntu3"].iter().map(|s| s.to_string()).collect();
        assert_eq!(pick_version(&c, "6.338.2-2build1", Some("7.387.0"), true).as_deref(), Some("7.387.0-2ubuntu3"));
        assert_eq!(pick_version(&c, "6.338.2-2build1", Some("7.0"), true).as_deref(), Some("7.349.0-3"));
        // Numerazione diversa (libavcodec 60 dentro ffmpeg 6.1): la successiva.
        let f: Vec<String> = ["7:6.1.1-3ubuntu5", "7:7.1.1-1"].iter().map(|s| s.to_string()).collect();
        assert_eq!(pick_version(&f, "7:4.4.2-0ubuntu0.22.04.1", Some("60.31.102"), false).as_deref(), Some("7:6.1.1-3ubuntu5"));
        assert_eq!(pick_version(&c, "7.387.0-2ubuntu3", None, true), None);
    }

    #[test]
    fn dipendenze_tolte_dal_control() {
        let c = "Source: libplacebo\nBuild-Depends: debhelper-compat (= 13),\n libdovi-dev,\n meson\n\nPackage: libplacebo-dev\nDepends: libplacebo387 (= ${binary:Version}), libdovi-dev | libdovi-other, ${misc:Depends}\nDescription: x\n long\n";
        let out = strip_deps(c, &["libdovi-dev".to_string()]);
        assert!(!out.contains("libdovi-dev"));
        assert!(out.contains("libdovi-other"));
        assert!(out.contains("meson"));
        assert!(out.contains("Description: x\n long\n"));
    }

    #[test]
    fn dipendenze_d_uso_dichiarate() {
        let c = "Source: v\nBuild-Depends:\n meson,\n python3-gi,\n\nPackage: v\nArchitecture: all\nDepends:\n ${misc:Depends},\n gir1.2-adw-1 (>= 1.5),\n# nota\n libc6 (>= 2.3),\n python3-xapp (>= 3.0.0) | python3-altro,\n python3-v-dati (= ${binary:Version}),\n python3-gi,\nDescription: x\n python3-no\n\nPackage: python3-v-dati\nDepends: python3-gi, python3-y (>= ${v})\n";
        let g = |n: &str, v: &str| (n.to_string(), v.to_string());
        assert_eq!(
            control_runtime(c),
            [vec![g("gir1.2-adw-1", "1.5")], vec![g("python3-xapp", "3.0.0"), g("python3-altro", "")], vec![g("python3-gi", "")], vec![g("python3-y", "")]]
        );
    }

    /// Commenti dentro Build-Depends (ffmpeg, libavif) e strumenti con versione rilassata.
    #[test]
    fn control_con_commenti_e_strumenti() {
        let c = "Source: libavif\nBuild-Depends:\n# per AV1\n debhelper-compat (= 14),\n libdav1d-dev,\n# altro\n libgav1-dev [amd64 arm64],\n librav1e-dev,\n pkgconf (>= 1.8.1),\n nasm\n\nPackage: x\n";
        let out = relax_deps(c, &["librav1e-dev".to_string()], &["pkgconf".to_string(), "debhelper-compat".to_string()], Some(13));
        assert!(!out.contains('#'));
        assert!(out.contains("libdav1d-dev,\n libgav1-dev [amd64 arm64]"), "{out}");
        assert!(out.contains("debhelper-compat (= 13)"), "{out}");
        assert!(out.contains(" pkgconf,") && !out.contains("1.8.1"), "{out}");
        assert!(!out.contains("librav1e"));
        assert!(is_tool("pkgconf") && is_tool("debhelper-compat") && is_tool("dpkg-dev") && is_tool("libc6-dev"));
        assert!(!is_tool("libjxl-dev") && !is_tool("wayland-protocols") && !is_tool("python3-glad"));
    }

    #[test]
    fn sorgente_da_binario() {
        let out = "Package: rust-dolby-vision\nBinary: librust-dolby-vision-dev, libdovi3, libdovi-dev\nVersion: 3.3.1-1\n\n\
                   Package: rust-dolby-vision\nBinary: libdovi3, libdovi-dev\nVersion: 3.2.0-2\n\n\
                   Package: altro\nBinary: altro-bin\nVersion: 1.0-1\n";
        assert_eq!(
            parse_showsrc(out, "libdovi-dev"),
            vec![("rust-dolby-vision".to_string(), "3.2.0-2".to_string()), ("rust-dolby-vision".to_string(), "3.3.1-1".to_string())]
        );
    }

    #[test]
    fn dipendenze_non_soddisfatte() {
        let out = " builddeps:./sorgente : Depends: libvulkan-dev (>= 1.3.250) but 1.3.204.1-2 is to be installed\n\
                   \x20                       Depends: debhelper-compat (= 14) but it is not installable\n\
                   \x20                       Depends: meson\n";
        let u = unmet_build_deps(out);
        assert_eq!(u.len(), 2);
        assert_eq!(u[0].binary, "libvulkan-dev");
        assert_eq!(u[0].need.as_deref(), Some("1.3.250"));
        assert_eq!(u[1].need.as_deref(), Some("14"));
        assert!(!u[0].absent && u[1].absent);
        assert_eq!(source_candidates("debhelper-compat"), vec!["debhelper-compat", "debhelper"]);
        assert_eq!(
            parse_build_deps("debhelper-compat (= 13), meson, libdovi-dev, libvulkan-dev (>= 1.3) | libvk-dev, python3 <!nocheck>, glslang-dev [linux-any]", &["libdovi-dev".to_string()]),
            vec!["debhelper-compat", "meson", "libvulkan-dev", "glslang-dev"]
        );
    }
}

#[cfg(test)]
mod tests_log {
    #[test]
    fn funzioni_disattivate_nelle_regole() {
        let r = "\t--enable-librav1e \\\n\t--enable-libjxl \\\n\t--enable-librist\n\t-Dlibdovi=enabled -Ddemos=false\n";
        let (out, ch) = super::disable_features(r, &["librav1e-dev".into(), "libjxl-dev".into(), "libdovi-dev".into()]);
        assert!(out.contains("--disable-librav1e") && out.contains("--disable-libjxl") && out.contains("--enable-librist"));
        assert!(out.contains("-Dlibdovi=disabled") && out.contains("-Ddemos=false"));
        assert_eq!(ch.len(), 3);
        let (out, _) = super::disable_features("--enable-librav1e --enable-libvpl", &["rav1e".into()]);
        assert_eq!(out, "--disable-librav1e --enable-libvpl");
        let st = super::error_file_stems(&["│ src/libavcodec/libsvtav1.c:262:14: error: 'X' has no member named 'y'".to_string()]);
        assert_eq!(st, vec!["libsvtav1".to_string()]);
        let (out, _) = super::disable_features("--enable-libsvtav1 \\", &st);
        assert!(out.contains("--disable-libsvtav1"));
        assert!(crate::deps::is_relevant("│ src/libavcodec/libsvtav1.c:262:14: error: 'X' has no member named 'y'"));
    }

    #[test]
    fn errore_ffmpeg_libreria_vecchia() {
        let l = vec!["│ ERROR: libvpl >= 2.6 not found".to_string()];
        let t = crate::versions::from_log(&l);
        assert_eq!(t.len(), 1, "{:?}", t.iter().map(|x| &x.what).collect::<Vec<_>>());
        assert_eq!(t[0].what, "libvpl");
        let g = crate::versions::from_log(&["│ ../src/opengl/include/glad/meson.build:11:2: ERROR: Problem encountered: glad (required: >= 2.0, found: 0.1.30) was not found in PYTHONPATH".to_string()]);
        assert_eq!((g[0].what.as_str(), g[0].need.as_str(), g[0].have.as_deref()), ("glad", "2.0", Some("0.1.30")));
    }
}

#[cfg(test)]
mod tests_basi_vecchie {
    use super::*;

    #[test]
    fn release_di_una_versione() {
        let m = "kf5-khtml | 5.115.0-0ubuntu1 | http://archive.ubuntu.com/ubuntu noble/universe Sources\n\
                 kf5-khtml | 5.92.0-0ubuntu1 | http://archive.ubuntu.com/ubuntu jammy/universe Sources\n\
                 kf5-khtml | 5.115.0-0ubuntu1 | http://archive.ubuntu.com/ubuntu noble-updates/universe Sources\n";
        assert_eq!(suites_of_version(m, "5.115.0-0ubuntu1"), vec!["noble".to_string()]);
        assert_eq!(suites_of_version(m, "5.92.0-0ubuntu1"), vec!["jammy".to_string()]);
    }

    /// Nel contenitore Ubuntu 26.04: CI_PACCHETTI="libkf5khtml-dev libqmobipocket-dev"
    #[test]
    fn intestazione_non_piu_nel_pacchetto() {
        let nng = "/usr/include\n/usr/include/nng\n/usr/include/nng/nng.h\n/usr/include/nng/http.h\n";
        assert!(header_gone(nng, "nng", "nng/protocol/reqrep0/rep.h"));
        assert!(!header_gone(nng, "nng", "nng/nng.h"));
        assert!(!header_gone("/usr/include/gtk-3.0/gtk/gtk.h\n", "gtk", "gtk/gtk.h"));
        assert!(!header_gone("/usr/include/altro/a.h\n", "nng", "nng/nng.h"));
    }

    #[test]
    fn altre_parti_della_stessa_libreria() {
        let avail = "Package: libwxgtk3.2-dev\nSource: wxwidgets3.2\nVersion: 3.2.4\n\n\
            Package: libwxgtk-webview3.2-dev\nSource: wxwidgets3.2\nVersion: 3.2.4\n\n\
            Package: libwxgtk3.2-1\nSource: wxwidgets3.2\nVersion: 3.2.4\n\n\
            Package: libaltro-dev\nVersion: 3.2.4\n";
        assert_eq!(siblings(avail, "libwxgtk3.2-dev", "wxwidgets3.2", "3.2.4"), ["libwxgtk-webview3.2-dev"]);
    }

    #[test]
    #[ignore]
    fn base_vecchia_vera() {
        let pk: Vec<String> = std::env::var("CI_PACCHETTI").unwrap().split_whitespace().map(str::to_string).collect();
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = Ctx::new(tx, Default::default());
        let b = older_base_with(&pk, &ctx);
        while let Ok(m) = rx.try_recv() {
            if let crate::runner::Msg::Line(l) = m {
                println!("{l}");
            }
        }
        println!("BASE: {:?}", b.map(|b| b.key));
    }
}
