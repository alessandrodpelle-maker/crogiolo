//! Dati di chi usa l'app che non devono finire nei log: cartella home, nome utente, nome e
//! cognome dell'account, nome del PC, password e token negli indirizzi, identificativi dei dischi.

use std::ffi::CStr;
use std::sync::OnceLock;

struct Owner {
    home: Option<String>,
    user: Option<String>,
    full_name: Option<String>,
    host: Option<String>,
}

/// Nomi di PC messi dagli installer o comuni: non dicono chi è l'utente, e sostituirli
/// rovinerebbe il log («debian» è in centinaia di righe).
const COMMON_HOSTS: &[&str] = &[
    "localhost", "localhost-live", "debian", "ubuntu", "mint", "linuxmint", "fedora", "opensuse", "suse", "arch", "archlinux", "manjaro",
    "antix", "antix1", "mx1", "linux", "desktop", "laptop", "notebook", "computer", "home", "host", "server", "test", "build", "root",
];

fn owner() -> &'static Owner {
    static O: OnceLock<Owner> = OnceLock::new();
    O.get_or_init(|| {
        let (pw_user, pw_name) = account();
        let user = std::env::var("USER").ok().filter(|u| !u.is_empty()).or(pw_user);
        Owner {
            home: std::env::var("HOME").ok().map(|h| h.trim_end_matches('/').to_string()).filter(|h| h.len() > 1),
            full_name: pw_name.filter(|n| useful_name(n, user.as_deref())),
            user: user.filter(|u| u.len() > 2 && u != "root"),
            host: host_name().filter(|h| useful_host(h)),
        }
    })
}

/// Nome utente e nome completo dell'account.
fn account() -> (Option<String>, Option<String>) {
    // SAFETY: getpwuid ritorna NULL o una struttura valida fino alla chiamata successiva; le
    // stringhe si copiano subito.
    unsafe {
        let p = libc::getpwuid(libc::getuid());
        if p.is_null() {
            return (None, None);
        }
        let s = |c: *const libc::c_char| (!c.is_null()).then(|| CStr::from_ptr(c).to_string_lossy().to_string());
        // Il campo GECOS ha anche ufficio e telefono, separati da virgole.
        let name = s((*p).pw_gecos).and_then(|g| g.split(',').next().map(|n| n.trim().to_string()));
        (s((*p).pw_name), name)
    }
}

fn host_name() -> Option<String> {
    let h = std::fs::read_to_string("/proc/sys/kernel/hostname").ok()?;
    // Solo la prima parte: il dominio, se c'è, resta attaccato e da solo non dice niente.
    Some(h.trim().split('.').next()?.to_string())
}

fn useful_host(h: &str) -> bool {
    h.len() > 2 && !COMMON_HOSTS.contains(&h.to_lowercase().as_str())
}

/// Nome e cognome: una parola sola («Live», «Debian») può essere ovunque nel log e si toglie
/// solo se è il nome utente scritto con la maiuscola.
fn useful_name(n: &str, user: Option<&str>) -> bool {
    n.len() > 2 && n != "root" && (n.contains(' ') || user.is_some_and(|u| u.eq_ignore_ascii_case(n)))
}

/// Il testo senza i dati di chi usa l'app.
pub fn anonymize(text: &str) -> String {
    clean(text, owner())
}

fn clean(text: &str, o: &Owner) -> String {
    let mut t = text.to_string();
    if let Some(h) = &o.home {
        t = t.replace(h, "~");
    }
    // Prima del nome utente, che spesso è dentro il nome del PC («mario-pc»).
    if let Some(h) = &o.host {
        t = replace_word(&t, h, "nome-del-pc");
    }
    if let Some(n) = &o.full_name {
        t = replace_word(&t, n, "utente");
    }
    if let Some(u) = &o.user {
        t = t.replace(&format!("/home/{u}"), "~");
        t = t.replace(u, "utente");
    }
    if t.contains("://") {
        t = url_secrets(&t);
    }
    if t.contains("UUID=") {
        t = disk_ids(&t);
    }
    t
}

/// Sostituisce `what` solo quando è una parola intera.
fn replace_word(text: &str, what: &str, with: &str) -> String {
    let part = |c: char| c.is_alphanumeric() || c == '-' || c == '_';
    let mut out = String::with_capacity(text.len());
    let mut rest = 0;
    for (i, _) in text.match_indices(what) {
        let end = i + what.len();
        if text[..i].chars().next_back().is_some_and(part) || text[end..].chars().next().is_some_and(part) {
            continue;
        }
        out.push_str(&text[rest..i]);
        out.push_str(with);
        rest = end;
    }
    out.push_str(&text[rest..]);
    out
}

