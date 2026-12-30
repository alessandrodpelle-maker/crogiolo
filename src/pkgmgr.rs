//! Strato unico sopra i gestori di pacchetti: apt (Debian, Ubuntu, Mint, MX), dnf (Fedora,
//! RHEL), zypper (openSUSE) e pacman (Arch, Manjaro, EndeavourOS).
//!
//! Tutto il resto dell'app parla con [`Pm`]: installare, rimuovere, sapere cosa manca.

use std::process::{Command, Stdio};
use std::sync::OnceLock;

use crate::detect::BuildSystem;
use crate::package::Format;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pm {
    Apt,
    Dnf,
    Zypper,
    Pacman,
}

/// Il gestore della distribuzione in uso (rilevato una volta sola).
pub fn current() -> Pm {
    static PM: OnceLock<Pm> = OnceLock::new();
    *PM.get_or_init(detect)
}

fn detect() -> Pm {
    use crate::detect::which;
    // Prima i gestori «nativi»: su Fedora può esserci anche apt (raro), su Debian anche rpm.
    if which("apt-get").is_some() && which("dpkg").is_some() {
        Pm::Apt
    } else if which("dnf").is_some() || which("dnf5").is_some() {
        Pm::Dnf
    } else if which("zypper").is_some() {
        Pm::Zypper
    } else if which("pacman").is_some() {
        Pm::Pacman
    } else {
        Pm::Apt
    }
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

/// Nel contenitore la cache dei pacchetti è una cartella condivisa da tutti i lavori: due
/// lavori insieme (due finestre, la coda) si bloccherebbero a vicenda («Could not get lock»).
/// Si mettono in fila con flock su un file della cartella condivisa.
pub fn apt_lock_prefix() -> Vec<String> {
    if crate::container::inside() {
        s(&[
            "flock",
            "-w",
            "3600",
            "/var/cache/apt/archives/.compila-installa.lock",
        ])
    } else {
        Vec::new()
    }
}

/// Vedi [`Pm::tolerant`]. Argomenti: codice d'uscita se la distro non ha nessuno dei pacchetti,
/// quante parole ha il comando senza i pacchetti, il comando, i pacchetti. Primo giro con tutti;
/// secondo con i nomi alternativi al posto di quelli che mancano; poi senza quelli che mancano ancora.
pub const INSTALL_KNOWN: &str = r#"
none=$1; n=$2; shift 2
log=$(mktemp) || exit 1
trap 'rm -f "$log"' EXIT
gone=''
alt=''
for round in 1 2 3; do
    { "$@" 2>&1; echo $? >"$log.esito"; } | tee "$log"
    code=$(cat "$log.esito"); rm -f "$log.esito"
    [ "$code" = 0 ] && break
    # dnf: «No match for argument: X»; zypper: «No provider of 'X' found.»
    miss=$(sed -n "s/^No match for argument: *//p; s/^No provider of '\(.*\)' found\.*$/\1/p" "$log" | sort -u)
    [ -n "$miss" ] || break
    i=0; left=0; total=$#
    for a in "$@"; do
        [ $i -eq 0 ] && set --
        i=$((i + 1))
        if [ $i -gt "$n" ]; then
            if printf '%s\n' "$miss" | grep -qxF -e "$a"; then continue; fi
            left=$((left + 1))
        fi
        set -- "$@" "$a"
    done
    [ "$round" = 1 ] && gone=$miss
    if [ "$round" = 1 ]; then
        for m in $(printf '%s\n' "$miss" | sed -n 's/^[a-z0-9]*(\([A-Za-z0-9._+-]*\))$/\1/p'); do
            set -- "$@" "$m"; left=$((left + 1)); alt="$alt $m"
        done
    fi
    [ $left -gt 0 ] || { code=$none; break; }
    echo "  Alcuni nomi non esistono in questa distro: riprovo senza$( [ "$round" = 1 ] && [ -n "$alt" ] && echo " e cerco i pacchetti con lo stesso nome")."
done
if [ -n "$gone" ] && { [ "$code" = 0 ] || [ $left -eq 0 ]; }; then
    printf '%s\n' "$gone" | while IFS= read -r g; do
        name=$(printf '%s\n' "$g" | sed -n 's/^[a-z0-9]*(\(.*\))$/\1/p')
        if [ -n "$name" ] && rpm -q "$name" >/dev/null 2>&1; then
            echo "  «$g» non c'è: installato il pacchetto $name"
        else
            echo "  ⚠ «$g» non esiste nei repository: lo salto"
        fi
    done
fi
exit "$code"
"#;

/// Nome che si può dare da root al gestore dei pacchetti. I nomi arrivano anche dai file del progetto
/// e dagli errori della compilazione: uno che comincia con «-» sarebbe un'opzione (con apt basta per
/// eseguire un comando), «nome-» in apt toglie il pacchetto, un indirizzo o un file .rpm installa
/// qualcosa che non viene dai repository.
fn safe_package(n: &str) -> bool {
    let local = [".deb", ".rpm", ".zst", ".xz", ".pkg", ".tar"].iter().any(|e| n.ends_with(e));
    n.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '/' || c == '_')
        && n.chars().all(|c| c.is_ascii_alphanumeric() || "+-._:()/@=~^".contains(c))
        && !n.contains("://")
        && !n.contains("..")
        && !n.ends_with('-')
        && !local
}

