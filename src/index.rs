//! Indice locale «file → pacchetto», per trovare all'istante il pacchetto di qualunque modulo
//! pkg-config, pacchetto CMake, header, libreria o programma della distribuzione.
//!
//! L'indice si ricava dagli elenchi dei file che il gestore dei pacchetti scarica dai mirror
//! della distro (apt: file Contents della sola architettura del sistema, scaricati con un
//! `apt-get update` una tantum, senza apt-file e senza configurazioni permanenti; pacman:
//! `pacman -Fy`). Nessun server nostro: la privacy è la stessa di un normale aggiornamento dei
//! pacchetti. Gli elenchi si riscaricano solo ogni [`MAX_AGE_DAYS`] giorni: apt li cancella al
//! suo aggiornamento successivo, ma l'indice resta nella cache dell'app. dnf e zypper non ne hanno bisogno: risolvono già da soli
//! `pkgconfig(x)` e `cmake(X)`.
//!
//! Formato: una riga per voce, `chiave<TAB>pacchetto`, con le chiavi di known.rs
//! (`pc:`, `cmake:`, `h:`, `lib:`, `prog:`, `path:`, `py:`, `gir:`).

use std::collections::HashMap;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::SystemTime;

use crate::deps::Missing;
use crate::pkgmgr::Pm;

pub fn index_path(pm: Pm) -> PathBuf {
    // Il numero cambia quando cambia ciò che l'indice contiene: quello vecchio si ricrea.
    crate::source::cache_dir().join(format!("indice-{}-6.tsv", pm.label()))
}

/// Chiave dell'indice per un percorso di file, se il file è interessante.
pub fn classify(path: &str) -> Option<String> {
    let p = path.trim_start_matches('/');
    let name = p.rsplit('/').next()?;
    if let Some(stem) = name.strip_suffix(".pc")
        && p.contains("/pkgconfig/")
    {
        return Some(format!("pc:{stem}"));
    }
    if p.contains("/cmake/") {
        let base = name
            .strip_suffix("Config.cmake")
            .or_else(|| name.strip_suffix("-config.cmake"));
        if let Some(b) = base.filter(|b| !b.is_empty()) {
            return Some(format!("cmake:{}", b.to_lowercase()));
        }
    }
    if let Some(rest) = p.strip_prefix("usr/include/") {
        // Le intestazioni specifiche dell'architettura stanno in usr/include/<tripletta>/.
        let rest = match rest.split_once('/') {
            Some((first, tail)) if first.contains("-linux-gnu") => tail,
            _ => rest,
        };
        return Some(format!("h:{rest}"));
    }
    if (p.starts_with("usr/lib/") || p.starts_with("usr/lib64/") || p.starts_with("lib/"))
        && let Some(lib) = name.strip_prefix("lib").and_then(|n| n.strip_suffix(".so"))
    {
        return Some(format!("lib:{lib}"));
    }
    // Moduli Python della distro: «usr/lib/python3/dist-packages/gi/__init__.py» → «py:gi».
    if let Some(r) = p.strip_prefix("usr/lib/python3/dist-packages/") {
        let (first, rest) = r.split_once('/').unwrap_or((r, ""));
        let module = if rest == "__init__.py" {
            Some(first)
        } else if rest.is_empty() && (first.ends_with(".py") || first.ends_with(".so")) {
            first.split('.').next()
        } else {
            None
        };
        return module.map(|m| format!("py:{m}"));
    }
    // Icone simboliche per nome (raccolte come xapp-symbolic-icons): «icon:xsi-go-next-symbolic».
    if p.starts_with("usr/share/icons/hicolor/")
        && let Some(stem) = name.strip_suffix(".svg").filter(|n| n.ends_with("-symbolic"))
    {
        return Some(format!("icon:{stem}"));
    }
    // Schemi delle impostazioni: «schema:org.mate.interface».
    if let Some(stem) = p.strip_prefix("usr/share/glib-2.0/schemas/").and_then(|n| n.strip_suffix(".gschema.xml")) {
        return Some(format!("schema:{stem}"));
    }
    // Librerie GObject per Python e JavaScript.
    if let Some(stem) = name.strip_suffix(".typelib") {
        return Some(format!("gir:{stem}"));
    }
    // Programmi in cartelle private (strumenti di Qt in usr/lib/qt6/bin, usr/libexec…):
    // si cercano per percorso intero, perché lo stesso nome esiste spesso anche altrove.
    if (p.starts_with("usr/lib/") || p.starts_with("usr/libexec/"))
        && (p.contains("/bin/") || p.contains("/libexec/"))
        && !name.contains(".so")
    {
        return Some(format!("path:{p}"));
    }
    for dir in ["usr/bin/", "usr/sbin/", "bin/", "sbin/"] {
        if let Some(prog) = p.strip_prefix(dir)
            && !prog.contains('/')
        {
            return Some(format!("prog:{prog}"));
        }
    }
    None
}

