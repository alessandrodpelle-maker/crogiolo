//! Aggiornamento di Crogiolo stesso.
//!
//! Una volta al giorno, all'avvio, si legge dalla pagina delle versioni su GitHub un piccolo file
//! con la versione, le novità e l'impronta di ogni pacchetto. Vale solo se è firmato con la chiave
//! di chi pubblica l'app: la parte pubblica è in [`KEYS`], quella privata non sta né qui né su
//! GitHub. Chi riuscisse a cambiare i file sul sito non può quindi far installare niente; al
//! massimo rimette un file vecchio, che si scarta perché non è più recente.
//!
//! Con un clic si scarica il pacchetto del formato installato (.deb, .rpm o AppImage), si
//! controlla l'impronta, si installa e l'app si riapre. Mai durante un lavoro. Non si invia
//! nessun dato: sono normali download da GitHub, con curl o wget.

use std::cell::RefCell;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gtk::prelude::*;
use gtk::glib;

use crate::i18n::{tr, tr_line};
use crate::pkgmgr::Pm;
use crate::runner::{Ctx, Job, Msg, Step};
use crate::{App, PAGE_INFO, ui};

/// Chiavi pubbliche (minisign) di chi pubblica l'app. Si crea con packaging/firma-aggiornamento.sh.
/// Per cambiare chiave: una versione firmata con la vecchia che contiene anche la nuova.
const KEYS: &[&str] = &["RWTGm9ynnxbleevbC+yiAT3VcxmssTyw3TD4VD1EHGxfOhVSPNdozFeW"];

/// Solo per le prove, e solo compilando con queste variabili: chiave e sito finti.
const TEST_KEY: Option<&str> = option_env!("CROGIOLO_PROVA_CHIAVE");
const TEST_SITE: Option<&str> = option_env!("CROGIOLO_PROVA_SITO");

pub const CREATE_FLAG: &str = "--crea-aggiornamento";
pub const VERIFY_FLAG: &str = "--verifica-aggiornamento";
pub const VERSION_FLAG: &str = "--version";

const MANIFEST: &str = "crogiolo-aggiornamento.toml";
const SIGNATURE: &str = "crogiolo-aggiornamento.toml.minisig";
const CURRENT: &str = env!("CARGO_PKG_VERSION");
const AUTO: &str = "controlla_versioni_app";
const LAST_CHECK: &str = "ultimo_controllo_app";
/// Meno di un giorno: chi apre l'app ogni mattina un po' prima non salta il controllo.
const EVERY_SECS: i64 = 20 * 3600;
const MAX_MANIFEST: u64 = 200_000;

// ---------------------------------------------------------------------------------------------
// Il file firmato

#[derive(Clone, Debug, PartialEq, Eq)]
struct Package {
    /// «deb», «rpm» o «appimage».
    kind: String,
    arch: String,
    name: String,
    size: u64,
    sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    version: String,
    news_it: Vec<String>,
    news_en: Vec<String>,
    packages: Vec<Package>,
}

fn keys() -> Vec<&'static str> {
    KEYS.iter().copied().chain(TEST_KEY).collect()
}

/// Senza una chiave non si può controllare niente: la funzione resta spenta.
pub fn enabled() -> bool {
    !keys().is_empty()
}

fn signed(text: &[u8], signature: &str, keys: &[&str]) -> bool {
    let Ok(s) = minisign_verify::Signature::decode(signature) else { return false };
    keys.iter().filter_map(|k| minisign_verify::PublicKey::from_base64(k).ok()).any(|k| k.verify(text, &s, false).is_ok())
}

/// Un nome di file e basta: finisce in un indirizzo e in un percorso.
fn safe_name(n: &str) -> bool {
    !n.is_empty() && n.len() < 120 && !n.starts_with(['.', '-']) && n.bytes().all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
}

fn parse(text: &str) -> Option<Release> {
    let t: toml::Table = text.parse().ok()?;
    let version = t.get("versione")?.as_str()?.to_string();
    if !version.bytes().all(|b| b.is_ascii_digit() || b == b'.') || crate::updates::version_key(&version).is_empty() {
        return None;
    }
    let news = |lang: &str| -> Vec<String> {
        let list = t.get("novita").and_then(|n| n.get(lang)).and_then(|v| v.as_array());
        list.into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect()
    };
    let packages = t.get("file")?.as_array()?.iter().map(|f| {
        let s = |k: &str| f.get(k).and_then(|v| v.as_str()).map(String::from);
        let p = Package {
            kind: s("tipo")?,
            arch: s("architettura")?,
            name: s("nome")?,
            size: f.get("dimensione")?.as_integer()?.try_into().ok()?,
            sha256: s("sha256")?,
        };
        (safe_name(&p.name) && p.sha256.len() == 64 && p.sha256.bytes().all(|b| b.is_ascii_hexdigit())).then_some(p)
    });
    Some(Release { version, news_it: news("it"), news_en: news("en"), packages: packages.collect::<Option<_>>()? })
}

/// Il contenuto, solo se la firma è giusta.
fn open_signed(text: &[u8], signature: &str, keys: &[&str]) -> Option<Release> {
    signed(text, signature, keys).then(|| std::str::from_utf8(text).ok().and_then(parse)).flatten()
}

impl Release {
    fn newer(&self) -> bool {
        crate::updates::newer(&self.version, CURRENT)
    }

    fn news(&self) -> &[String] {
        if crate::i18n::english() && !self.news_en.is_empty() { &self.news_en } else { &self.news_it }
    }

    fn package(&self, kind: &Kind) -> Option<&Package> {
        let k = match kind {
            Kind::Deb => "deb",
            Kind::Rpm => "rpm",
            Kind::AppImage(_) => "appimage",
            Kind::Other => return None,
        };
        self.packages.iter().find(|p| p.kind == k && p.arch == std::env::consts::ARCH)
    }
}

// ---------------------------------------------------------------------------------------------
// Come è installata l'app

#[derive(Clone, Debug, PartialEq, Eq)]
enum Kind {
    Deb,
    Rpm,
    AppImage(PathBuf),
    /// Compilata a mano: si apre la pagina delle versioni.
    Other,
}