fn only_safe(pkgs: &[String]) -> Vec<String> {
    pkgs.iter().filter(|p| safe_package(p)).cloned().collect()
}

impl Pm {
    pub fn label(self) -> &'static str {
        match self {
            Pm::Apt => "apt",
            Pm::Dnf => "dnf",
            Pm::Zypper => "zypper",
            Pm::Pacman => "pacman",
        }
    }

    /// Indice della colonna nella tabella dei nomi (vedi known.rs).
    pub fn column(self) -> usize {
        self as usize
    }

    fn dnf_bin() -> &'static str {
        if crate::detect::which("dnf").is_some() {
            "dnf"
        } else {
            "dnf5"
        }
    }

    /// Comando (root) che installa i pacchetti, senza domande.
    pub fn install_cmd(self, pkgs: &[String]) -> Vec<String> {
        let mut c = match self {
            Pm::Apt => {
                let mut c = apt_lock_prefix();
                c.extend(s(&[
                    "apt-get",
                    "-o",
                    "DPkg::Lock::Timeout=900",
                    "install",
                    "-y",
                ]));
                c
            }
            Pm::Dnf => vec![Self::dnf_bin().into(), "install".into(), "-y".into()],
            Pm::Zypper => s(&[
                "zypper",
                "--non-interactive",
                "install",
                "--auto-agree-with-licenses",
            ]),
            Pm::Pacman => s(&["pacman", "-S", "--needed", "--noconfirm"]),
        };
        c.extend(only_safe(pkgs));
        c
    }

    /// Su dnf e zypper un solo nome che la distro non ha ferma l'installazione di tutti gli altri
    /// (su apt e pacman i nomi si controllano prima, con [`available`](Self::available)). Se
    /// succede, si prova il pacchetto con lo stesso nome («pkgconfig(yelp-tools)» → yelp-tools) e
    /// si salta ciò che proprio non c'è. È un comando solo: la password si chiede una volta.
    /// `none`: codice d'uscita quando non esiste nessuno dei pacchetti.
    fn tolerant(self, cmd: Vec<String>, pkgs: &[String], none: u8) -> Vec<String> {
        if !matches!(self, Pm::Dnf | Pm::Zypper) || pkgs.is_empty() {
            return cmd;
        }
        let mut c = s(&["sh", "-c", INSTALL_KNOWN, "sh"]);
        c.push(none.to_string());
        c.push((cmd.len() - pkgs.len()).to_string());
        c.extend(cmd);
        c
    }

    /// Per i nomi ricavati dal progetto: se la distro non ne ha nessuno non è un errore, decide la
    /// configurazione del progetto. `recommended`: installa anche i pacchetti consigliati.
    pub fn install_known_cmd(self, pkgs: &[String], recommended: bool) -> Vec<String> {
        let pkgs = &only_safe(pkgs);
        let cmd = if recommended { self.install_cmd(pkgs) } else { self.without_recommended(pkgs) };
        self.tolerant(cmd, pkgs, 0)
    }

    /// Come [`Pm::install_cmd`], senza i pacchetti solo consigliati. Per compilare bastano le
    /// dipendenze vere (le distro compilano i loro pacchetti così); i consigliati portano
    /// documentazione e programmi interi (Okular: KDE Connect e WebEngine, 400 MB su disco).
    pub fn install_only_cmd(self, pkgs: &[String]) -> Vec<String> {
        let pkgs = &only_safe(pkgs);
        self.tolerant(self.without_recommended(pkgs), pkgs, 1)
    }

    fn without_recommended(self, pkgs: &[String]) -> Vec<String> {
        let pkgs = &only_safe(pkgs);
        let mut c = self.install_cmd(pkgs);
        let flag = match self {
            Pm::Apt => "--no-install-recommends",
            Pm::Dnf => "--setopt=install_weak_deps=False",
            Pm::Zypper => "--no-recommends",
            Pm::Pacman => return c,
        };
        let at = c.len() - pkgs.len();
        c.insert(at, flag.into());
        c
    }

    /// Come [`install_cmd`](Self::install_cmd), aggiornando prima l'elenco dei pacchetti.
    pub fn refresh_install_cmd(self, pkgs: &[String]) -> Vec<String> {
        let pkgs = &only_safe(pkgs);
        let install = shell_join(&self.tolerant(self.install_cmd(pkgs), pkgs, 1));
        let refresh = match self {
            Pm::Apt => "apt-get -o DPkg::Lock::Timeout=900 update",
            Pm::Dnf => "true", // dnf aggiorna da sé i metadati scaduti
            Pm::Zypper => "zypper --non-interactive refresh",
            // Niente -Sy da solo: su Arch gli aggiornamenti parziali rompono il sistema.
            Pm::Pacman => "true",
        };
        vec!["sh".into(), "-c".into(), format!("{refresh} && {install}")]
    }

    /// Comando (root) che installa un pacchetto creato dall'app (.deb o .rpm).
    pub fn install_file_cmd(self, file: &str) -> Vec<String> {
        match self {
            Pm::Apt => vec![
                "apt-get".into(),
                "install".into(),
                "-y".into(),
                "--reinstall".into(),
                "--allow-downgrades".into(),
                file.into(),
            ],
            Pm::Dnf => vec![
                Self::dnf_bin().into(),
                "install".into(),
                "-y".into(),
                file.into(),
            ],
            Pm::Zypper => vec![
                "zypper".into(),
                "--non-interactive".into(),
                "install".into(),
                "--allow-unsigned-rpm".into(),
                file.into(),
            ],
            Pm::Pacman => vec![
                "pacman".into(),
                "-U".into(),
                "--noconfirm".into(),
                file.into(),
            ],
        }
    }

    /// Comando (root) che rimuove un pacchetto.
    pub fn remove_cmd(self, name: &str) -> Vec<String> {
        match self {
            Pm::Apt => vec!["apt-get".into(), "remove".into(), "-y".into(), name.into()],
            Pm::Dnf => vec![
                Self::dnf_bin().into(),
                "remove".into(),
                "-y".into(),
                name.into(),
            ],
            Pm::Zypper => vec![
                "zypper".into(),
                "--non-interactive".into(),
                "remove".into(),
                name.into(),
            ],
            Pm::Pacman => vec![
                "pacman".into(),
                "-R".into(),
                "--noconfirm".into(),
                name.into(),
            ],
        }
    }

    /// Formato di pacchetto che si installa su questa distro.
    pub fn native_format(self) -> Option<Format> {
        match self {
            Pm::Apt => Some(Format::Deb),
            Pm::Dnf | Pm::Zypper => Some(Format::Rpm),
            Pm::Pacman => None,
        }
    }

    /// Dei pacchetti (o capacità come `pkgconfig(x)`) indicati, quelli non ancora presenti.
    pub fn missing(self, pkgs: &[String]) -> Vec<String> {
        let pkgs = &only_safe(pkgs)[..];
        if pkgs.is_empty() {
            return vec![];
        }
        match self {
            Pm::Apt => crate::detect::missing_packages(pkgs),
            Pm::Dnf | Pm::Zypper => pkgs
                .iter()
                // `rpm -q --whatprovides` capisce nomi, pkgconfig(), cmake() e percorsi.
                .filter(|p| !quiet_ok("rpm", &["-q", "--whatprovides", p]))
                .cloned()
                .collect(),
            Pm::Pacman => {
                // `pacman -T` stampa solo le dipendenze non soddisfatte.
                let out = Command::new("pacman")
                    .arg("-T")
                    .args(pkgs)
                    .stderr(Stdio::null())
                    .output();
                match out {
                    Ok(o) => String::from_utf8_lossy(&o.stdout)
                        .lines()
                        .map(|l| l.trim().to_string())
                        .filter(|l| !l.is_empty())
                        .collect(),
                    Err(_) => pkgs.to_vec(),
                }
            }
        }
    }

    /// Strumenti di base per compilare.
    fn base_tools(self) -> &'static [&'static str] {
        match self {
            // ccache: le ricompilazioni (aggiornamenti, riprese) riusano i file già compilati.
            Pm::Apt => &["build-essential", "pkg-config", "git", "ccache"],
            Pm::Dnf => &[
                "gcc",
                "gcc-c++",
                "make",
                "pkgconf-pkg-config",
                "git",
                "ccache",
            ],
            Pm::Zypper => &["gcc", "gcc-c++", "make", "pkg-config", "git", "ccache"],
            Pm::Pacman => &["base-devel", "git", "ccache"],
        }
    }

    /// Strumenti per un sistema di compilazione.
    fn build_tools(self, sys: BuildSystem) -> Vec<&'static str> {
        use BuildSystem as B;
        let (apt, dnf, zyp, pac): (&[&str], &[&str], &[&str], &[&str]) = match sys {
            B::Cargo => (
                &["cargo", "rustc"],
                &["cargo", "rust"],
                &["cargo", "rust"],
                &["rust"],
            ),
            B::Meson => (
                &["meson", "ninja-build"],
                &["meson", "ninja-build"],
                &["meson", "ninja"],
                &["meson", "ninja"],
            ),
            // Con ninja CMake compila e ricompila più in fretta (e la barra % è esatta).
            B::CMake => (
                &["cmake", "ninja-build"],
                &["cmake", "ninja-build"],
                &["cmake", "ninja"],
                &["cmake", "ninja"],
            ),
            B::Waf => (&["python3"], &["python3"], &["python3"], &["python"]),
            // autoconf-archive: le macro AX_… di molti configure.ac. Senza, autoconf si ferma con un
            // messaggio che parla d'altro («undefined macro: AC_MSG_ERROR», AbiWord).
            B::Autogen => (
                &["autoconf", "autoconf-archive", "automake", "libtool", "autopoint", "gettext"],
                &["autoconf", "autoconf-archive", "automake", "libtool", "gettext-devel"],
                &["autoconf", "autoconf-archive", "automake", "libtool", "gettext-tools"],
                &["autoconf", "autoconf-archive", "automake", "libtool", "gettext"],
            ),
            B::Python => (
                &["pipx", "python3-pip", "python3-venv", "python3-dev"],
                &["pipx", "python3-pip", "python3-devel"],
                &["python3-pipx", "python3-pip", "python3-devel"],
                &["python-pipx", "python-pip"],
            ),
            B::Go => (&["golang-go", "gcc"], &["golang", "gcc"], &["go", "gcc"], &["go", "gcc"]),
            B::QMake => (&[], &[], &[], &[]),
            B::Autotools | B::Makefile | B::Unknown => (&[], &[], &[], &[]),
        };
        let v = [apt, dnf, zyp, pac][self.column()].to_vec();
        // Rust installato con rustup: non serve quello della distro.
        if sys == B::Cargo && crate::detect::which("cargo").is_some() {
            return vec![];
        }
        v
    }

    /// Il pacchetto con mksquashfs, che comprime le AppImage in un modo che AppImageLauncher legge.
    pub fn squashfs_tools(self) -> &'static str {
        if matches!(self, Pm::Zypper) { "squashfs" } else { "squashfs-tools" }
    }

    /// Strumenti per creare un formato di pacchetto.
    fn format_tools(self, fmt: Format) -> &'static [&'static str] {
        match (fmt, self) {
            (Format::Deb, Pm::Apt) => &["dpkg-dev"],
            (Format::Deb, _) => &["dpkg"],
            (Format::Rpm, Pm::Apt) => &["rpm"],
            (Format::Rpm, Pm::Pacman) => &["rpm-tools"],
            (Format::Rpm, _) => &["rpm-build"],
            // podman: l'AppImage si crea in un contenitore (Ubuntu LTS o Debian) con le dipendenze incluse.
            // rsvg-convert: icona PNG dell'AppImage quando il progetto ha solo l'SVG.
            (Format::AppImage, Pm::Apt) => &["file", "curl", "podman", "librsvg2-bin", "squashfs-tools"],
            (Format::AppImage, Pm::Dnf) => &["file", "curl", "podman", "librsvg2-tools", "squashfs-tools"],
            (Format::AppImage, Pm::Zypper) => &["file", "curl", "podman", "rsvg-convert", "squashfs"],
            (Format::AppImage, _) => &["file", "curl", "podman", "librsvg", "squashfs-tools"],
            (Format::Direct, _) => &[],
        }
    }

    /// Tutti gli strumenti per i sistemi e il formato indicati, senza doppioni.
    pub fn tools(self, systems: &[BuildSystem], fmt: Option<Format>) -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        let mut add = |p: &str| {
            if !v.iter().any(|x| x == p) {
                v.push(p.to_string());
            }
        };
        self.base_tools().iter().for_each(|p| add(p));
        // Linker veloce scelto nelle impostazioni (stesso nome su tutte le distro).
        if crate::detect::fast_linker_wanted() && !cfg!(test) {
            add("mold");
        }
        for s in systems {
            self.build_tools(*s).iter().for_each(|p| add(p));
        }
        if let Some(f) = fmt {
            self.format_tools(f).iter().for_each(|p| add(p));
        }
        v
    }

    /// I pacchetti esistono nei repository? Ritorna quelli trovati (ricerca locale, veloce).
    pub fn available(self, candidates: &[String]) -> Vec<String> {
        let candidates = &only_safe(candidates)[..];
        if candidates.is_empty() {
            return vec![];
        }
        match self {
            Pm::Apt => {
                // `apt-cache show` stampa i pacchetti esistenti ed esce con errore per gli altri.
                let out = Command::new("apt-cache")
                    .arg("show")
                    .arg("--no-all-versions")
                    .args(candidates)
                    .env("LC_ALL", "C")
                    .stderr(Stdio::null())
                    .output();
                let text = out
                    .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
                    .unwrap_or_default();
                let found: Vec<&str> = text
                    .lines()
                    .filter_map(|l| l.strip_prefix("Package: "))
                    .collect();
                candidates
                    .iter()
                    .filter(|c| found.contains(&c.as_str()))
                    .cloned()
                    .collect()
            }
            Pm::Pacman => {
                let out = Command::new("pacman")
                    .arg("-Si")
                    .args(candidates)
                    .env("LC_ALL", "C")
                    .stderr(Stdio::null())
                    .output();
                let text = out
                    .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
                    .unwrap_or_default();
                let found: Vec<String> = text
                    .lines()
                    .filter_map(|l| l.strip_prefix("Name"))
                    .filter_map(|l| l.split(':').nth(1))
                    .map(|n| n.trim().to_string())
                    .collect();
                candidates
                    .iter()
                    .filter(|c| found.contains(c))
                    .cloned()
                    .collect()
            }
            // dnf e zypper risolvono da soli le capacità: non serve controllare.
            Pm::Dnf | Pm::Zypper => candidates.to_vec(),
        }
    }

    /// Ricerca per file con pacman (`pacman -F`, veloce se il database dei file c'è).
    pub fn pacman_owner_of(path_regex: &str) -> Vec<String> {
        let out = Command::new("pacman")
            .args(["-F", "-q", "-x", path_regex])
            .env("LC_ALL", "C")
            .stderr(Stdio::null())
            .output();
        out.map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                // «extra/libzip» → «libzip»
                .map(|l| l.trim().rsplit('/').next().unwrap_or("").to_string())
                .filter(|l| !l.is_empty())
                .collect()
        })
        .unwrap_or_default()
    }
}