pub fn key(m: &Missing) -> String {
    match m {
        Missing::PkgConfig(n) => format!("pc:{n}"),
        Missing::CMake(n) => format!("cmake:{}", n.to_lowercase()),
        Missing::Header(h) => format!("h:{h}"),
        Missing::Lib(n) => format!("lib:{n}"),
        Missing::Program(n) => format!("prog:{n}"),
        Missing::File(p) => format!("path:{}", p.trim_start_matches('/')),
        Missing::PyModule(n) => format!("py:{n}"),
        Missing::Gir(n) => format!("gir:{n}"),
    }
}

fn apt_sources() -> Vec<PathBuf> {
    let arch = native_arch();
    let Ok(rd) = std::fs::read_dir("/var/lib/apt/lists") else {
        return vec![];
    };
    let mut v: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let n = p
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            n.contains(&format!("Contents-{arch}")) || n.contains("Contents-all")
        })
        .collect();
    v.sort();
    v
}

fn pacman_sources() -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir("/var/lib/pacman/sync") else {
        return vec![];
    };
    rd.flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "files"))
        .collect()
}

fn sources(pm: Pm) -> Vec<PathBuf> {
    match pm {
        Pm::Apt => apt_sources(),
        Pm::Pacman => pacman_sources(),
        Pm::Dnf | Pm::Zypper => vec![],
    }
}

fn mtime(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

/// Dopo quanti giorni l'indice va riscaricato.
pub const MAX_AGE_DAYS: u64 = 30;
/// Lo stesso per una distro che cambia di continuo (Debian Testing): i pacchetti cambiano nome.
const MAX_AGE_ROLLING_DAYS: u64 = 14;

/// Giorni di validità dell'indice su questa distro: chi non ha un numero di versione
/// (Debian Testing) cambia di continuo.
pub fn max_age_days() -> u64 {
    let osr = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    if osr.lines().any(|l| l == "ID=debian") && !osr.contains("VERSION_ID=") { MAX_AGE_ROLLING_DAYS } else { MAX_AGE_DAYS }
}

fn too_old(pm: Pm) -> bool {
    mtime(&index_path(pm))
        .and_then(|t| t.elapsed().ok())
        .is_none_or(|age| age.as_secs() > max_age_days() * 86_400)
}

/// Gli elenchi appena controllati sono gli stessi da cui è nato l'indice (quelli di una release
/// non cambiano): vale per altri [`max_age_days`] giorni, senza rifarlo.
pub fn confirm(pm: Pm) {
    if is_fresh(pm)
        && let Ok(f) = std::fs::File::options().append(true).open(index_path(pm))
    {
        let _ = f.set_modified(SystemTime::now());
    }
}

/// Bisogna scaricare gli elenchi dei file (indice assente o vecchio, e niente di più nuovo
/// già scaricato)?
pub fn wants_download(pm: Pm) -> bool {
    setup_cmd(pm).is_some()
        && ((too_old(pm) && (!has_sources(pm) || is_fresh(pm)))
            || (pm == Pm::Apt
                && ((!index_path(pm).exists() && missing_contents_all(Path::new("/var/lib/apt/lists")))
                    || (!crate::builddep::index_path().exists()
                        && crate::builddep::sources_lists().is_empty()))))
}

/// Un archivio offre Contents-all (lo dice il suo InRelease) ma non è stato scaricato:
/// succedeva con le versioni fino alla 0.2.3, che su Debian non trovavano i programmi
/// dei pacchetti «all».
fn missing_contents_all(lists: &Path) -> bool {
    let Ok(rd) = std::fs::read_dir(lists) else {
        return false;
    };
    let names: Vec<String> = rd
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    let has_contents = names.iter().any(|n| n.contains("_Contents-"));
    has_contents
        && names.iter().filter(|n| n.ends_with("_InRelease")).any(|n| {
            let prefix = n.trim_end_matches("InRelease");
            std::fs::read_to_string(lists.join(n)).is_ok_and(|t| t.contains("/Contents-all"))
                && !names.iter().any(|x| x.starts_with(prefix) && x.contains("Contents-all"))
        })
}

/// Ci sono gli elenchi dei file da cui creare l'indice?
pub fn has_sources(pm: Pm) -> bool {
    !sources(pm).is_empty()
}

/// L'indice c'è ed è aggiornato rispetto agli elenchi del gestore dei pacchetti?
pub fn is_fresh(pm: Pm) -> bool {
    index_path(pm).exists() && signature_matches(&index_path(pm), &sources(pm))
}

/// «Firma» degli elenchi da cui nasce un indice: nome, dimensione e data di ciascuno.
/// Non basta confrontare le date: apt dà ai file la data del server (anche di anni fa),
/// quindi un elenco appena scaricato può sembrare più vecchio dell'indice.
pub fn signature(lists: &[PathBuf]) -> String {
    let mut v: Vec<String> = lists
        .iter()
        .map(|p| {
            let md = std::fs::metadata(p).ok();
            let size = md.as_ref().map_or(0, |m| m.len());
            let t = md
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());
            format!("{}:{size}:{t}", p.file_name().unwrap_or_default().to_string_lossy())
        })
        .collect();
    v.sort();
    v.join("\n")
}

fn signature_file(index: &Path) -> PathBuf {
    index.with_extension("firma")
}

