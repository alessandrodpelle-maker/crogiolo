//! Pacchetti installati con l'app: elenco, file contenuti e comando di rimozione.
//!
//! I pacchetti creati da checkinstall hanno la sezione «checkinstall»: così troviamo anche
//! quelli installati con le versioni precedenti dell'app. Da questa versione l'app imposta
//! anche il campo Maintainer a [`MAINTAINER`].

/// Valore del campo Maintainer dei pacchetti creati dall'app.
/// checkinstall passa i valori a `eval`: niente spazi né caratteri speciali.
pub const MAINTAINER: &str = "crogiolo@localhost";

/// Creato da questa app, anche quando aveva il nome vecchio?
fn is_ours(maintainer: &str) -> bool {
    [MAINTAINER, "compila-installa@localhost"].contains(&maintainer.trim())
}
const SECTION: &str = "checkinstall";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledPkg {
    pub name: String,
    pub version: String,
    /// Dimensione installata in KiB, se nota.
    pub size_kib: Option<u64>,
    /// true se creato da questa app (Maintainer), false se da checkinstall in altro modo.
    pub ours: bool,
}

const FORMAT: &str =
    "${db:Status-Abbrev}\t${Package}\t${Version}\t${Section}\t${Maintainer}\t${Installed-Size}\n";

/// Elenco dei pacchetti installati creati dall'app (o con checkinstall), in ordine alfabetico.
pub fn list() -> Vec<InstalledPkg> {
    use crate::pkgmgr::Pm;
    match crate::pkgmgr::current() {
        Pm::Apt => crate::runner::capture("dpkg-query", &["-W", "-f", FORMAT])
            .map(|out| parse(&out))
            .unwrap_or_default(),
        Pm::Dnf | Pm::Zypper => crate::runner::capture("rpm", &["-qa", "--qf", RPM_FORMAT])
            .map(|out| parse_rpm(&out))
            .unwrap_or_default(),
        // Su Arch l'app non installa pacchetti propri (crea AppImage o installa in /usr/local).
        Pm::Pacman => vec![],
    }
}

const RPM_FORMAT: &str = "%{NAME}\t%{VERSION}-%{RELEASE}\t%{PACKAGER}\t%{SIZE}\n";

fn parse_rpm(out: &str) -> Vec<InstalledPkg> {
    let mut v: Vec<InstalledPkg> = out
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            let [name, version, packager, size] = f[..] else {
                return None;
            };
            is_ours(packager).then(|| InstalledPkg {
                name: name.into(),
                version: version.into(),
                size_kib: size.trim().parse::<u64>().ok().map(|b| b.div_ceil(1024)),
                ours: true,
            })
        })
        .collect();
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}

fn parse(out: &str) -> Vec<InstalledPkg> {
    let mut v: Vec<InstalledPkg> = out
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            let [status, name, version, section, maint, size] = f[..] else {
                return None;
            };
            let ours = is_ours(maint);
            // "ii " = installato; scarta i pacchetti rimossi con i soli file di configurazione.
            (status.starts_with("ii") && (section.trim() == SECTION || ours)).then(|| {
                InstalledPkg {
                    name: name.into(),
                    version: version.into(),
                    size_kib: size.trim().parse().ok(),
                    ours,
                }
            })
        })
        .collect();
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}

/// File installati dal pacchetto (senza le cartelle).
pub fn files(name: &str) -> Vec<String> {
    if !valid_name(name) {
        return vec![];
    }
    let out = match crate::pkgmgr::current() {
        crate::pkgmgr::Pm::Apt => crate::runner::capture("dpkg-query", &["-L", name]),
        _ => crate::runner::capture("rpm", &["-ql", name]),
    };
    out.map(|out| {
        out.lines()
            .filter(|p| !p.is_empty() && !std::path::Path::new(p).is_dir())
            .map(String::from)
            .collect()
    })
    .unwrap_or_default()
}

/// Nome di pacchetto Debian valido: evita che un nome strano diventi un'opzione di apt.
pub fn valid_name(n: &str) -> bool {
    n.len() >= 2
        && n.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && n.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "+-.".contains(c))
}

/// Comando (da eseguire come root) che rimuove il pacchetto.
pub fn remove_command(name: &str) -> Option<Vec<String>> {
    valid_name(name).then(|| crate::pkgmgr::current().remove_cmd(name))
}

pub fn human_size(kib: Option<u64>) -> String {
    match kib {
        None => String::new(),
        Some(k) if k < 1024 => format!("{k} KB"),
        Some(k) => format!("{:.1} MB", k as f64 / 1024.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dpkg_query() {
        let out = "ii \thtop\t3.5.3-1\tcheckinstall\troot@pc\t512\n\
                   ii \tbash\t5.2-1\tshells\tDebian <x@debian.org>\t7000\n\
                   rc \tvecchio\t1.0-1\tcheckinstall\troot@pc\t10\n\
                   ii \tmio\t0.1-1\tdevel\tcompila-installa@localhost\t2048\n";
        let v = parse(out);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].name, "htop");
        assert!(!v[0].ours);
        assert_eq!(v[0].size_kib, Some(512));
        assert_eq!(v[1].name, "mio");
        assert!(v[1].ours);
        assert_eq!(human_size(Some(2048)), "2.0 MB");
    }

    #[test]
    fn names() {
        assert!(valid_name("htop"));
        assert!(valid_name("libfoo2.0+git"));
        assert!(!valid_name("-y"));
        assert!(!valid_name("Foo"));
        assert!(!valid_name("a b"));
        assert!(remove_command("--purge").is_none());
        let r = parse_rpm("ciao\t1.0-1\tcrogiolo@localhost\t2048\nbash\t5\tFedora\t1\n");
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].size_kib, Some(2));
    }
}
