//! Dipendenze di compilazione dall'elenco ufficiale della distro (Build-Depends).
//!
//! Debian, Ubuntu, Mint e MX pacchettizzano migliaia di programmi e per ciascuno hanno già
//! l'elenco completo di ciò che serve per compilarlo. Se il progetto è uno di questi, si
//! installa tutto in un colpo prima di configurare: il ciclo «errore → indovina → installa»
//! resta solo per quello che manca ancora.
//!
//! Gli elenchi «Sources» si scaricano una volta, insieme agli elenchi dei file (vedi
//! [`crate::index::setup_cmd`]), senza toccare la configurazione di apt (niente deb-src), e se
//! ne ricava un indice piccolo: sorgente, versione, binari, Homepage/Vcs, Build-Depends.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::pkgmgr::Pm;

pub fn index_path() -> PathBuf {
    // «-2»: con le correzioni della distro (il formato vecchio si ricrea).
    crate::source::cache_dir().join("fonti-apt-2.tsv")
}

/// Indirizzo del mirror da cui viene un elenco: apt chiama i file come l'URI con «_» al posto
/// di «/» («archive.ubuntu.com_ubuntu_dists_noble_main_source_Sources.lz4»).
fn mirror_base(list: &Path) -> Option<String> {
    let name = list.file_name()?.to_string_lossy().to_string();
    let (uri, _) = name.split_once("_dists_")?;
    Some(format!("http://{}", uri.replace('_', "/")))
}

/// Scarica le correzioni della distro (debian.tar.*) con apt-helper (verifica lo SHA-256) e
/// le applica al progetto, solo se si applicano tutte senza conflitti. Ritorna i nomi delle
/// correzioni applicate.
pub fn apply_distro_patches(src: &SrcPkg, dir: &Path) -> Result<Vec<String>, String> {
    let work = fetch_debian(src, dir)?;
    apply_series(&work, dir, |text| !only_settings(text))
}

/// Correzione che tocca solo impostazioni, documenti o voci di menù: non può servire a compilare,
/// e di solito adatta il programma alla distro (RetroArch cercava i suoi file in /usr/lib/… e
/// /usr/share/libretro, che su un altro PC non ci sono).
fn only_settings(patch: &str) -> bool {
    const PLAIN: &[&str] = &["cfg", "conf", "ini", "desktop", "service", "md", "rst", "html", "xml", "po", "png", "svg", "1", "5", "6", "7", "8"];
    let mut files = patch
        .lines()
        .filter_map(|l| l.strip_prefix("+++ ").or_else(|| l.strip_prefix("--- ").filter(|p| p.contains('/'))))
        .map(|l| l.split('\t').next().unwrap_or(l).trim())
        .filter(|f| *f != "/dev/null")
        .peekable();
    files.peek().is_some()
        && files.all(|f| {
            let name = f.rsplit('/').next().unwrap_or(f);
            let setup = ["setup.cfg", "meson.build", "wscript", "tox.ini", "gradle.ini"].contains(&name);
            !setup && (name.starts_with("README") || name.rsplit_once('.').is_some_and(|(_, e)| PLAIN.contains(&e)))
        })
}