/// L'indice è stato creato proprio da questi elenchi?
pub fn signature_matches(index: &Path, lists: &[PathBuf]) -> bool {
    std::fs::read_to_string(signature_file(index)).is_ok_and(|s| s == signature(lists))
}

/// Ricorda da quali elenchi è stato creato l'indice.
pub fn save_signature(index: &Path, lists: &[PathBuf]) {
    let _ = std::fs::write(signature_file(index), signature(lists));
}

/// Architettura del sistema secondo dpkg (letta una volta sola).
fn native_arch() -> String {
    static ARCH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ARCH.get_or_init(|| {
        crate::runner::capture("dpkg", &["--print-architecture"])
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "amd64".into())
    })
    .clone()
}

/// Comando (root) che scarica gli elenchi dei file, se mancano.
pub fn setup_cmd(pm: Pm) -> Option<Vec<String>> {
    match pm {
        Pm::Apt => {
            // Solo i Contents dell'architettura del sistema (niente i386), solo per questa volta:
            // nessuna configurazione permanente, i normali «apt update» restano leggeri.
            let a = native_arch();
            let mut v: Vec<String> = Vec::new();
            let mut opt = |k: &str, val: String| {
                v.push("-o".into());
                v.push(format!("Acquire::IndexTargets::deb::{k}={val}"));
            };
            for (t, key) in [
                ("CI-Contents", format!("$(COMPONENT)/Contents-{a}")),
                // Debian (e MX, Devuan…) tiene i file dei pacchetti «all» (script, dati,
                // strumenti come intltool) solo in Contents-all, non in Contents-<arch>.
                // Dove non esiste (Ubuntu) apt lo salta da solo.
                ("CI-Contents-all", "$(COMPONENT)/Contents-all".to_string()),
                // Ubuntu e Mint tengono i Contents nella cartella della release.
                ("CI-Contents-legacy", format!("Contents-{a}")),
            ] {
                opt(&format!("{t}::MetaKey"), key);
                let short = if t == "CI-Contents-all" { "Contents-all".to_string() } else { format!("Contents-{a}") };
                opt(&format!("{t}::ShortDescription"), short.clone());
                opt(
                    &format!("{t}::Description"),
                    format!("$(RELEASE) {short} (compila-installa)"),
                );
                opt(&format!("{t}::KeepCompressed"), "true".into());
                opt(&format!("{t}::PDiffs"), "false".into());
            }
            // Elenchi dei sorgenti (Build-Depends): solo per l'indice di [`crate::builddep`],
            // senza aggiungere righe deb-src alla configurazione.
            opt("CI-Sources::MetaKey", "$(COMPONENT)/source/Sources".into());
            opt("CI-Sources::ShortDescription", "Sources".into());
            opt("CI-Sources::Description", "$(RELEASE) Sources (compila-installa)".into());
            opt("CI-Sources::KeepCompressed", "true".into());
            opt("CI-Sources::PDiffs", "false".into());
            opt("CI-Contents::flatMetaKey", format!("Contents-{a}"));
            opt(
                "CI-Contents::flatDescription",
                format!("$(RELEASE) Contents-{a}"),
            );
            opt("CI-Contents-legacy::Fallback-Of", "CI-Contents".into());
            opt("CI-Contents-legacy::Identifier", "CI-Contents".into());
            Some(vec!["sh".into(), "-c".into(), apt_lists_script(&a, &crate::pkgmgr::shell_join(&v))])
        }
        Pm::Pacman => Some(vec!["pacman".into(), "-Fy".into()]),
        Pm::Dnf | Pm::Zypper => None,
    }
}

/// Chiave di un repository: `$1` è «file:numero» (SOURCESENTRY), `$2` dove scrivere una chiave che
/// sta dentro il file .sources (i PPA). Serve con apt fino alla 2.8 (Ubuntu 24.04, Mint 22), che non
/// dice SIGNED_BY: senza, i repository con la loro chiave danno errori NO_PUBKEY che spaventano.
const KEY_FUNCTION: &str = r#"chiave() {
f=${1%:*}; n=${1##*:}
case "$f" in
*.sources) awk -v n="$n" -v out="$2" 'BEGIN { RS=""; FS="\n" }
tolower($0) ~ /(^|\n)types:/ { if (++i != n) next
for (j = 1; j <= NF; j++) {
if (tolower($j) ~ /^signed-by:/) { v = $j; sub(/^[^:]*:[ \t]*/, "", v); on = 1
if (v ~ /^\//) { gsub(/[ \t,]+/, ",", v); sub(/,$/, "", v); print v; exit } }
else if (on && $j ~ /^[ \t]/) { v = $j; sub(/^[ \t]+/, "", v); if (v == ".") v = "" }
else { on = 0; continue }
if (v ~ /BEGIN PGP/) pgp = 1
if (pgp) print v > out }
if (pgp) print out }' "$f" 2>/dev/null ;;
*) sed -n "${n}p" "$f" 2>/dev/null | grep -o 'signed-by=[^] ]*' | cut -d= -f2 ;;
esac
}
"#;

