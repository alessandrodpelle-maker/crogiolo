//! AppImage con le dipendenze incluse, senza toccare il sistema.
//!
//! Tutto il lavoro (dipendenze, compilazione, AppImage) si fa in un contenitore (Ubuntu LTS o
//! Debian, scelto nelle Impostazioni) creato con podman in modalità rootless: la «root» del contenitore è il tuo
//! utente, quindi non serve la password e nel sistema non si installa nulla. Le librerie -dev
//! finiscono solo nel contenitore; linuxdeploy copia nell'AppImage le librerie che servono al
//! programma, e l'AppImage parte sulla distro del contenitore e su tutte quelle più recenti.
//!
//! Quando la base esce dal supporto l'app passa alla release successiva, elimina il
//! contenitore vecchio e la sua cache e prepara quello nuovo.
//!
//! Nel contenitore gira lo stesso programma (montato in sola lettura) con l'opzione
//! [`HEADLESS_FLAG`]: stessa logica, nessuna finestra.

use std::path::{Path, PathBuf};

use crate::detect::BuildSystem;
use crate::runner::Step;

/// Opzione della riga di comando per il lavoro dentro il contenitore.
pub const HEADLESS_FLAG: &str = "--nel-contenitore";

/// Argomento facoltativo dopo gli altri: riprendi la compilazione interrotta.
const RESUME_ARG: &str = "riprendi";
/// Argomento facoltativo: rifai solo il pacchetto con la compilazione esistente.
const PACKAGE_ONLY_ARG: &str = "solo-pacchetto";

// ---------------------------------------------------------------------------------------------
// Basi del contenitore (Impostazioni). Tutte basate su apt: dentro gira la stessa logica
// (indice, dipendenze, linuxdeploy). Più vecchia è la glibc della base, su più distribuzioni
// parte l'AppImage; più è nuova, più recenti sono le librerie disponibili.
//
// Si mostrano solo le basi ancora supportate (Ubuntu LTS: supporto standard; Debian: LTS).
// Il predefinito è la base supportata con la glibc più vecchia. Quando una base esce dal
// supporto l'app la toglie e passa da sola alla release successiva della stessa distro.
// Le date si aggiornano con l'app oppure, senza aspettare, nel file
// `~/.config/crogiolo/basi-contenitore.toml` (vedi [`BASES_FILE`]).

/// Una base conosciuta: chiave, nome, immagine, glibc, uscita, fine del supporto, descrizione
type BuiltinBase = (
    &'static str,
    &'static str,
    &'static str,
    (u32, u32),
    &'static str,
    &'static str,
    &'static str,
);

const BUILTIN_BASES: &[BuiltinBase] = &[
    (
        "ubuntu-22.04",
        "Ubuntu 22.04 LTS",
        "docker.io/library/ubuntu:22.04",
        (2, 35),
        "2022-04-21",
        "2027-04-30",
        "L'AppImage parte sul maggior numero di PC: Ubuntu 22.04 e Mint 21 o più recenti, \
         Debian 12 e 13, MX 23, Fedora 36 o più recenti. Librerie un po' più vecchie.",
    ),
    (
        "debian-12",
        "Debian 12",
        "docker.io/library/debian:bookworm",
        (2, 36),
        "2023-06-10",
        "2028-06-30",
        "L'AppImage parte su Debian 12 e successive, MX 23, Ubuntu 24.04, Mint 22, Fedora 37 \
         o più recenti. Non parte su Ubuntu 22.04 e Mint 21.",
    ),
    (
        "ubuntu-24.04",
        "Ubuntu 24.04 LTS",
        "docker.io/library/ubuntu:24.04",
        (2, 39),
        "2024-04-25",
        "2029-04-30",
        "L'AppImage parte su Ubuntu 24.04, Mint 22, Debian 13, MX 25, Fedora 40 o più recenti. \
         Non parte su Debian 12, MX 23 e Mint 21.",
    ),
    (
        "debian-13",
        "Debian 13",
        "docker.io/library/debian:trixie",
        (2, 41),
        "2025-08-09",
        "2030-06-30",
        "Librerie più recenti, ma l'AppImage parte solo sulle distro più nuove: Debian 13, \
         MX 25, Ubuntu 25.04, Fedora 42 o più recenti. Non parte su Debian 12, MX 23, Mint 22 \
         e Ubuntu 24.04.",
    ),
    (
        "ubuntu-26.04",
        "Ubuntu 26.04 LTS",
        "docker.io/library/ubuntu:26.04",
        (2, 43),
        "2026-04-23",
        "2031-04-30",
        "Le librerie più recenti, ma l'AppImage parte solo su Ubuntu 26.04, Fedora 44 o più \
         recenti. Non parte su Debian 12 e 13, Mint 22 e Ubuntu 24.04.",
    ),
    // Basi che seguono sempre l'ultima versione (fine supporto 2099 = «si aggiorna da sola»):
    // la glibc indicata è quella di oggi e cresce con gli aggiornamenti.
    (
        "debian-testing",
        "Debian Testing",
        "docker.io/library/debian:testing",
        (2, 43),
        "2000-01-01",
        "2099-12-31",
        "La prossima Debian, sempre aggiornata: librerie recentissime, ma cambia di continuo e \
         toglie quelle vecchie. L'AppImage parte solo sulle distro più nuove (con «Massima \
         compatibilità» anche su quelle più vecchie). «Automatico» la usa solo come ultima \
         scelta, quando nemmeno Ubuntu 26.04 ha librerie abbastanza nuove.",
    ),
    (
        "fedora",
        "Fedora (ultima versione)",
        "docker.io/library/fedora:latest",
        (2, 44),
        "2000-01-01",
        "2099-12-31",
        "L'ultima Fedora uscita, aggiornata da sola a ogni nuova versione: librerie molto \
         recenti. L'AppImage parte solo sulle distro più nuove (con «Massima compatibilità» \
         anche su quelle più vecchie).",
    ),
    (
        "opensuse-leap",
        "openSUSE Leap (ultima versione)",
        "registry.opensuse.org/opensuse/leap:latest",
        (2, 40),
        "2000-01-01",
        "2099-12-31",
        "L'ultima openSUSE Leap uscita, aggiornata da sola a ogni nuova versione. L'AppImage \
         parte su Debian 13, Ubuntu 24.10, Fedora 41 o più recenti (con «Massima \
         compatibilità» anche su quelle più vecchie).",
    ),
];

/// Nome del file, nella cartella delle impostazioni, che aggiorna o aggiunge basi senza
/// aspettare una nuova versione dell'app. Esempio:
///
/// ```toml
/// [[base]]
/// chiave = "ubuntu-28.04"
/// nome = "Ubuntu 28.04 LTS"
/// immagine = "docker.io/library/ubuntu:28.04"
/// glibc = "2.45"
/// uscita = "2028-04-27"
/// fine_supporto = "2033-04-30"
/// ```
///
/// Una voce con la chiave di una base conosciuta ne cambia solo i campi indicati.
pub const BASES_FILE: &str = "basi-contenitore.toml";

/// Una base possibile per il contenitore.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Base {
    pub key: String,
    pub name: String,
    pub image: String,
    pub glibc: (u32, u32),
    /// Uscita della release, in giorni dal 1970 (per «stable» / «oldstable» di Debian).
    pub released: i64,
    /// Fine del supporto, in giorni dal 1° gennaio 1970.
    pub end: i64,
    description: Option<&'static str>,
}

impl Base {
    /// «ubuntu», «debian»: per slittare alla release successiva della stessa distro.
    fn family(&self) -> &str {
        // Le basi sempre aggiornate non fanno famiglia con le release fisse: non si slitta
        // mai su di loro e non hanno un ruolo «stable».
        if self.rolling() {
            return &self.key;
        }
        self.key.split('-').next().unwrap_or("")
    }

    /// Base che segue sempre l'ultima versione della distro (fine supporto 2099).
    pub fn rolling(&self) -> bool {
        self.end >= days_from_civil(2099, 1, 1)
    }

    /// «Debian 12 (oldstable)», «Debian 13 (stable)»: il ruolo segue le uscite di Debian.
    pub fn display_name(&self, all: &[Base], today: i64) -> String {
        if self.family() != "debian" {
            return self.name.clone();
        }
        let newer = all
            .iter()
            .filter(|b| b.family() == "debian" && b.released <= today && b.released > self.released)
            .count();
        if self.released > today {
            return self.name.clone();
        }
        let role = match newer {
            0 => "stable",
            1 => "oldstable",
            2 => "oldoldstable",
            _ => return self.name.clone(),
        };
        format!("{} ({role})", self.name)
    }

    pub fn supported(&self, today: i64) -> bool {
        today <= self.end
    }

    /// Voce del menù: nome con il ruolo (Debian «stable», «oldstable»), glibc e fino a
    /// quando è supportata.
    pub fn label(&self, all: &[Base], today: i64, default: bool) -> String {
        if self.rolling() {
            return format!("{} · {}", self.name, crate::i18n::tr("sempre aggiornata"));
        }
        let (y, m, _) = civil_from_days(self.end);
        let mut s = format!(
            "{} · glibc {}.{} · {} {} {y}",
            self.display_name(all, today),
            self.glibc.0,
            self.glibc.1,
            crate::i18n::tr("supportata fino a"),
            month_name(m)
        );
        if default {
            s.push_str(&format!(" · {}", crate::i18n::tr("predefinita")));
        }
        s
    }

    /// Spiegazione semplice: su quali distro parte l'AppImage.
    pub fn description(&self) -> String {
        match self.description {
            Some(d) => crate::i18n::tr(d).to_string(),
            None => format!(
                "{} {}.{} {}",
                crate::i18n::tr("L'AppImage parte sulle distro con glibc"),
                self.glibc.0,
                self.glibc.1,
                crate::i18n::tr("o più recente.")
            ),
        }
    }
}

fn month_name(m: u32) -> &'static str {
    const IT: [&str; 12] = [
        "gennaio",
        "febbraio",
        "marzo",
        "aprile",
        "maggio",
        "giugno",
        "luglio",
        "agosto",
        "settembre",
        "ottobre",
        "novembre",
        "dicembre",
    ];
    const EN: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    let i = (m.clamp(1, 12) - 1) as usize;
    if crate::i18n::english() { EN[i] } else { IT[i] }
}

/// Giorni dal 1970-01-01 per una data del calendario (algoritmo di H. Hinnant).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// «2027-04-30» → giorni dal 1970.
fn parse_date(s: &str) -> Option<i64> {
    let mut it = s.trim().splitn(3, '-').map(|p| p.parse::<i64>().ok());
    let (y, m, d) = (it.next()??, it.next()??, it.next()??);
    ((1..=12).contains(&m) && (1..=31).contains(&d)).then(|| days_from_civil(y, m as u32, d as u32))
}

fn parse_glibc(s: &str) -> Option<(u32, u32)> {
    let (a, b) = s.trim().split_once('.')?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

/// Oggi, in giorni dal 1970.
pub fn today() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| (d.as_secs() / 86_400) as i64)
        .unwrap_or(0)
}

/// Tutte le basi conosciute (anche quelle fuori supporto), dalla glibc più vecchia.
pub fn all_bases() -> Vec<Base> {
    let mut v: Vec<Base> = BUILTIN_BASES
        .iter()
        .map(|&(key, name, image, glibc, released, end, d)| Base {
            key: key.into(),
            name: name.into(),
            image: image.into(),
            glibc,
            released: parse_date(released).unwrap_or(0),
            end: parse_date(end).unwrap_or(0),
            description: Some(d),
        })
        .collect();
    let file = crate::config::load_file(&crate::config::dir().join(BASES_FILE));
    merge_bases(&mut v, &file);
    // Le release fisse dalla glibc più vecchia, poi quelle sempre aggiornate.
    v.sort_by(|a, b| a.rolling().cmp(&b.rolling()).then(a.glibc.cmp(&b.glibc)).then(a.end.cmp(&b.end)));
    v
}

/// Applica il file [`BASES_FILE`]: cambia le basi conosciute o ne aggiunge di nuove.
fn merge_bases(v: &mut Vec<Base>, file: &toml::Table) {
    let Some(list) = file.get("base").and_then(|b| b.as_array()) else {
        return;
    };
    for t in list.iter().filter_map(|e| e.as_table()) {
        let get = |k: &str| t.get(k).and_then(|x| x.as_str());
        let Some(key) = get("chiave").filter(|k| k.contains('-')) else {
            continue;
        };
        let pos = v.iter().position(|b| b.key == key);
        let mut b = match pos {
            Some(i) => v[i].clone(),
            None => {
                let (Some(image), Some(glibc), Some(end)) = (
                    get("immagine"),
                    get("glibc").and_then(parse_glibc),
                    get("fine_supporto").and_then(parse_date),
                ) else {
                    continue;
                };
                Base {
                    key: key.into(),
                    name: get("nome").unwrap_or(key).into(),
                    image: image.into(),
                    glibc,
                    released: get("uscita").and_then(parse_date).unwrap_or(0),
                    end,
                    description: None,
                }
            }
        };
        if let Some(n) = get("nome") {
            b.name = n.into();
        }
        if let Some(i) = get("immagine") {
            b.image = i.into();
        }
        if let Some(g) = get("glibc").and_then(parse_glibc) {
            b.glibc = g;
        }
        if let Some(r) = get("uscita").and_then(parse_date) {
            b.released = r;
        }
        if let Some(e) = get("fine_supporto").and_then(parse_date) {
            b.end = e;
        }
        match pos {
            Some(i) => v[i] = b,
            None => v.push(b),
        }
    }
}

/// Le basi da mostrare: solo quelle ancora supportate.
pub fn supported_bases(all: &[Base], today: i64) -> Vec<Base> {
    all.iter().filter(|b| b.supported(today)).cloned().collect()
}

/// Predefinita: la base supportata con la glibc più vecchia (AppImage che parte su più PC).
pub fn default_base(all: &[Base], today: i64) -> Option<Base> {
    supported_bases(all, today).into_iter().next()
}

/// Vecchie chiavi (fino alla 0.2.1) → nuove.
fn migrate_key(k: &str) -> &str {
    match k {
        "debian-oldstable" => "debian-12",
        "debian-stable" => "debian-13",
        other => other,
    }
}

/// Base da usare e, se serve, l'avviso per l'utente (base fuori supporto o vicina alla fine).
pub fn resolve_base(all: &[Base], saved: &str, today: i64) -> (Option<Base>, Option<String>) {
    let saved = migrate_key(saved.trim());
    let default = default_base(all, today);
    let Some(chosen) = all.iter().find(|b| b.key == saved) else {
        return (default, None);
    };
    if chosen.supported(today) {
        // Avviso 6 mesi prima della fine del supporto.
        let note = (chosen.end - today <= 183).then(|| {
            let next = next_release(all, chosen, today);
            let (y, m, _) = civil_from_days(chosen.end);
            format!(
                "⚠ {} {} {} {y}: {} {}.",
                chosen.name,
                crate::i18n::tr("è supportata fino a"),
                month_name(m),
                crate::i18n::tr("poi l'app passerà da sola a"),
                next.or(default.clone()).map(|b| b.name).unwrap_or_default()
            )
        });
        return (Some(chosen.clone()), note);
    }
    let next = next_release(all, chosen, today).or(default);
    let note = next.as_ref().map(|n| {
        format!(
            "⚠ {} {} {} {}.",
            chosen.name,
            crate::i18n::tr("non è più supportata: passo da sola a"),
            n.name,
            crate::i18n::tr("(puoi cambiarla nelle Impostazioni)")
        )
    });
    (next, note)
}