/// Le correzioni della distro, nome e testo, nell'ordine in cui le applica.
pub fn patch_texts(src: &SrcPkg, dir: &Path) -> Vec<(String, String)> {
    let Ok(work) = fetch_debian(src, dir) else { return vec![] };
    let pdir = work.join("debian/patches");
    std::fs::read_to_string(pdir.join("series"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split('#').next()?.split_whitespace().next())
        .filter_map(|p| Some((p.rsplit('/').next()?.to_string(), String::from_utf8_lossy(&std::fs::read(pdir.join(p)).ok()?).into_owned())))
        .collect()
}

/// Versioni della stessa serie: «1.4.3-2» e «1.4.4». Le correzioni al codice spesso valgono per tutte.
pub fn same_series(ours: &str, theirs: &str) -> bool {
    let two = |v: &str| -> Option<(String, String)> {
        let v = v.split_once(':').map_or(v, |(_, r)| r).trim_start_matches('v');
        let mut n = v.split(|c: char| !c.is_ascii_digit()).map(String::from);
        Some((n.next().filter(|x| !x.is_empty())?, n.next().filter(|x| !x.is_empty())?))
    };
    two(ours).is_some_and(|a| two(theirs) == Some(a))
}

/// Solo le correzioni che cambiano, nei file di compilazione, le righe su una di queste
/// librerie: valgono anche se la distro ha una versione un po' diversa del programma.
pub fn apply_patches_about(src: &SrcPkg, libs: &[String], dir: &Path) -> Result<Vec<String>, String> {
    let work = fetch_debian(src, dir)?;
    apply_series(&work, dir, |text| touches_dependency(text, libs))
}

fn touches_dependency(patch: &str, libs: &[String]) -> bool {
    const FILES: &[&str] = &["meson.build", "CMakeLists.txt", ".cmake", "configure.ac", "configure.in", ".m4", "pyproject.toml", "setup.py", "setup.cfg"];
    let mut in_build_file = false;
    patch.lines().any(|l| {
        if let Some(f) = l.strip_prefix("+++ ") {
            let f = f.split_whitespace().next().unwrap_or("");
            in_build_file = FILES.iter().any(|x| f.ends_with(x));
            return false;
        }
        in_build_file && l.starts_with(['+', '-']) && !l.starts_with("---") && libs.iter().any(|n| l.to_lowercase().contains(&n.to_lowercase()))
    })
}

/// Il file debian/rules della distro per questo programma.
pub fn distro_rules(src: &SrcPkg, dir: &Path) -> Option<String> {
    let work = fetch_debian(src, dir).ok()?;
    std::fs::read_to_string(work.join("debian/rules")).ok()
}

/// Il pacchetto della distro che corrisponde al progetto in lavorazione.
static CURRENT: std::sync::Mutex<Option<SrcPkg>> = std::sync::Mutex::new(None);

pub fn set_current(src: Option<&SrcPkg>) {
    if let Ok(mut c) = CURRENT.lock() {
        *c = src.cloned();
    }
}

/// Il pacchetto della distro scelto per il progetto.
pub fn current() -> Option<SrcPkg> {
    CURRENT.lock().ok()?.clone()
}

/// La distro ha questo programma.
pub fn known() -> bool {
    CURRENT.lock().is_ok_and(|c| c.is_some())
}

/// Versione di Qt con cui la distro compila il progetto in lavorazione, se è una sola.
pub fn distro_qt() -> Option<u8> {
    let src = CURRENT.lock().ok()?.clone()?;
    let has = |v: &str| src.build_depends.contains(v);
    match (has("qtbase5-dev"), has("qt6-base-dev")) {
        (true, false) => Some(5),
        (false, true) => Some(6),
        _ => None,
    }
}

/// La cartella «debian» della distro per il progetto in lavorazione.
pub fn current_debian(dir: &Path) -> Option<PathBuf> {
    let src = CURRENT.lock().ok()?.clone()?;
    fetch_debian(&src, dir).ok().map(|w| w.join("debian"))
}

/// Nella cartella di compilazione: la cartella «debian» scaricata dalla distro.
pub const PATCHES_DIR: &str = "correzioni-distro";

fn fetch_debian(src: &SrcPkg, dir: &Path) -> Result<PathBuf, String> {
    if src.patches_url.is_empty() {
        return Err("la distro non ha correzioni per questo programma".into());
    }
    let work = dir.join(crate::detect::BUILD_DIR).join(PATCHES_DIR);
    // Le stesse correzioni servono in più momenti dello stesso lavoro: si scaricano una volta.
    let stamp = work.join(".scaricate");
    let id = format!("{} {}", src.patches_url, src.patches_sha256);
    if std::fs::read_to_string(&stamp).is_ok_and(|t| t == id) {
        return Ok(work);
    }
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let tar = work.join("debian.tar");
    let mut dl = Command::new("/usr/lib/apt/apt-helper");
    dl.arg("download-file").arg(&src.patches_url).arg(&tar);
    if !src.patches_sha256.is_empty() {
        dl.arg(format!("SHA256:{}", src.patches_sha256));
    }
    let ok = dl.stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
    if !ok {
        return Err(format!("download non riuscito ({})", src.patches_url));
    }
    let ok = Command::new("tar").arg("-xf").arg(&tar).arg("-C").arg(&work).status().is_ok_and(|s| s.success());
    if !ok {
        return Err("archivio delle correzioni non leggibile".into());
    }
    let _ = std::fs::write(&stamp, id);
    Ok(work)
}

fn apply_series(work: &Path, dir: &Path, wanted: impl Fn(&str) -> bool) -> Result<Vec<String>, String> {
    let pdir = work.join("debian/patches");
    let series = std::fs::read_to_string(pdir.join("series")).map_err(|_| "nessuna correzione nell'elenco".to_string())?;
    let list: Vec<String> = series
        .lines()
        .map(|l| l.split('#').next().unwrap_or("").trim())
        .filter(|l| !l.is_empty())
        .map(|l| l.split_whitespace().next().unwrap_or(l).to_string())
        .filter(|p| wanted(&String::from_utf8_lossy(&std::fs::read(pdir.join(p)).unwrap_or_default())))
        .collect();
    if list.is_empty() {
        return Err("nessuna correzione nell'elenco".into());
    }
    let run = |p: &str, dry: bool| -> bool {
        let mut c = Command::new("patch");
        c.args(["-p1", "--forward", "--silent", "-N", "-i"]).arg(pdir.join(p)).current_dir(dir);
        if dry {
            c.arg("--dry-run");
        }
        c.stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
    };
    // Una alla volta: quelle che non si applicano (già nel progetto, o per l'archivio della
    // distro che è un po' diverso da quello del sito) si saltano senza lasciare modifiche a metà.
    let applied: Vec<String> = list.iter().filter(|p| run(p, true) && run(p, false)).cloned().collect();
    if applied.is_empty() {
        return Err(format!("nessuna delle {} si applica a questa versione", list.len()));
    }
    Ok(applied)
}

/// Elenchi «Sources» scaricati da apt.
pub fn sources_lists() -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir("/var/lib/apt/lists") else {
        return vec![];
    };
    let mut v: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().contains("_source_Sources"))
        })
        .collect();
    v.sort();
    v
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SrcPkg {
    pub name: String,
    pub version: String,
    pub binaries: Vec<String>,
    pub homepage: String,
    pub vcs: String,
    pub build_depends: String,
    /// Correzioni della distro (debian.tar.*): indirizzo completo e SHA-256.
    pub patches_url: String,
    pub patches_sha256: String,
    pub directory: String,
    pub debian_tar: String,
}

