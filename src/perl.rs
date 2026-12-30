//! Programmi scritti in Perl: come per Python, né la compilazione né linuxdeploy vedono i
//! moduli che usano. Qui si leggono gli `use` del programma, si installano dalla distro i
//! moduli che mancano e si copiano nell'AppImage con l'interprete e la libreria standard.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::runner::Ctx;

/// Libreria standard di Perl e moduli della distro dentro l'AppDir.
const LIB: &str = "usr/lib/compila-installa-perl";
/// Interprete dentro l'AppDir.
pub const BUNDLED: &str = "perl";

/// Script con «#!…perl…» in prima riga?
pub fn is_script(p: &Path) -> bool {
    use std::io::Read;
    let mut b = [0u8; 100];
    let n = std::fs::File::open(p).and_then(|mut f| f.read(&mut b)).unwrap_or(0);
    let first = b[..n].split(|c| *c == b'\n').next().unwrap_or(&[]);
    first.starts_with(b"#!") && crate::glibdata::contains(first, b"perl")
}

/// Un programma avviato da uno script di shell può avere parti in Perl.
pub fn has_scripts(appdir: &Path) -> bool {
    crate::package::list_files(appdir).iter().any(|r| is_script(&appdir.join(r)))
}

/// Moduli nominati da un sorgente Perl (`use`, `require`, classi di `use base`/`use parent`).
/// Il secondo valore dice se il programma non parte senza (`use` a inizio riga).
pub fn uses(text: &str) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = Vec::new();
    let mut add = |n: &str, needed: bool| {
        let ok = n.starts_with(|c: char| c.is_ascii_alphabetic())
            && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':')
            && !n.ends_with(':');
        if ok {
            match out.iter_mut().find(|(x, _)| x == n) {
                Some((_, old)) => *old |= needed,
                None => out.push((n.to_string(), needed)),
            }
        }
    };
    let mut pod = false;
    for l in text.lines() {
        // Documentazione dentro il sorgente: da «=pod», «=head1»… a «=cut».
        if l.starts_with('=') && l[1..].starts_with(|c: char| c.is_ascii_alphabetic()) {
            pod = !l.starts_with("=cut");
            continue;
        }
        if pod {
            continue;
        }
        if l == "__END__" {
            break;
        }
        let t = l.trim_start();
        let needed = t.len() == l.len();
        let Some((word, rest)) = t.split_once(char::is_whitespace) else { continue };
        if word != "use" && word != "require" {
            continue;
        }
        let rest = rest.trim_start();
        let name = rest.split(|c: char| c.is_whitespace() || ";(,".contains(c)).next().unwrap_or("");
        add(name, needed && word == "use");
        if name == "base" || name == "parent" {
            let list = rest[name.len()..].split(';').next().unwrap_or("");
            for w in list.split(|c: char| c.is_whitespace() || "()'\",/".contains(c)).filter(|w| *w != "qw" && *w != "-norequire") {
                add(w, needed);
            }
        }
    }
    out
}

/// Percorso del modulo sotto una cartella di @INC («Net::DBus» → «Net/DBus.pm»).
fn rel_path(module: &str) -> PathBuf {
    PathBuf::from(format!("{}.pm", module.replace("::", "/")))
}

/// Nome usuale del pacchetto Debian («Net::DBus» → «libnet-dbus-perl»), e quelli dei moduli
/// che lo contengono («Wx::Event» sta in «libwx-perl»).
fn package_names(module: &str) -> Vec<String> {
    let parts: Vec<String> = module.split("::").map(|p| p.to_lowercase().replace('_', "-")).collect();
    (1..=parts.len()).rev().map(|n| format!("lib{}-perl", parts[..n].join("-"))).collect()
}

struct Perl {
    exe: PathBuf,
    /// «5.38»
    version: String,
    /// Cartelle della libreria standard.
    core: Vec<PathBuf>,
    /// Cartelle dei moduli installati dalla distro.
    vendor: Vec<PathBuf>,
}

fn system_perl() -> Option<Perl> {
    let out = crate::runner::capture(
        "perl",
        &["-MConfig", "-e", "print qq($^X\\n$Config{api_revision}.$Config{api_version}\\n); print qq(core\\t$_\\n) for @Config{qw(archlibexp privlibexp)}; print qq(inc\\t$_\\n) for @INC"],
    )?;
    let mut it = out.lines();
    let exe = std::fs::canonicalize(it.next()?).ok()?;
    let version = it.next()?.to_string();
    let (mut core, mut vendor): (Vec<PathBuf>, Vec<PathBuf>) = (vec![], vec![]);
    for l in it {
        let Some((k, p)) = l.split_once('\t') else { continue };
        let p = PathBuf::from(p);
        let base = p.file_name().is_some_and(|n| n == "perl-base");
        let v = if k == "core" || base { &mut core } else { &mut vendor };
        if p.is_dir() && !v.contains(&p) {
            v.push(p);
        }
    }
    vendor.retain(|p| !core.contains(p));
    Some(Perl { exe, version, core, vendor })
}