fn quiet_ok(prog: &str, args: &[&str]) -> bool {
    Command::new(prog)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Unisce un comando per `sh -c`, con le virgolette dove servono.
pub fn shell_join(args: &[String]) -> String {
    args.iter()
        .map(|a| {
            if !a.is_empty()
                && a.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_.+/=:@".contains(c))
            {
                a.clone()
            } else {
                format!("'{}'", a.replace('\'', "'\\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// dnf finto: conosce solo alcuni nomi e, come quello vero, si ferma se uno manca.
    #[test]
    fn un_nome_sconosciuto_non_ferma_gli_altri() {
        use std::os::unix::fs::PermissionsExt;
        let d = std::env::temp_dir().join(format!("ci-dnf-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let dnf = "#!/bin/sh\nb=0\nfor a in \"$@\"; do case \"$a\" in install|-*|'pkgconfig(gtk4)'|yelp-tools|vala) ;; \
                   *) echo \"No match for argument: $a\"; b=1;; esac; done\n[ $b = 0 ] && echo \"INSTALLO $*\"\nexit $b\n";
        for (n, t) in [("dnf", dnf), ("rpm", "#!/bin/sh\n[ \"$2\" = yelp-tools ]\n")] {
            std::fs::write(d.join(n), t).unwrap();
            std::fs::set_permissions(d.join(n), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let exec = |c: Vec<String>| {
            let c: Vec<String> = c.into_iter().map(|a| if a == "dnf5" { "dnf".into() } else { a }).collect();
            let o = Command::new(&c[0]).args(&c[1..]).env("PATH", format!("{}:/usr/bin:/bin", d.display())).output().unwrap();
            (o.status.code(), String::from_utf8_lossy(&o.stdout).into_owned())
        };
        let run = |pkgs: &[&str]| exec(Pm::Dnf.install_known_cmd(&s(pkgs), false));
        let (code, t) = run(&["pkgconfig(gtk4)", "pkgconfig(yelp-tools)", "vala", "pkgconfig(gettext)", "/usr/bin/boh"]);
        assert_eq!(code, Some(0), "{t}");
        assert!(t.contains("INSTALLO install -y --setopt=install_weak_deps=False pkgconfig(gtk4) vala yelp-tools\n"), "{t}");
        assert!(t.contains("«pkgconfig(yelp-tools)» non c'è: installato il pacchetto yelp-tools"), "{t}");
        assert!(t.contains("⚠ «/usr/bin/boh» non esiste nei repository"), "{t}");
        let (code, t) = run(&["vala"]);
        assert_eq!((code, t.contains("INSTALLO"), t.contains("riprovo")), (Some(0), true, false));
        // Non c'è niente: decide la configurazione del progetto.
        assert_eq!(run(&["pkgconfig(boh)"]).0, Some(0));
        // Pacchetti scelti dall'app: gli altri si installano lo stesso, ma se non ce n'è nessuno si dice.
        let (code, t) = exec(Pm::Dnf.install_only_cmd(&s(&["vala", "boh"])));
        assert_eq!((code, t.contains("INSTALLO"), t.contains("⚠ «boh» non esiste")), (Some(0), true, true), "{t}");
        let (code, t) = exec(Pm::Dnf.install_only_cmd(&s(&["boh"])));
        assert_eq!((code, t.contains("⚠ «boh» non esiste")), (Some(1), true), "{t}");
        // Anche dentro «sh -c», come per gli strumenti di compilazione.
        let mut c = Pm::Dnf.refresh_install_cmd(&s(&["vala", "boh"]));
        c[2] = c[2].replace("dnf5", "dnf");
        let (code, t) = exec(c);
        assert_eq!((code, t.contains("INSTALLO install -y vala\n")), (Some(0), true), "{t}");
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// I nomi che vengono dal progetto non diventano opzioni, rimozioni o file da fuori.
    #[test]
    fn nomi_ostili_scartati() {
        let bad = ["-oDpkg::Pre-Invoke::=id", "--repofrompath=x,http://y", "bash-", "https://x/y.rpm", "./x.deb", "/tmp/x.rpm", "a;id", "a b", "!vim", "~x", ""];
        let good = ["libgtk-3-dev", "g++", "pkgconfig(gtk+-3.0)", "cmake(Qt6Core)", "/usr/bin/yelp-build", "perl(Net::DBus)", "libc6:amd64", "gcc-c++"];
        assert!(bad.iter().all(|n| !safe_package(n)), "{:?}", bad.iter().find(|n| safe_package(n)));
        assert!(good.iter().all(|n| safe_package(n)), "{:?}", good.iter().find(|n| !safe_package(n)));
        for pm in [Pm::Apt, Pm::Dnf, Pm::Zypper, Pm::Pacman] {
            let all = s(&[&bad[..], &["vim"]].concat());
            for c in [pm.install_cmd(&all), pm.install_only_cmd(&all), pm.install_known_cmd(&all, true), pm.refresh_install_cmd(&all)] {
                let one = pm.install_cmd(&s(&["vim"])).len();
                assert!(c.iter().all(|a| !bad[..11].contains(&a.as_str()) || a.is_empty()), "{c:?}");
                assert!(!c.concat().contains("Pre-Invoke") && c.concat().contains("vim") && one > 0);
            }
        }
    }

    #[test]
    fn commands() {
        let p = vec!["pkgconfig(libzip)".to_string()];
        assert_eq!(
            Pm::Dnf.install_cmd(&p)[1..],
            ["install", "-y", "pkgconfig(libzip)"]
        );
        assert_eq!(Pm::Pacman.install_cmd(&p)[0], "pacman");
        assert_eq!(
            shell_join(&Pm::Zypper.install_cmd(&p)),
            "zypper --non-interactive install --auto-agree-with-licenses 'pkgconfig(libzip)'"
        );
        let r = Pm::Apt.refresh_install_cmd(&["git".into()]);
        assert_eq!(
            r[2],
            "apt-get -o DPkg::Lock::Timeout=900 update && apt-get -o DPkg::Lock::Timeout=900 install -y git"
        );
    }

    #[test]
    fn tool_lists() {
        let t = Pm::Pacman.tools(&[BuildSystem::Meson], Some(Format::Rpm));
        assert_eq!(
            t,
            ["base-devel", "git", "ccache", "meson", "ninja", "rpm-tools"]
        );
        let t = Pm::Dnf.tools(&[BuildSystem::CMake, BuildSystem::CMake], None);
        assert_eq!(t.iter().filter(|x| *x == "cmake").count(), 1);
    }
}