/// Legge un elenco Sources (formato deb822) e chiama `f` per ogni sorgente.
fn parse_sources(reader: impl BufRead, mut f: impl FnMut(SrcPkg)) {
    let mut cur = SrcPkg::default();
    let mut field = String::new();
    let mut bd: Vec<String> = Vec::new();
    let flush = |cur: &mut SrcPkg, bd: &mut Vec<String>, f: &mut dyn FnMut(SrcPkg)| {
        if !cur.name.is_empty() {
            cur.build_depends = bd.join(", ");
            f(std::mem::take(cur));
        }
        *cur = SrcPkg::default();
        bd.clear();
    };
    for line in reader.lines().map_while(Result::ok) {
        if line.trim().is_empty() {
            flush(&mut cur, &mut bd, &mut f);
            continue;
        }
        if line.starts_with([' ', '\t']) {
            // Continuazione del campo precedente.
            let t = line.trim();
            match field.as_str() {
                "Binary" => cur
                    .binaries
                    .extend(t.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty())),
                "Build-Depends" | "Build-Depends-Indep" | "Build-Depends-Arch" => {
                    if let Some(last) = bd.last_mut() {
                        last.push(' ');
                        last.push_str(t);
                    }
                }
                "Checksums-Sha256" => {
                    let w: Vec<&str> = t.split_whitespace().collect();
                    if let [sha, _size, name] = w.as_slice()
                        && (name.contains(".debian.tar.") )
                    {
                        cur.patches_sha256 = sha.to_string();
                        cur.debian_tar = name.to_string();
                    }
                }
                _ => {}
            }
            continue;
        }
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        field = k.to_string();
        let v = v.trim();
        match k {
            "Package" => cur.name = v.to_string(),
            "Version" => cur.version = v.to_string(),
            "Binary" => cur.binaries = v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
            "Homepage" => cur.homepage = v.to_string(),
            "Directory" => cur.directory = v.to_string(),
            "Vcs-Git" | "Vcs-Browser" if cur.vcs.is_empty() => cur.vcs = v.to_string(),
            "Build-Depends" | "Build-Depends-Indep" | "Build-Depends-Arch" => bd.push(v.to_string()),
            _ => {}
        }
    }
    flush(&mut cur, &mut bd, &mut f);
}