/// Script che scarica gli elenchi dei file e dei sorgenti. Prima i normali elenchi dei pacchetti,
/// poi quelli grandi da un elenco di repository provvisorio: gli elenchi dei file solo dalla
/// release, non da -updates, -security e -backports. Quelli ripetono la release e in più hanno
/// i sorgenti di ogni kernel uscito: per Ubuntu 22.04 sono 690 MB su 760 che non servono.
/// Se i repository non si leggono così, si scarica tutto come prima.
fn apt_lists_script(arch: &str, targets: &str) -> String {
    format!(
        "{KEY_FUNCTION}apt-get update -o APT::Get::List-Cleanup=0 || true\n\
         d=$(mktemp -d) || exit 1; l=\"$d/elenchi.list\"; : > \"$l\"; chmod 755 \"$d\"; i=0; umask 022\n\
         apt-get indextargets --format '$(REPO_URI)|$(RELEASE)|$(COMPONENT)|$(SIGNED_BY)|$(ARCHITECTURE)|$(SOURCESENTRY)' 'Created-By: Packages' 2>/dev/null | \
         while IFS='|' read -r u r c s a e; do\n\
         [ \"$a\" = {arch} ] || continue\n\
         case \"$u|$r|$c|$s\" in *' '*|*'$(REPO'*|*'$(REL'*|*'$(COMP'*|*'||'*'|'*) continue;; esac\n\
         case \"$s\" in ''|*'$('*) i=$((i + 1)); s=$(chiave \"$e\" \"$d/chiave-$i.asc\");; esac\n\
         case \"$s\" in ''|*' '*) k='';; *) k=\" signed-by=$s\";; esac\n\
         case \"$r\" in *-updates|*-security|*-backports|*-proposed) t=CI-Sources;; *) t=CI-Contents,CI-Contents-all,CI-Contents-legacy,CI-Sources;; esac\n\
         echo \"deb [arch={arch} target=$t$k] $u $r $c\" >> \"$l\"\n\
         done\n\
         if [ -s \"$l\" ]; then apt-get update -o Dir::Etc::SourceList=\"$l\" -o Dir::Etc::SourceParts=/dev/null -o APT::Get::List-Cleanup=0 {targets}; \
         else apt-get update {targets}; fi\n\
         e=$?; rm -rf \"$d\"; exit $e"
    )
}

/// Riga dei Contents di Debian/Ubuntu: «percorso    sezione/pacchetto,sezione/altro».
fn parse_contents_line(line: &str) -> Option<(&str, Vec<&str>)> {
    let line = line.trim_end();
    let split = line.rfind([' ', '\t'])?;
    let (path, pkgs) = (line[..split].trim_end(), &line[split + 1..]);
    let pkgs = pkgs
        .split(',')
        .map(|p| p.rsplit('/').next().unwrap_or(p))
        .filter(|p| !p.is_empty())
        .collect();
    Some((path, pkgs))
}

/// Scarto veloce, prima di leggere la riga per intero: cartelle in cui [`classify`] non trova
/// mai niente.
fn maybe_useful(line: &[u8]) -> bool {
    let l = line.strip_prefix(b"/").unwrap_or(line);
    if let Some(r) = l.strip_prefix(b"usr/share/") {
        return r.starts_with(b"icons/hicolor/") || r.starts_with(b"pkgconfig/") || crate::glibdata::contains(r, b"/cmake/")
            || crate::glibdata::contains(r, b".typelib") || r.starts_with(b"cmake") || r.starts_with(b"glib-2.0/schemas/");
    }
    !(l.starts_with(b"usr/src/") || l.starts_with(b"lib/modules/") || l.starts_with(b"usr/lib/modules/") || l.starts_with(b"boot/")
        || l.starts_with(b"lib/firmware/") || l.starts_with(b"usr/lib/firmware/") || l.starts_with(b"usr/lib/debug/"))
}