/// Prossima release supportata della stessa distro (glibc uguale o più nuova).
fn next_release(all: &[Base], b: &Base, today: i64) -> Option<Base> {
    all.iter()
        .filter(|n| n.key != b.key && n.family() == b.family() && n.glibc >= b.glibc)
        .find(|n| n.supported(today))
        .cloned()
}

/// Base salvata nelle Impostazioni (chiave), vuota = predefinita.
fn saved_key() -> String {
    crate::config::get_str("contenitore").unwrap_or_default()
}

/// Valore salvato per «Automatico»: l'app sceglie la base per ogni progetto.
pub const AUTO_KEY: &str = "auto";
/// Variabile che dice all'app nel contenitore che può chiedere un'altra base.
const AUTO_ENV: &str = "COMPILA_INSTALLA_BASE_AUTOMATICA";

/// Nel contenitore: la base l'ha scelta «Automatico», quindi si può chiedere di cambiarla.
pub fn may_switch() -> bool {
    std::env::var(AUTO_ENV).as_deref() == Ok("1")
}
/// Riga con cui l'app nel contenitore chiede di passare a un'altra base: «… [chiave]».
pub const SWITCH_LINE: &str = "➜ Passo al contenitore";

/// Base scelta dall'automatismo per il lavoro in corso (None = la predefinita).
static AUTO_CHOICE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Variabile che dice all'app nel contenitore quale pacchetto creare («deb», «rpm»;
/// assente o altro = AppImage).
pub const FORMAT_ENV: &str = "COMPILA_INSTALLA_FORMATO";
/// Distro a cui è destinato il pacchetto creato nel contenitore (per il nome del file).
pub const DISTRO_ENV: &str = "COMPILA_INSTALLA_DISTRO";

/// Pacchetto .deb/.rpm da creare nel contenitore, con la distro a cui è destinato: per
/// questo lavoro vale quella base, mai «Automatico» (un pacchetto si compila sulla sua distro).
static PACKAGE_TARGET: std::sync::Mutex<Option<(String, &'static str)>> = std::sync::Mutex::new(None);

/// Imposta (o toglie, con None) il pacchetto del lavoro che sta per partire.
pub fn set_package_target(t: Option<(String, &'static str)>) {
    if let Ok(mut c) = PACKAGE_TARGET.lock() {
        *c = t;
    }
}

fn package_target() -> Option<(String, &'static str)> {
    PACKAGE_TARGET.lock().ok().and_then(|c| c.clone())
}

/// Formato chiesto all'app nel contenitore («deb», «rpm» o «appimage»).
pub fn requested_format() -> String {
    std::env::var(FORMAT_ENV).unwrap_or_default()
}

/// Gestore dei pacchetti della base (dal nome dell'immagine).
pub fn base_family(b: &Base) -> Family {
    Dist::from_base(b).family()
}

/// Basi su cui si può creare un pacchetto «deb» (apt) o «rpm» (dnf, zypper).
pub fn package_bases(kind: &str) -> Vec<Base> {
    let all = all_bases();
    supported_bases(&all, today())
        .into_iter()
        .filter(|b| match base_family(b) {
            Family::Apt => kind == "deb",
            Family::Dnf | Family::Zypper => kind == "rpm",
        })
        .collect()
}

/// La base che corrisponde alla distro di questo PC, se è tra quelle conosciute: Mint e
/// le altre derivate di Ubuntu si riconoscono da UBUNTU_CODENAME, MX/LMDE e le altre
/// derivate di Debian dalla versione di Debian su cui poggiano.
pub fn host_base_key() -> Option<String> {
    let osr = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    let debian_version = std::fs::read_to_string("/etc/debian_version").unwrap_or_default();
    host_base_key_from(&osr, &debian_version, &all_bases())
}

fn host_base_key_from(osr: &str, debian_version: &str, all: &[Base]) -> Option<String> {
    let field = |k: &str| {
        osr.lines()
            .find_map(|l| l.strip_prefix(&format!("{k}=")))
            .map(|v| v.trim().trim_matches('"').to_ascii_lowercase())
            .unwrap_or_default()
    };
    let id = field("ID");
    let like = field("ID_LIKE");
    let known = |k: String| all.iter().any(|b| b.key == k).then_some(k);
    // Ubuntu e derivate: nome in codice → versione.
    let ubuntu_cn = match field("UBUNTU_CODENAME").as_str() {
        "" if id == "ubuntu" => field("VERSION_CODENAME"),
        c => c.to_string(),
    };
    let ubuntu_ver = match ubuntu_cn.as_str() {
        "jammy" => Some("22.04"),
        "noble" => Some("24.04"),
        "resolute" => Some("26.04"),
        _ => None,
    };
    if let Some(v) = ubuntu_ver {
        return known(format!("ubuntu-{v}"));
    }
    if id == "ubuntu" {
        return known(format!("ubuntu-{}", field("VERSION_ID")));
    }
    if id == "fedora" {
        return known("fedora".into());
    }
    if id.starts_with("opensuse-leap") {
        return known("opensuse-leap".into());
    }
    if id == "debian" || like.split_whitespace().any(|l| l == "debian") {
        let dv = debian_version.trim();
        if dv.contains('/') || dv.contains("sid") {
            return known(TESTING_KEY.into());
        }
        let major = dv.split('.').next().unwrap_or("");
        if !major.is_empty() && major.chars().all(|c| c.is_ascii_digit()) {
            return known(format!("debian-{major}"));
        }
        return known(format!("debian-{}", field("VERSION_ID")));
    }
    None
}

/// Etichetta breve della base per il nome del file del pacchetto, es. «debian13», «ubuntu24.04».
pub fn file_tag(key: &str) -> String {
    key.replace('-', "")
}

/// Vero se la base la sceglie l'app (nessuna base scelta a mano, nessuna variabile esperta).
pub fn is_auto() -> bool {
    if package_target().is_some() {
        return false;
    }
    let k = saved_key();
    custom_base().is_none() && (k.trim().is_empty() || k.trim() == AUTO_KEY)
}

pub fn set_auto() {
    crate::config::set_str("contenitore", AUTO_KEY);
}

/// Base scelta dall'automatismo per questo lavoro; None all'inizio di ogni lavoro.
pub fn set_auto_choice(key: Option<String>) {
    if let Ok(mut c) = AUTO_CHOICE.lock() {
        *c = key;
    }
}

/// Basi tra cui sceglie l'automatismo: quelle supportate della famiglia della predefinita
/// (oggi Ubuntu 22.04, 24.04, 26.04), dalla glibc più vecchia.
pub fn auto_bases() -> Vec<Base> {
    let all = all_bases();
    let today = today();
    let Some(d) = default_base(&all, today) else { return vec![] };
    let mut v: Vec<Base> = supported_bases(&all, today).into_iter().filter(|b| b.family() == d.family()).collect();
    // Ultima scelta: Debian Testing, quando nemmeno l'ultima base
    // della famiglia ha librerie abbastanza nuove.
    if let Some(t) = all.iter().find(|b| b.key == TESTING_KEY && b.supported(today)) {
        v.push(t.clone());
    }
    v
}

/// Chiave di Debian Testing, ultima scelta di «Automatico».
pub const TESTING_KEY: &str = "debian-testing";

/// Dalla riga «➜ Passo al contenitore Ubuntu 26.04 LTS [ubuntu-26.04]: …» la chiave, se è
/// una delle basi dell'automatismo.
pub fn switch_request(line: &str) -> Option<String> {
    let rest = line.split(SWITCH_LINE).nth(1)?;
    let key = rest.split('[').nth(1)?.split(']').next()?.trim().to_string();
    auto_bases().iter().any(|b| b.key == key).then_some(key)
}

/// Base in uso adesso, con l'eventuale avviso.
pub fn current_base() -> (Option<Base>, Option<String>) {
    if let Some((key, _)) = package_target() {
        return resolve_base(&all_bases(), &key, today());
    }
    if is_auto() {
        let key = AUTO_CHOICE.lock().ok().and_then(|c| c.clone()).unwrap_or_default();
        return resolve_base(&all_bases(), &key, today());
    }
    resolve_base(&all_bases(), &saved_key(), today())
}

pub fn set_base(b: &Base) {
    crate::config::set_str("contenitore", &b.key);
}

/// Chiave della base in uso (per il log esportato).
pub fn base_key() -> String {
    current_base().0.map(|b| b.key).unwrap_or_default()
}

/// Distribuzione del contenitore, risolta (nome in codice di Debian compreso).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dist {
    /// Parte del nome dell'immagine e segno nella cache, es. «debian-bookworm», «ubuntu-22.04».
    pub tag: String,
    /// Immagine di partenza, es. «docker.io/library/debian:bookworm».
    pub from: String,
    /// Per i messaggi, es. «Debian 12 (bookworm)».
    pub label: String,
}

/// Gestore dei pacchetti dentro un'immagine, dal suo nome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Apt,
    Dnf,
    Zypper,
}

impl Dist {
    pub fn family(&self) -> Family {
        let f = self.from.to_ascii_lowercase();
        if f.contains("fedora") || f.contains("centos") || f.contains("almalinux") || f.contains("rockylinux") {
            Family::Dnf
        } else if f.contains("opensuse") || f.contains("suse") {
            Family::Zypper
        } else {
            Family::Apt
        }
    }

    /// Immagine «:latest», «:testing», «:rolling»: cambia nel tempo.
    fn rolling(&self) -> bool {
        ["latest", "testing", "rolling", "unstable", "sid", "tumbleweed"]
            .iter()
            .any(|t| self.from.ends_with(&format!(":{t}")))
    }

    /// Cartelle (nel contenitore) della cache dei pacchetti scaricati e degli elenchi.
    pub fn cache_dirs(&self) -> (&'static str, &'static str) {
        match self.family() {
            Family::Apt => ("/var/cache/apt/archives", "/var/lib/apt/lists"),
            // dnf5 tiene pacchetti e metadati nella stessa cartella.
            Family::Dnf => ("/var/cache/libdnf5", "/var/cache/dnf"),
            Family::Zypper => ("/var/cache/zypp/packages", "/var/cache/zypp/raw"),
        }
    }

    /// «docker.io/library/debian:bookworm» → segno «debian-bookworm».
    fn from_base(b: &Base) -> Dist {
        let short = b.image.rsplit('/').next().unwrap_or(&b.image);
        Dist {
            tag: short.replace(':', "-").to_ascii_lowercase(),
            from: b.image.clone(),
            label: b.name.clone(),
        }
    }

    #[cfg(test)]
    fn debian(codename: &str) -> Dist {
        Dist {
            tag: format!("debian-{codename}"),
            from: format!("docker.io/library/debian:{codename}"),
            label: format!("Debian {codename}"),
        }
    }

    fn ubuntu(version: &str) -> Dist {
        Dist {
            tag: format!("ubuntu-{version}"),
            from: format!("docker.io/library/ubuntu:{version}"),
            label: format!("Ubuntu {version} LTS"),
        }
    }
}

/// La distribuzione da usare adesso: la variabile `COMPILA_INSTALLA_BASE` (utenti esperti)
/// vince sulla scelta delle Impostazioni.
pub fn current_dist() -> Dist {
    if let Some(base) = custom_base() {
        let tag: String = base
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        return Dist {
            tag,
            label: base.clone(),
            from: base,
        };
    }
    match current_base().0 {
        Some(b) => Dist::from_base(&b),
        // Nessuna base supportata (app molto vecchia): l'ultima conosciuta.
        None => all_bases()
            .last()
            .map(Dist::from_base)
            .unwrap_or_else(|| Dist::ubuntu("24.04")),
    }
}

/// Immagine di partenza scelta dall'utente oppure quella indicata nella variabile d'ambiente
/// `COMPILA_INSTALLA_BASE` (per utenti esperti: deve essere basata su apt).
fn custom_base() -> Option<String> {
    std::env::var("COMPILA_INSTALLA_BASE")
        .ok()
        .filter(|s| !s.trim().is_empty())
}

const IMAGE_PREFIX: &str = "localhost/compila-installa-";

/// Immagine locale, una per base e per contenuto del Containerfile: un aggiornamento
/// dell'app non la ricrea (né riscarica nulla) se il Containerfile non è cambiato.
fn image(dist: &Dist) -> String {
    name_in_use(&dist.tag, &containerfile(dist, &new_clean_image(dist)), &containerfile(dist, &dist.from))
}

/// Nome di un'immagine dal testo del suo Containerfile. Fino alla 0.2.10 contenitore e PC pulito
/// erano due immagini separate (`separate` è il testo di allora): se quella fatta così c'è ancora
/// si continua a usarla, perché rifarla vorrebbe dire riscaricare e reinstallare per niente.
fn name_in_use(tag: &str, text: &str, separate: &str) -> String {
    let name = |t: &str| format!("{IMAGE_PREFIX}{tag}:r{:016x}", fnv1a(t));
    let (new, old) = (name(text), name(separate));
    let have = app_images();
    if !have.contains(&new) && have.contains(&old) { old } else { new }
}

/// Impronta FNV-1a a 64 bit (stabile tra versioni, a differenza di DefaultHasher).
fn fnv1a(s: &str) -> u64 {
    s.bytes().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ b as u64).wrapping_mul(0x100000001b3)
    })
}

/// Basi le cui immagini e cache restano: quella del lavoro, quelle di «Automatico» (o la
/// base scelta a mano) per le AppImage e quelle scelte in «Per quale distro» per .deb e .rpm.
fn kept_dists(dist: &Dist) -> Vec<Dist> {
    let all = all_bases();
    let today = today();
    let mut v = vec![dist.clone()];
    let saved = saved_key();
    if custom_base().is_none() && (saved.trim().is_empty() || saved.trim() == AUTO_KEY) {
        v.extend(auto_bases().iter().map(Dist::from_base));
    } else if let (Some(b), _) = resolve_base(&all, &saved, today) {
        v.push(Dist::from_base(&b));
    }
    for k in ["distro_deb", "distro_rpm"] {
        if let Some(key) = crate::config::get_str(k)
            && let Some(b) = all.iter().find(|b| b.key == key && b.supported(today))
        {
            v.push(Dist::from_base(b));
        }
    }
    v
}

/// Giorni senza usarlo dopo i quali un contenitore si toglie da solo.
pub const KEEP_DAYS: u64 = 30;

/// Segno dell'ultimo uso di una base, nella sua cache. Dentro c'è l'immagine di partenza.
const LAST_USE: &str = ".ultimo-uso";

fn mark_used(dist: &Dist) {
    let d = base_cache_of(&dist.tag);
    let _ = std::fs::create_dir_all(&d);
    let _ = std::fs::write(d.join(LAST_USE), &dist.from);
}

/// Quando una base è stata usata l'ultima volta. Fino alla 0.2.9 il segno non c'era: vale la data
/// più recente delle sue cartelle, che ogni lavoro cambia.
fn last_use(cache: &Path) -> Option<std::time::SystemTime> {
    let t = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    t(&cache.join(LAST_USE)).or_else(|| BASE_SUBDIRS.iter().filter_map(|s| t(&cache.join(s))).chain(t(cache)).max())
}

fn is_recent(cache: &Path) -> bool {
    // Un orologio tornato indietro dà una data futura: è comunque recente.
    last_use(cache).is_some_and(|t| t.elapsed().map_or(true, |d| d.as_secs() <= KEEP_DAYS * 86_400))
}