/// Crea l'indice dei sorgenti (la versione più recente di ciascuno). Ritorna quante voci.
pub fn build_index() -> std::io::Result<usize> {
    let mut best: HashMap<String, SrcPkg> = HashMap::new();
    let mut complete = true;
    for src in sources_lists() {
        let mut child = Command::new("/usr/lib/apt/apt-helper")
            .arg("cat-file")
            .arg(&src)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let reader = BufReader::new(child.stdout.take().expect("stdout"));
        let base = mirror_base(&src);
        parse_sources(reader, |mut p| {
            if !p.debian_tar.is_empty() && !p.directory.is_empty() && let Some(b) = &base {
                p.patches_url = format!("{b}/{}/{}", p.directory, p.debian_tar);
            }
            let newer = best
                .get(&p.name)
                .is_none_or(|old| version_cmp(&p.version, &old.version).is_gt());
            if newer {
                best.insert(p.name.clone(), p);
            }
        });
        complete &= child.wait().is_ok_and(|s| s.success());
    }
    let out_path = index_path();
    if let Some(d) = out_path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = out_path.with_extension("tmp");
    let mut out = BufWriter::new(std::fs::File::create(&tmp)?);
    let clean = |s: &str| s.replace(['\t', '\n'], " ");
    for p in best.values() {
        writeln!(
            out,
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            p.name,
            clean(&p.version),
            p.binaries.join(","),
            clean(&p.homepage),
            clean(&p.vcs),
            clean(&p.patches_url),
            clean(&p.patches_sha256),
            clean(&p.build_depends)
        )?;
    }
    out.flush()?;
    drop(out);
    std::fs::rename(&tmp, &out_path)?;
    // Senza firma si rifà al prossimo lavoro.
    if complete {
        crate::index::save_signature(&out_path, &sources_lists());
    }
    Ok(best.len())
}

fn read_index(path: &Path) -> Vec<SrcPkg> {
    let Ok(f) = std::fs::File::open(path) else {
        return vec![];
    };
    BufReader::new(f)
        .lines()
        .map_while(Result::ok)
        .filter_map(|l| {
            let c: Vec<&str> = l.splitn(8, '\t').collect();
            (c.len() == 8).then(|| SrcPkg {
                name: c[0].into(),
                version: c[1].into(),
                binaries: c[2].split(',').filter(|s| !s.is_empty()).map(str::to_string).collect(),
                homepage: c[3].into(),
                vcs: c[4].into(),
                patches_url: c[5].into(),
                patches_sha256: c[6].into(),
                build_depends: c[7].into(),
                ..Default::default()
            })
        })
        .collect()
}

/// «https://www.GIMP.org/» → «gimp.org»; «git@github.com:mpv-player/mpv.git» → «github.com/mpv-player/mpv».
pub fn norm_url(u: &str) -> String {
    let u = u.trim().to_lowercase();
    let u = u
        .split_once("://")
        .map(|(_, r)| r.to_string())
        .unwrap_or_else(|| u.replacen(':', "/", 1).trim_start_matches("git@").to_string());
    let u = u.trim_start_matches("www.");
    let u = u.split(['?', '#']).next().unwrap_or("");
    u.trim_end_matches('/').trim_end_matches(".git").trim_end_matches('/').to_string()
}

/// Nomi con cui cercare il progetto: «qbittorrent-release» → anche «qbittorrent».
pub fn name_candidates(name: &str) -> Vec<String> {
    let n = name.to_lowercase();
    let n = n.trim_end_matches("-copia").to_string();
    let mut v = vec![n.clone()];
    for suffix in ["-release", "-src", "-source", "-master", "-main", "-git", "-upstream"] {
        if let Some(s) = n.strip_suffix(suffix) {
            v.push(s.to_string());
        }
    }
    v.push(n.replace('_', "-"));
    v.dedup();
    v.retain(|s| s.len() >= 2);
    v
}

