//! Cartelle dove l'app salva i file che produce, scelte nelle Impostazioni.
//!
//! Se una cartella non è stata scelta si usa quella predefinita (le stesse delle versioni
//! precedenti). Le scelte stanno in `impostazioni.toml` (chiavi `cartella_*`).

use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Folder {
    /// Pacchetti creati (.deb, .rpm, AppImage): proposta in «Salva in».
    Packages,
    /// Log esportati con «Esporta log».
    ExportedLogs,
    /// Cronologia dei lavori (un log per lavoro, con la diagnosi).
    History,
    /// File di lavoro: sorgenti scaricati ed estratti, cache del contenitore e di ccache,
    /// strumenti scaricati (linuxdeploy), indice delle dipendenze.
    Work,
}

impl Folder {
    pub const ALL: [Folder; 4] = [
        Folder::Packages,
        Folder::ExportedLogs,
        Folder::History,
        Folder::Work,
    ];

    fn key(self) -> &'static str {
        match self {
            Folder::Packages => "cartella_pacchetti",
            Folder::ExportedLogs => "cartella_log_esportati",
            Folder::History => "cartella_cronologia",
            Folder::Work => "cartella_lavoro",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Folder::Packages => "Pacchetti creati:",
            Folder::ExportedLogs => "Log esportati:",
            Folder::History => "Cronologia dei log:",
            Folder::Work => "Sorgenti e file di lavoro:",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Folder::Packages => "Dove finiscono .deb, .rpm e AppImage. Nella scheda Compila puoi cambiarla per un singolo lavoro.",
            Folder::ExportedLogs => "Cartella proposta quando premi «Esporta log».",
            Folder::History => "Un file per lavoro, con la diagnosi in cima (al massimo 200).",
            Folder::Work => "Sorgenti scaricati ed estratti, compilazioni, cache del contenitore e di ccache: può occupare diversi GB, scegli un disco con spazio. I file già presenti restano nella vecchia cartella (li togli da «Spazio e pulizia» prima di cambiarla).",
        }
    }

    /// Cartella predefinita.
    pub fn default_path(self) -> PathBuf {
        let home = || std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| "/tmp".into());
        let xdg = |var: &str, sub: &str| {
            std::env::var_os(var)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .unwrap_or_else(|| home().join(sub))
        };
        match self {
            Folder::Packages | Folder::ExportedLogs => {
                gtk::glib::user_special_dir(gtk::glib::UserDirectory::Downloads)
                    .unwrap_or_else(home)
            }
            Folder::History => xdg("XDG_STATE_HOME", ".local/state").join("crogiolo/log"),
            Folder::Work => crate::config::work_dir(xdg("XDG_CACHE_HOME", ".cache")),
        }
    }

    /// Cartella scelta (se valida e assoluta), altrimenti quella predefinita.
    pub fn path(self) -> PathBuf {
        self.chosen().unwrap_or_else(|| self.default_path())
    }

    /// Cartella scelta dall'utente, se c'è.
    pub fn chosen(self) -> Option<PathBuf> {
        crate::config::get_str(self.key())
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    }

    /// Salva la scelta (None = torna alla predefinita). Prima la controlla.
    pub fn set(self, p: Option<&Path>) -> Result<(), String> {
        match p {
            None => {
                crate::config::set_str(self.key(), "");
                Ok(())
            }
            Some(p) => {
                check(self, p)?;
                crate::config::set_str(self.key(), &p.display().to_string());
                Ok(())
            }
        }
    }
}

/// La cartella va bene? Ci si deve poter scrivere; per i file di lavoro anche eseguire
/// programmi (le compilazioni lanciano script: su dischi montati «noexec» o FAT/NTFS
/// senza permessi di esecuzione non funzionerebbero).
pub fn check(f: Folder, p: &Path) -> Result<(), String> {
    if !p.is_absolute() {
        return Err("serve un percorso completo".into());
    }
    std::fs::create_dir_all(p).map_err(|e| format!("non posso creare {}: {e}", p.display()))?;
    let probe = p.join(format!(".prova-compila-installa-{}", std::process::id()));
    std::fs::write(&probe, "#!/bin/sh\nexit 0\n")
        .map_err(|e| format!("non posso scrivere in {}: {e}", p.display()))?;
    let mut res = Ok(());
    if f == Folder::Work {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o755));
        let runs = std::process::Command::new(&probe)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !runs {
            res = Err(format!(
                "in {} non si possono eseguire programmi (disco montato «noexec» o file system FAT/NTFS): le compilazioni non funzionerebbero",
                p.display()
            ));
        }
    }
    let _ = std::fs::remove_file(&probe);
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controllo_cartelle() {
        let d = std::env::temp_dir().join(format!("ci-cartelle-{}", std::process::id()));
        assert!(check(Folder::Work, &d.join("lavoro")).is_ok());
        assert!(check(Folder::Packages, Path::new("relativo")).is_err());
        std::fs::write(d.join("file"), "x").unwrap();
        assert!(check(Folder::History, &d.join("file/sotto")).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// `CI_NOEXEC=/cartella/noexec cargo test -- --ignored cartella_noexec`
    #[test]
    #[ignore]
    fn cartella_noexec() {
        let d = PathBuf::from(std::env::var("CI_NOEXEC").unwrap());
        let r = check(Folder::Work, &d);
        println!("{r:?}");
        assert!(r.is_err());
        assert!(check(Folder::Packages, &d).is_ok());
    }
}