/// Il file dell'AppImage, se è da lì che gira questo programma. La variabile da sola non basta: la
/// lascia in eredità anche un'altra AppImage (per esempio un terminale) da cui si avvia l'app.
fn own_appimage(exe: &Path, file: Option<PathBuf>, appdir: Option<PathBuf>) -> Option<PathBuf> {
    let dir = appdir?;
    let dir = dir.canonicalize().unwrap_or(dir);
    let file = file.filter(|_| exe.starts_with(&dir))?;
    Some(file.canonicalize().unwrap_or(file))
}

/// Si guarda una volta sola, prima di aggiornare: dopo, il programma in esecuzione non è più quello
/// sul disco.
fn installed_as() -> &'static (Kind, PathBuf) {
    static K: OnceLock<(Kind, PathBuf)> = OnceLock::new();
    K.get_or_init(|| {
        let exe = std::env::current_exe().unwrap_or_default();
        let var = |n: &str| std::env::var_os(n).map(PathBuf::from);
        if let Some(f) = own_appimage(&exe, var("APPIMAGE"), var("APPDIR")) {
            return (Kind::AppImage(f.clone()), f);
        }
        let path = exe.display().to_string();
        let kind = if crate::runner::capture("dpkg-query", &["-S", &path]).is_some_and(|t| t.starts_with("crogiolo:")) {
            Kind::Deb
        } else if crate::runner::capture("rpm", &["-qf", "--qf", "%{NAME}", &path]).is_some_and(|t| t.trim() == "crogiolo") {
            Kind::Rpm
        } else {
            Kind::Other
        };
        (kind, exe)
    })
}

/// Da quale pacchetto viene l'app, per la pagina «Informazioni» e per i log.
pub fn installed_label() -> &'static str {
    match installed_as().0 {
        Kind::Deb => "installato con il pacchetto .deb",
        Kind::Rpm => "installato con il pacchetto .rpm",
        Kind::AppImage(_) => "AppImage",
        Kind::Other => "compilato dal sorgente",
    }
}

// ---------------------------------------------------------------------------------------------
// Rete

fn site() -> String {
    TEST_SITE.map_or_else(|| format!("https://github.com/{}/releases/latest/download", crate::report::REPO), String::from)
}

fn releases_page() -> String {
    format!("https://github.com/{}/releases", crate::report::REPO)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NetError {
    /// Il sito risponde ma il file non c'è: nessuna versione pubblicata.
    Missing,
    Offline,
    NoTool,
    Full,
    Cancelled,
}

impl NetError {
    fn text(self) -> &'static str {
        match self {
            NetError::Missing => "Non trovo nessuna versione pubblicata su GitHub.",
            NetError::Offline => "Non riesco a collegarmi a GitHub: riprova più tardi.",
            NetError::NoTool => "Per scaricare serve il programma curl o wget: installane uno e riprova.",
            NetError::Full => "Non riesco a salvare il file: controlla lo spazio sul disco.",
            NetError::Cancelled => "Aggiornamento annullato.",
        }
    }
}

/// Scarica `name` in `to`, mai più di `max` byte. `watch` riceve i byte arrivati finora.
fn fetch(name: &str, to: &Path, max: u64, cancel: &AtomicBool, watch: &dyn Fn(u64)) -> Result<(), NetError> {
    let url = format!("{}/{name}", site());
    let curl = crate::detect::which("curl").is_some();
    let mut c = Command::new(if curl { "curl" } else { "wget" });
    if curl {
        let proto = if TEST_SITE.is_some() { "=https,http" } else { "=https" };
        c.args(["-fsSL", "--proto", proto, "--proto-redir", proto, "--connect-timeout", "15", "--speed-limit", "200", "--speed-time", "40", "-o"]);
    } else {
        c.args(["-q", "-T", "30", "-t", "2", "-O"]);
    }
    let _ = std::fs::remove_file(to);
    let mut child = match c.arg(to).arg(&url).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
        Ok(c) => c,
        Err(_) => return Err(NetError::NoTool),
    };
    let size = || std::fs::metadata(to).map_or(0, |m| m.len());
    loop {
        match child.try_wait() {
            Ok(Some(st)) if st.success() => return if size() <= max { Ok(()) } else { Err(NetError::Offline) },
            Ok(Some(st)) => {
                return Err(match (curl, st.code()) {
                    (true, Some(22)) | (false, Some(8)) => NetError::Missing,
                    (true, Some(23)) | (false, Some(3)) => NetError::Full,
                    _ => NetError::Offline,
                });
            }
            Ok(None) => {}
            Err(_) => return Err(NetError::Offline),
        }
        let (now, stop) = (size(), cancel.load(Ordering::SeqCst));
        if stop || now > max {
            let _ = child.kill();
            let _ = child.wait();
            return Err(if stop { NetError::Cancelled } else { NetError::Offline });
        }
        watch(now);
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Cartella di passaggio, vuota e solo di questo utente.
fn temp_dir() -> Option<PathBuf> {
    let d = crate::config::dir().join("aggiornamento");
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).ok()?;
    std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700)).ok()?;
    Some(d)
}

/// L'ultima versione pubblicata. Il file firmato resta da parte: l'avviso ricompare agli avvii
/// successivi senza scaricare di nuovo.
fn check() -> Result<Release, &'static str> {
    let d = temp_dir().ok_or(NetError::Full.text())?;
    let go = AtomicBool::new(false);
    let get = |name: &str| fetch(name, &d.join(name), MAX_MANIFEST, &go, &|_| {}).map_err(NetError::text);
    let r = get(MANIFEST).and_then(|()| get(SIGNATURE)).and_then(|()| {
        let r = load(&d).ok_or("Il file delle versioni su GitHub non è firmato da chi pubblica Crogiolo: non lo uso.")?;
        crate::config::set_int(LAST_CHECK, now());
        for f in [MANIFEST, SIGNATURE] {
            let _ = std::fs::rename(d.join(f), crate::config::dir().join(f));
        }
        Ok(r)
    });
    let _ = std::fs::remove_dir_all(&d);
    r
}