/// Tutte le immagini dell'app.
fn app_images() -> Vec<String> {
    crate::runner::capture(
        "podman",
        &[
            "image",
            "ls",
            "--filter",
            &format!("reference={IMAGE_PREFIX}*"),
            "--format",
            "{{.Repository}}:{{.Tag}}",
        ],
    )
    .unwrap_or_default()
    .lines()
    .map(|l| l.trim().to_string())
    .filter(|l| l.starts_with(IMAGE_PREFIX))
    .collect()
}

/// La base («ubuntu-24.04») di un'immagine dell'app: di compilazione, PC pulito o progetto.
pub fn base_tag_of(image: &str) -> Option<String> {
    if let Some(r) = image.strip_prefix(PROJECT_PREFIX) {
        return r.split_once(':')?.1.rsplit_once("-r").map(|(t, _)| t.to_string());
    }
    let r = image.strip_prefix(IMAGE_PREFIX)?;
    Some(r.strip_prefix("pulito-").unwrap_or(r).rsplit_once(':')?.0.to_string())
}

/// Immagine di compilazione su cui è fatta l'immagine di un progetto.
pub fn is_project_on(project: &str, base_image: &str) -> bool {
    project.starts_with(PROJECT_PREFIX) && project.ends_with(&format!(":{}", project_tag(base_image)))
}

/// Basi presenti sul disco (cache o immagini).
fn present_tags(images: &[String]) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(cache().join("basi"))
        .map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect())
        .unwrap_or_default();
    v.extend(images.iter().filter_map(|i| base_tag_of(i)));
    v.sort();
    v.dedup();
    v
}

/// Perché una base che c'è sul disco non serve più.
#[derive(Debug, PartialEq)]
enum Gone {
    /// La distro è fuori supporto: non si può più scegliere.
    Unsupported,
    /// Non usata da più di [`KEEP_DAYS`] giorni.
    Unused,
}

/// Cosa fare di una base che non è tra quelle scelte: resta (Ok) se è ancora supportata e usata
/// di recente. `from` è l'immagine di partenza scritta nel segno dell'ultimo uso.
fn judge(tag: &str, all: &[Base], today: i64, recent: bool, from: Option<String>) -> Result<Dist, Gone> {
    let known: Vec<&Base> = all.iter().filter(|b| Dist::from_base(b).tag == tag).collect();
    let dist = if let Some(b) = known.iter().find(|b| b.supported(today)) {
        Dist::from_base(b)
    } else if !known.is_empty() {
        return Err(Gone::Unsupported);
    } else {
        // Base indicata a mano con COMPILA_INSTALLA_BASE.
        let from = from.filter(|f| !f.trim().is_empty()).ok_or(Gone::Unused)?;
        Dist { tag: tag.into(), label: from.clone(), from }
    };
    if recent { Ok(dist) } else { Err(Gone::Unused) }
}

/// Basi con un contenitore acceso in questo momento (un'altra finestra dell'app): non si toccano.
fn busy_tags() -> Vec<String> {
    crate::runner::capture("podman", &["ps", "--format", "{{.Image}}"])
        .unwrap_or_default()
        .lines()
        .filter_map(|l| base_tag_of(l.trim()))
        .collect()
}

/// Toglie una base: le sue immagini (prima quelle dei progetti, fatte sopra) e la sua cache.
/// Falso se è in uso adesso.
pub fn remove_base(tag: &str) -> bool {
    if busy_tags().iter().any(|t| t == tag) {
        return false;
    }
    let mut imgs: Vec<String> = app_images().into_iter().filter(|i| base_tag_of(i).as_deref() == Some(tag)).collect();
    imgs.sort_by_key(|i| !is_project_image(i));
    for i in &imgs {
        let _ = std::process::Command::new("podman")
            .args(["rmi", "-f", i])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    remove_cache_dir(&base_cache_of(tag));
    true
}

/// Basi sul disco diverse da quella in uso, dalla meno usata di recente.
pub fn other_bases_lru() -> Vec<String> {
    let current = current_dist().tag;
    let mut v: Vec<(std::time::SystemTime, String)> = present_tags(&app_images())
        .into_iter()
        .filter(|t| *t != current)
        .map(|t| (last_use(&base_cache_of(&t)).unwrap_or(std::time::UNIX_EPOCH), t))
        .collect();
    v.sort();
    v.into_iter().map(|(_, t)| t).collect()
}

/// Nome da mostrare per una base sul disco.
pub fn tag_label(tag: &str) -> String {
    all_bases().iter().find(|b| Dist::from_base(b).tag == tag).map_or_else(|| tag.to_string(), |b| b.name.clone())
}

// ---------------------------------------------------------------------------------------------
// Immagine «con le dipendenze» di ogni progetto: dopo il primo lavoro le librerie -dev
// installate restano lì, e i lavori successivi non le reinstallano.

const PROJECT_PREFIX: &str = "localhost/compila-installa-progetto-";

/// Etichetta delle immagini dei progetti: dice su quale immagine di base sono fatte.
fn project_tag(base_image: &str) -> String {
    base_image
        .strip_prefix(IMAGE_PREFIX)
        .unwrap_or(base_image)
        .replace(':', "-")
}

/// Impronta corta del percorso del progetto.
fn path_hash(dir: &Path) -> String {
    format!("{:016x}", fnv1a(&dir.to_string_lossy()))
}

pub fn project_image(base_image: &str, dir: &Path) -> String {
    format!(
        "{PROJECT_PREFIX}{}:{}",
        path_hash(dir),
        project_tag(base_image)
    )
}

/// Immagine comune ai programmi della stessa famiglia (vedi [`crate::prescan::family`]): il secondo
/// programma KDE trova già installato quasi tutto. Sul disco c'è una volta sola, mentre le
/// immagini dei singoli progetti ripetevano le stesse librerie. Vale come quella di un progetto:
/// stessa etichetta, stesso segno d'uso, stessa pulizia.
fn family_image(base_image: &str, family: &str) -> String {
    format!("{PROJECT_PREFIX}famiglia-{family}:{}", project_tag(base_image))
}

/// Segno dell'ultimo uso dell'immagine di un progetto (per togliere prima le meno usate), nella
/// cache della base su cui è fatta.
pub fn project_stamp(image: &str) -> PathBuf {
    let tag = base_tag_of(image).unwrap_or_else(|| current_dist().tag);
    base_cache_of(&tag).join("progetti").join(stamp_name(image))
}

fn touch_project(image: &str) {
    let p = project_stamp(image);
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = std::fs::write(p, image);
}

fn stamp_name(image: &str) -> String {
    image
        .strip_prefix(PROJECT_PREFIX)
        .unwrap_or(image)
        .replace(':', "_")
}

pub fn is_project_image(image: &str) -> bool {
    image.starts_with(PROJECT_PREFIX)
}

/// Pacchetti di base del contenitore: strumenti di compilazione e ciò che serve
/// a linuxdeploy. libgtk-3-0 serve a Crogiolo stesso.
const BASE_PACKAGES: &[&str] = &[
    "build-essential",
    // rsvg-convert: icona PNG dell'AppImage quando il progetto ha solo l'SVG.
    "librsvg2-bin",
    // mksquashfs: AppImage in gzip, che AppImageLauncher sa leggere.
    "squashfs-tools",
    // Schermo virtuale per provare l'AppImage di un programma grafico prima di consegnarla.
    "xvfb",
    // Sessione D-Bus per la prova di avvio (i programmi KDE a istanza unica la vogliono).
    "dbus",
    "xauth",
    "pkg-config",
    "cmake",
    "meson",
    "ninja-build",
    "autoconf",
    "automake",
    "libtool",
    "gettext",
    "git",
    "ca-certificates",
    "curl",
    "file",
    "python3",
    // Fusi orari: ogni PC li ha, le immagini ridotte no.
    "tzdata",
    "desktop-file-utils",
    "libgtk-3-0",
    "ccache",
];

pub fn available() -> bool {
    crate::detect::which("podman").is_some()
}

pub fn cache() -> PathBuf {
    crate::source::cache_dir().join("contenitore")
}

/// Cache di una base (pacchetti, elenchi, cache dell'app, ccache): ogni base ha la sua, così
/// passando da una all'altra non si riscarica tutto.
pub fn base_cache_of(tag: &str) -> PathBuf {
    cache().join("basi").join(tag)
}

/// Cache della base in uso.
pub fn base_cache() -> PathBuf {
    base_cache_of(&current_dist().tag)
}

/// Librerie scaricate da cargo, go, pip, npm e yarn: uguali per ogni distro, si tengono tra un
/// lavoro e l'altro come i pacchetti (nel contenitore stanno dove quei programmi le cercano).
const LANGUAGE_CACHES: [(&str, &str); 7] = [
    ("cargo-registry", "/root/.cargo/registry"),
    ("cargo-git", "/root/.cargo/git"),
    ("go-mod", "/root/go/pkg/mod"),
    ("pip", "/root/.cache/pip"),
    ("npm", "/root/.npm"),
    ("yarn", "/root/.cache/yarn"),
    ("node-gyp", "/root/.cache/node-gyp"),
];

/// Elenchi dei sorgenti delle altre release, uguali per ogni contenitore.
pub fn shared_lists() -> PathBuf {
    cache().join("elenchi-release")
}

pub fn language_cache() -> PathBuf {
    cache().join("linguaggi")
}

/// Sottocartelle della cache di ogni base.
const BASE_SUBDIRS: [&str; 5] = ["apt", "apt-elenchi", "app", "ccache", "progetti"];

/// Pacchetti di base con i nomi delle distro rpm.
const BASE_PACKAGES_DNF: &[&str] = &[
    "gcc", "gcc-c++", "make", "librsvg2-tools", "squashfs-tools", "xorg-x11-server-Xvfb", "dbus-daemon", "xorg-x11-xauth",
    "pkgconf-pkg-config", "cmake", "meson", "ninja-build", "autoconf", "automake", "libtool", "gettext",
    "git", "ca-certificates", "curl", "file", "python3", "desktop-file-utils", "gtk3", "ccache",
    "dnf-plugins-core", "rpm-build", "findutils", "which", "diffutils", "patch", "tar", "xz", "bzip2",
    "unzip", "zstd", "util-linux",
];
const BASE_PACKAGES_ZYPPER: &[&str] = &[
    "gcc", "gcc-c++", "make", "rsvg-convert", "squashfs", "xvfb-run", "dbus-1", "xauth", "pkg-config", "cmake",
    "meson", "ninja", "autoconf", "automake", "libtool", "gettext-tools", "git", "ca-certificates",
    "curl", "file", "python3", "desktop-file-utils", "gtk3-tools", "libgtk-3-0", "ccache", "rpm-build",
    "findutils", "which", "diffutils", "patch", "tar", "xz", "bzip2", "unzip", "zstd", "util-linux",
    "gzip", "awk",
];

/// Riga che cambia ogni mese per le immagini che seguono l'ultima versione: l'impronta
/// cambia e l'immagine si ricrea (con l'ultima versione della distro).
fn rolling_line(dist: &Dist) -> String {
    if !dist.rolling() {
        return String::new();
    }
    let (y, m, _) = civil_from_days(today());
    format!("# aggiornata: {y}-{m:02}\n")
}

/// Fine della preparazione: via i file di lavoro di apt (vedi [`APT_TEMP`]).
const APT_TEMP_RM: &str = " \\\n && rm -f /var/cache/apt/*.bin";

/// Il contenitore di compilazione, sopra l'immagine `from`: il PC pulito della stessa distro, così
/// la parte uguale (circa 0,5 GB) sta sul disco una volta sola. Con `from` uguale alla distro è il
/// testo di prima della 0.2.11, che serve solo a riconoscere i contenitori fatti allora.
fn containerfile(dist: &Dist, from: &str) -> String {
    let head = format!("FROM {from}\nLABEL io.github.compila_installa=1\n{}", rolling_line(dist));
    match dist.family() {
        Family::Apt => format!(
            "{head}ENV DEBIAN_FRONTEND=noninteractive\n\
             # Teniamo i .deb scaricati: la cartella è condivisa tra un lavoro e l'altro.\n\
             # Gli elenchi dei pacchetti stanno in una cartella condivisa montata a ogni lavoro.\n\
             RUN rm -f /etc/apt/apt.conf.d/docker-clean \\\n \
             && apt-get update \\\n \
             && apt-get install -y --no-install-recommends {} \\\n \
             && rm -rf /var/lib/apt/lists/*{}\n",
            BASE_PACKAGES.join(" "),
            if from == dist.from { "" } else { APT_TEMP_RM },
        ),
        // keepcache: i pacchetti scaricati restano nella cartella condivisa; i sorgenti
        // (per «dnf builddep») si attivano, ma un loro guasto non ferma le installazioni.
        Family::Dnf => format!(
            "{head}RUN echo keepcache=True >> /etc/dnf/dnf.conf \\\n \
             && dnf install -y --setopt=install_weak_deps=False {} \\\n \
             && (dnf config-manager setopt fedora-source.enabled=1 updates-source.enabled=1 fedora-source.skip_if_unavailable=1 updates-source.skip_if_unavailable=1 || true) \\\n \
             && dnf clean all\n",
            BASE_PACKAGES_DNF.join(" "),
        ),
        Family::Zypper => format!(
            "{head}RUN zypper --non-interactive modifyrepo --all --keep-packages \\\n \
             && zypper --non-interactive install --no-recommends {} \\\n \
             && zypper --non-interactive clean --all\n",
            BASE_PACKAGES_ZYPPER.join(" "),
        ),
    }
}

// ---------------------------------------------------------------------------------------------
// «PC pulito»: la stessa distro senza strumenti di sviluppo, con solo ciò che un PC con il
// desktop ha sempre (schermo, GTK, OpenGL, caratteri, audio). L'AppImage finita si avvia lì:
// un plugin o un file preso dal contenitore invece che dall'AppImage lì manca e si vede.

pub const CLEAN_FLAG: &str = "--prova-pulita";

const CLEAN_PACKAGES: &[&str] = &[
    "xvfb",
    // Sessione D-Bus per la prova di avvio (i programmi KDE a istanza unica la vogliono).
    "dbus",
    "tzdata",
    "xauth",
    "libgtk-3-0",
    "libgl1",
    "libegl1",
    "libgl1-mesa-dri",
    "libharfbuzz0b",
    "libfribidi0",
    "libfontconfig1",
    "fonts-dejavu-core",
    "shared-mime-info",
    "libasound2",
    // Client dei servizi audio che ogni desktop ha (PipeWire, PulseAudio): l'AppImage li
    // prende dal PC, come i driver grafici.
    "libpipewire-0.3-0",
    "libpulse0",
    // Il servizio, per provare i programmi che usano JACK (vedi jack.rs).
    "pipewire",
    "pipewire-alsa",
    "wireplumber",
];

const CLEAN_PACKAGES_DNF: &[&str] = &[
    "xorg-x11-server-Xvfb", "dbus-daemon", "xorg-x11-xauth", "gtk3", "libglvnd-glx", "libglvnd-egl",
    "mesa-dri-drivers", "harfbuzz", "fribidi", "fontconfig", "dejavu-sans-fonts", "shared-mime-info",
    "alsa-lib", "pipewire-libs", "pipewire", "wireplumber", "pulseaudio-libs", "which", "file",
];
const CLEAN_PACKAGES_ZYPPER: &[&str] = &[
    "xvfb-run", "dbus-1", "xauth", "libgtk-3-0", "libGL1", "libEGL1", "Mesa-dri", "libharfbuzz0",
    "libfribidi0", "fontconfig", "dejavu-fonts", "shared-mime-info", "libasound2", "libpipewire-0_3-0", "pipewire", "wireplumber",
    "libpulse0", "which", "file",
];

/// Il PC pulito. Con `docs` vero è il testo di prima della 0.2.11, con la documentazione.
fn clean_containerfile(dist: &Dist, docs: bool) -> String {
    let no_docs = if docs {
        String::new()
    } else {
        let lines: Vec<String> = NO_DOCS.lines().map(|l| format!("'{l}'")).collect();
        format!("printf '%s\\n' {} >/etc/dpkg/dpkg.cfg.d/compila-installa \\\n && ", lines.join(" "))
    };
    let head = format!("FROM {}\nLABEL io.github.compila_installa=1\n{}", dist.from, rolling_line(dist));
    match dist.family() {
        Family::Apt => format!(
            "{head}ENV DEBIAN_FRONTEND=noninteractive\n\
             # Dalle release con time_t a 64 bit alcune librerie hanno il nome con «t64».\n\
             RUN {no_docs}apt-get update \\\n \
             && p=''; for x in {}; do \
                  if apt-cache show \"${{x}}t64\" >/dev/null 2>&1; then p=\"$p ${{x}}t64\"; elif apt-cache show \"$x\" >/dev/null 2>&1; then p=\"$p $x\"; fi; \
                done \\\n \
             && apt-get install -y --no-install-recommends $p \\\n \
             && rm -rf /var/lib/apt/lists/*{}\n",
            CLEAN_PACKAGES.join(" "),
            if docs { "" } else { APT_TEMP_RM },
        ),
        Family::Dnf => format!(
            "{head}RUN dnf install -y --setopt=install_weak_deps=False {} && dnf clean all\n",
            CLEAN_PACKAGES_DNF.join(" "),
        ),
        Family::Zypper => format!(
            "{head}RUN zypper --non-interactive install --no-recommends {} && zypper --non-interactive clean --all\n",
            CLEAN_PACKAGES_ZYPPER.join(" "),
        ),
    }
}

fn clean_image(dist: &Dist) -> String {
    name_in_use(&format!("pulito-{}", dist.tag), &clean_containerfile(dist, false), &clean_containerfile(dist, true))
}

fn new_clean_image(dist: &Dist) -> String {
    format!("{IMAGE_PREFIX}pulito-{}:r{:016x}", dist.tag, fnv1a(&clean_containerfile(dist, false)))
}

/// Il Containerfile da usare davvero: come `text`, ma i pacchetti e gli elenchi scaricati stanno
/// nella cartella condivisa della base, montata durante la preparazione. Rifare un contenitore, o
/// preparare il PC pulito, non riscarica quello che c'è già. Il nome dell'immagine viene sempre
/// da `text`: le immagini già fatte restano valide.
fn with_shared_cache(family: Family, text: &str) -> String {
    // Byte ricevuti prima e dopo: la rete della preparazione può essere quella del PC.
    const COUNT: &str = "RUN rx() { s=0; while read -r i b x; do case \"$i\" in lo:) ;; *:) s=$((s+b));; esac; done < /proc/net/dev; echo $s; }; \
         rx0=$(rx); ";
    const REPORT: &str = "echo \"  ⬇ Scaricati da internet per preparare questo contenitore: $((($(rx)-rx0)/1000000)) MB\"";
    let t = match family {
        Family::Apt => text
            .replace(
                "RUN ",
                "RUN exec 9>/var/cache/apt/archives/.compila-installa.lock; flock -w 3600 9 || true; \
                 rm -f /etc/apt/apt.conf.d/docker-clean; ",
            )
            .replace("apt-get update", "apt-get update -o APT::Get::List-Cleanup=0")
            .replace("rm -rf /var/lib/apt/lists/*", &format!("touch {LISTS_STAMP}")),
        Family::Dnf => text
            .replace("install -y --setopt=install_weak_deps=False", "install -y --setopt=keepcache=True --setopt=install_weak_deps=False")
            .replace("dnf clean all", "true"),
        Family::Zypper => text
            .replace("zypper --non-interactive install", "zypper --non-interactive modifyrepo --all --keep-packages && zypper --non-interactive install")
            .replace("zypper --non-interactive clean --all", "rm -rf /var/cache/zypp/solv/*"),
    };
    format!("{} \\\n && {REPORT}\n", t.trim_end().replacen("RUN ", COUNT, 1))
}

/// Un'immagine vecchia della stessa base da completare invece di ripartire da zero: il nuovo
/// Containerfile installa solo i pacchetti che mancano. Per le distro che cambiano di continuo
/// solo se è di questo mese, altrimenti si riparte dalla distro aggiornata.
fn reusable_parent(dist: &Dist, wanted: &str, images: &[String]) -> Option<String> {
    let name = wanted.rsplit_once(':')?.0;
    let old = images.iter().find(|i| i.as_str() != wanted && i.rsplit_once(':').is_some_and(|(n, _)| n == name))?;
    if dist.rolling() {
        let created = crate::runner::capture("podman", &["image", "inspect", "--format", "{{.Created.Format \"2006-01\"}}", old])?;
        let (y, m, _) = civil_from_days(today());
        if created.trim() != format!("{y}-{m:02}") {
            return None;
        }
    }
    Some(old.clone())
}

/// Prepara un'immagine: se c'è, completa `parent`; se non riesce o non c'è, parte da zero.
fn image_build_step(title: &str, dist: &Dist, image: &str, text: &str, ctx_dir: &Path, parent: Option<&str>) -> std::io::Result<Step> {
    let (cache_a, cache_b) = dist.cache_dirs();
    let bcache = base_cache_of(&dist.tag);
    let (a, b) = (bcache.join("apt"), bcache.join("apt-elenchi"));
    for d in [ctx_dir, &a, &b] {
        std::fs::create_dir_all(d)?;
    }
    let text = with_shared_cache(dist.family(), text);
    // Niente «--pull=missing/never/newer»: `podman build` li accetta solo dalla versione 4 (la 3.4 di
    // Ubuntu 22.04 e Mint 21 si ferma). Senza opzione ogni versione scarica solo ciò che manca.
    let build = |file: &Path| {
        crate::pkgmgr::shell_join(&[
            "podman".into(), "build".into(),
            "--security-opt".into(), "label=disable".into(),
            "-v".into(), format!("{}:{cache_a}", a.display()),
            "-v".into(), format!("{}:{cache_b}", b.display()),
            "-t".into(), image.into(),
            "-f".into(), file.display().to_string(),
            ctx_dir.display().to_string(),
        ])
    };
    // Un file per distro: due finestre dell'app insieme non se lo sovrascrivono a vicenda.
    let file = ctx_dir.join(format!("Containerfile.{}", dist.tag));
    std::fs::write(&file, &text)?;
    let local = text.starts_with(&format!("FROM {IMAGE_PREFIX}"));
    let mut script = build(&file);
    if dist.rolling() && !local {
        // Distro che cambia di continuo: prima la versione di oggi (si scaricano solo i pezzi
        // cambiati). Se il sito non risponde va bene quella che c'è già.
        let from = crate::pkgmgr::shell_join(std::slice::from_ref(&dist.from));
        script = format!("{{ podman pull -q {from} >/dev/null || podman image exists {from}; }} && {{ {script}; }}");
    }
    if let Some(old) = parent {
        let file = ctx_dir.join(format!("Containerfile.{}.aggiorna", dist.tag));
        let rest = text.split_once('\n').map_or("", |(_, r)| r);
        std::fs::write(&file, format!("FROM {old}\n{rest}"))?;
        let q = crate::pkgmgr::shell_join(&[old.to_string()]);
        script = format!(
            "echo '  Il contenitore di prima è quasi uguale: aggiungo solo quello che manca.'; \
             {} || {{ echo '  Non è bastato: lo rifaccio da zero.'; {script}; }} || exit 1; \
             podman rmi -f {q} >/dev/null 2>&1; true",
            build(&file)
        );
    }
    Ok(Step::user(title, "sh", vec!["-c".into(), script], None))
}

/// Prepara il PC pulito `image`.
fn clean_build_step(dist: &Dist, image: &str, images: &[String]) -> std::io::Result<Step> {
    image_build_step(
        &format!("Preparazione del PC pulito di prova {} (solo la prima volta)", dist.label),
        dist,
        image,
        &clean_containerfile(dist, false),
        &cache().join("immagine-pulita"),
        reusable_parent(dist, image, images).as_deref(),
    )
}

/// Passi sul sistema per provare un'AppImage su un «PC pulito»: l'immagine (una volta sola)
/// e l'avvio dell'app senza finestra, che prova e confronta con il riferimento.
pub fn clean_steps(
    appimage: &Path,
    reference: &Path,
    result_dir: &Path,
) -> std::io::Result<Vec<Step>> {
    // Nelle prove (cargo test) il programma da usare nel contenitore è indicato a parte.
    let exe = match std::env::var("CI_EXE") {
        Ok(e) if cfg!(test) => PathBuf::from(e),
        _ => own_program()?,
    };
    let dist = current_dist();
    let image = clean_image(&dist);
    let mut steps = Vec::new();
    if !image_exists(&image) {
        steps.push(clean_build_step(&dist, &image, &app_images())?);
    }
    let name = appimage
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "prova.AppImage".into());
    let inside_app = format!("/prova/{name}");
    steps.push(Step::user(
        &format!("Prova dell'AppImage su un PC pulito ({})", dist.label),
        "podman",
        vec![
            "run".into(),
            "--rm".into(),
            "--init".into(),
            "--security-opt".into(),
            "label=disable".into(),
            "-v".into(),
            format!("{}:{inside_app}:ro", appimage.display()),
            "-v".into(),
            format!("{}:/prova/riferimento:ro", reference.display()),
            "-v".into(),
            format!("{}:/prova/esito", result_dir.display()),
            "-v".into(),
            format!("{}:/usr/local/bin/compila-installa:ro", exe.display()),
            "-e".into(),
            "APPIMAGE_EXTRACT_AND_RUN=1".into(),
            "-e".into(),
            format!("{}={}", crate::cpulimit::ENV, crate::cpulimit::percent()),
            image,
            "compila-installa".into(),
            CLEAN_FLAG.into(),
            inside_app,
            "/prova/riferimento".into(),
            "/prova/esito".into(),
        ],
        None,
    ));
    Ok(steps)
}

