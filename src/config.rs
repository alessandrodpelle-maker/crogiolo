//! Impostazioni e piccoli file di stato in TOML: un solo posto per leggere e salvare.
//!
//! `~/.config/crogiolo/impostazioni.toml` per le opzioni,
//! `~/.config/crogiolo/aggiornamenti.toml` per le origini delle app.
//!
//! Fino alla 0.2.19 il programma si chiamava «compila-installa»: vedi [`adopt_old_name`]. Quel nome
//! resta in ciò che non si vede (immagini e cartelle del contenitore, variabili, file dentro le
//! AppImage): cambiarlo farebbe rifare e riscaricare tutti i contenitori già pronti.

use std::path::PathBuf;

/// Cartella della configurazione (`$XDG_CONFIG_HOME/crogiolo`).
pub fn dir() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    base.join("crogiolo")
}

/// Il nome di prima, per ritrovare le cartelle di chi aggiorna.
pub const OLD_NAME: &str = "compila-installa";

/// Primo avvio con il nome nuovo: impostazioni, origini delle app e cronologia passano nelle
/// cartelle nuove. Quella dei file di lavoro resta dov'è (vedi [`work_dir`]).
pub fn adopt_old_name() {
    let history = crate::folders::Folder::History.default_path();
    for new in [Some(dir()), history.parent().map(PathBuf::from)].into_iter().flatten() {
        adopt(&new);
    }
}

fn adopt(new: &std::path::Path) {
    let old = new.with_file_name(OLD_NAME);
    if old.is_dir() && !new.exists() {
        let _ = std::fs::rename(old, new);
    }
}

/// Cartella predefinita dei file di lavoro dentro `cache`. Chi ha già quella con il nome vecchio
/// continua a usarla: le compilazioni iniziate contengono il percorso completo e, spostate, sarebbero
/// da rifare. Nel contenitore il nome è sempre quello vecchio, dove le cartelle sono montate: con i
/// sorgenti in /root/.cache/crogiolo (chi usa l'app da root) esisterebbe anche l'altro.
pub fn work_dir(cache: PathBuf) -> PathBuf {
    let (new, old) = (cache.join("crogiolo"), cache.join(OLD_NAME));
    if old.is_dir() && (!new.exists() || crate::container::inside()) { old } else { new }
}

/// Legge un file TOML (vuoto se manca o non è valido).
pub fn load_file(p: &std::path::Path) -> toml::Table {
    std::fs::read_to_string(p)
        .ok()
        .and_then(|t| t.parse::<toml::Table>().ok())
        .unwrap_or_default()
}

/// Salva in modo atomico (file temporaneo + rinomina): un crash non lascia file a metà.
/// Un file che c'è ma non si legge (corretto a mano con un errore) sembra vuoto: prima di
/// riscriverlo se ne tiene una copia «.rotto», altrimenti le altre impostazioni andrebbero perse.
pub fn save_file(p: &std::path::Path, t: &toml::Table) {
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    if std::fs::read(p).is_ok_and(|old| !std::str::from_utf8(&old).is_ok_and(|s| s.parse::<toml::Table>().is_ok())) {
        let _ = std::fs::copy(p, p.with_extension("toml.rotto"));
    }
    let tmp = p.with_extension("tmp");
    if std::fs::write(&tmp, t.to_string()).is_ok() {
        let _ = std::fs::rename(&tmp, p);
    }
}

fn settings_path() -> PathBuf {
    dir().join("impostazioni.toml")
}

pub fn get_bool(key: &str, default: bool) -> bool {
    load_file(&settings_path())
        .get(key)
        .and_then(|v| v.as_bool())
        .unwrap_or(default)
}

pub fn set_bool(key: &str, on: bool) {
    let p = settings_path();
    let mut t = load_file(&p);
    t.insert(key.into(), toml::Value::Boolean(on));
    save_file(&p, &t);
}

pub fn get_int(key: &str) -> Option<i64> {
    load_file(&settings_path())
        .get(key)
        .and_then(|v| v.as_integer())
}

pub fn set_int(key: &str, n: i64) {
    let p = settings_path();
    let mut t = load_file(&p);
    t.insert(key.into(), toml::Value::Integer(n));
    save_file(&p, &t);
}

/// Valore sì/no salvato, se c'è.
pub fn get_bool_opt(key: &str) -> Option<bool> {
    load_file(&settings_path()).get(key).and_then(|v| v.as_bool())
}

pub fn get_str(key: &str) -> Option<String> {
    load_file(&settings_path())
        .get(key)
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

pub fn set_str(key: &str, v: &str) {
    let p = settings_path();
    let mut t = load_file(&p);
    t.insert(key.into(), toml::Value::String(v.into()));
    save_file(&p, &t);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dal_nome_vecchio() {
        let d = std::env::temp_dir().join(format!("ci-nome-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(work_dir(d.clone()), d.join("crogiolo"));
        std::fs::create_dir_all(d.join(OLD_NAME)).unwrap();
        std::fs::write(d.join(OLD_NAME).join("a.toml"), "a = 1").unwrap();
        assert_eq!(work_dir(d.clone()), d.join(OLD_NAME));
        adopt(&d.join("crogiolo"));
        assert!(d.join("crogiolo/a.toml").is_file() && !d.join(OLD_NAME).exists());
        // Una seconda volta non tocca niente, neanche se ricompare la cartella vecchia.
        std::fs::create_dir_all(d.join(OLD_NAME)).unwrap();
        adopt(&d.join("crogiolo"));
        assert!(d.join("crogiolo/a.toml").is_file());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn roundtrip_atomico() {
        let d = std::env::temp_dir().join(format!("ci-config-{}", std::process::id()));
        let p = d.join("x.toml");
        let mut t = toml::Table::new();
        t.insert("a".into(), toml::Value::Boolean(true));
        save_file(&p, &t);
        assert_eq!(load_file(&p).get("a").and_then(|v| v.as_bool()), Some(true));
        assert!(!p.with_extension("tmp").exists());
        // File buono: nessuna copia. File illeggibile: la copia resta accanto.
        save_file(&p, &t);
        assert!(!d.join("x.toml.rotto").exists());
        std::fs::write(&p, "a = = 1\nb = 2\n").unwrap();
        save_file(&p, &t);
        assert_eq!(std::fs::read_to_string(d.join("x.toml.rotto")).unwrap(), "a = = 1\nb = 2\n");
        assert_eq!(load_file(&p).get("a").and_then(|v| v.as_bool()), Some(true));
        let _ = std::fs::remove_dir_all(&d);
    }
}