/// «https://nome:token@sito/…» e «…?private_token=abc»: via le credenziali.
fn url_secrets(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("://") {
        out.push_str(&rest[..i + 3]);
        rest = &rest[i + 3..];
        let end = rest.find(|c: char| c.is_whitespace() || "\"'<>»`".contains(c)).unwrap_or(rest.len());
        // Un altro indirizzo attaccato («a://b,c://d») si guarda al giro dopo.
        let end = rest[..end].find("://").unwrap_or(end);
        let mut url = &rest[..end];
        rest = &rest[end..];
        let host_end = url.find(['/', '?', '#']).unwrap_or(url.len());
        if let Some(at) = url[..host_end].rfind('@') {
            // «ssh://git@sito» è uguale per tutti.
            out.push_str(if &url[..at] == "git" { "git@" } else { "***@" });
            url = &url[at + 1..];
        }
        let Some((path, query)) = url.split_once('?') else {
            out.push_str(url);
            continue;
        };
        out.push_str(path);
        for (n, p) in query.split('&').enumerate() {
            out.push(if n == 0 { '?' } else { '&' });
            match p.split_once('=') {
                Some((k, _)) if secret_key(k) => out.push_str(&format!("{k}=***")),
                _ => out.push_str(p),
            }
        }
    }
    out.push_str(rest);
    out
}

fn secret_key(k: &str) -> bool {
    let k = k.to_lowercase();
    ["token", "password", "passwd", "secret", "signature", "credential", "api_key", "apikey"].iter().any(|w| k.contains(w))
}

/// «UUID=1234-…» (dischi e partizioni, li scrivono update-initramfs e grub).
fn disk_ids(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("UUID=") {
        out.push_str(&rest[..i + 5]);
        rest = &rest[i + 5..];
        let quote = rest.len() - rest.trim_start_matches(['"', '\'']).len();
        out.push_str(&rest[..quote]);
        rest = &rest[quote..];
        let end = rest.find(|c: char| !c.is_ascii_hexdigit() && c != '-').unwrap_or(rest.len());
        // «UUID=» seguito da altro (una variabile, un'opzione) resta com'è.
        if end >= 8 {
            out.push_str("***");
            rest = &rest[end..];
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mario() -> Owner {
        Owner {
            home: Some("/home/mario".into()),
            user: Some("mario".into()),
            full_name: Some("Mario Rossi".into()),
            host: Some("mario-pc".into()),
        }
    }

    #[test]
    fn niente_dati_personali() {
        let t = clean(
            "hostname = mario-pc\nuname -n = mario-pc.casa\n/home/mario/x /run/media/mario/USB\nMaintainer: Mario Rossi\nmario-pcb.c",
            &mario(),
        );
        assert_eq!(
            t,
            "hostname = nome-del-pc\nuname -n = nome-del-pc.casa\n~/x /run/media/utente/USB\nMaintainer: utente\nutente-pcb.c"
        );
    }

    #[test]
    fn nomi_comuni_restano() {
        assert!(!useful_host("debian") && !useful_host("Fedora") && !useful_host("mx1") && useful_host("mario-pc"));
        assert!(!useful_name("Debian", Some("mario")) && useful_name("Mario", Some("mario")) && useful_name("Mario Rossi", None));
    }

    #[test]
    fn credenziali_negli_indirizzi() {
        assert_eq!(
            url_secrets("clono https://mario:ghp_abc@github.com/a/b.git, ssh://git@sito/x «https://s/f?a=1&private_token=xyz»"),
            "clono https://***@github.com/a/b.git, ssh://git@sito/x «https://s/f?a=1&private_token=***»"
        );
        for same in ["https://github.com/a/b/@types/c", "a https://x.org/q?id=3&b è://", "://"] {
            assert_eq!(url_secrets(same), same);
        }
    }

    #[test]
    fn identificativi_dei_dischi() {
        assert_eq!(
            disk_ids("I: (UUID=0a1b2c3d-1111-2222-3333-444455556666) PARTUUID=\"0a1b2c3d-02\" UUID=$X"),
            "I: (UUID=***) PARTUUID=\"***\" UUID=$X"
        );
    }
}

#[cfg(test)]
mod tests_log_vero {
    /// Righe che l'anonimizzazione cambia in un log già salvato (devono essere solo dati
    /// personali): `CI_LOG=file cargo test righe_cambiate -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn righe_cambiate() {
        let text = std::fs::read_to_string(std::env::var("CI_LOG").unwrap()).unwrap();
        let t = std::time::Instant::now();
        let new = super::anonymize(&text);
        println!("{} byte in {:?}", text.len(), t.elapsed());
        for (a, b) in text.lines().zip(new.lines()).filter(|(a, b)| a != b) {
            println!("- {a}\n+ {b}");
        }
    }
}