/// Trova il pacchetto sorgente della distro per il progetto: per nome del sorgente, per nome
/// di un pacchetto binario, oppure per indirizzo (Homepage o Vcs uguali a quelli del progetto).
pub fn find(names: &[String], urls: &[String]) -> Option<SrcPkg> {
    find_in(&read_index(&index_path()), names, urls)
}

/// Il nome dichiarato dal progetto può essere quello di un altro programma («fuse» è il file
/// system, non l'emulatore dell'archivio «fuse-emulator_1.6.0»): vale di più un nome che la distro
/// ha proprio in questa versione, poi quello più completo.
pub fn best_first(names: &[String], version: &str) -> Vec<String> {
    order(&read_index(&index_path()), names, version)
}

fn order(all: &[SrcPkg], names: &[String], version: &str) -> Vec<String> {
    let mut out = names.to_vec();
    let known = |n: &String| all.iter().find(|p| &p.name == n);
    let Some(first) = names.iter().find(|n| known(n).is_some()) else { return out };
    let same = |n: &String| known(n).is_some_and(|p| same_upstream(version, &p.version));
    let better = if same(first) {
        None
    } else {
        names.iter().find(|n| same(n)).or_else(|| names.iter().find(|n| n.starts_with(&format!("{first}-")) && known(n).is_some()))
    };
    if let Some(b) = better {
        out.retain(|n| n != b);
        out.insert(0, b.clone());
    }
    out
}

fn find_in(all: &[SrcPkg], names: &[String], urls: &[String]) -> Option<SrcPkg> {
    for n in names {
        if let Some(p) = all.iter().find(|p| &p.name == n) {
            return Some(p.clone());
        }
    }
    for n in names {
        if let Some(p) = all.iter().find(|p| p.binaries.iter().any(|b| b == n)) {
            return Some(p.clone());
        }
    }
    let urls: Vec<String> = urls.iter().map(|u| norm_url(u)).filter(|u| u.contains('/') || u.contains('.')).collect();
    // Solo indirizzi che identificano un progetto (non «github.com» da solo).
    let urls: Vec<String> = urls
        .into_iter()
        .filter(|u| {
            let host_only = !u.contains('/');
            !(host_only && ["github.com", "gitlab.com", "sourceforge.net", "bitbucket.org", "codeberg.org"].contains(&u.as_str()))
        })
        .collect();
    if urls.is_empty() {
        return None;
    }
    all.iter()
        .find(|p| {
            [&p.homepage, &p.vcs]
                .iter()
                .filter(|x| !x.is_empty())
                .any(|x| urls.contains(&norm_url(x)))
        })
        .cloned()
}

/// Dai Build-Depends ai pacchetti da installare: per ogni voce la prima alternativa che la
/// distro offre; si saltano le voci per altre architetture, quelle solo per i test o la
/// documentazione dei pacchetti Debian (profili nocheck/nodoc) e gli strumenti per creare il
/// pacchetto Debian (debhelper), che qui non servono.
pub fn packages_from(build_depends: &str, arch: &str) -> Vec<Vec<String>> {
    let mut out: Vec<Vec<String>> = Vec::new();
    for item in build_depends.split(',') {
        let alts: Vec<String> = item
            .split('|')
            .filter_map(|alt| {
                let alt = alt.trim();
                if alt.is_empty() {
                    return None;
                }
                // Profili: «<!nocheck>», «<!nodoc>»: con nocheck/nodoc attivi non servono.
                if let Some(i) = alt.find('<') {
                    let prof = &alt[i..];
                    if prof.contains("!nocheck") || prof.contains("!nodoc") || prof.contains("<cross") {
                        return None;
                    }
                }
                // Architetture: «[linux-any]», «[!hurd-any]», «[amd64 arm64]».
                if let (Some(a), Some(b)) = (alt.find('['), alt.find(']')) {
                    let list: Vec<&str> = alt[a + 1..b].split_whitespace().collect();
                    let matches = |x: &str| x == arch || x == "any" || x == "linux-any" || x == format!("linux-{arch}") || x == "any-amd64" && arch == "amd64";
                    let neg = list.iter().all(|x| x.starts_with('!'));
                    let ok = if neg {
                        !list.iter().any(|x| matches(x.trim_start_matches('!')))
                    } else {
                        list.iter().any(|x| matches(x))
                    };
                    if !ok {
                        return None;
                    }
                }
                let name = alt
                    .split([' ', '(', '[', '<'])
                    .next()
                    .unwrap_or("")
                    .split(':')
                    .next()
                    .unwrap_or("")
                    .to_string();
                let skip = name.is_empty()
                    || name.starts_with("debhelper")
                    || name.starts_with("dh-")
                    || name == "quilt"
                    || name.ends_with("-doc");
                (!skip).then_some(name)
            })
            .collect();
        if !alts.is_empty() {
            out.push(alts);
        }
    }
    out
}