/// Perché un pacchetto non si può provare sulla distro del contenitore scelto (il formato è di
/// un'altra famiglia). Non se ne prepara un'altra solo per la prova.
pub fn cannot_check(pkg: &Path) -> Option<String> {
    let dist = current_dist();
    let ext = pkg.extension()?.to_string_lossy().to_string();
    let fits = match dist.family() {
        Family::Apt => ext == "deb",
        Family::Dnf | Family::Zypper => ext == "rpm",
    };
    (!fits).then(|| format!("un .{ext} non si installa su {}, la distro del contenitore scelto.", dist.label))
}

/// Prova d'installazione di un .deb/.rpm creato nel contenitore: lo installa con il gestore
/// dei pacchetti nell'immagine di partenza della sua distro (nessuna libreria in più), poi
/// controlla che ogni programma e libreria del pacchetto trovi tutte le sue librerie. Così un
/// «Depends» mancante si vede qui e non sul PC di chi lo installa.
pub fn install_check_steps(pkg: &Path) -> Vec<Step> {
    let dist = current_dist();
    let name = pkg.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let inside = format!("/prova/{name}");
    let q = crate::pkgmgr::shell_join(std::slice::from_ref(&inside));
    let (install, list) = match dist.family() {
        Family::Apt => (
            format!(
                // La cache è la stessa degli altri lavori: in fila anche qui (vedi pkgmgr::apt_lock_prefix).
                "rm -f /etc/apt/apt.conf.d/docker-clean; L='flock -w 3600 /var/cache/apt/archives/.compila-installa.lock'; \
                 U='apt-get update -qq -o APT::Get::List-Cleanup=0'; I='apt-get install -y --no-install-recommends'; \
                 export DEBIAN_FRONTEND=noninteractive; \
                 [ -n \"$(find {LISTS_STAMP} -mmin -{fresh} 2>/dev/null)\" ] || $L $U >/dev/null 2>&1; \
                 $L $I {q} || {{ $L $U >/dev/null 2>&1; $L $I {q}; }}",
                fresh = LISTS_MAX_AGE_SECS / 60
            ),
            format!("dpkg-deb -c {q} | awk '{{print $6}}' | sed 's#^\\.##'"),
        ),
        Family::Dnf => (format!("dnf install -y --setopt=install_weak_deps=False {q}"), format!("rpm -qlp {q}")),
        Family::Zypper => (
            format!("zypper --non-interactive install --allow-unsigned-rpm --no-recommends {q}"),
            format!("rpm -qlp {q}"),
        ),
    };
    let script = format!(
        "{{ {install}; }} >/tmp/inst.log 2>&1 || {{ tail -n 25 /tmp/inst.log; echo '✘ Il pacchetto non si installa'; exit 1; }}\n\
         bad=0; n=0\n\
         for f in $({list}); do\n\
           [ -f \"$f\" ] || continue\n\
           case \"$(head -c 4 \"$f\" 2>/dev/null | tr -d '\\000')\" in *ELF*) ;; *) continue;; esac\n\
           n=$((n+1)); miss=$(ldd \"$f\" 2>/dev/null | grep 'not found' | awk '{{print $1}}' | tr '\\n' ' ')\n\
           [ -n \"$miss\" ] && {{ echo \"✘ $f: mancano $miss\"; bad=1; }}\n\
         done\n\
         [ $bad = 0 ] && echo \"✔ Installato su {label} senza altro: $n programmi e librerie trovano tutto quello che serve\"\n\
         exit $bad\n",
        label = dist.label,
    );
    let (cache_a, cache_b) = dist.cache_dirs();
    let bcache = base_cache_of(&dist.tag);
    vec![Step::user(
        &format!("Prova d'installazione del pacchetto su {} pulita", dist.label),
        "podman",
        vec![
            "run".into(),
            "--rm".into(),
            "--pull=missing".into(),
            "--security-opt".into(),
            "label=disable".into(),
            "-v".into(),
            format!("{}:{inside}:ro", pkg.display()),
            "-v".into(),
            format!("{}:{cache_a}", bcache.join("apt").display()),
            "-v".into(),
            format!("{}:{cache_b}", bcache.join("apt-elenchi").display()),
            dist.from.clone(),
            "sh".into(),
            "-c".into(),
            script,
        ],
        None,
    )]
}

/// Cartella che nel contenitore diventa /tmp: deve essere scrivibile da tutti come /tmp
/// (1777). apt scarica e controlla le firme come utente _apt: con 0755 (umask) fallisce
/// «Couldn't create temporary file /tmp/apt.conf.… for passing config to apt-key».
pub fn make_job_tmp(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o1777))
}

/// Esiste già l'immagine?
fn image_exists(image: &str) -> bool {
    std::process::Command::new("podman")
        .args(["image", "exists", image])
        .status()
        .is_ok_and(|s| s.success())
}