/// Crea (o ricrea) l'indice. Ritorna il numero di voci.
pub fn build(pm: Pm) -> std::io::Result<usize> {
    let out_path = index_path(pm);
    if let Some(d) = out_path.parent() {
        std::fs::create_dir_all(d)?;
    }
    // Nome unico: due contenitori insieme (la cartella è condivisa, e dentro i numeri dei
    // processi si ripetono) scriverebbero nello stesso file.
    let unique = std::fs::read_to_string("/proc/sys/kernel/random/uuid").unwrap_or_default();
    let tmp = out_path.with_extension(format!("{}.tmp", unique.trim()));
    let mut out = BufWriter::new(std::fs::File::create(&tmp)?);
    let mut n = 0usize;
    // Un elenco letto a metà (disco pieno, file rovinato) darebbe un indice con dei buchi.
    let mut complete = true;
    let mut emit =
        |key: String, pkg: &str, out: &mut BufWriter<std::fs::File>| -> std::io::Result<()> {
            n += 1;
            writeln!(out, "{key}\t{pkg}")
        };
    match pm {
        Pm::Apt => {
            for src in apt_sources() {
                // apt-helper sa decomprimere ogni formato usato da apt (lz4, gz, xz…).
                let mut child = Command::new("/usr/lib/apt/apt-helper")
                    .arg("cat-file")
                    .arg(&src)
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()?;
                // Milioni di righe (oltre metà sono sorgenti del kernel e documentazione): si
                // riusa lo stesso spazio e si scartano subito quelle che non servono.
                let mut reader = BufReader::with_capacity(1 << 20, child.stdout.take().expect("stdout"));
                let mut buf: Vec<u8> = Vec::with_capacity(512);
                loop {
                    buf.clear();
                    if reader.read_until(b'\n', &mut buf)? == 0 {
                        break;
                    }
                    if !maybe_useful(&buf) {
                        continue;
                    }
                    let Ok(line) = std::str::from_utf8(&buf) else { continue };
                    if let Some((path, pkgs)) = parse_contents_line(line)
                        && let Some(k) = classify(path)
                    {
                        for p in pkgs {
                            emit(k.clone(), p, &mut out)?;
                        }
                    }
                }
                complete &= child.wait().is_ok_and(|s| s.success());
            }
        }
        Pm::Pacman => {
            // «pacman -Fl» elenca «pacchetto percorso» per tutti i pacchetti dei repository.
            let mut child = Command::new("pacman")
                .arg("-Fl")
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()?;
            let reader = BufReader::new(child.stdout.take().expect("stdout"));
            for line in reader.lines().map_while(Result::ok) {
                if let Some((pkg, path)) = line.split_once(' ')
                    && let Some(k) = classify(path)
                {
                    emit(k, pkg, &mut out)?;
                }
            }
            complete &= child.wait().is_ok_and(|s| s.success());
        }
        Pm::Dnf | Pm::Zypper => {}
    }
    out.flush()?;
    drop(out);
    if !complete {
        // Quello di prima è meglio; se non c'è, uno con dei buchi è meglio di niente. Senza firma
        // si rifà al prossimo lavoro.
        if out_path.exists() {
            let _ = std::fs::remove_file(&tmp);
        } else {
            std::fs::rename(&tmp, &out_path)?;
        }
        return Err(std::io::Error::other("un elenco dei pacchetti non si legge per intero, riprovo al prossimo lavoro"));
    }
    std::fs::rename(&tmp, &out_path)?;
    save_signature(&out_path, &sources(pm));
    remove_outdated(&out_path, pm);
    Ok(n)
}