/// Copia `from` in `to` (cartelle comprese), seguendo i collegamenti e senza sovrascrivere.
fn copy(from: &Path, to: &Path) -> bool {
    let _ = std::fs::create_dir_all(to.parent().unwrap_or(to));
    std::process::Command::new("cp")
        .args(["-rLnT"])
        .arg(from)
        .arg(to)
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Include Perl nell'AppDir: interprete, libreria standard e moduli usati dal programma (e da
/// quei moduli). Installa i moduli che mancano. Ritorna le cartelle con parti compilate, di
/// cui linuxdeploy deve mettere le dipendenze.
pub fn bundle(appdir: &Path, ctx: &Ctx) -> Result<Vec<PathBuf>, String> {
    let perl = system_perl().ok_or("perl non risponde")?;
    let files = crate::package::list_files(appdir);
    let is_module = |r: &Path| r.extension().is_some_and(|x| x == "pm" || x == "pl");
    let own: Vec<String> = files.iter().filter(|r| is_module(r)).map(|r| format!("/{}", r.display())).collect();
    let mut texts: Vec<String> = Vec::new();
    let mut scripts: Vec<PathBuf> = Vec::new();
    for r in &files {
        let p = appdir.join(r);
        let script = !p.is_symlink() && is_script(&p);
        if (script || is_module(r)) && let Ok(b) = std::fs::read(&p) {
            texts.push(String::from_utf8_lossy(&b).into_owned());
        }
        if script {
            scripts.push(p);
        }
    }
    let is_own = |m: &str| own.iter().any(|o| o.ends_with(&format!("/{}", rel_path(m).display())));
    let find = |m: &str, dirs: &[PathBuf]| dirs.iter().find(|d| d.join(rel_path(m)).is_file()).cloned();
    let mut wanted: Vec<(String, bool)> = Vec::new();
    for (m, needed) in texts.iter().flat_map(|t| uses(t)) {
        match wanted.iter_mut().find(|(x, _)| *x == m) {
            Some((_, old)) => *old |= needed,
            None => wanted.push((m, needed)),
        }
    }
    wanted.retain(|(m, _)| !is_own(m) && find(m, &perl.core).is_none());

    // Ciò che manca si installa: prima il pacchetto col nome usuale, poi quello che la distro
    // dice contenere il file.
    let pm = crate::pkgmgr::current();
    let missing = |w: &[(String, bool)]| -> Vec<String> {
        w.iter().filter(|(m, _)| find(m, &perl.vendor).is_none()).map(|(m, _)| m.clone()).collect()
    };
    let first = missing(&wanted);
    if !first.is_empty() && pm == crate::pkgmgr::Pm::Apt {
        let mut pkgs: Vec<String> = Vec::new();
        for m in &first {
            if let Some(p) = pm.available(&package_names(m)).first() && !pkgs.contains(p) {
                pkgs.push(p.clone());
            }
        }
        let install = |pkgs: Vec<String>| {
            let pkgs = pm.missing(&pkgs);
            if !pkgs.is_empty() {
                ctx.line(format!("  Moduli Perl che il programma usa mentre gira: {}", pkgs.join(" ")));
                crate::install_missing(pkgs, "Installazione dei moduli Perl del programma", ctx);
            }
        };
        install(pkgs);
        let needed: Vec<(String, bool)> = wanted.iter().filter(|(_, n)| *n).cloned().collect();
        let paths: Vec<String> = missing(&needed)
            .iter()
            .flat_map(|m| {
                ["/usr/share/perl5".into(), format!("/usr/lib/{}-linux-gnu/perl5/{}", std::env::consts::ARCH, perl.version)]
                    .map(|d: String| format!("{d}/{}", rel_path(m).display()))
            })
            .collect();
        let mut more: Vec<String> = Vec::new();
        if !paths.is_empty() {
            more = crate::index::owners_of_files(&paths).into_values().collect();
            more.sort();
            more.dedup();
        }
        install(more);
    }
    // Le cartelle dei moduli compilati possono essere nate con l'installazione.
    let perl = system_perl().ok_or("perl non risponde")?;

    let dest = appdir.join(LIB);
    std::fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
    let bin = appdir.join("usr/bin").join(BUNDLED);
    if !bin.exists() {
        std::fs::copy(&perl.exe, &bin).map_err(|e| e.to_string())?;
    }
    for d in &perl.core {
        if !copy(d, &dest) {
            return Err(format!("copia di {} non riuscita", d.display()));
        }
    }
    let _ = std::fs::remove_dir_all(dest.join("CORE"));
    for r in crate::package::list_files(&dest) {
        if r.extension().is_some_and(|x| x == "pod" || x == "a" || x == "h") {
            let _ = std::fs::remove_file(dest.join(r));
        }
    }

    let mut done: BTreeSet<String> = BTreeSet::new();
    let mut copied: Vec<String> = Vec::new();
    let absent: Vec<String> = wanted
        .iter()
        .filter(|(m, n)| *n && find(m, &perl.vendor).is_none())
        .map(|(m, _)| m.clone())
        .collect();
    let mut queue: Vec<String> = wanted.into_iter().map(|(m, _)| m).collect();
    while let Some(m) = queue.pop() {
        if done.len() > 3000 || !done.insert(m.clone()) || is_own(&m) || dest.join(rel_path(&m)).exists() {
            continue;
        }
        let Some(dir) = find(&m, &perl.vendor) else { continue };
        let rel = rel_path(&m);
        if !copy(&dir.join(&rel), &dest.join(&rel)) {
            continue;
        }
        copied.push(m.clone());
        // Sottomoduli caricati per nome e parte compilata (auto/X/Y/Y.so).
        let stem = rel.with_extension("");
        for d in &perl.vendor {
            for extra in [stem.clone(), Path::new("auto").join(&stem)] {
                if d.join(&extra).is_dir() {
                    copy(&d.join(&extra), &dest.join(&extra));
                }
            }
        }
        let mut read = vec![dest.join(&rel)];
        read.extend(crate::package::list_files(&dest.join(&stem)).into_iter().filter(|r| is_module(r)).map(|r| dest.join(&stem).join(r)));
        for f in read {
            if let Ok(b) = std::fs::read(&f) {
                queue.extend(uses(&String::from_utf8_lossy(&b)).into_iter().map(|(m, _)| m));
            }
        }
    }
    // Gli script usano il Perl incluso (le opzioni in prima riga, es. «-T», impedirebbero di
    // trovare i moduli inclusi).
    for p in &scripts {
        if let Ok(b) = std::fs::read(p) {
            let end = b.iter().position(|c| *c == b'\n').unwrap_or(b.len());
            let mut new = b"#!/usr/bin/env perl".to_vec();
            new.extend_from_slice(&b[end..]);
            let _ = std::fs::write(p, new);
        }
    }
    let hook = format!(
        "# crogiolo: Perl incluso nell'AppImage, con i suoi moduli.\n\
         export PATH=\"$APPDIR/usr/bin:$PATH\"\n\
         export PERL5LIB=\"{}$APPDIR/{LIB}${{PERL5LIB:+:$PERL5LIB}}\"\ntrue\n",
        own_dirs(&own)
    );
    crate::package::write_hook(&appdir.join("apprun-hooks/compila-installa-perl.sh"), &hook).map_err(|e| e.to_string())?;
    copied.sort();
    ctx.line(format!(
        "  Programma Perl: includo l'interprete e {} moduli della distro{}{}",
        copied.len(),
        if copied.is_empty() { "" } else { ": " },
        copied.iter().take(12).cloned().collect::<Vec<_>>().join(", ")
    ));
    if !absent.is_empty() {
        ctx.line(format!("  ⚠ Moduli Perl usati dal programma e non trovati nella distro: {}", absent.join(", ")));
    }
    let mut so: Vec<PathBuf> = crate::package::list_files(&dest)
        .into_iter()
        .filter(|r| r.extension().is_some_and(|x| x == "so"))
        .filter_map(|r| dest.join(r).parent().map(Path::to_path_buf))
        .collect();
    so.sort();
    so.dedup();
    Ok(so)
}

/// Cartelle dell'AppDir da cui Perl carica i moduli del programma (quelle solite), con il «:»
/// in fondo.
fn own_dirs(own: &[String]) -> String {
    let mut v: Vec<String> = Vec::new();
    for f in own {
        for base in ["/perl5/", "/site_perl/", "/vendor_perl/"] {
            if let Some(i) = f.find(base) {
                let mut end = i + base.len() - 1;
                // site_perl/5.38.2/…
                let next = f[end + 1..].split('/').next().unwrap_or("");
                if next.starts_with(|c: char| c.is_ascii_digit()) {
                    end += next.len() + 1;
                }
                let d = format!("$APPDIR{}:", &f[..end]);
                if !v.contains(&d) {
                    v.push(d);
                }
            }
        }
    }
    v.concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moduli_di_un_sorgente() {
        let t = "#!/usr/bin/perl -T\nuse strict;\nuse 5.010;\nuse Net::DBus::Service;\nuse Wx qw(wxALL);\nuse base qw(Net::DBus::Object);\n=head1 X\n\nuse Finto;\n\n=cut\n  require Gtk3;\nuse parent 'A::B', 'C';\n__END__\nuse Dopo;\n";
        let v = uses(t);
        let names: Vec<&str> = v.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["strict", "Net::DBus::Service", "Wx", "base", "Net::DBus::Object", "Gtk3", "parent", "A::B", "C"]);
        assert!(!v.iter().find(|(n, _)| n == "Gtk3").unwrap().1);
    }

    #[test]
    fn pacchetti_e_cartelle() {
        assert_eq!(package_names("Net::DBus::Service"), ["libnet-dbus-service-perl", "libnet-dbus-perl", "libnet-perl"]);
        assert_eq!(own_dirs(&["/usr/share/perl5/A/B.pm".into(), "/usr/share/x/C.pm".into()]), "$APPDIR/usr/share/perl5:");
        assert_eq!(own_dirs(&["/usr/lib/site_perl/5.38.2/A.pm".into()]), "$APPDIR/usr/lib/site_perl/5.38.2:");
    }
}