/// Passi da eseguire sul sistema: prepara l'immagine (una volta sola) e lancia il lavoro.
/// Ritorna anche le note da mostrare nel log (per esempio il cambio di base).
pub fn steps(
    dir: &Path,
    sys: BuildSystem,
    name: &str,
    version: &str,
    out: &Path,
    resume: bool,
    package_only: bool,
) -> std::io::Result<(Vec<Step>, Vec<String>)> {
    let exe = own_program()?;
    let dist = current_dist();
    let image = image(&dist);
    let mut notes = vec![format!("Contenitore: {}", dist.label)];
    if custom_base().is_none()
        && let Some(w) = current_base().1
    {
        notes.push(w);
    }
    if crate::detect::arch_profile() == crate::detect::ArchProfile::Native {
        notes.push(
            "⚠ Architettura native (Solo questo PC): l'AppImage potrebbe non partire su altri \
             PC. Per distribuirla scegli x86-64 (Universale) nelle Impostazioni."
                .into(),
        );
    }
    let cache = cache();
    // Cartella della versione 0.1.6/0.1.7: non serve più.
    let _ = crate::cleanup::remove_tree(&crate::source::cache_dir().join("debian12"));
    // Cambio di base: la cache dei pacchetti e l'indice della vecchia distro non servono.
    let marker = cache.join("distribuzione");
    let previous = std::fs::read_to_string(&marker).unwrap_or_default();
    let previous = previous.trim();
    // Fino alla 0.2.6 la cache era una sola, direttamente in «contenitore»: diventa quella
    // della base con cui era stata fatta.
    if !previous.is_empty() {
        for sub in BASE_SUBDIRS {
            let old = cache.join(sub);
            if old.exists() {
                let new = base_cache_of(previous).join(sub);
                if new.exists() || std::fs::create_dir_all(base_cache_of(previous)).is_err()
                    || std::fs::rename(&old, &new).is_err()
                {
                    remove_cache_dir(&old);
                }
            }
        }
    }
    let auto = is_auto();
    // Basi che restano: quelle di «Automatico» (o quella scelta a mano) e quelle scelte per
    // .deb/.rpm. Le altre non servono più.
    let mut kept = kept_dists(&dist);
    // Restano anche le basi usate negli ultimi KEEP_DAYS giorni: chi passa da una all'altra non
    // le rifà ogni volta.
    let images = app_images();
    let present = present_tags(&images);
    let all = all_bases();
    let mut gone: Vec<(String, Gone)> = Vec::new();
    for t in &present {
        if kept.iter().any(|d| d.tag == *t) {
            continue;
        }
        let c = base_cache_of(t);
        let from = std::fs::read_to_string(c.join(LAST_USE)).ok();
        // Immagine senza cache (cartella della cache cambiata o svuotata): non si sa quando è
        // stata usata, si conta da adesso.
        let recent = !c.exists() || is_recent(&c);
        match judge(t, &all, crate::container::today(), recent, from) {
            Ok(d) => {
                if !c.exists() {
                    mark_used(&d);
                }
                kept.push(d);
            }
            Err(why) => gone.push((t.clone(), why)),
        }
    }
    if !gone.is_empty() {
        let busy = busy_tags();
        gone.retain(|(t, _)| !busy.contains(t));
    }
    let keep_tags: Vec<String> = kept.iter().map(|d| d.tag.clone()).collect();
    if !previous.is_empty() && previous != dist.tag {
        if auto || package_target().is_some() {
            notes.push(format!("Contenitore per questo progetto: {} (scelto dall'app).", dist.label));
        } else if keep_tags.iter().any(|t| t == previous) {
            notes.push(format!(
                "Contenitore cambiato ({} → {}): quello di prima resta pronto, se torni indietro non si rifà.",
                tag_label(previous), dist.label
            ));
        }
    }
    for (t, why) in &gone {
        let name = tag_label(t);
        notes.push(match why {
            Gone::Unsupported => format!("Contenitore {name}: la distro non è più supportata, lo elimino."),
            Gone::Unused => format!("Contenitore {name}: non usato da più di {KEEP_DAYS} giorni, lo elimino per liberare spazio."),
        });
        remove_cache_dir(&base_cache_of(t));
    }
    mark_used(&dist);
    let bcache = base_cache_of(&dist.tag);
    let build_ctx = cache.join("immagine");
    let apt_cache = bcache.join("apt");
    let apt_lists = bcache.join("apt-elenchi");
    let app_cache = bcache.join("app");
    let ccache = bcache.join("ccache");
    for d in [&build_ctx, &apt_cache, &apt_lists, &app_cache, &ccache] {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(&marker, &dist.tag)?;
    // linuxdeploy scaricato dall'app sta nella cache: la montiamo anche nel contenitore.
    let host_tools = crate::package::tools_dir();
    std::fs::create_dir_all(&host_tools)?;

    let mut steps = Vec::new();
    // Immagini vecchie (altra oldstable o altra versione dell'app) e la loro base Debian.
    // Con «Automatico» restano le immagini di tutte le basi tra cui sceglie.
    let keep: Vec<String> = kept
        .iter()
        .flat_map(|d| [self::image(d), clean_image(d)])
        .chain([image.clone(), clean_image(&dist)])
        .collect();
    // Da completare invece di rifare: si toglie solo dopo che la nuova è pronta.
    let parent = if images.contains(&image) { None } else { reusable_parent(&dist, &image, &images) };
    let clean_parent = reusable_parent(&dist, &clean_image(&dist), &images).filter(|_| !images.contains(&clean_image(&dist)));
    let busy_or_gone: Vec<&String> = gone.iter().map(|(t, _)| t).collect();
    let olds: Vec<String> = images
        .iter()
        .filter(|i| !keep.contains(i) && Some(*i) != parent.as_ref() && Some(*i) != clean_parent.as_ref())
        // Le immagini dei progetti fatte sopra le immagini che restano, restano anche loro.
        .filter(|i| !keep.iter().any(|k| is_project_on(i, k)))
        // Una base in uso in un'altra finestra non si tocca adesso.
        .filter(|i| base_tag_of(i).is_none_or(|t| keep_tags.contains(&t) || busy_or_gone.contains(&&t)))
        .cloned()
        .collect();
    let outdated: Vec<String> = {
        let mut v: Vec<String> = olds
            .iter()
            .chain(parent.iter())
            .filter(|i| !is_project_image(i))
            .filter_map(|i| base_tag_of(i))
            .filter(|t| keep_tags.contains(t))
            .map(|t| tag_label(&t))
            .collect();
        v.sort();
        v.dedup();
        v
    };
    if !outdated.is_empty() {
        notes.push(format!(
            "Contenitori da aggiornare ({}): l'app o la distro sono cambiate. I pacchetti già scaricati restano.",
            outdated.join(", ")
        ));
    }
    if !olds.is_empty() {
        let mut cmd = String::new();
        for img in &olds {
            cmd.push_str(&format!(
                "podman rmi -f {} >/dev/null 2>&1; ",
                crate::pkgmgr::shell_join(std::slice::from_ref(img))
            ));
            if let Some(old) = img
                .strip_prefix(&format!("{IMAGE_PREFIX}debian-"))
                .and_then(|r| r.split(':').next())
                .filter(|c| {
                    !keep_tags.contains(&format!("debian-{c}")) && c.chars().all(|ch| ch.is_ascii_lowercase())
                })
            {
                cmd.push_str(&format!(
                    "podman rmi docker.io/library/debian:{old} >/dev/null 2>&1; "
                ));
            }
        }
        cmd.push_str("true");
        steps.push(Step::user(
            "Rimozione dei contenitori vecchi",
            "sh",
            vec!["-c".into(), cmd],
            None,
        ));
    }
    if !images.contains(&image) {
        // Il contenitore si fa sopra il PC pulito, che serve comunque per la prova finale.
        let clean = clean_image(&dist);
        if !images.contains(&clean) {
            steps.push(clean_build_step(&dist, &clean, &images)?);
        }
        steps.push(image_build_step(
            &format!("Preparazione del contenitore {} (solo la prima volta)", dist.label),
            &dist,
            &image,
            &containerfile(&dist, &clean),
            &build_ctx,
            parent.as_deref(),
        )?);
    }

    let vol = |host: &Path, inside: &str, ro: bool| {
        format!(
            "{}:{}{}",
            host.display(),
            inside,
            if ro { ":ro" } else { "" }
        )
    };
    let d = dir.display().to_string();
    // Con le cartelle accanto: il progetto può essere una parte dell'archivio.
    let top = crate::source::archive_top(dir);
    let o = out.display().to_string();
    // Nome del contenitore di lavoro: serve per metterlo in pausa.
    let ctr_name = format!(
        "compila-installa-lavoro-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    );
    let job_tmp = cache.join("tmp").join(&ctr_name);
    make_job_tmp(&job_tmp)?;
    // Il contenitore non vede la cartella dei pacchetti dell'utente (di solito Scaricati, con i suoi
    // file): scrive in una vuota, accanto, e a lavoro riuscito si sposta solo il pacchetto.
    let ready = out.join(format!(".{ctr_name}"));
    remove_dead_jobs(out);
    std::fs::create_dir_all(&ready)?;
    let _ = std::fs::remove_file(new_deps_marker(&app_cache, &ctr_name));
    // Immagine del progetto con le dipendenze già installate, se c'è.
    let own = project_image(&image, dir);
    let mut shared = family_image(&image, crate::prescan::family(dir));
    // Un .deb o .rpm dichiara le dipendenze di cui il programma ha bisogno mentre gira: se una è già
    // nel contenitore perché serviva a un altro programma, qui non se ne accorge nessuno. Si parte
    // sempre dal contenitore senza dipendenze (i pacchetti sono in cache). Per le AppImage lo
    // scopre la prova sul PC pulito.
    let from_scratch = package_target().is_some() && !resume && !package_only;
    let run_image = if from_scratch {
        image.clone()
    } else if image_exists(&own) {
        notes.push("Dipendenze del progetto già pronte nel contenitore: non le reinstallo.".into());
        shared.clone_from(&own);
        own.clone()
    } else if image_exists(&shared) {
        notes.push("Parto dalle dipendenze già pronte per i programmi dello stesso tipo: installo solo quelle che mancano.".into());
        shared.clone()
    } else {
        image.clone()
    };
    if run_image != image {
        touch_project(&run_image);
    }
    let mut args: Vec<String> = vec![
        "run".into(),
        // Niente --rm: alla fine si salvano le dipendenze installate (passo di chiusura).
        "--init".into(),
        "--name".into(),
        ctr_name.clone(),
        // Su Fedora (SELinux) evita di rietichettare le tue cartelle.
        "--security-opt".into(),
        "label=disable".into(),
        "-v".into(),
        vol(&top, &top.display().to_string(), false),
        "-v".into(),
        vol(&ready, &o, false),
        "-v".into(),
        vol(&exe, "/usr/local/bin/compila-installa", true),
        "-v".into(),
        vol(&apt_cache, dist.cache_dirs().0, false),
        "-v".into(),
        vol(&apt_lists, dist.cache_dirs().1, false),
        "-v".into(),
        vol(&app_cache, "/root/.cache/compila-installa", false),
        // /tmp fuori dal contenitore: i file temporanei (AppImage estratte, prove di avvio)
        // non finiscono nell'immagine salvata e la chiusura resta veloce.
        "-v".into(),
        vol(&job_tmp, "/tmp", false),
        "-e".into(),
        format!("{JOB_ENV}={ctr_name}"),
        "-v".into(),
        vol(&ccache, "/root/.cache/ccache", false),
        "-e".into(),
        "CCACHE_DIR=/root/.cache/ccache".into(),
        // ccache resta dentro il limite di spazio del contenitore.
        "-e".into(),
        format!("CCACHE_MAXSIZE={}G", ccache_max_gb()),
        "-v".into(),
        vol(
            &host_tools,
            "/root/.cache/compila-installa/strumenti",
            // Sola lettura: linuxdeploy serve a tutte le AppImage, un progetto non deve poterlo cambiare.
            true,
        ),
        "-e".into(),
        "APPIMAGE_EXTRACT_AND_RUN=1".into(),
        // Makefile che chiamano «pip install»: nel contenitore si può (errore
        // «externally-managed-environment» delle distro recenti).
        "-e".into(),
        "PIP_BREAK_SYSTEM_PACKAGES=1".into(),
        "-e".into(),
        "PIP_ROOT_USER_ACTION=ignore".into(),
        "-e".into(),
        format!("COMPILA_INSTALLA_CORE={}", crate::detect::cores()),
        "-e".into(),
        format!("{}={}", crate::cpulimit::ENV, crate::cpulimit::percent()),
        "-e".into(),
        format!("{}={}", crate::translations::LANG_ENV, crate::translations::system_languages()),
        "-e".into(),
        format!("COMPILA_INSTALLA_TUTTI_CORE={}", crate::detect::all_cores()),
        "-e".into(),
        format!("{AUTO_ENV}={}", u8::from(is_auto())),
        "-e".into(),
        format!("{FORMAT_ENV}={}", package_target().map(|t| t.1).unwrap_or("appimage")),
        "-e".into(),
        format!("{DISTRO_ENV}={}", package_target().map(|t| file_tag(&t.0)).unwrap_or_default()),
        "-e".into(),
        format!("{}={}", crate::source::OURS_ENV, u8::from(crate::source::is_ours(dir))),
        "-e".into(),
        format!(
            "{}={}",
            crate::detect::ARCH_ENV,
            crate::detect::arch_profile().key()
        ),
        "-e".into(),
        format!(
            "{}={}",
            crate::detect::FAST_LINKER_ENV,
            crate::detect::linker_mode().key()
        ),
        "-e".into(),
        format!(
            "{}={}",
            crate::detect::OPTIONAL_ENV,
            if crate::detect::optional_features() {
                1
            } else {
                0
            }
        ),
        "-e".into(),
        format!(
            "{}={}",
            crate::compat::ENV,
            if crate::compat::enabled() { 1 } else { 0 }
        ),
        "-e".into(),
        format!(
            "COMPILA_INSTALLA_PRIORITA_BASSA={}",
            if crate::cleanup::low_priority() { 1 } else { 0 }
        ),
    ];
    let lists = shared_lists();
    std::fs::create_dir_all(&lists)?;
    args.push("-v".into());
    args.push(vol(&lists, crate::newer::SHARED_LISTS, false));
    for (sub, inside) in LANGUAGE_CACHES {
        let p = language_cache().join(sub);
        std::fs::create_dir_all(&p)?;
        args.push("-v".into());
        args.push(vol(&p, inside, false));
    }
    // Il proxy del PC com'è adesso. L'immagine salvata del progetto conserva quello del giorno in
    // cui è stata creata, e podman gli darebbe la precedenza: i download fallirebbero. Senza
    // proxy sul PC la variabile si passa vuota, che annulla quella vecchia.
    for k in PROXY_VARS {
        args.push("-e".into());
        args.push(format!("{k}={}", std::env::var(k).unwrap_or_default()));
    }
    args.extend([
        "-w".into(),
        d.clone(),
        run_image.clone(),
        "compila-installa".into(),
        HEADLESS_FLAG.into(),
        d,
        sys.id().into(),
        name.into(),
        version.into(),
        o,
    ]);
    // Core e uso massimo della CPU: li applica l'app sul sistema (si possono cambiare a lavoro
    // avviato), scegliendo le CPU su cui gira il contenitore e con `cpulimit`.
    if package_only {
        args.push(PACKAGE_ONLY_ARG.into());
    } else if resume {
        args.push(RESUME_ARG.into());
    }
    let mut run = Step::user(
        &format!("Compilazione e AppImage nel contenitore {}", dist.label),
        "podman",
        args,
        None,
    );
    run.container = Some(ctr_name.clone());
    steps.push(run);
    steps.push(deliver_step(&ready, out));
    steps.push(finish_step(&ctr_name, &own, &shared, &ready));
    Ok((steps, notes))
}

// ---------------------------------------------------------------------------------------------
// Dentro il contenitore: elenco dei pacchetti conservato tra un lavoro e l'altro.

/// Variabili con cui i programmi leggono il proxy.
const PROXY_VARS: &[&str] = &[
    "http_proxy", "https_proxy", "ftp_proxy", "no_proxy", "HTTP_PROXY", "HTTPS_PROXY", "FTP_PROXY", "NO_PROXY",
];

/// Segno dell'ultimo aggiornamento degli elenchi (sta nella cartella condivisa).
const LISTS_STAMP: &str = "/var/lib/apt/lists/.compila-installa-aggiornato";
/// Ogni quanto riscaricare gli elenchi: una volta al giorno (da 10 a 50 MB). Se nel frattempo un
/// pacchetto è sparito, l'installazione fallita li aggiorna e riprova.
const LISTS_MAX_AGE_SECS: u64 = 24 * 3600;

/// Cartelle che nessuno legge nel contenitore: guide, pagine di manuale, documentazione delle
/// librerie. dpkg salta quei file (le licenze restano), come nelle immagini ridotte delle distro.
const NO_DOCS: &str = "# compila-installa: niente documentazione nel contenitore\n\
    path-exclude=/usr/share/doc/*\n\
    path-include=/usr/share/doc/*/copyright\n\
    path-exclude=/usr/share/man/*\n\
    path-exclude=/usr/share/info/*\n\
    path-exclude=/usr/share/gtk-doc/html/*\n\
    path-exclude=/usr/share/help/*\n\
    path-exclude=/usr/share/qt5/doc/*\n\
    path-exclude=/usr/share/qt6/doc/*\n\
    path-exclude=/usr/share/qch/*\n";

/// I file di lavoro di apt (100 MB, li rifà da sé in un paio di secondi) in /tmp, che non fa parte
/// dell'immagine: altrimenti ogni immagine salvata ne contiene una copia.
const APT_TEMP: &str = "// compila-installa: file di lavoro fuori dall'immagine salvata\n\
    Dir::Cache::pkgcache \"/tmp/.compila-installa-pkgcache.bin\";\n\
    Dir::Cache::srcpkgcache \"/tmp/.compila-installa-srcpkgcache.bin\";\n";

/// Dentro il contenitore, prima di installare: niente file inutili (vedi [`NO_DOCS`] e
/// [`APT_TEMP`]). Si scrive a ogni lavoro invece che nell'immagine, così i contenitori già fatti
/// non si rifanno.
pub fn save_space() {
    for (dir, text) in [("/etc/dpkg/dpkg.cfg.d", NO_DOCS), ("/etc/apt/apt.conf.d", APT_TEMP)] {
        let dir = Path::new(dir);
        if inside() && dir.is_dir() {
            let _ = std::fs::write(dir.join("compila-installa"), text);
        }
    }
}

/// Siamo dentro un contenitore podman?
pub fn inside() -> bool {
    Path::new("/run/.containerenv").exists()
}

/// Gli elenchi ci sono e sono recenti: niente `apt-get update`.
pub fn apt_lists_fresh() -> bool {
    let recent = std::fs::metadata(LISTS_STAMP)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age.as_secs() < LISTS_MAX_AGE_SECS);
    let names: Vec<String> = std::fs::read_dir("/var/lib/apt/lists")
        .map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect())
        .unwrap_or_default();
    let has_lists = names.iter().any(|n| n.contains("_Packages"));
    recent && has_lists && (lists_match_release(&names, &os_codename()) || lists_match_sources(&names))
}