/// Toglie gli indici delle versioni precedenti dell'app e quelli lasciati a metà (circa 24 MB
/// l'uno). Un file provvisorio recente può essere di un altro contenitore al lavoro, e resta.
fn remove_outdated(current: &Path, pm: Pm) {
    let (Some(dir), Some(stem)) = (current.parent(), current.file_stem().and_then(|s| s.to_str())) else { return };
    let prefix = format!("indice-{}-", pm.label());
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let unfinished = name.ends_with(".tmp");
        let old = mtime(&e.path()).and_then(|t| t.elapsed().ok()).is_some_and(|d| d.as_secs() > 86_400);
        if name.starts_with(&prefix) && (if unfinished { old } else { !name.starts_with(&format!("{stem}.")) }) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Pacchetto che contiene proprio questo file, letto dagli elenchi completi della distro
/// (l'indice tiene solo i tipi di file più richiesti). Solo apt.
pub fn owner_of_file(path: &str) -> Option<String> {
    owners_of_files(&[path.to_string()]).remove(path)
}

/// Come [`owner_of_file`] per più file, con una sola lettura degli elenchi della distro (sono
/// grandi: ogni lettura dura alcuni secondi). Ritorna file → pacchetto.
pub fn owners_of_files(paths: &[String]) -> HashMap<String, String> {
    let mut found: HashMap<String, String> = HashMap::new();
    let want: HashMap<&[u8], &String> = paths.iter().map(|p| (p.trim_start_matches('/').as_bytes(), p)).collect();
    for src in apt_sources() {
        if found.len() == want.len() {
            break;
        }
        let Ok(mut child) = Command::new("/usr/lib/apt/apt-helper")
            .arg("cat-file")
            .arg(&src)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        else {
            continue;
        };
        if let Some(out) = child.stdout.take() {
            let mut reader = BufReader::with_capacity(1 << 20, out);
            let mut line: Vec<u8> = Vec::new();
            while found.len() < want.len() {
                line.clear();
                if !reader.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
                    break;
                }
                let Some(end) = line.iter().position(|c| *c == b' ' || *c == b'\t') else { continue };
                if let Some(p) = want.get(&line[..end])
                    && let Some(pkg) = String::from_utf8_lossy(&line[end..])
                        .trim()
                        .split(',')
                        .next()
                        .and_then(|p| p.rsplit('/').next())
                {
                    found.entry((*p).clone()).or_insert_with(|| pkg.to_string());
                }
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    }
    found
}

/// Intestazioni messe dalla distro in una sottocartella di /usr/include (es. «pbseq/»):
/// per `alignment/bwt/BWT.hpp` restituisce le coppie (sottocartella, pacchetto) in cui il file
/// esiste come `/usr/include/<sottocartella>/alignment/bwt/BWT.hpp`. Una sola lettura dell'indice.
pub fn header_subdirs(pm: Pm, header: &str) -> Vec<(String, String)> {
    let Ok(f) = std::fs::File::open(index_path(pm)) else {
        return Vec::new();
    };
    header_subdirs_in(BufReader::new(f), header)
}

/// Moduli pkg-config che la distro chiama con la versione nel nome: per «lua» dà «lua5.4»,
/// «lua-5.3»… con il loro pacchetto, dalla versione più alta.
pub fn versioned_modules(pm: Pm, name: &str) -> Vec<(String, String)> {
    let Ok(f) = std::fs::File::open(index_path(pm)) else {
        return Vec::new();
    };
    versioned_modules_in(BufReader::new(f), name)
}

fn versioned_modules_in(r: impl BufRead, name: &str) -> Vec<(String, String)> {
    let start = format!("pc:{name}");
    let mut out: Vec<(Vec<u32>, String, String)> = Vec::new();
    for line in r.lines().map_while(Result::ok) {
        let Some((k, p)) = line.split_once('\t') else { continue };
        let Some(rest) = k.strip_prefix(&start) else { continue };
        let ver = rest.strip_prefix('-').unwrap_or(rest);
        // Con il punto: «lua5.4» sì, «lua54» o «gtk4» no (altra libreria, non altra versione).
        let nums: Option<Vec<u32>> = ver.split('.').map(|x| x.parse().ok()).collect();
        if let Some(n) = nums.filter(|n| n.len() == 2) {
            out.push((n, format!("{name}{rest}"), p.to_string()));
        }
    }
    out.sort_by(|a, b| b.0.cmp(&a.0));
    out.into_iter().map(|(_, m, p)| (m, p)).collect()
}

fn header_subdirs_in(r: impl BufRead, header: &str) -> Vec<(String, String)> {
    let tail = format!("/{}", header.trim_start_matches('/'));
    let mut out: Vec<(String, String)> = Vec::new();
    for line in r.lines().map_while(Result::ok) {
        if let Some((k, p)) = line.split_once('\t')
            && let Some(rest) = k.strip_prefix("h:")
            && let Some(prefix) = rest.strip_suffix(tail.as_str())
            && !prefix.is_empty()
            && !out.iter().any(|(a, b)| a == prefix && b == p)
        {
            out.push((prefix.to_string(), p.to_string()));
        }
    }
    // Prima i pacchetti di sviluppo, poi le sottocartelle più corte.
    out.sort_by_key(|(d, p)| (!p.ends_with("-dev") && !p.ends_with("-devel"), d.len()));
    out.truncate(4);
    out
}

/// Pacchetti per ciascuna chiave, con una sola lettura dell'indice.
pub fn lookup(pm: Pm, keys: &[String]) -> HashMap<String, Vec<String>> {
    let mut found: HashMap<String, Vec<String>> = HashMap::new();
    if keys.is_empty() {
        return found;
    }
    let Ok(f) = std::fs::File::open(index_path(pm)) else {
        return found;
    };
    let wanted: std::collections::HashSet<&str> = keys.iter().map(String::as_str).collect();
    for line in BufReader::new(f).lines().map_while(Result::ok) {
        if let Some((k, p)) = line.split_once('\t')
            && wanted.contains(k)
        {
            let v = found.entry(k.to_string()).or_default();
            if !v.iter().any(|x| x == p) {
                v.push(p.to_string());
            }
        }
    }
    // Un'intestazione detta senza la sua cartella («pam_modules.h» è security/pam_modules.h):
    // vale quella meno profonda.
    let bare: Vec<(&String, String)> = keys
        .iter()
        .filter(|k| !found.contains_key(*k))
        .filter_map(|k| Some((k, format!("/{}", k.strip_prefix("h:").filter(|n| !n.contains('/'))?))))
        .collect();
    if !bare.is_empty()
        && let Ok(f) = std::fs::File::open(index_path(pm))
    {
        let mut best: HashMap<&String, (usize, Vec<String>)> = HashMap::new();
        for line in BufReader::new(f).lines().map_while(Result::ok).filter(|l| l.starts_with("h:")) {
            let Some((k, p)) = line.split_once('\t') else { continue };
            for (key, _) in bare.iter().filter(|(_, tail)| k.ends_with(tail.as_str())) {
                let depth = k.matches('/').count();
                let e = best.entry(key).or_insert((depth, vec![]));
                if depth < e.0 {
                    *e = (depth, vec![]);
                }
                if depth == e.0 && !e.1.iter().any(|x| x == p) {
                    e.1.push(p.to_string());
                }
            }
        }
        // In troppi pacchetti («config.h»): il nome da solo non dice niente.
        found.extend(best.into_iter().filter(|(_, (_, v))| v.len() <= 3).map(|(k, (_, v))| (k.clone(), v)));
    }
    // Preferisci i pacchetti di sviluppo e quelli dal nome più corto; niente varianti
    // per altre architetture o per la compilazione incrociata.
    for v in found.values_mut() {
        v.retain(|p| {
            !(p.starts_with("lib32")
                || p.starts_with("libx32")
                || p.contains("mingw")
                || p.contains("-cross"))
        });
        v.sort_by_key(|p| (!(p.ends_with("-dev") || p.ends_with("-devel")), p.len()));
        v.truncate(6);
    }
    found
}

#[cfg(test)]
mod tests_indici_vecchi {
    use super::*;

    #[test]
    fn restano_quelli_in_uso() {
        let d = std::env::temp_dir().join(format!("ci-indici-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let pm = Pm::Apt.label();
        let names = [format!("indice-{pm}-6.tsv"), format!("indice-{pm}-6.firma"), format!("indice-{pm}-6.nuovo.tmp"), "fonti-apt-2.tsv".into()];
        let gone = [format!("indice-{pm}-5.tsv"), format!("indice-{pm}-5.firma"), format!("indice-{pm}-6.vecchio.tmp")];
        for n in names.iter().chain(&gone) {
            std::fs::write(d.join(n), "x").unwrap();
        }
        let old = SystemTime::now() - std::time::Duration::from_secs(3 * 86_400);
        std::fs::File::options().append(true).open(d.join(&gone[2])).unwrap().set_modified(old).unwrap();
        remove_outdated(&d.join(&names[0]), Pm::Apt);
        assert!(names.iter().all(|n| d.join(n).exists()));
        assert!(!gone.iter().any(|n| d.join(n).exists()));
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moduli_con_la_versione_nel_nome() {
        let idx = "pc:lua5.1\tliblua5.1-0-dev\npc:lua5.4\tliblua5.4-dev\npc:lua54\tx\npc:luajit\ty\nh:lua.h\tz\n";
        assert_eq!(
            versioned_modules_in(std::io::Cursor::new(idx), "lua"),
            [("lua5.4".to_string(), "liblua5.4-dev".to_string()), ("lua5.1".to_string(), "liblua5.1-0-dev".to_string())]
        );
    }

    #[test]
    fn scarto_veloce_coerente() {
        for p in [
            "usr/share/pkgconfig/x.pc", "usr/share/cmake/Foo/FooConfig.cmake", "usr/share/foo/cmake/foo-config.cmake",
            "usr/share/ECM/cmake/ECMConfig.cmake", "usr/share/icons/hicolor/scalable/actions/a-b-symbolic.svg",
            "usr/bin/x", "usr/include/a.h", "usr/lib/x86_64-linux-gnu/libz.so", "usr/lib/python3/dist-packages/yaml/__init__.py",
        ] {
            assert!(classify(p).is_some() && maybe_useful(p.as_bytes()), "{p}");
        }
        assert!(!maybe_useful(b"usr/src/linux-headers-5.15/include/a.h  devel/linux-headers"));
    }

    /// Misura del tempo (uso manuale, su un sistema con gli elenchi dei file di apt).
    #[test]
    #[ignore]
    fn misura_indice() {
        let t = std::time::Instant::now();
        let n = build(Pm::Apt).unwrap();
        println!("{n} voci in {:.1} s", t.elapsed().as_secs_f32());
    }

    #[test]
    fn intestazioni_in_sottocartelle() {
        let idx = "h:pbseq/alignment/bwt/BWT.hpp\tlibblasr-dev\nh:alignment/bwt/BWT.hpp.orig\tx\nh:bwt/BWT.hpp\taltro\n";
        let r = header_subdirs_in(std::io::Cursor::new(idx), "alignment/bwt/BWT.hpp");
        assert_eq!(r, vec![("pbseq".to_string(), "libblasr-dev".to_string())]);
        assert!(header_subdirs_in(std::io::Cursor::new(idx), "BWT.hpp").iter().all(|(d, _)| !d.is_empty()));
    }

    #[test]
    fn classify_paths() {
        let c = |p: &str| classify(p);
        assert_eq!(
            c("usr/lib/x86_64-linux-gnu/pkgconfig/libzip.pc").as_deref(),
            Some("pc:libzip")
        );
        assert_eq!(c("usr/share/pkgconfig/lv2.pc").as_deref(), Some("pc:lv2"));
        assert_eq!(
            c("usr/lib/x86_64-linux-gnu/cmake/Qt6Core/Qt6CoreConfig.cmake").as_deref(),
            Some("cmake:qt6core")
        );
        assert_eq!(
            c("usr/lib/cmake/fmt/fmt-config.cmake").as_deref(),
            Some("cmake:fmt")
        );
        assert_eq!(
            c("usr/include/x86_64-linux-gnu/openssl/opensslconf.h").as_deref(),
            Some("h:openssl/opensslconf.h")
        );
        assert_eq!(
            c("usr/include/poppler/glib/poppler.h").as_deref(),
            Some("h:poppler/glib/poppler.h")
        );
        assert_eq!(
            c("usr/lib/x86_64-linux-gnu/libsndfile.so").as_deref(),
            Some("lib:sndfile")
        );
        assert_eq!(c("usr/lib/x86_64-linux-gnu/libsndfile.so.1"), None);
        assert_eq!(c("usr/bin/gtkdocize").as_deref(), Some("prog:gtkdocize"));
        assert_eq!(c("usr/share/doc/foo/README"), None);
    }

    #[test]
    fn scarto_veloce_non_perde_voci() {
        for p in [
            "usr/share/glib-2.0/schemas/org.mate.interface.gschema.xml",
            "usr/share/icons/hicolor/scalable/actions/xsi-go-next-symbolic.svg",
            "usr/share/pkgconfig/iso-codes.pc",
            "usr/share/ECM/cmake/ECMConfig.cmake",
            "usr/lib/python3/dist-packages/gi/__init__.py",
            "usr/lib/x86_64-linux-gnu/girepository-1.0/Gtk-3.0.typelib",
            "usr/bin/gtkdocize",
        ] {
            assert!(classify(p).is_some() && maybe_useful(p.as_bytes()), "{p}");
        }
    }

    #[test]
    fn contents_lines() {
        let (p, pk) = parse_contents_line(
            "usr/lib/x86_64-linux-gnu/pkgconfig/portaudiocpp.pc       libdevel/portaudio19-dev",
        )
        .unwrap();
        assert_eq!(p, "usr/lib/x86_64-linux-gnu/pkgconfig/portaudiocpp.pc");
        assert_eq!(pk, ["portaudio19-dev"]);
        let (_, pk) = parse_contents_line("usr/bin/x    utils/a,universe/utils/b").unwrap();
        assert_eq!(pk, ["a", "b"]);
    }
}

#[cfg(test)]
mod real {
    use super::*;

    /// Prova sugli elenchi veri del sistema: `cargo test -- --ignored index_real`.
    #[test]
    #[ignore]
    fn index_real() {
        let t = std::time::Instant::now();
        let n = build(Pm::Apt).unwrap();
        let size = std::fs::metadata(index_path(Pm::Apt)).unwrap().len();
        eprintln!(
            "voci {n}, {} MB, {:.1} s",
            size / 1_000_000,
            t.elapsed().as_secs_f32()
        );
        let keys: Vec<String> = [
            "pc:portaudiocpp",
            "pc:gtksourceview-4",
            "pc:libqpdf",
            "h:boost/version.hpp",
            "cmake:qt6core",
            "lib:sndfile",
            "prog:gtkdocize",
            "pc:lv2",
            "h:curses.h",
            "pc:lua5.4",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let t = std::time::Instant::now();
        let r = lookup(Pm::Apt, &keys);
        eprintln!("ricerca {:.2} s", t.elapsed().as_secs_f32());
        for k in &keys {
            eprintln!("{k} → {:?}", r.get(k));
        }
    }

    #[test]
    fn chiave_di_ogni_repository() {
        let d = std::env::temp_dir().join(format!("ci-chiavi-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let (src, list, asc) = (d.join("a.sources"), d.join("b.list"), d.join("k.asc"));
        let text = "# nota\n\nTypes: deb\nURIs: https://a\nSigned-By: /usr/share/keyrings/a.gpg\n\nTypes: deb\nSigned-By:\n -----BEGIN PGP PUBLIC KEY BLOCK-----\n .\n mQIN\n -----END PGP PUBLIC KEY BLOCK-----\nSuites: noble\n\nTypes: deb\nURIs: https://c\n";
        std::fs::write(&src, text).unwrap();
        std::fs::write(&list, "# x\ndeb [arch=amd64 signed-by=/k/b.gpg] https://b stable main\n").unwrap();
        let key = |at: String| {
            let o = Command::new("sh").args(["-c", &format!("{KEY_FUNCTION}chiave \"$1\" \"$2\""), "sh", &at]).arg(&asc).output().unwrap();
            String::from_utf8_lossy(&o.stdout).trim().to_string()
        };
        assert_eq!(key(format!("{}:1", src.display())), "/usr/share/keyrings/a.gpg");
        assert_eq!(key(format!("{}:2", src.display())), asc.display().to_string());
        assert_eq!(std::fs::read_to_string(&asc).unwrap(), "-----BEGIN PGP PUBLIC KEY BLOCK-----\n\nmQIN\n-----END PGP PUBLIC KEY BLOCK-----\n");
        assert_eq!(key(format!("{}:3", src.display())), "");
        assert_eq!(key(format!("{}:2", list.display())), "/k/b.gpg");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn contents_all_mancante() {
        let d = std::env::temp_dir().join(format!("ci-ca-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let w = |n: &str, t: &str| std::fs::write(d.join(n), t).unwrap();
        w("deb.debian.org_debian_dists_bookworm_InRelease", " abc 123 main/Contents-all.gz\n abc 1 main/Contents-amd64.gz\n");
        w("deb.debian.org_debian_dists_bookworm_main_Contents-amd64.lz4", "");
        assert!(missing_contents_all(&d));
        w("deb.debian.org_debian_dists_bookworm_main_Contents-all.lz4", "");
        assert!(!missing_contents_all(&d));
        // Ubuntu: niente Contents-all nell'InRelease.
        w("archive.ubuntu.com_ubuntu_dists_noble_InRelease", " abc 1 Contents-amd64.gz\n");
        assert!(!missing_contents_all(&d));
        let _ = std::fs::remove_dir_all(&d);
    }
}