/// Confronto di versioni Debian (epoch:upstream-revision), come dpkg.
pub fn version_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    fn split(v: &str) -> (u64, &str, &str) {
        let (epoch, rest) = match v.split_once(':') {
            Some((e, r)) if e.chars().all(|c| c.is_ascii_digit()) => (e.parse().unwrap_or(0), r),
            _ => (0, v),
        };
        match rest.rsplit_once('-') {
            Some((u, r)) => (epoch, u, r),
            None => (epoch, rest, ""),
        }
    }
    fn order(c: Option<char>) -> i32 {
        match c {
            None => 0,
            Some('~') => -1,
            Some(c) if c.is_ascii_alphabetic() => c as i32,
            Some(c) => c as i32 + 256,
        }
    }
    fn part(a: &str, b: &str) -> std::cmp::Ordering {
        let (mut a, mut b) = (a, b);
        loop {
            if a.is_empty() && b.is_empty() {
                return std::cmp::Ordering::Equal;
            }
            // Parte non numerica.
            let na = a.find(|c: char| c.is_ascii_digit()).unwrap_or(a.len());
            let nb = b.find(|c: char| c.is_ascii_digit()).unwrap_or(b.len());
            let (sa, sb) = (&a[..na], &b[..nb]);
            let (mut ca, mut cb) = (sa.chars(), sb.chars());
            loop {
                let (x, y) = (ca.next(), cb.next());
                if x.is_none() && y.is_none() {
                    break;
                }
                let o = order(x).cmp(&order(y));
                if o.is_ne() {
                    return o;
                }
            }
            a = &a[na..];
            b = &b[nb..];
            // Parte numerica.
            let da = a.find(|c: char| !c.is_ascii_digit()).unwrap_or(a.len());
            let db = b.find(|c: char| !c.is_ascii_digit()).unwrap_or(b.len());
            let xa: u128 = a[..da].parse().unwrap_or(0);
            let xb: u128 = b[..db].parse().unwrap_or(0);
            if xa != xb {
                return xa.cmp(&xb);
            }
            a = &a[da..];
            b = &b[db..];
        }
    }
    let (ea, ua, ra) = split(a);
    let (eb, ub, rb) = split(b);
    ea.cmp(&eb).then_with(|| part(ua, ub)).then_with(|| part(ra, rb))
}

/// La versione del progetto è la stessa che la distro compila? Si confronta la versione
/// «a monte» intera (con +git…), togliendo epoch, revisione e i suffissi di riconfezionamento
/// (+dfsg, +ds, +repack), che non cambiano il codice del progetto.
pub fn same_upstream(ours: &str, distro_version: &str) -> bool {
    let v = distro_version.split_once(':').map_or(distro_version, |(_, r)| r);
    // Anche l'archivio dell'utente può essere quello riconfezionato («fuse-1.6.0+dfsg1»).
    let plain = |v: &str| {
        let ends = ["+dfsg", "~dfsg", "+ds", "~ds", "+repack", "~repack"].iter().filter_map(|s| v.find(s));
        v[..ends.min().unwrap_or(v.len())].to_string()
    };
    let d = plain(v.rsplit_once('-').map_or(v, |(u, _)| u));
    let ours = ours.trim_start_matches('v');
    // Di un commit preso da git conta il numero da cui viene, se la distro non ha proprio quello.
    [ours, crate::gitversion::without_commit(ours)].into_iter().map(plain).any(|ours| {
        ours == d || ours.starts_with(&format!("{d}.")) || (d.starts_with(&ours) && d[ours.len()..].starts_with('.'))
    })
}