/// Debian Testing: il codename (forky) non è il nome della suite negli elenchi («testing»):
/// vanno bene anche le suite scritte nei file dei repository.
fn lists_match_sources(names: &[String]) -> bool {
    let mut suites: Vec<String> = Vec::new();
    if let Ok(rd) = std::fs::read_dir("/etc/apt/sources.list.d") {
        for e in rd.flatten() {
            let text = std::fs::read_to_string(e.path()).unwrap_or_default();
            for l in text.lines() {
                if let Some(v) = l.strip_prefix("Suites:") {
                    suites.extend(v.split_whitespace().map(|x| x.split('-').next().unwrap_or(x).to_string()));
                }
            }
        }
    }
    !suites.is_empty()
        && names
            .iter()
            .filter_map(|n| n.split_once("_dists_").map(|(_, r)| r))
            .all(|r| suites.iter().any(|s| r.starts_with(&format!("{s}_")) || r.starts_with(&format!("{s}-"))))
}

/// Nome in codice della distro del contenitore (jammy, noble, bookworm…).
fn os_codename() -> String {
    std::fs::read_to_string("/etc/os-release")
        .unwrap_or_default()
        .lines()
        .find_map(|l| l.strip_prefix("VERSION_CODENAME="))
        .map(|v| v.trim_matches('"').to_string())
        .unwrap_or_default()
}

/// Gli elenchi sono tutti di questa release? Dopo un cambio di base (o una pulizia riuscita a
/// metà) potrebbero esserci quelli di un'altra: vanno riscaricati, altrimenti mancano pacchetti.
fn lists_match_release(names: &[String], codename: &str) -> bool {
    if codename.is_empty() {
        return true;
    }
    names
        .iter()
        .filter_map(|n| n.split_once("_dists_").map(|(_, r)| r))
        .all(|r| r.starts_with(&format!("{codename}_")) || r.starts_with(&format!("{codename}-")))
}

/// Cancella una cartella della cache del contenitore. Senza root, i file creati dentro il
/// contenitore appartengono a utenti «secondari» che l'utente può togliere solo con
/// `podman unshare`.
pub fn remove_cache_dir(p: &Path) {
    let _ = crate::cleanup::remove_tree(p);
}

/// Aggiorna gli elenchi dei pacchetti. Quelli dei file (grandi) li scarica solo `prepare_index`,
/// quando servono: qui restano come sono, e si tolgono quelli inutili di -updates e simili che
/// le versioni fino alla 0.2.9 scaricavano (oltre 1 GB con Ubuntu 22.04).
pub fn apt_update_step() -> Step {
    let names: Vec<String> = std::fs::read_dir("/var/lib/apt/lists")
        .map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect())
        .unwrap_or_default();
    // Elenchi di un'altra release: apt li toglie da sé.
    let same = lists_match_release(&names, &os_codename()) || lists_match_sources(&names);
    let keep = if same { " -o APT::Get::List-Cleanup=0" } else { "" };
    Step::root(
        "Elenco dei pacchetti",
        vec![
            "sh".into(),
            "-c".into(),
            format!(
                "cd /var/lib/apt/lists && rm -f ./*-updates_*Contents-* ./*-security_*Contents-* ./*-backports_*Contents-*; \
                 flock -w 3600 /var/cache/apt/archives/.compila-installa.lock apt-get update -q{keep} && touch {LISTS_STAMP}"
            ),
        ],
        None,
    )
}

/// ccache nel contenitore: un terzo del limite di spazio (minimo 1 GB, massimo 3 GB: ogni base ha la sua).
fn ccache_max_gb() -> u64 {
    match crate::cleanup::container_limit_gb() {
        0 => 5,
        n => (n / 3).clamp(1, 3),
    }
}

/// Variabile con il nome del lavoro, passata al contenitore.
const JOB_ENV: &str = "COMPILA_INSTALLA_LAVORO";

/// File che dice «questo lavoro ha installato pacchetti nel contenitore».
fn new_deps_marker(app_cache: &Path, ctr: &str) -> PathBuf {
    app_cache.join("segni").join(format!("{ctr}.nuove-dipendenze"))
}

/// Nel segno: le dipendenze valgono solo per questo progetto.
const OWN_DEPS: &str = "solo-questo-progetto";

/// Il lavoro ha cambiato il contenitore in un modo che un altro programma non si aspetta: librerie
/// più nuove di quelle della distro (vedi newer.rs) o file in /usr/local, che vengono prima di
/// quelli della distro. Quelle dipendenze non vanno nell'immagine comune della famiglia.
fn changed_for_one_project() -> bool {
    let mut stack = vec![PathBuf::from("/usr/local")];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let Ok(t) = e.file_type() else { continue };
            // /usr/local/man è un collegamento della distro, compila-installa è l'app montata.
            if t.is_dir() {
                stack.push(e.path());
            } else if e.file_name() != "man" && e.file_name() != "compila-installa" {
                return true;
            }
        }
    }
    crate::newer::installed_some()
}

/// Dentro il contenitore: segna che il lavoro ha installato pacchetti. Un .deb o .rpm riuscito
/// riparte comunque da zero (vedi [`steps`]): le sue dipendenze si salvano solo se non è riuscito,
/// per riprendere da lì.
pub fn mark_new_deps(ok: bool) {
    let package = matches!(requested_format().as_str(), "deb" | "rpm");
    if package && ok {
        return;
    }
    if let Ok(name) = std::env::var(JOB_ENV) {
        let p = new_deps_marker(Path::new("/root/.cache/compila-installa"), &name);
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(p, if package || changed_for_one_project() { OWN_DEPS } else { "" });
    }
}

const DELIVER: &str = "Pacchetto nella cartella scelta";

/// La chiusura di un giro fallito toglie le cartelle temporanee del lavoro: prima di riprovare si
/// ricreano, altrimenti podman non parte («statfs …: no such file or directory»).
pub fn restore_job_dirs(steps: &[Step]) {
    for s in steps {
        if let Some(c) = &s.container {
            let _ = make_job_tmp(&cache().join("tmp").join(c));
        }
        if s.title == DELIVER
            && let Some(ready) = s.args.get(3)
        {
            let _ = std::fs::create_dir_all(ready);
        }
    }
}

/// Cartelle di lavoro rimaste accanto ai pacchetti da un'app chiusa a metà.
fn remove_dead_jobs(out: &Path) {
    for e in std::fs::read_dir(out).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let pid = name.strip_prefix(".compila-installa-lavoro-").and_then(|r| r.split_once('-')).and_then(|(p, _)| p.parse::<u32>().ok());
        if pid.is_some_and(|p| !Path::new(&format!("/proc/{p}")).exists()) && e.file_type().is_ok_and(|t| t.is_dir()) {
            let _ = crate::cleanup::remove_tree(&e.path());
        }
    }
}

/// Porta il pacchetto dalla cartella vista dal contenitore a quella scelta dall'utente: solo file
/// veri (niente collegamenti) con l'estensione di un pacchetto.
fn deliver_step(ready: &Path, out: &Path) -> Step {
    const SCRIPT: &str = "for f in \"$1\"/*.AppImage \"$1\"/*.deb \"$1\"/*.rpm; do \
        [ -f \"$f\" ] && [ ! -L \"$f\" ] || continue; mv -fT \"$f\" \"$2/${f##*/}\" || exit 1; done";
    Step::user(
        DELIVER,
        "sh",
        vec!["-c".into(), SCRIPT.into(), "sh".into(), ready.display().to_string(), out.display().to_string()],
        None,
    )
}

/// Passo di chiusura: se il lavoro ha installato pacchetti, il contenitore diventa l'immagine
/// comune `shared`, o quella del progetto `own` se le dipendenze valgono solo per lui; poi si
/// toglie. Si esegue anche dopo un errore o un annullamento.
fn finish_step(ctr: &str, own: &str, shared: &str, ready: &Path) -> Step {
    let q = |s: &str| crate::pkgmgr::shell_join(&[s.to_string()]);
    let marker = new_deps_marker(&base_cache().join("app"), ctr);
    let tmp = cache().join("tmp").join(ctr);
    // Si salva solo se il lavoro ha installato pacchetti (segno lasciato dall'app nel
    // contenitore): niente «podman diff», che rilegge tutto il contenitore. --pause=false:
    // il contenitore è già fermo. Podman scrive prima un file di passaggio e poi l'immagine: per un
    // momento serve il doppio. Se non c'è, si riempirebbe il disco mentre si prova l'AppImage.
    let script = format!(
        "if [ -e {m} ] && [ -z \"$COMPILA_INSTALLA_ANNULLATO\" ]; then echo 'Salvo le dipendenze installate per la prossima volta…'; \
           i={shared}; s={shared_stamp}; if grep -q {OWN_DEPS} {m}; then i={own}; s={own_stamp}; fi; \
           mkdir -p {t}; n=$(podman inspect -s -f '{{{{.SizeRw}}}}' {c} 2>/dev/null); n=$(( ${{n:-0}} / 1024 )); \
           f=$(df -Pk \"$(podman info -f '{{{{.Store.GraphRoot}}}}' 2>/dev/null)\" {t} 2>/dev/null | awk 'NR>1 && (m==\"\" || $4<m) {{m=$4}} END {{print m+0}}'); \
           if [ \"$f\" -gt 0 ] && [ \"$f\" -lt $(( n * 2 + 1048576 )) ]; then \
             echo \"Dipendenze non salvate: per farlo servono $(( (n * 2 + 1048576) / 1048576 )) GB liberi, ce ne sono $(( f / 1048576 )). La prossima volta si reinstallano, senza riscaricarle.\"; \
           else TMPDIR={t} podman commit -q --pause=false {c} \"$i\" >/dev/null && echo 'Dipendenze salvate.' && printf %s \"$i\" >\"$s\"; fi; \
         fi; rm -f {m}; podman rm -f -t 0 {c} >/dev/null 2>&1 || podman rm -f {c} >/dev/null 2>&1; rm -rf {t} {r}; true",
        r = q(&ready.display().to_string()),
        m = q(&marker.display().to_string()),
        t = q(&tmp.display().to_string()),
        c = q(ctr),
        own = q(own),
        shared = q(shared),
        own_stamp = q(&project_stamp(own).display().to_string()),
        shared_stamp = q(&project_stamp(shared).display().to_string()),
    );
    let _ = std::fs::create_dir_all(project_stamp(shared).parent().unwrap_or(Path::new("/")));
    let mut st = Step::user(
        "Chiusura del contenitore",
        "sh",
        vec!["-c".into(), script],
        None,
    );
    st.finally = true;
    st
}

/// Argomenti del lavoro nel contenitore.
pub struct Headless {
    pub dir: PathBuf,
    pub sys: BuildSystem,
    pub name: String,
    pub version: String,
    pub out: PathBuf,
    /// Ripresa di una compilazione interrotta.
    pub resume: bool,
    /// Solo il pacchetto: la compilazione c'è già.
    pub package_only: bool,
}

pub fn parse_args(args: &[String]) -> Option<Headless> {
    let i = args.iter().position(|a| a == HEADLESS_FLAG)?;
    let rest = args.get(i + 1..i + 6)?;
    Some(Headless {
        dir: PathBuf::from(&rest[0]),
        sys: BuildSystem::from_id(&rest[1])?,
        name: rest[2].clone(),
        version: rest[3].clone(),
        out: PathBuf::from(&rest[4]),
        resume: args.get(i + 6).is_some_and(|a| a == RESUME_ARG),
        package_only: args.get(i + 6).is_some_and(|a| a == PACKAGE_ONLY_ARG),
    })
}