fn load(d: &Path) -> Option<Release> {
    open_signed(&std::fs::read(d.join(MANIFEST)).ok()?, &std::fs::read_to_string(d.join(SIGNATURE)).ok()?, &keys())
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// È ora di controllare? Anche se l'orologio del PC è tornato indietro.
fn due(last: Option<i64>, now: i64) -> bool {
    last.is_none_or(|l| l > now || now - l >= EVERY_SECS)
}

pub fn auto_check() -> bool {
    crate::config::get_bool(AUTO, true)
}

pub fn set_auto_check(on: bool) {
    crate::config::set_bool(AUTO, on);
}

// ---------------------------------------------------------------------------------------------
// Installazione

fn sha256(f: &Path) -> Option<String> {
    let out = crate::runner::capture("sha256sum", &["--", &f.display().to_string()])?;
    // Con caratteri speciali nel percorso la riga comincia con «\».
    Some(out.trim_start_matches('\\').split_whitespace().next()?.to_lowercase())
}

fn genuine(f: &Path, p: &Package) -> bool {
    std::fs::metadata(f).is_ok_and(|m| m.len() == p.size) && sha256(f).is_some_and(|s| s == p.sha256.to_lowercase())
}

/// Da root: copia il pacchetto dove solo root scrive, ricontrolla l'impronta e installa la copia.
/// Così nessun altro programma può cambiarlo mentre si aspetta la password.
pub const INSTALL: &str = r#"set -e
d=$(mktemp -d /var/tmp/crogiolo.XXXXXX)
trap 'rm -rf -- "$d"' EXIT
chmod 755 "$d"
f="$d/$3"
cp -- "$1" "$f"
chmod 644 "$f"
[ "$(sha256sum < "$f" | cut -d' ' -f1)" = "$2" ] || { echo "SHA-256 non corretta: $3" >&2; exit 3; }
shift 3
"$@" "$f""#;

fn install_step(pm: Pm, file: &Path, p: &Package) -> Step {
    let mut cmd: Vec<String> = ["sh", "-c", INSTALL, "sh"].map(String::from).to_vec();
    cmd.extend([file.display().to_string(), p.sha256.to_lowercase(), p.name.clone()]);
    let mut install = pm.install_file_cmd("");
    install.pop();
    if pm == Pm::Apt {
        // Un altro programma sta installando qualcosa: si aspetta un po'.
        install.splice(1..1, ["-o".to_string(), "DPkg::Lock::Timeout=120".to_string()]);
    }
    cmd.extend(install);
    Step::root("Installazione della nuova versione di Crogiolo", cmd, None)
}

fn installed_version(kind: &Kind) -> Option<String> {
    let v = match kind {
        Kind::Deb => crate::runner::capture("dpkg-query", &["-W", "-f", "${Version}", "crogiolo"]),
        _ => crate::runner::capture("rpm", &["-q", "--qf", "%{VERSION}", "crogiolo"]),
    }?;
    Some(crate::updates::program_version(v.trim()).to_string())
}

/// Le variabili da cambiare (`None` = togliere) per i programmi fuori dall'AppImage da cui gira
/// l'app: devono trovare le loro librerie, non le sue. Vuoto se l'app non è un'AppImage.
pub fn outside_env() -> Vec<(String, Option<String>)> {
    let mut out = Vec::new();
    if !matches!(installed_as().0, Kind::AppImage(_)) {
        return out;
    }
    let dir = std::env::var("APPDIR").unwrap_or_default();
    for (k, v) in std::env::vars_os() {
        let (Ok(k), Some(v)) = (k.into_string(), v.to_str()) else { continue };
        if ["APPDIR", "APPIMAGE", "ARGV0", "OWD", "LD_PRELOAD", "LD_LIBRARY_PATH"].contains(&k.as_str()) {
            out.push((k, None));
        } else if !dir.is_empty() && v.contains(&dir) {
            let rest: Vec<&str> = v.split(':').filter(|p| !p.contains(&dir)).collect();
            out.push((k, (!rest.iter().all(|p| p.is_empty())).then(|| rest.join(":"))));
        }
    }
    out
}

/// Un comando fuori dall'AppImage da cui gira l'app: la nuova deve trovare le sue librerie.
fn outside(program: &Path) -> Command {
    let mut c = Command::new(program);
    for (k, v) in outside_env() {
        match v {
            Some(v) => c.env(k, v),
            None => c.env_remove(k),
        };
    }
    c
}

/// La nuova AppImage parte su questo PC? Dice la sua versione senza aprire finestre.
fn starts(file: &Path, version: &str) -> bool {
    let child = outside(file).arg(VERSION_FLAG).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn();
    let Ok(mut child) = child else { return false };
    let end = std::time::Instant::now() + Duration::from_secs(60);
    while child.try_wait().ok().flatten().is_none() {
        if std::time::Instant::now() > end {
            let _ = child.kill();
            let _ = child.wait();
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    child.wait_with_output().is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == format!("Crogiolo {version}"))
}

/// Al posto della vecchia, con lo stesso nome: lanciatori e AppImageLauncher continuano a trovarla.
/// Quella in esecuzione resta leggibile finché l'app non si chiude.
fn replace(old: &Path, new: &Path) -> std::io::Result<()> {
    let mode = std::fs::metadata(old).map_or(0o755, |m| m.permissions().mode() | 0o500);
    std::fs::set_permissions(new, std::fs::Permissions::from_mode(mode & 0o7777))?;
    std::fs::File::open(new)?.sync_all()?;
    std::fs::rename(new, old)
}

/// La cartella è gestita da AM o AppMan: accanto all'AppImage tengono il loro script.
fn managed_by_am(appimage: &Path) -> bool {
    appimage.with_file_name("AM-updater").is_file()
}

/// AM e AppMan ricordano in `version` l'indirizzo da cui hanno scaricato l'AppImage: se resta quello
/// vecchio mostrano la versione di prima, e al loro aggiornamento riscaricano la stessa. Si cambia
/// solo un indirizzo di questo repository.
fn tell_am(appimage: &Path, r: &Release, p: &Package) -> std::io::Result<()> {
    let base = format!("https://github.com/{}/releases/download/", crate::report::REPO);
    let file = appimage.with_file_name("version");
    if !managed_by_am(appimage) || !std::fs::read_to_string(&file).is_ok_and(|t| t.starts_with(&base)) {
        return Ok(());
    }
    std::fs::write(file, format!("{base}v{}/{}\n", r.version, p.name))
}

const NOT_WRITABLE: &str = "Non posso scrivere nella cartella dell'AppImage: spostala nella tua cartella home, oppure scarica la nuova versione da GitHub.";
const NOT_WRITABLE_AM: &str = "Non posso scrivere nella cartella in cui AM ha installato Crogiolo: aggiornalo dall'utente che l'ha installato, con il comando «am -u crogiolo».";
const BUSY: &str = "Puoi aggiornare quando i lavori in corso e in coda sono finiti.";
const NOT_GENUINE: &str = "Il file scaricato non è quello firmato da chi pubblica Crogiolo: l'ho cancellato e non ho cambiato niente.";

fn update(r: &Release, ctx: &Ctx) -> Result<(), String> {
    let kind = &installed_as().0;
    let p = r.package(kind).ok_or("Questa versione non ha un pacchetto per il tuo PC: scaricala dalla pagina di GitHub.")?;
    // L'AppImage si scarica accanto alla vecchia, per scambiarle in un colpo solo. In una cartella
    // nascosta, così AppImageLauncher non la prende per un programma nuovo.
    let dir = match kind {
        Kind::AppImage(f) => {
            let d = f.parent().unwrap_or(Path::new("/")).join(".crogiolo-aggiornamento");
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir(&d).map_err(|_| if managed_by_am(f) { NOT_WRITABLE_AM } else { NOT_WRITABLE })?;
            d
        }
        _ => temp_dir().ok_or(NetError::Full.text())?,
    };
    let done = update_in(&dir, kind, p, r, ctx);
    let _ = std::fs::remove_dir_all(&dir);
    done
}

fn update_in(dir: &Path, kind: &Kind, p: &Package, r: &Release, ctx: &Ctx) -> Result<(), String> {
    let file = dir.join(&p.name);
    ctx.line(format!("▶ Aggiornamento di Crogiolo: {CURRENT} → {}", r.version));
    let watch = |n: u64| ctx.send(Msg::SelfUpdate(Event::Progress(n as f64 / p.size.max(1) as f64)));
    fetch(&p.name, &file, p.size, &ctx.cancel, &watch).map_err(|e| e.text().to_string())?;
    if !genuine(&file, p) {
        return Err(NOT_GENUINE.into());
    }
    ctx.line("✔ File scaricato e firma controllata.");
    ctx.send(Msg::SelfUpdate(Event::Installing));
    if let Kind::AppImage(old) = kind {
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
        if !starts(&file, &r.version) {
            return Err("La nuova AppImage non parte su questo PC: ho tenuto quella che hai.".into());
        }
        if ctx.cancel.load(Ordering::SeqCst) {
            return Err(NetError::Cancelled.text().into());
        }
        replace(old, &file).map_err(|e| format!("Non riesco a sostituire l'AppImage: {e}"))?;
        // L'aggiornamento è riuscito comunque: al massimo AM riscarica la stessa versione.
        if let Err(e) = tell_am(old, r, p) {
            ctx.line(format!("Versione non registrata per AM/AppMan: {e}"));
        }
        return Ok(());
    }
    let (from, copy) = crate::longnames::for_root(&file);
    let ok = crate::runner::run_steps(&[install_step(crate::pkgmgr::current(), &from, p)], ctx);
    if let Some(d) = copy {
        crate::longnames::remove_outside(&d);
    }
    if !ok || installed_version(kind).as_deref() != Some(r.version.as_str()) {
        return Err("Nuova versione non installata: la password non è stata data, oppure il gestore dei pacchetti ha dato un errore (lo trovi in «Mostra dettagli», nella pagina «Compila»).".into());
    }
    Ok(())
}

/// La versione di prima, per chi si riapre dopo un aggiornamento.
const UPDATED: &str = "CROGIOLO_AGGIORNATO_DA";

static RESTART: AtomicBool = AtomicBool::new(false);

/// Alla chiusura dell'app: se si è aggiornata, al suo posto parte la nuova.
pub fn restart_if_updated() {
    use std::os::unix::process::CommandExt;
    if !RESTART.load(Ordering::SeqCst) {
        return;
    }
    // Il nome dell'app sul bus della sessione deve tornare libero, altrimenti la nuova crede che
    // ce ne sia già una aperta e si chiude.
    std::thread::sleep(Duration::from_millis(400));
    let e = outside(&installed_as().1).env(UPDATED, CURRENT).exec();
    eprintln!("Crogiolo: {e}");
}

// ---------------------------------------------------------------------------------------------
// Chi pubblica: preparazione e verifica dei file

fn arch_in(name: &str) -> Option<&'static str> {
    if name.contains("x86_64") || name.contains("amd64") {
        Some("x86_64")
    } else if name.contains("aarch64") || name.contains("arm64") {
        Some("aarch64")
    } else {
        None
    }
}

/// Scrive in `dir` il file da firmare, con i pacchetti che ci sono e le novità di questa versione.
fn create(dir: &Path, news: &[&str]) -> Result<Vec<String>, String> {
    let mut names: Vec<String> =
        std::fs::read_dir(dir).map_err(|e| e.to_string())?.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
    names.sort();
    let mut t = toml::Table::new();
    t.insert("versione".into(), CURRENT.into());
    let mut both = toml::Table::new();
    let english: Vec<toml::Value> = news.iter().map(|n| crate::i18n::english_line(n).into()).collect();
    if let Some(n) = news.iter().find(|n| crate::i18n::english_line(n) == **n) {
        return Err(format!("Novità senza traduzione inglese: {n}"));
    }
    both.insert("it".into(), news.iter().map(|n| toml::Value::from(*n)).collect::<Vec<_>>().into());
    both.insert("en".into(), english.into());
    t.insert("novita".into(), both.into());
    let mut files: Vec<toml::Value> = Vec::new();
    let mut seen: Vec<(&str, &str)> = Vec::new();
    for n in names {
        let kind = match n.rsplit_once('.').map(|(_, e)| e) {
            Some("deb") => "deb",
            Some("rpm") => "rpm",
            Some("AppImage") => "appimage",
            _ => continue,
        };
        let arch = arch_in(&n).ok_or(format!("{n}: nel nome manca l'architettura"))?;
        let has_version = n.contains(&format!("_{CURRENT}_")) || n.contains(&format!("-{CURRENT}-"));
        if kind != "appimage" && !has_version {
            return Err(format!("{n}: non è della versione {CURRENT}"));
        }
        // Aggiornandosi il file tiene il suo nome: con la versione dentro diventerebbe falso.
        if kind == "appimage" && n.contains(CURRENT) {
            return Err(format!("{n}: togli la versione dal nome (Crogiolo-{arch}.AppImage)"));
        }
        if !safe_name(&n) || seen.contains(&(kind, arch)) {
            return Err(format!("{n}: nome non valido o secondo file dello stesso tipo"));
        }
        seen.push((kind, arch));
        let f = dir.join(&n);
        let mut e = toml::Table::new();
        e.insert("tipo".into(), kind.into());
        e.insert("architettura".into(), arch.into());
        e.insert("nome".into(), n.clone().into());
        e.insert("dimensione".into(), (f.metadata().map_err(|e| e.to_string())?.len() as i64).into());
        e.insert("sha256".into(), sha256(&f).ok_or(format!("{n}: sha256sum non riuscito"))?.into());
        files.push(e.into());
    }
    for k in ["deb", "rpm", "appimage"] {
        if !seen.contains(&(k, std::env::consts::ARCH)) {
            return Err(format!("Manca il file {k}: chi ha quel formato non potrebbe aggiornarsi"));
        }
    }
    t.insert("file".into(), files.into());
    let text = t.to_string();
    let r = parse(&text).ok_or("il file creato non si rilegge")?;
    // Una firma di prima non vale più.
    let _ = std::fs::remove_file(dir.join(SIGNATURE));
    std::fs::write(dir.join(MANIFEST), &text).map_err(|e| e.to_string())?;
    Ok(r.packages.into_iter().map(|p| p.name).collect())
}

fn verify(dir: &Path) -> Result<Vec<String>, String> {
    if !enabled() {
        return Err("in questa copia di Crogiolo manca la chiave pubblica (KEYS in src/selfupdate.rs)".into());
    }
    let r = load(dir).ok_or("firma mancante o non valida per la chiave pubblica dentro Crogiolo")?;
    if r.version != CURRENT {
        return Err(format!("il file è della versione {}, non {CURRENT}", r.version));
    }
    match r.packages.iter().find(|p| !genuine(&dir.join(&p.name), p)) {
        Some(p) => Err(format!("{} non corrisponde al file firmato", p.name)),
        None => Ok(r.packages.into_iter().map(|p| p.name).collect()),
    }
}

/// `--version`, `--crea-aggiornamento CARTELLA` e `--verifica-aggiornamento CARTELLA`.
pub fn command(args: &[String], news: &[&str]) -> Option<glib::ExitCode> {
    let said = match args {
        [_, f] if f == VERSION_FLAG => {
            println!("Crogiolo {CURRENT}");
            return Some(glib::ExitCode::SUCCESS);
        }
        [_, f, dir] if f == CREATE_FLAG => create(Path::new(dir), news).map(|v| format!("✔ {MANIFEST}: {}", v.join(", "))),
        [_, f, dir] if f == VERIFY_FLAG => verify(Path::new(dir)).map(|v| format!("✔ Firma e file corretti: {}", v.join(", "))),
        _ => return None,
    };
    Some(match said {
        Ok(t) => {
            println!("{t}");
            glib::ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("✘ {e}");
            glib::ExitCode::FAILURE
        }
    })
}

// ---------------------------------------------------------------------------------------------
// Interfaccia

pub enum Event {
    /// Fine del controllo; `true` se l'ha chiesto chi usa l'app.
    Checked(bool, Result<Release, &'static str>),
    /// Parte scaricata, da 0 a 1.
    Progress(f64),
    Installing,
    Done(Result<(), String>),
}

#[derive(Clone, Debug, PartialEq)]
enum Phase {
    Idle,
    Checking,
    Downloading(f64),
    Installing,
    /// Installata, ma l'app resta aperta perché c'è altro in coda.
    Installed,
}

struct Status {
    phase: Phase,
    release: Option<Release>,
    /// Ultimo esito da mostrare in «Informazioni» (testo, errore).
    note: Option<(String, bool)>,
    /// Avviso chiuso con la X: torna al prossimo avvio.
    hidden: bool,
}

/// Avviso in alto, visibile da ogni pagina, e riquadro in «Informazioni».
#[derive(Clone)]
pub struct Widgets {
    pub bar: gtk::Box,
    bar_title: gtk::Label,
    bar_sub: gtk::Label,
    bar_progress: gtk::ProgressBar,
    bar_news: gtk::Button,
    bar_go: gtk::Button,
    bar_close: gtk::Button,
    pub card: gtk::Box,
    title: gtk::Label,
    sub: gtk::Label,
    news: gtk::Box,
    go: gtk::Button,
    status: Rc<RefCell<Status>>,
}

impl Widgets {
    pub fn new() -> Self {
        let bar = ui::hbox(12);
        ui::class(&bar, &["ci-update", "ci-page"]);
        let words = ui::vbox(1);
        words.set_valign(gtk::Align::Center);
        let bar_title = ui::line("", &["ci-bold"]);
        let bar_sub = ui::text("", &["ci-sub"]);
        let bar_progress = gtk::ProgressBar::new();
        ui::class(&bar_progress, &["ci-thin"]);
        words.pack_start(&bar_title, false, false, 0);
        words.pack_start(&bar_sub, false, false, 0);
        words.pack_start(&bar_progress, false, false, 3);
        let bar_news = ui::button("Novità", None);
        let bar_go = ui::button("Aggiorna", None);
        ui::class(&bar_go, &["ci-soft"]);
        let bar_close = gtk::Button::from_icon_name(Some("window-close-symbolic"), gtk::IconSize::Button);
        bar_close.set_relief(gtk::ReliefStyle::None);
        bar_close.set_valign(gtk::Align::Center);
        bar.pack_start(&ui::icon("software-update-available-symbolic", 22), false, false, 0);
        bar.pack_start(&words, true, true, 0);
        bar.pack_start(&bar_news, false, false, 0);
        bar.pack_start(&bar_go, false, false, 0);
        bar.pack_start(&bar_close, false, false, 0);
        bar.show_all();
        bar.set_no_show_all(true);
        bar.hide();

        let card = ui::vbox(6);
        card.pack_start(&ui::line(tr("Aggiornamenti di Crogiolo"), &["ci-title"]), false, false, 0);
        let inner = ui::card();
        let row = ui::hbox(12);
        ui::class(&row, &["ci-row"]);
        let words = ui::vbox(1);
        words.set_valign(gtk::Align::Center);
        let title = ui::text("", &["ci-bold"]);
        let sub = ui::text("", &["ci-sub"]);
        words.pack_start(&title, false, false, 0);
        words.pack_start(&sub, false, false, 0);
        let go = ui::button("Controlla ora", None);
        row.pack_start(&words, true, true, 0);
        row.pack_start(&go, false, false, 0);
        let news = ui::vbox(0);
        ui::class(&news, &["ci-row"]);
        inner.pack_start(&row, false, false, 0);
        inner.pack_start(&news, false, false, 0);
        card.pack_start(&inner, false, false, 0);
        card.show_all();
        card.set_no_show_all(true);
        card.set_visible(enabled());
        news.hide();
        let status = Rc::new(RefCell::new(Status { phase: Phase::Idle, release: None, note: None, hidden: false }));
        Widgets { bar, bar_title, bar_sub, bar_progress, bar_news, bar_go, bar_close, card, title, sub, news, go, status }
    }
}

impl App {
    /// Collega i pulsanti, rimette l'avviso già noto e, se è ora, controlla.
    pub fn selfupdate_start(&self) {
        if !enabled() {
            return;
        }
        let w = &self.ui.selfupdate;
        let a = self.clone();
        w.bar_news.connect_clicked(move |_| a.ui.notebook.set_current_page(Some(PAGE_INFO)));
        let a = self.clone();
        w.bar_go.connect_clicked(move |_| a.selfupdate_go());
        let a = self.clone();
        w.go.connect_clicked(move |_| a.selfupdate_go());
        let a = self.clone();
        w.bar_close.connect_clicked(move |_| a.selfupdate_close());
        w.status.borrow_mut().release = load(&crate::config::dir()).filter(Release::newer);
        if std::env::var(UPDATED).is_ok_and(|v| crate::updates::newer(CURRENT, &v)) {
            self.tell(&format!("✔ Ora hai Crogiolo {CURRENT}. Le novità sono in «Informazioni»."));
        }
        self.selfupdate_show();
        if auto_check() && due(crate::config::get_int(LAST_CHECK), now()) {
            self.selfupdate_check(false);
        }
    }

    /// Il pulsante: controlla, oppure aggiorna se c'è già una versione nuova.
    fn selfupdate_go(&self) {
        let r = self.ui.selfupdate.status.borrow().release.clone();
        match r {
            None => self.selfupdate_check(true),
            Some(r) => self.selfupdate_install(r),
        }
    }

    /// La X: annulla il download in corso, oppure nasconde l'avviso.
    fn selfupdate_close(&self) {
        let w = &self.ui.selfupdate;
        if matches!(w.status.borrow().phase, Phase::Downloading(_)) {
            self.st.borrow().cancel.store(true, Ordering::SeqCst);
        } else {
            w.status.borrow_mut().hidden = true;
        }
        self.selfupdate_show();
    }

    fn selfupdate_check(&self, asked: bool) {
        {
            let mut s = self.ui.selfupdate.status.borrow_mut();
            if s.phase != Phase::Idle {
                return;
            }
            s.phase = Phase::Checking;
        }
        self.selfupdate_show();
        let ctx = self.ctx();
        std::thread::spawn(move || ctx.send(Msg::SelfUpdate(Event::Checked(asked, check()))));
    }

    fn selfupdate_install(&self, r: Release) {
        if r.package(&installed_as().0).is_none() {
            let _ = gtk::gio::AppInfo::launch_default_for_uri(&releases_page(), None::<&gtk::gio::AppLaunchContext>);
            return;
        }
        if self.selfupdate_busy() || self.ui.selfupdate.status.borrow().phase != Phase::Idle {
            return;
        }
        {
            let mut s = self.ui.selfupdate.status.borrow_mut();
            s.phase = Phase::Downloading(0.0);
            s.note = None;
            s.hidden = false;
        }
        {
            let mut st = self.st.borrow_mut();
            st.cancel.store(false, Ordering::SeqCst);
            st.job_dep_lines.clear();
            st.job_from_container = false;
        }
        // Risulta un lavoro in corso: finché dura non se ne può avviare un altro.
        self.set_running(Some(Job::SelfUpdate), "Aggiornamento di Crogiolo…");
        let ctx = self.ctx();
        std::thread::spawn(move || {
            let done = update(&r, &ctx);
            ctx.send(Msg::SelfUpdate(Event::Done(done)));
        });
    }

    /// Un lavoro in corso, in coda o in preparazione: riaprire l'app lo farebbe perdere.
    fn selfupdate_busy(&self) -> bool {
        let st = self.st.borrow();
        st.running.is_some() || st.queue_running || !st.queue.is_empty() || st.pending_queue.is_some() || st.pending_update.is_some()
    }

    pub fn selfupdate_event(&self, e: Event) {
        let status = self.ui.selfupdate.status.clone();
        match e {
            Event::Checked(asked, res) => {
                let mut s = status.borrow_mut();
                s.phase = Phase::Idle;
                match res {
                    Ok(r) if r.newer() => {
                        s.note = None;
                        s.release = Some(r);
                    }
                    Ok(_) => {
                        s.release = None;
                        s.note = Some(("Crogiolo è aggiornato.".into(), false));
                    }
                    // Senza rete o senza pagina il controllo automatico tace.
                    Err(e) if asked => s.note = Some((e.into(), true)),
                    Err(_) => {}
                }
            }
            Event::Progress(p) => {
                let mut s = status.borrow_mut();
                if matches!(s.phase, Phase::Downloading(_)) {
                    s.phase = Phase::Downloading(p.clamp(0.0, 1.0));
                }
            }
            Event::Installing => status.borrow_mut().phase = Phase::Installing,
            Event::Done(res) => {
                self.set_running(None, "Pronto.");
                match res {
                    Ok(()) => {
                        status.borrow_mut().phase = Phase::Installed;
                        if self.selfupdate_busy() {
                            self.start_queue();
                        } else {
                            RESTART.store(true, Ordering::SeqCst);
                            if let Some(app) = self.ui.window.application() {
                                app.quit();
                            }
                        }
                    }
                    Err(e) => {
                        let error = e != NetError::Cancelled.text();
                        self.append_log(&format!("{} {e}", if error { "✘" } else { "⛔" }));
                        let mut s = status.borrow_mut();
                        s.phase = Phase::Idle;
                        s.note = Some((e, error));
                        drop(s);
                        self.start_queue();
                    }
                }
            }
        }
        self.selfupdate_show();
    }

    /// Mostra lo stato nell'avviso e in «Informazioni». Si chiama anche quando inizia o finisce un
    /// lavoro, perché durante un lavoro non si aggiorna.
    pub fn selfupdate_show(&self) {
        if !enabled() {
            return;
        }
        let w = &self.ui.selfupdate;
        let busy = self.selfupdate_busy();
        let s = w.status.borrow();
        let can = s.release.as_ref().is_some_and(|r| r.package(&installed_as().0).is_some());
        let (title, sub) = match (&s.phase, &s.release) {
            (Phase::Checking, _) => ("Controllo se c'è una versione nuova…".to_string(), String::new()),
            (Phase::Downloading(p), Some(r)) => (format!("Scarico Crogiolo {}: {:.0}%", r.version, p * 100.0), String::new()),
            (Phase::Installing, Some(r)) => (
                format!("Installo Crogiolo {}…", r.version),
                if matches!(installed_as().0, Kind::AppImage(_)) { "Poi l'app si riapre da sola." } else { "Serve la password. Poi l'app si riapre da sola." }.into(),
            ),
            (Phase::Installed, _) => ("Crogiolo è stato aggiornato".into(), "Chiudilo e riaprilo quando hai finito: per ora gira ancora la versione di prima.".into()),
            (_, Some(r)) => (
                format!("È uscito Crogiolo {}", r.version),
                match &s.note {
                    _ if can && busy => BUSY.into(),
                    Some((n, _)) => n.clone(),
                    None if !can => "Questa copia non viene da un pacchetto: scarica la nuova dalla pagina di GitHub.".into(),
                    None => format!("Tu hai la {CURRENT}. Impostazioni e cronologia restano."),
                },
            ),
            (_, None) => (
                format!("Hai Crogiolo {CURRENT}"),
                match &s.note {
                    Some((n, _)) => n.clone(),
                    None if auto_check() => "Controllo da solo una volta al giorno (si cambia nelle Impostazioni).".into(),
                    None => "Il controllo automatico è spento (si cambia nelle Impostazioni).".into(),
                },
            ),
        };
        let working = matches!(s.phase, Phase::Downloading(_) | Phase::Installing);
        let error = s.note.as_ref().is_some_and(|n| n.1) && s.phase == Phase::Idle && !(can && busy);
        for (t, u) in [(&w.title, &w.sub), (&w.bar_title, &w.bar_sub)] {
            t.set_text(&tr_line(&title));
            u.set_text(&tr_line(&sub));
            u.set_visible(!sub.is_empty());
            if error {
                ui::class(u, &["ci-danger"]);
            } else {
                u.style_context().remove_class("ci-danger");
            }
        }
        w.bar_progress.set_visible(working);
        match s.phase {
            Phase::Downloading(p) => w.bar_progress.set_fraction(p),
            Phase::Installing => w.bar_progress.set_fraction(1.0),
            _ => {}
        }
        let label = match (&s.release, can) {
            (None, _) => "Controlla ora",
            (_, true) => "Aggiorna",
            (_, false) => "Apri la pagina",
        };
        for b in [&w.go, &w.bar_go] {
            b.set_label(tr(label));
            b.set_sensitive(s.phase == Phase::Idle && (s.release.is_none() || !can || !busy));
        }
        w.go.set_visible(s.phase != Phase::Installed);
        w.bar_go.set_visible(s.phase == Phase::Idle);
        w.bar_news.set_visible(!working);
        // Durante l'installazione non si può più tornare indietro.
        w.bar_close.set_visible(s.phase != Phase::Installing);
        w.bar_close.set_tooltip_text(Some(tr(if working { "Annulla" } else { "Più tardi" })));
        w.bar.set_visible(s.release.is_some() && (!s.hidden || working));

        let news = s.release.as_ref().map(|r| r.news().to_vec()).unwrap_or_default();
        w.news.set_visible(!news.is_empty());
        let shown = w.news.children().len();
        if shown != news.len() + usize::from(!news.is_empty()) {
            for c in w.news.children() {
                w.news.remove(&c);
            }
            if !news.is_empty() {
                w.news.pack_start(&ui::text(tr("Cosa cambia"), &["ci-bold"]), false, false, 2);
            }
            for n in &news {
                w.news.pack_start(&ui::text(&format!("• {n}"), &[]), false, false, 2);
            }
            for c in w.news.children() {
                c.show();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Chiave fatta solo per questi test: quella vera è un'altra.
    const KEY: &str = "RWTprXtiY286wJzIM6jdPJN2JwuZvdgJ3XuHQ9mLpBHm70MRGV1AKJfH";
    const SIG: &str = "untrusted comment: signature from minisign secret key\nRUTprXtiY286wF1Bg2nSWbEtOLG4Pl06CKqv1cOIHy1RsCUqOVGBaXoBtF9ZTNxgzSbJw1++IVdSIX69Nd5xc+lMXyiWYtf0Rw8=\ntrusted comment: prova\nppOE3emc3QRfmW6V74s11/xgqDpccCXXVodkThQfTG3fG4yE0LrmbJT+dEmnxzDbt1mjetuE9BVU9zU2AyeBBA==";
    const TEXT: &str = include_str!("testdata/aggiornamento.toml");

    #[test]
    fn solo_se_firmato() {
        let r = open_signed(TEXT.as_bytes(), SIG, &[KEY]).unwrap();
        assert_eq!((r.version.as_str(), r.packages.len()), ("99.1", 3));
if std::env::consts::ARCH == "x86_64" {
            assert_eq!(r.package(&Kind::Rpm).unwrap().name, "crogiolo-99.1-1.x86_64.rpm");
        }
        assert!(r.package(&Kind::Other).is_none() && r.newer());
        // Un solo carattere cambiato, la firma di un altro, nessuna firma, nessuna chiave.
        assert!(open_signed(TEXT.replace("99.1", "99.2").as_bytes(), SIG, &[KEY]).is_none());
        let other = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
        assert!(open_signed(TEXT.as_bytes(), SIG, &[other]).is_none());
        assert!(open_signed(TEXT.as_bytes(), "", &[KEY]).is_none());
        assert!(open_signed(TEXT.as_bytes(), SIG, &[]).is_none());
        // Durante il cambio di chiave ne basta una.
        assert!(open_signed(TEXT.as_bytes(), SIG, &[other, KEY]).is_some());
    }

    #[test]
    fn chiave_vera() {
        assert!(enabled() && KEYS.iter().all(|k| minisign_verify::PublicKey::from_base64(k).is_ok()));
        // La firma delle prove, fatta con un'altra chiave, non vale per la copia distribuita.
        assert!(open_signed(TEXT.as_bytes(), SIG, KEYS).is_none());
    }

    #[test]
    fn nomi_e_versioni_strani() {
        for n in ["../x.deb", "a/b.deb", ".x", "-x.deb", "", "a b.deb", "x;y.rpm"] {
            assert!(!safe_name(n), "{n}");
        }
        assert!(parse(&TEXT.replace("crogiolo_99.1_amd64.deb", "../../x.deb")).is_none());
        assert!(parse(&TEXT.replace("\"99.1\"", "\"99.1; rm\"")).is_none());
        assert!(!parse(&TEXT.replace("\"99.1\"", "\"0.0.1\"")).unwrap().newer());
        assert!(!parse(&TEXT.replace("\"99.1\"", &format!("\"{CURRENT}\""))).unwrap().newer());
    }

    #[test]
    fn una_volta_al_giorno() {
        let day = 1_800_000_000;
        assert!(due(None, day) && !due(Some(day - 3600), day) && due(Some(day - 23 * 3600), day));
        // Orologio tornato indietro.
        assert!(due(Some(day + 10 * 24 * 3600), day));
    }

    #[test]
    fn appimage_di_un_altro() {
        let p = |s: &str| Some(PathBuf::from(s));
        assert_eq!(own_appimage(Path::new("/tmp/.mount_x/usr/bin/crogiolo"), p("/h/C.AppImage"), p("/tmp/.mount_x")), p("/h/C.AppImage"));
        assert_eq!(own_appimage(Path::new("/usr/bin/crogiolo"), p("/h/Term.AppImage"), p("/tmp/.mount_y")), None);
        assert_eq!(own_appimage(Path::new("/usr/bin/crogiolo"), None, None), None);
    }

    #[test]
    fn root_ricontrolla_il_file() {
        let d = std::env::temp_dir().join(format!("ci-self-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("a.deb");
        std::fs::write(&f, "buono").unwrap();
        let sum = sha256(&f).unwrap();
        let run = |sum: &str| {
            Command::new("sh").args(["-c", INSTALL, "sh", f.to_str().unwrap(), sum, "a.deb", "cat"]).output().unwrap()
        };
        assert_eq!(run(&sum).stdout, b"buono");
        std::fs::write(&f, "cambiato mentre si aspettava la password").unwrap();
        let bad = run(&sum);
        assert!(bad.status.code() == Some(3) && bad.stdout.is_empty());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn file_da_firmare() {
        let d = std::env::temp_dir().join(format!("ci-crea-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        for n in [format!("crogiolo_{CURRENT}_amd64.deb"), format!("crogiolo-{CURRENT}-1.x86_64.rpm")] {
            std::fs::write(d.join(n), "x").unwrap();
        }
        assert!(create(&d, &[]).unwrap_err().contains("appimage"));
        std::fs::write(d.join(format!("Crogiolo-{CURRENT}-x86_64.AppImage")), "x").unwrap();
        assert!(create(&d, &[]).unwrap_err().contains("togli la versione"));
        std::fs::rename(d.join(format!("Crogiolo-{CURRENT}-x86_64.AppImage")), d.join("Crogiolo-x86_64.AppImage")).unwrap();
        assert_eq!(create(&d, crate::NEWS).unwrap().len(), 3);
        let r = parse(&std::fs::read_to_string(d.join(MANIFEST)).unwrap()).unwrap();
        assert!(r.version == CURRENT && r.news_it.len() == crate::NEWS.len() && r.news_en != r.news_it);
        assert!(r.packages.iter().all(|p| genuine(&d.join(&p.name), p)));
        assert!(create(&d, &["Una novità mai tradotta"]).is_err());
        std::fs::write(d.join("crogiolo_0.0.1_amd64.deb"), "x").unwrap();
        assert!(create(&d, &[]).is_err());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn versione_per_am() {
        let d = std::env::temp_dir().join(format!("ci-am-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let (app, version) = (d.join("crogiolo"), d.join("version"));
        let p = Package { kind: "appimage".into(), arch: "x86_64".into(), name: "Crogiolo-x86_64.AppImage".into(), size: 1, sha256: String::new() };
        let r = Release { version: "9.9.9".into(), news_it: vec![], news_en: vec![], packages: vec![] };
        let ours = "https://github.com/alessandrodpelle-maker/crogiolo/releases/download/v0.3.1/Crogiolo-x86_64.AppImage\n";
        let after = |before: &str| {
            std::fs::write(&version, before).unwrap();
            tell_am(&app, &r, &p).unwrap();
            std::fs::read_to_string(&version).unwrap()
        };
        // Un file «version» qualunque, senza AM, non si tocca.
        assert_eq!(after(ours), ours);
        std::fs::write(d.join("AM-updater"), "").unwrap();
        assert_eq!(after(ours), ours.replace("0.3.1", "9.9.9"));
        assert_eq!(after("https://example.org/altro\n"), "https://example.org/altro\n");
        std::fs::remove_file(&version).unwrap();
        tell_am(&app, &r, &p).unwrap();
        assert!(!version.exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