/// Versione a monte per mostrarla e confrontarla: senza epoca né revisione della distro e senza
/// i suffissi della distro (+dfsg, +ds, ~bpo…), ma con le cifre intere («7:6.1.1-3» → «6.1.1»).
pub fn upstream_version(v: &str) -> String {
    let v = v.split_once(':').map_or(v, |(_, r)| r);
    let v = v.rsplit_once('-').map_or(v, |(u, _)| u);
    v.split(['+', '~']).next().unwrap_or(v).to_string()
}

/// Comando (root) per le distro che hanno il loro strumento: dnf builddep, zypper si -d.
/// Prova ciascun nome finché uno funziona; se nessuno è un pacchetto sorgente, non fa nulla.
pub fn native_cmd(pm: Pm, names: &[String]) -> Option<Vec<String>> {
    let quoted: Vec<String> = names.iter().map(|n| crate::container::shell_quote(n)).collect();
    let one = match pm {
        Pm::Dnf => "dnf -y builddep --enablerepo='*-source' \"$n\" 2>/dev/null || dnf -y builddep \"$n\"",
        Pm::Zypper => "zypper -n --plus-content source si -d \"$n\"",
        _ => return None,
    };
    Some(vec![
        "sh".into(),
        "-c".into(),
        format!("for n in {}; do {one} && exit 0; done; echo 'Nessun pacchetto sorgente corrispondente nella distro.'; exit 0", quoted.join(" ")),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versioni_debian() {
        use std::cmp::Ordering::*;
        assert_eq!(version_cmp("2.10.36-3build3", "2.10.36-3"), Greater);
        assert_eq!(version_cmp("1:0.4", "2.0"), Greater);
        assert_eq!(version_cmp("1.0~rc1", "1.0"), Less);
        assert_eq!(version_cmp("1.10", "1.9"), Greater);
        assert_eq!(version_cmp("1.0", "1.0"), Equal);
        assert!(same_upstream("5.0.3+git20151221.80e144e", "5.0.3+git20151221.80e144e+dfsg-5build2"));
        assert!(same_upstream("40.0", "40.0-4"));
        assert!(same_upstream("2.10.36", "2:2.10.36-3build1"));
        assert!(same_upstream("3.41", "3.41.0-1"));
        assert!(same_upstream("1.6.0+dfsg1", "1.6.0+dfsg1-2build5"));
        assert!(!same_upstream("5.0.3", "5.0.3+git20151221.80e144e+dfsg-5"));
        assert!(!same_upstream("40.1", "40.0-4"));
        assert!(!same_upstream("3.4", "3.41-1"));
        assert_eq!(upstream_version("1:2.10.36-3build3"), "2.10.36");
        assert_eq!(upstream_version("0.38.0+dfsg-1"), "0.38.0");
    }

    #[test]
    fn elenco_sources() {
        let text = "Package: gimp\nBinary: gimp, gimp-data,\n libgimp2.0-dev\nVersion: 2.10.36-3\n\
                    Build-Depends: debhelper-compat (= 13), libgtk2.0-dev (>= 2.24),\n libbabl-dev | libbabl-0.1-dev,\n \
                    libasound2-dev [linux-any], libfoo-dev [!linux-any], desktop-file-utils <!nocheck>, gimp-doc-tools, xsltproc:native\n\
                    Build-Depends-Indep: gtk-doc-tools, libglib2.0-doc\nHomepage: https://www.gimp.org/\n\
                    Vcs-Git: https://salsa.debian.org/gnome-team/gimp.git\nDirectory: pool/universe/g/gimp\n\
                    Checksums-Sha256:\n abc 10 gimp_2.10.36.orig.tar.bz2\n def 20 gimp_2.10.36-3.debian.tar.xz\n\nPackage: htop\nVersion: 3.3.0-4\nBinary: htop\n";
        let mut v = Vec::new();
        parse_sources(text.as_bytes(), |p| v.push(p));
        assert_eq!(v.len(), 2);
        let g = &v[0];
        assert_eq!(g.binaries, vec!["gimp", "gimp-data", "libgimp2.0-dev"]);
        assert_eq!(g.debian_tar, "gimp_2.10.36-3.debian.tar.xz");
        assert_eq!(g.patches_sha256, "def");
        assert_eq!(g.directory, "pool/universe/g/gimp");
        assert_eq!(
            mirror_base(Path::new("/var/lib/apt/lists/archive.ubuntu.com_ubuntu_dists_noble_universe_source_Sources.lz4")).unwrap(),
            "http://archive.ubuntu.com/ubuntu"
        );
        let p = packages_from(&g.build_depends, "amd64");
        let first: Vec<&str> = p.iter().map(|a| a[0].as_str()).collect();
        assert_eq!(
            first,
            vec!["libgtk2.0-dev", "libbabl-dev", "libasound2-dev", "gimp-doc-tools", "xsltproc", "gtk-doc-tools"]
        );
        assert_eq!(p[1], vec!["libbabl-dev", "libbabl-0.1-dev"]);
        // Ricerca: per nome, per binario, per indirizzo.
        let names = |n: &str| name_candidates(n);
        assert_eq!(find_in(&v, &names("gimp"), &[]).unwrap().name, "gimp");
        assert_eq!(find_in(&v, &names("libgimp2.0-dev"), &[]).unwrap().name, "gimp");
        assert_eq!(find_in(&v, &names("nonce"), &["http://gimp.org".into()]).unwrap().name, "gimp");
        assert!(find_in(&v, &names("nonce"), &["https://github.com".into()]).is_none());
        assert_eq!(find_in(&v, &names("htop-release"), &[]).unwrap().name, "htop");
    }

    #[test]
    fn indirizzi() {
        assert_eq!(norm_url("https://www.GIMP.org/"), "gimp.org");
        assert_eq!(norm_url("git@github.com:mpv-player/mpv.git"), "github.com/mpv-player/mpv");
        assert_eq!(norm_url("https://github.com/mpv-player/mpv"), "github.com/mpv-player/mpv");
    }

    #[test]
    fn correzioni_che_adattano_alla_distro() {
        let p = |f: &str| format!("--- a/{f}\n+++ b/{f}\n@@ -1 +1 @@\n-a\n+b\n");
        assert!(only_settings(&p("retroarch.cfg")));
        assert!(only_settings(&(p("doc/x.1") + &p("data/x.desktop"))));
        assert!(!only_settings(&(p("retroarch.cfg") + &p("camera/ffmpeg.c"))));
        assert!(!only_settings(&p("setup.cfg")) && !only_settings(&p("Makefile.common")) && !only_settings(&p("CMakeLists.txt")) && !only_settings(""));
        assert!(same_series("1.4.4", "1.4.3-2") && same_series("v1.4.4", "1:1.4-1") && !same_series("1.4.4", "1.5.0-1") && !same_series("1.4.4", "14.4"));
    }

    #[test]
    fn correzioni_scaricate_una_volta() {
        let d = std::env::temp_dir().join(format!("ci-correzioni-{}", std::process::id()));
        let work = d.join(crate::detect::BUILD_DIR).join(super::PATCHES_DIR);
        std::fs::create_dir_all(work.join("debian")).unwrap();
        std::fs::write(work.join(".scaricate"), "http://nessuno.invalid/a.tar.xz abc").unwrap();
        let src = super::SrcPkg { patches_url: "http://nessuno.invalid/a.tar.xz".into(), patches_sha256: "abc".into(), ..Default::default() };
        assert_eq!(super::fetch_debian(&src, &d), Ok(work.clone()));
        // Un altro archivio: quello di prima non vale più.
        let other = super::SrcPkg { patches_sha256: "def".into(), ..src };
        assert!(super::fetch_debian(&other, &d).is_err());
        assert!(!work.join("debian").exists());
        std::fs::remove_dir_all(&d).unwrap();
    }
}