/// Il file del programma in esecuzione. Se nel frattempo l'app è stata aggiornata Linux aggiunge
/// « (deleted)» al percorso: vale la versione nuova, allo stesso posto.
fn own_program() -> std::io::Result<PathBuf> {
    let p = std::env::current_exe()?;
    Ok(match p.to_string_lossy().strip_suffix(" (deleted)") {
        Some(clean) if !p.exists() => PathBuf::from(clean),
        _ => p,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distro_del_pc() {
        let all = all_bases();
        let k = |o: &str, d: &str| host_base_key_from(o, d, &all);
        assert_eq!(k("ID=debian\nVERSION_ID=\"13\"", "13.2\n").as_deref(), Some("debian-13"));
        assert_eq!(k("ID=linuxmint\nID_LIKE=\"ubuntu debian\"\nUBUNTU_CODENAME=noble", "trixie/sid").as_deref(), Some("ubuntu-24.04"));
        assert_eq!(k("ID=mx\nID_LIKE=debian", "12.8").as_deref(), Some("debian-12"));
        assert_eq!(k("ID=ubuntu\nVERSION_ID=\"22.04\"\nVERSION_CODENAME=jammy", "bookworm/sid").as_deref(), Some("ubuntu-22.04"));
        assert_eq!(k("ID=fedora\nVERSION_ID=44", "").as_deref(), Some("fedora"));
        assert_eq!(k("ID=\"opensuse-leap\"", "").as_deref(), Some("opensuse-leap"));
        assert_eq!(k("ID=arch", ""), None);
        assert!(package_bases("deb").iter().all(|b| base_family(b) == Family::Apt));
        assert!(package_bases("rpm").iter().any(|b| b.key == "fedora"));
    }

    /// `podman build` accetta «--pull=politica» solo dalla versione 4.
    #[test]
    fn preparazione_con_podman_vecchi() {
        for d in all_bases().iter().map(Dist::from_base) {
            let s = image_build_step("x", &d, "localhost/x:1", "FROM y\nRUN true\n", &std::env::temp_dir().join("ci-podman-vecchi"), Some("localhost/x:0")).unwrap();
            assert!(!s.args[1].contains("--pull"), "{}", s.args[1]);
            assert_eq!(s.args[1].contains("podman pull"), d.rolling());
        }
    }

    #[test]
    fn immagini_dei_progetti() {
        let base = "localhost/compila-installa-debian-bookworm:0.2.0";
        let p = project_image(base, Path::new("/home/a/htop"));
        assert!(p.starts_with(PROJECT_PREFIX) && p.ends_with(":debian-bookworm-0.2.0"));
        assert!(is_project_image(&p) && !is_project_image(base));
        // Stesso percorso, stessa immagine; percorso diverso, immagine diversa.
        assert_eq!(p, project_image(base, Path::new("/home/a/htop")));
        assert_ne!(p, project_image(base, Path::new("/home/a/xournalpp")));
        assert!(!stamp_name(&p).contains(':'));
    }

    /// Dalla cartella del contenitore esce solo il pacchetto: né collegamenti né file nascosti.
    #[test]
    fn solo_il_pacchetto_esce_dal_contenitore() {
        let d = std::env::temp_dir().join(format!("ci-consegna-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let ready = d.join(".compila-installa-lavoro-4294967290-1");
        std::fs::create_dir_all(&ready).unwrap();
        for f in ["htop 3.AppImage", "-x.deb", ".bashrc", "note.txt"] {
            std::fs::write(ready.join(f), "nuovo").unwrap();
        }
        std::os::unix::fs::symlink("/etc/passwd", ready.join("falso.rpm")).unwrap();
        std::fs::write(d.join("htop 3.AppImage"), "vecchio").unwrap();
        let s = deliver_step(&ready, &d);
        assert!(std::process::Command::new(&s.program).args(&s.args).status().unwrap().success());
        assert_eq!(std::fs::read_to_string(d.join("htop 3.AppImage")).unwrap(), "nuovo");
        assert!(d.join("-x.deb").is_file());
        assert!(["falso.rpm", ".bashrc", "note.txt"].iter().all(|f| !d.join(f).is_symlink() && !d.join(f).exists()));
        remove_dead_jobs(&d);
        assert!(!ready.exists() && d.join("-x.deb").is_file());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn headless_args_roundtrip() {
        let args: Vec<String> = [
            "compila-installa",
            HEADLESS_FLAG,
            "/home/u/src/x",
            BuildSystem::Meson.id(),
            "xournalpp",
            "1.2.3",
            "/home/u/Scaricati",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let h = parse_args(&args).unwrap();
        assert_eq!(h.sys, BuildSystem::Meson);
        assert_eq!(h.name, "xournalpp");
        assert_eq!(h.out, PathBuf::from("/home/u/Scaricati"));
        assert!(!h.resume);
        assert!(parse_args(&args[..4]).is_none());
        let mut a2 = args.clone();
        a2.push(RESUME_ARG.into());
        assert!(parse_args(&a2).unwrap().resume);
        for s in BuildSystem::ALL {
            assert_eq!(BuildSystem::from_id(s.id()), Some(s));
        }
    }

    #[test]
    fn nomi_e_immagini() {
        let img = image(&Dist::debian("bookworm"));
        assert!(img.starts_with("localhost/compila-installa-debian-bookworm:r"));
        assert_eq!(img, image(&Dist::debian("bookworm")));
        assert_ne!(img, image(&Dist::debian("trixie")));
        let u = image(&Dist::ubuntu("22.04"));
        assert!(u.starts_with("localhost/compila-installa-ubuntu-22.04:r"));
        assert_eq!(fnv1a(""), 0xcbf29ce484222325);
    }

    pub(super) fn builtin() -> Vec<Base> {
        let mut v = Vec::new();
        merge_bases(&mut v, &toml::Table::new());
        v.extend(
            BUILTIN_BASES
                .iter()
                .map(|&(key, name, image, glibc, r, end, d)| Base {
                    key: key.into(),
                    name: name.into(),
                    image: image.into(),
                    glibc,
                    released: parse_date(r).unwrap(),
                    end: parse_date(end).unwrap(),
                    description: Some(d),
                }),
        );
        v.sort_by_key(|b| b.glibc);
        v
    }

    #[test]
    fn basi_supportate_e_slittamento() {
        assert_eq!(parse_date("1970-01-01"), Some(0));
        assert_eq!(
            civil_from_days(parse_date("2027-04-30").unwrap()),
            (2027, 4, 30)
        );
        assert_eq!(parse_date("2027-13-01"), None);
        let all = builtin();
        let d = |s| parse_date(s).unwrap();
        // Oggi (dicembre 2026): le cinque fisse e le tre sempre aggiornate, predefinita Ubuntu 22.04.
        let now = d("2026-12-17");
        assert_eq!(supported_bases(&all, now).len(), 8);
        assert_eq!(default_base(&all, now).unwrap().key, "ubuntu-22.04");
        // Ruoli di Debian.
        let deb12 = all.iter().find(|b| b.key == "debian-12").unwrap();
        let deb13 = all.iter().find(|b| b.key == "debian-13").unwrap();
        assert_eq!(deb12.display_name(&all, now), "Debian 12 (oldstable)");
        assert_eq!(deb13.display_name(&all, now), "Debian 13 (stable)");
        assert_eq!(
            deb12.display_name(&all, d("2024-01-01")),
            "Debian 12 (stable)"
        );
        // Vecchie chiavi.
        assert_eq!(
            resolve_base(&all, "debian-oldstable", now).0.unwrap().key,
            "debian-12"
        );
        assert_eq!(
            resolve_base(&all, "debian-stable", now).0.unwrap().key,
            "debian-13"
        );
        assert_eq!(resolve_base(&all, "", now).0.unwrap().key, "ubuntu-22.04");
        assert!(resolve_base(&all, "ubuntu-24.04", now).1.is_none());
        // Avviso 6 mesi prima, poi slittamento a Ubuntu 24.04 e nuova predefinita Debian 12.
        let (b, w) = resolve_base(&all, "ubuntu-22.04", d("2027-01-15"));
        assert_eq!(b.unwrap().key, "ubuntu-22.04");
        assert!(w.unwrap().contains("Ubuntu 24.04"));
        let later = d("2027-05-01");
        let (b, w) = resolve_base(&all, "ubuntu-22.04", later);
        assert_eq!(b.unwrap().key, "ubuntu-24.04");
        assert!(w.unwrap().contains("non è più supportata"));
        assert_eq!(default_base(&all, later).unwrap().key, "debian-12");
        assert_eq!(resolve_base(&all, "", later).0.unwrap().key, "debian-12");
        let (b, _) = resolve_base(&all, "debian-12", d("2028-07-01"));
        assert_eq!(b.unwrap().key, "debian-13");
        // Etichetta.
        let l = deb12.label(&all, now, false);
        assert!(l.starts_with("Debian 12 (oldstable) · glibc 2.36 ·"), "{l}");
        assert!(l.ends_with("2028"), "{l}");
        assert_eq!(Dist::from_base(deb12).tag, "debian-bookworm");
    }

    #[test]
    fn basi_dal_file() {
        let mut all = builtin();
        let f: toml::Table = r#"
            [[base]]
            chiave = "ubuntu-22.04"
            fine_supporto = "2026-01-01"
            [[base]]
            chiave = "ubuntu-28.04"
            nome = "Ubuntu 28.04 LTS"
            immagine = "docker.io/library/ubuntu:28.04"
            glibc = "2.45"
            uscita = "2028-04-27"
            fine_supporto = "2033-04-30"
            [[base]]
            chiave = "incompleta"
        "#
        .parse()
        .unwrap();
        merge_bases(&mut all, &f);
        assert_eq!(all.len(), 9);
        let now = parse_date("2026-12-17").unwrap();
        assert_eq!(default_base(&all, now).unwrap().key, "debian-12");
        let n = all.iter().find(|b| b.key == "ubuntu-28.04").unwrap();
        assert_eq!(n.glibc, (2, 45));
        assert!(n.description().contains("2.45"));
    }

    #[test]
    fn containerfile_has_packages() {
        let c = containerfile(&Dist::debian("bookworm"), "docker.io/library/debian:bookworm");
        assert!(c.starts_with("FROM docker.io/library/debian:bookworm"));
        assert!(c.contains("build-essential") && c.contains("ccache"));
        assert!(c.contains("rm -rf /var/lib/apt/lists/*"));
    }
}

#[cfg(test)]
mod real {
    /// Stampa i comandi del contenitore: `cargo test -- --ignored print_steps --nocapture`.
    #[test]
    #[ignore]
    fn print_steps() {
        let dir = std::path::PathBuf::from(std::env::var("CI_DIR").unwrap());
        let out = std::path::PathBuf::from(std::env::var("CI_OUT").unwrap());
        for s in super::steps(
            &dir,
            crate::detect::detect(&dir),
            "zipinfo2",
            "1.0",
            &out,
            false,
            false,
        )
        .unwrap()
        .0
        {
            println!("STEP {}", s.display());
        }
    }

    /// Lavoro vero nel contenitore, con il binario indicato in CI_EXE al posto di quello
    /// in esecuzione: `CI_DIR=… CI_OUT=… CI_EXE=… cargo test -- --ignored lavoro_contenitore --nocapture`.
    #[test]
    #[ignore]
    fn lavoro_contenitore() {
        // CI_SRC: sorgente come lo darebbe l'utente (cartella anche con spazi, archivio, link),
        // preparato come fa «Prepara». Altrimenti CI_DIR, già pronto.
        let dir = match std::env::var("CI_SRC") {
            Ok(src) => {
                let (tx, rx) = std::sync::mpsc::channel();
                let c = crate::runner::Ctx::new(tx, std::sync::Arc::default());
                let d = crate::source::prepare(&src, &c);
                drop(c);
                for m in rx {
                    if let crate::runner::Msg::Line(l) = m {
                        println!("{l}");
                    }
                }
                d.expect("sorgente non preparato")
            }
            Err(_) => std::path::PathBuf::from(std::env::var("CI_DIR").unwrap()),
        };
        let (gname, gver) = crate::detect::guess_name_version(&dir, crate::detect::detect(&dir));
        let out = std::path::PathBuf::from(std::env::var("CI_OUT").unwrap());
        let exe = std::env::var("CI_EXE").unwrap();
        let me = std::env::current_exe().unwrap().display().to_string();
        let sys = crate::detect::detect(&dir);
        let args = (
            std::env::var("CI_NAME").unwrap_or(gname),
            std::env::var("CI_VER").unwrap_or(gver),
            out.clone(),
            std::env::var("CI_PKG_ONLY").is_ok(),
        );
        // CI_FMT=deb|rpm e CI_DISTRO=<chiave>: pacchetto per quella distro, come «Per quale distro».
        if let (Ok(f), Ok(d)) = (std::env::var("CI_FMT"), std::env::var("CI_DISTRO")) {
            super::set_package_target(Some((d, if f == "rpm" { "rpm" } else { "deb" })));
        }
        // Come l'app: la base con cui il progetto è già stato compilato, se c'è.
        super::set_auto_choice(
            crate::resume::build_base_key(&dir, sys)
                .filter(|k| super::auto_bases().iter().any(|b| &b.key == k)),
        );
        // CI_BASE=debian-testing: la base da cui partire, come scelta a mano.
        if let Ok(b) = std::env::var("CI_BASE") {
            super::set_auto_choice(Some(b));
        }
        if let (Ok(f), Ok(d)) = (std::env::var("CI_FMT"), std::env::var("CI_DISTRO")) {
            let fmt = if f == "rpm" { crate::package::Format::Rpm } else { crate::package::Format::Deb };
            let meta = crate::package::Meta { name: args.0.clone(), version: args.1.clone(), ..Default::default() };
            let file = out.join(crate::package::output_name_tagged(fmt, &meta, &super::file_tag(&d)));
            *crate::EXPECTED_PACKAGE.lock().unwrap() = Some((file, false));
        }
        let (mut steps, notes) = super::steps(&dir, sys, &args.0, &args.1, &out, false, args.3).unwrap();
        // Come l'app: linuxdeploy si scarica fuori, nel contenitore è in sola lettura.
        if super::package_target().is_none() && !crate::package::linuxdeploy_cached() {
            steps.splice(0..0, crate::package::linuxdeploy_download_steps());
        }
        for n in notes {
            println!("NOTA {n}");
        }
        let adjust = move |steps: Vec<crate::runner::Step>| -> Vec<crate::runner::Step> {
            steps
                .into_iter()
                .map(|mut s| {
                    for a in s.args.iter_mut() {
                        if a.starts_with(&me) {
                            *a = a.replacen(&me, &exe, 1);
                        }
                    }
                    s
                })
                .collect()
        };
        let steps = adjust(steps);
        let (tx, rx) = std::sync::mpsc::channel();
        let cancel: std::sync::Arc<std::sync::atomic::AtomicBool> = std::sync::Arc::default();
        let ctx = crate::runner::Ctx::new(tx, cancel.clone());
        let t = std::time::Instant::now();
        // CI_ANNULLA=<secondi>: preme «Annulla» dopo quel tempo.
        if let Ok(secs) = std::env::var("CI_ANNULLA") {
            let secs: u64 = secs.parse().unwrap_or(30);
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(secs));
                println!("ANNULLA PREMUTO a {secs} s");
                cancel.store(true, std::sync::atomic::Ordering::SeqCst);
            });
        }
        let printer = std::thread::spawn(move || {
            for m in rx {
                if let crate::runner::Msg::Line(l) = m {
                    println!("{l}");
                }
            }
        });
        let mut steps = steps;
        if std::env::var("CI_PREFLIGHT").is_ok() {
            let r = super::rootless_check(crate::pkgmgr::current());
            println!("PREREQUISITI {r:?}");
            let mut fix = super::rootless_fix_steps(crate::pkgmgr::current(), &r);
            fix.extend(steps);
            steps = fix;
        }
        let ok = crate::run_container_job(&steps, &dir, sys, &args, &ctx, &adjust);
        drop(ctx);
        let _ = printer.join();
        println!("RISULTATO {ok} in {:.1} s", t.elapsed().as_secs_f64());
    }
}

// ---------------------------------------------------------------------------------------------
// Prerequisiti di podman senza root

/// Cosa manca perché podman funzioni senza root, e come rimediare.
#[derive(Debug, Default, PartialEq)]
pub struct Rootless {
    /// Pacchetti da installare (newuidmap/newgidmap).
    pub packages: Vec<String>,
    /// Intervallo di id secondari da assegnare all'utente, se manca in /etc/subuid o subgid.
    pub subids: Option<(String, u64)>,
    /// Spiegazione per il log.
    pub reasons: Vec<String>,
}

impl Rootless {
    pub fn is_ok(&self) -> bool {
        self.packages.is_empty() && self.subids.is_none()
    }
}

/// Il pacchetto che fornisce newuidmap e newgidmap.
fn uidmap_package(pm: crate::pkgmgr::Pm) -> &'static str {
    match pm {
        crate::pkgmgr::Pm::Apt => "uidmap",
        crate::pkgmgr::Pm::Dnf => "shadow-utils",
        _ => "shadow",
    }
}

fn has_tool(name: &str) -> bool {
    crate::detect::which(name).is_some()
        || ["/usr/bin", "/usr/sbin", "/bin", "/sbin"]
            .iter()
            .any(|d| Path::new(d).join(name).exists())
}

/// Versione principale di podman (0 se non si sa).
fn podman_major() -> u32 {
    std::process::Command::new("podman")
        .arg("--version")
        .output()
        .ok()
        .and_then(|o| {
            let t = String::from_utf8_lossy(&o.stdout).to_string();
            t.split_whitespace()
                .last()
                .and_then(|v| v.split('.').next())
                .and_then(|m| m.parse().ok())
        })
        .unwrap_or(0)
}

/// Righe di /etc/subuid o /etc/subgid per l'utente (per nome o per numero).
fn has_subids(text: &str, user: &str, uid: u32) -> bool {
    let uid = uid.to_string();
    text.lines().any(|l| {
        let mut f = l.trim().split(':');
        let who = f.next().unwrap_or("");
        let count = f.nth(1).and_then(|c| c.trim().parse::<u64>().ok()).unwrap_or(0);
        (who == user || who == uid) && count >= 65536
    })
}

/// Primo inizio libero (dopo tutti gli intervalli già assegnati), almeno 100000.
fn free_start(texts: &[&str]) -> u64 {
    let mut start = 100_000;
    for t in texts {
        for l in t.lines() {
            let f: Vec<&str> = l.trim().split(':').collect();
            if let [_, a, b] = f[..]
                && let (Ok(a), Ok(b)) = (a.parse::<u64>(), b.parse::<u64>())
            {
                start = start.max(a + b);
            }
        }
    }
    start
}

fn current_user() -> (String, u32) {
    let uid = unsafe { libc_getuid() };
    let name = std::env::var("USER")
        .ok()
        .filter(|u| !u.is_empty())
        .or_else(|| {
            std::fs::read_to_string("/etc/passwd").ok().and_then(|p| {
                p.lines().find_map(|l| {
                    let f: Vec<&str> = l.split(':').collect();
                    (f.get(2) == Some(&uid.to_string().as_str())).then(|| f[0].to_string())
                })
            })
        })
        .unwrap_or_default();
    (name, uid)
}

unsafe extern "C" {
    #[link_name = "getuid"]
    fn libc_getuid() -> u32;
}

/// Controlla i prerequisiti di podman: init dei contenitori e certificati sempre;
/// senza root anche newuidmap/newgidmap, rete e id secondari dell'utente.
pub fn rootless_check(pm: crate::pkgmgr::Pm) -> Rootless {
    let (user, uid) = current_user();
    let mut r = Rootless::default();
    let rootless = uid != 0;
    if rootless && (!has_tool("newuidmap") || !has_tool("newgidmap")) {
        r.packages.push(uidmap_package(pm).to_string());
        r.reasons.push(
            "mancano newuidmap e newgidmap, che podman usa per lavorare senza root".into(),
        );
    }
    // Programmi che podman usa ma che alcune distro mettono solo tra i «consigliati»
    // (installazioni senza recommends, es. MX): init dei contenitori (--init) e rete.
    let init_ok = has_tool("catatonit")
        || has_tool("tini")
        || ["/usr/libexec/podman/catatonit", "/usr/lib/podman/catatonit"]
            .iter()
            .any(|p| Path::new(p).exists());
    if !init_ok {
        r.packages.push("catatonit".into());
        r.reasons.push("manca catatonit, il piccolo init che podman usa nei contenitori".into());
    }
    if !Path::new("/etc/ssl/certs/ca-certificates.crt").exists()
        && !Path::new("/etc/pki/tls/certs/ca-bundle.crt").exists()
        && !Path::new("/etc/ssl/ca-bundle.pem").exists()
    {
        r.packages.push("ca-certificates".into());
        r.reasons.push("mancano i certificati per scaricare l'immagine della distro".into());
    }
    // podman 5 usa pasta per la rete senza root (slirp4netns solo se configurato a mano),
    // le versioni precedenti slirp4netns.
    let (net_tool, net_pkg) = if podman_major() >= 5 {
        ("pasta", "passt")
    } else {
        ("slirp4netns", "slirp4netns")
    };
    if rootless && !has_tool(net_tool) {
        let pkg = net_pkg;
        r.packages.push(pkg.into());
        r.reasons.push(format!(
            "manca la rete dei contenitori senza root ({pkg})"
        ));
    }
    let su = std::fs::read_to_string("/etc/subuid").unwrap_or_default();
    let sg = std::fs::read_to_string("/etc/subgid").unwrap_or_default();
    if rootless && !user.is_empty() && (!has_subids(&su, &user, uid) || !has_subids(&sg, &user, uid)) {
        r.subids = Some((user.clone(), free_start(&[&su, &sg])));
        r.reasons.push(format!(
            "l'utente «{user}» non ha id secondari in /etc/subuid e /etc/subgid"
        ));
    }
    r
}

/// Argomento sicuro per sh: tra apici singoli.
pub fn shell_quote(a: &str) -> String {
    if !a.is_empty()
        && a.chars().all(|c| c.is_ascii_alphanumeric() || "-_./=:+,".contains(c))
    {
        a.to_string()
    } else {
        format!("'{}'", a.replace('\'', "'\\''"))
    }
}

/// Passi che sistemano i prerequisiti: un solo passo da root (pacchetti e id secondari),
/// poi `podman system migrate` perché podman rilegga la configurazione.
pub fn rootless_fix_steps(pm: crate::pkgmgr::Pm, r: &Rootless) -> Vec<Step> {
    if r.is_ok() {
        return vec![];
    }
    let mut script = String::new();
    if !r.packages.is_empty() {
        // Con gli elenchi dei pacchetti vecchi l'installazione può fallire: si aggiornano
        // e si riprova una volta.
        let cmd = crate::pkgmgr::shell_join(&pm.install_cmd(&r.packages));
        let refresh = crate::pkgmgr::shell_join(&pm.refresh_install_cmd(&r.packages));
        script.push_str(&format!("{cmd} || {refresh}\n"));
    }
    if let Some((user, start)) = &r.subids {
        let range = format!("{start}-{}", start + 65535);
        script.push_str(&format!(
            "usermod --add-subuids {range} --add-subgids {range} {} || {{ \
             grep -q '^{u}:' /etc/subuid || echo '{u}:{start}:65536' >> /etc/subuid; \
             grep -q '^{u}:' /etc/subgid || echo '{u}:{start}:65536' >> /etc/subgid; }}\n",
            shell_quote(user),
            u = user,
        ));
    }
    vec![
        Step::root(
            "Prerequisiti del contenitore (podman senza root)",
            vec!["sh".into(), "-ec".into(), script],
            None,
        ),
        Step::user(
            "Podman rilegge la configurazione",
            "podman",
            vec!["system".into(), "migrate".into()],
            None,
        ),
    ]
}

#[cfg(test)]
mod rootless_tests {
    use super::*;

    #[test]
    fn id_secondari() {
        let t = "mario:100000:65536\nlucia:165536:65536\n";
        assert!(has_subids(t, "mario", 1000));
        assert!(!has_subids(t, "kme00", 1001));
        assert!(has_subids("1001:200000:65536", "kme00", 1001));
        assert!(!has_subids("kme00:200000:10", "kme00", 1001));
        assert_eq!(free_start(&[t, ""]), 231072);
        assert_eq!(free_start(&["", ""]), 100000);
    }

    /// Prova reale: `cargo test -- --ignored prerequisiti_reali --nocapture` come utente normale.
    #[test]
    #[ignore]
    fn prerequisiti_reali() {
        let r = rootless_check(crate::pkgmgr::current());
        println!("{r:?}");
        for st in rootless_fix_steps(crate::pkgmgr::current(), &r) {
            println!("{} {:?}", st.program, st.args);
        }
    }
}

#[cfg(test)]
mod tests_elenchi {
    #[test]
    fn elenchi_di_un_altra_release() {
        let n = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let noble = n(&["archive.ubuntu.com_ubuntu_dists_noble_InRelease", "archive.ubuntu.com_ubuntu_dists_noble-updates_main_binary-amd64_Packages.lz4", "lock"]);
        assert!(super::lists_match_release(&noble, "noble"));
        assert!(!super::lists_match_release(&noble, "jammy"));
        assert!(super::lists_match_release(&noble, ""));
    }
}

#[cfg(test)]
mod tests_pulito {
    use super::*;

    #[test]
    fn tmp_del_lavoro_scrivibile_da_tutti() {
        use std::os::unix::fs::PermissionsExt;
        let d = std::env::temp_dir().join(format!("ci-tmp-{}", std::process::id()));
        make_job_tmp(&d).unwrap();
        let mode = std::fs::metadata(&d).unwrap().permissions().mode() & 0o7777;
        let _ = std::fs::remove_dir(&d);
        assert_eq!(mode, 0o1777);
    }

    #[test]
    fn immagine_pc_pulito() {
        let d = Dist {
            tag: "ubuntu-24.04".into(),
            from: "docker.io/library/ubuntu:24.04".into(),
            label: "Ubuntu 24.04".into(),
        };
        let f = clean_containerfile(&d, false);
        assert!(f.starts_with("FROM docker.io/library/ubuntu:24.04\n"));
        assert!(f.contains("for x in xvfb dbus tzdata xauth libgtk-3-0 "));
        assert!(f.contains("apt-get install -y --no-install-recommends $p"));
        assert!(!f.contains("build-essential"));
        assert!(f.contains("'path-include=/usr/share/doc/*/copyright'") && f.contains("rm -f /var/cache/apt/*.bin"));
        // I testi di prima non cambiano: i contenitori fatti con la 0.2.10 si riconoscono.
        assert_eq!(format!("{:016x}", fnv1a(&containerfile(&d, &d.from))), "6e1522849201c13e");
        assert!(!clean_containerfile(&d, true).contains("path-"));
        assert!(clean_image(&d).starts_with("localhost/compila-installa-pulito-ubuntu-24.04:r"));
        assert_ne!(clean_image(&d), image(&d));
    }
}

#[cfg(test)]
mod tests_recenti {
    use super::tests::builtin;
    use super::*;

    #[test]
    fn base_di_ogni_immagine() {
        let d = Dist::ubuntu("24.04");
        assert_eq!(base_tag_of(&image(&d)).as_deref(), Some("ubuntu-24.04"));
        assert_eq!(base_tag_of(&clean_image(&d)).as_deref(), Some("ubuntu-24.04"));
        let p = project_image(&image(&d), Path::new("/x"));
        assert_eq!(base_tag_of(&p).as_deref(), Some("ubuntu-24.04"));
        assert!(is_project_on(&p, &image(&d)) && !is_project_on(&p, &clean_image(&d)));
        assert_eq!(base_tag_of("docker.io/library/debian:12"), None);
    }

    #[test]
    fn chi_resta() {
        let all = builtin();
        let day = |s| parse_date(s).unwrap();
        let now = day("2026-12-24");
        // Scelta a mano prima e usata da poco: resta. Ferma da tempo o fuori supporto: no.
        assert_eq!(judge("debian-testing", &all, now, true, None).unwrap().label, "Debian Testing");
        assert_eq!(judge("ubuntu-24.04", &all, now, false, None), Err(Gone::Unused));
        assert_eq!(judge("ubuntu-22.04", &all, day("2027-06-01"), true, None), Err(Gone::Unsupported));
        // Base indicata a mano: si riconosce dal segno dell'ultimo uso.
        assert_eq!(judge("mia-base", &all, now, true, Some("mia/base".into())).unwrap().from, "mia/base");
        assert_eq!(judge("mia-base", &all, now, true, None), Err(Gone::Unused));
    }

    #[test]
    fn ultimo_uso() {
        let d = std::env::temp_dir().join(format!("ci-uso-{}", std::process::id()));
        std::fs::create_dir_all(d.join("apt")).unwrap();
        assert!(is_recent(&d), "senza segno vale la data delle cartelle");
        std::fs::write(d.join(LAST_USE), "x").unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs((KEEP_DAYS + 1) * 86_400);
        std::fs::File::options().append(true).open(d.join(LAST_USE)).unwrap().set_modified(old).unwrap();
        assert!(!is_recent(&d));
        let _ = std::fs::remove_dir_all(&d);
        assert!(!is_recent(&d));
    }

    #[test]
    fn preparazione_con_cache_condivisa() {
        for b in builtin() {
            let d = Dist::from_base(&b);
            for t in [containerfile(&d, "x"), clean_containerfile(&d, false)] {
                let s = with_shared_cache(d.family(), &t);
                assert!(s.starts_with(&format!("FROM {}\n", d.from)) || s.starts_with("FROM x\n"));
                // Niente cancella la cartella condivisa.
                assert!(!s.contains("lists/*") && !s.contains("clean all") && !s.contains("clean --all"), "{s}");
                assert_eq!(s.matches("RUN ").count(), 1, "{s}");
                assert!(s.contains("keep") || d.family() == Family::Apt, "{s}");
            }
        }
    }
}

#[cfg(test)]
mod tests_automatico {
    #[test]
    fn richiesta_di_cambio_base() {
        let Some(b) = super::auto_bases().into_iter().last() else { return };
        let l = format!("│ {} {} [{}]: ha già ECM ≥ 6.5.", super::SWITCH_LINE, b.name, b.key);
        assert_eq!(super::switch_request(&l), Some(b.key.clone()));
        // Chiavi sconosciute o righe qualsiasi: niente cambio.
        assert_eq!(super::switch_request(&format!("{} X [fedora-44]: …", super::SWITCH_LINE)), None);
        assert_eq!(super::switch_request("Contenitore: Ubuntu 22.04 [ubuntu-22.04]"), None);
    }
}

#[cfg(test)]
mod tests_containerfile {
    /// Stampa il Containerfile di una base: CI_BASE=fedora cargo test stampa_containerfile -- --ignored --nocapture
    #[test]
    #[ignore]
    fn stampa_containerfile() {
        let key = std::env::var("CI_BASE").unwrap();
        let b = super::all_bases().into_iter().find(|b| b.key == key).unwrap();
        let d = super::Dist::from_base(&b);
        let file = if std::env::var("CI_PULITO").is_ok() { super::clean_containerfile(&d, false) } else { super::containerfile(&d, "x") };
        println!("=====\n{file}=====");
    }
}
