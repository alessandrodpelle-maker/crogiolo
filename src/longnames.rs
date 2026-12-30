//! Cartelle che accettano solo nomi di file corti. Le home cifrate con eCryptfs arrivano a 143
//! caratteri invece di 255: un file di prova con il nome lungo basta a fermare git, tar e unzip,
//! anche se alla compilazione non serve. Lì si saltano quei file, e lo si dice.

use std::path::{Path, PathBuf};

/// Funzioni di shell: `ci_lunghi` legge dei percorsi e tiene quelli con un nome troppo lungo;
/// `ci_versione <commit>` riempie la cartella di git corrente, sottomoduli compresi.
const SHELL: &str = r#"m=$CI_NOME_MAX
ci_lunghi() { LC_ALL=C awk -F/ -v m="$m" '{ for (i = 1; i <= NF; i++) if (length($i) > m) { print; next } }'; }
ci_avviso() { echo "  ⚠ Questa cartella accetta nomi di al massimo $m caratteri (di solito perché è cifrata). File saltati: $(printf '%s\n' "$1" | wc -l). Di solito sono prove del progetto e non servono per compilare:"
printf '%s\n' "$1" | head -n 3 | sed 's/^/     /'; }
ci_versione() {
l=$(git ls-tree -r --name-only -z "$1" | tr '\0' '\n' | ci_lunghi)
if [ -n "$l" ]; then
git config core.sparseCheckout true
i=$(git rev-parse --git-dir)/info; mkdir -p "$i"
{ echo '/*'; printf '%s\n' "$l" | sed 's/[][*?\\]/?/g; s/^/!\//'; } > "$i/sparse-checkout"
ci_avviso "$l"
fi
git checkout -q "$1" || return 1
[ -f .gitmodules ] || return 0
git submodule init -q || return 1
git config -f .gitmodules --get-regexp '\.path$' | while read -r k p; do
n=${k#submodule.}; n=${n%.path}
u=$(git config "submodule.$n.url"); s=$(git ls-tree HEAD "$p" | awk '$2 == "commit" { print $3 }')
[ -n "$u" ] && [ -n "$s" ] || continue
echo "  Sottomodulo $p"
( git init -q "$p" && cd "$p" && git remote add origin "$u" && git fetch -q --depth 1 origin "$s" </dev/null && ci_versione "$s" ) || exit 1
done
}
"#;

/// È uno degli script qui sotto? Nel log se ne scrive solo lo scopo: sono lunghi e sempre uguali.
pub fn is_script(a: &str) -> bool {
    a.starts_with("CI_NOME_MAX=")
}

/// Lunghezza massima di un nome di file nella cartella (o nella prima che c'è, salendo).
pub fn limit(dir: &Path) -> usize {
    let there = dir.ancestors().find(|d| d.is_dir()).unwrap_or(dir);
    crate::runner::capture("getconf", &["NAME_MAX", &there.display().to_string()])
        .and_then(|o| o.trim().parse().ok())
        .unwrap_or(255)
}

/// Il limite, se è più basso del solito.
pub fn short(dir: &Path) -> Option<usize> {
    Some(limit(dir)).filter(|n| *n < 255)
}

/// La cartella sta in una home cifrata con eCryptfs?
pub fn is_ecryptfs(dir: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    const MAGIC: i64 = 0xf15f;
    let there = dir.ancestors().find(|d| d.is_dir()).unwrap_or(dir);
    let Ok(c) = std::ffi::CString::new(there.as_os_str().as_bytes()) else { return false };
    let mut s = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: percorso terminato da zero e struttura riempita da statfs quando ritorna 0.
    #[allow(clippy::unnecessary_cast)]
    unsafe {
        libc::statfs(c.as_ptr(), s.as_mut_ptr()) == 0 && s.assume_init().f_type as i64 == MAGIC
    }
}

/// Un programma si è fermato perché un nome di file è troppo lungo?
pub fn is_error(l: &str) -> bool {
    l.contains("File name too long") || l.contains("ENAMETOOLONG") || l.contains("filename too long")
}

/// Opzioni di tar per saltare i nomi oltre il limite anche quando l'elenco non si può leggere
/// prima (archivio che arriva dalla rete). «?» qui non vale per «/»: conta il nome, non il
/// percorso. L'ultima opzione rimette il comportamento normale per gli --exclude che seguono.
pub fn tar_skip(max: usize) -> String {
    format!("--no-wildcards-match-slash --exclude='{}*' --wildcards-match-slash", "?".repeat(max + 1))
}

/// Script per copiare un progetto (`$1` in `$2`): come `tar | tar`, ma dove i nomi devono essere
/// corti salta quelli troppo lunghi e li elenca. `excludes`: opzioni --exclude già pronte.
pub fn copy_script(dest: &Path, excludes: &str) -> String {
    let (warn, skip) = match short(dest) {
        Some(max) => (
            format!("CI_NOME_MAX={max}\n{SHELL}l=$(cd \"$1\" && find . -name '{}*' -prune -print)\n[ -z \"$l\" ] || ci_avviso \"$l\"\n", "?".repeat(max + 1)),
            tar_skip(max),
        ),
        None => Default::default(),
    };
    format!("{warn}tar -C \"$1\" {skip} {excludes} -cf - . | tar -C \"$2\" -xf -")
}

/// Cartella di lavoro fuori dalla home cifrata, per ciò che lì dentro non si può compilare: solo
/// di chi usa l'app (0700) e su un disco che accetta i nomi lunghi. Toglie quelle rimaste da
/// un'app chiusa a metà lavoro.
pub fn outside() -> Option<PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    // SAFETY: getuid non fallisce e non tocca la memoria.
    let uid = unsafe { libc::getuid() };
    let base = PathBuf::from(format!("/var/tmp/compila-installa-{uid}"));
    let _ = std::fs::DirBuilder::new().mode(0o700).create(&base);
    // In /var/tmp scrivono tutti: la cartella deve essere davvero nostra.
    let m = std::fs::symlink_metadata(&base).ok()?;
    if !m.is_dir() || m.uid() != uid || m.mode() & 0o077 != 0 || short(&base).is_some() {
        return None;
    }
    for e in std::fs::read_dir(&base).ok()?.flatten() {
        let dead = e.file_name().to_string_lossy().parse::<u32>().is_ok_and(|p| !Path::new(&format!("/proc/{p}")).exists());
        if dead {
            let _ = crate::cleanup::remove_tree(&e.path());
        }
    }
    let d = base.join(std::process::id().to_string());
    let _ = crate::cleanup::remove_tree(&d);
    std::fs::create_dir(&d).ok()?;
    Some(d)
}

/// Le home cifrate con un programma FUSE (gocryptfs, CryFS, EncFS) le legge solo chi le ha aperte:
/// neppure root, che deve installare il pacchetto. In quel caso ne fa una copia fuori: ritorna il
/// file da dare a root e la cartella da togliere poi con [`remove_outside`].
pub fn for_root(file: &Path) -> (PathBuf, Option<PathBuf>) {
    let at = file.parent().unwrap_or(file).display().to_string();
    let info = crate::runner::capture("findmnt", &["-nro", "FSTYPE,OPTIONS", "-T", &at]).unwrap_or_default();
    if hidden_from_root(info.lines().last().unwrap_or(""))
        && let (Some(d), Some(name)) = (outside(), file.file_name())
    {
        let copy = d.join(name);
        if std::fs::copy(file, &copy).is_ok() {
            return (copy, Some(d));
        }
        remove_outside(&d);
    }
    (file.to_path_buf(), None)
}

/// Riga «tipo opzioni» di findmnt: un disco FUSE aperto senza permessi per gli altri utenti.
fn hidden_from_root(mount: &str) -> bool {
    let (kind, opts) = mount.trim().split_once(' ').unwrap_or((mount.trim(), ""));
    (kind == "fuse" || kind.starts_with("fuse.")) && !opts.split(',').any(|o| o == "allow_other" || o == "allow_root")
}

/// Toglie la cartella fatta da [`outside`].
pub fn remove_outside(d: &Path) {
    let _ = crate::cleanup::remove_tree(d);
    if let Some(base) = d.parent() {
        let _ = std::fs::remove_dir(base); // solo se è vuota
    }
}

fn script(max: usize, body: &str, args: &[&str]) -> Vec<String> {
    let mut v = vec!["-c".to_string(), format!("CI_NOME_MAX={max}\n{SHELL}{body}"), "sh".into()];
    v.extend(args.iter().map(|a| a.to_string()));
    v
}

/// Argomenti di `sh` per scaricare un repository, come «git clone --depth 1 --recurse-submodules».
pub fn clone(max: usize, url: &str, tag: Option<&str>, dest: &Path) -> Vec<String> {
    script(
        max,
        "git clone --progress --depth 1 --no-checkout ${3:+--branch \"$3\"} \"$1\" \"$2\" && cd \"$2\" && ci_versione \"$(git rev-parse HEAD)\"",
        &[url, &dest.display().to_string(), tag.unwrap_or("")],
    )
}

/// Come [`clone`], ma alla versione che il ramo aveva alla data («@secondi»).
pub fn clone_at(max: usize, url: &str, branch: &str, date: &str, dest: &Path) -> Vec<String> {
    script(
        max,
        "git clone --progress --filter=blob:none --no-checkout ${4:+--branch \"$4\"} \"$1\" \"$2\" && cd \"$2\" && \
         c=$(git rev-list -1 --before=\"$3\" HEAD) && ci_versione \"${c:-$(git rev-parse HEAD)}\"",
        &[url, &dest.display().to_string(), date, branch],
    )
}

/// Argomenti di `sh` per estrarre un archivio.
pub fn extract(max: usize, zip: bool, file: &str, dest: &str) -> Vec<String> {
    let body = if zip {
        "l=$(unzip -Z1 \"$1\" | ci_lunghi)\n[ -z \"$l\" ] || ci_avviso \"$l\"\nf=$1; d=$2; set --\n\
         while IFS= read -r x; do [ -z \"$x\" ] || set -- \"$@\" \"$(printf '%s' \"$x\" | sed 's/[][*?\\\\]/?/g')\"; done <<FINE\n$l\nFINE\n\
         if [ $# -gt 0 ]; then unzip -q \"$f\" -x \"$@\" -d \"$d\"; else unzip -q \"$f\" -d \"$d\"; fi"
    } else {
        "e=$(mktemp) || exit 1\ntar --quoting-style=literal -tf \"$1\" | ci_lunghi > \"$e\"\n[ ! -s \"$e\" ] || ci_avviso \"$(cat \"$e\")\"\n\
         tar --anchored --no-wildcards -X \"$e\" -xf \"$1\" -C \"$2\"; r=$?; rm -f \"$e\"; exit $r"
    };
    script(max, body, &[file, dest])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn sh(args: Vec<String>) -> String {
        let o = Command::new("sh").args(args).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).to_string()
    }

    #[test]
    fn copia_e_archivio_dalla_rete() {
        let d = std::env::temp_dir().join(format!("ci-copia-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let (from, to, plain) = (d.join("da"), d.join("a"), d.join("normale"));
        // Tanti nomi corti fanno un percorso lungo, che va tenuto.
        let deep = ["d".repeat(60), "e".repeat(60), "f".repeat(60)].join("/");
        for p in [from.join(&deep), from.join("prove"), from.join("_build-ci"), to.clone(), plain.clone()] {
            std::fs::create_dir_all(p).unwrap();
        }
        let long = "l".repeat(144);
        for f in [format!("{deep}/x.c"), format!("prove/{long}"), format!("prove/{}", "k".repeat(143)), "_build-ci/o".into()] {
            std::fs::write(from.join(f), "x").unwrap();
        }
        let run = |script: String, dest: &Path| sh(vec!["-c".into(), script, "sh".into(), from.display().to_string(), dest.display().to_string()]);
        // Cartella normale: si copia tutto, senza avvisi.
        assert_eq!(run(copy_script(&plain, "--exclude='_build-ci*'"), &plain), "");
        assert!(plain.join("prove").join(&long).exists() && !plain.join("_build-ci").exists());
        run(format!("tar -C \"$1\" -c . | tar -x {} -C \"$2\"", tar_skip(143)), &to);
        assert!(to.join(&deep).join("x.c").exists() && to.join("prove").join("k".repeat(143)).exists());
        assert!(!to.join("prove").join(&long).exists());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn file_che_root_non_legge() {
        assert!(hidden_from_root("fuse.gocryptfs rw,nosuid,nodev,relatime,user_id=1000,group_id=1000"));
        assert!(!hidden_from_root("fuse.gocryptfs rw,user_id=1000,allow_other"));
        assert!(!hidden_from_root("fuseblk rw,user_id=0") && !hidden_from_root("ecryptfs rw,nosuid") && !hidden_from_root(""));
        let f = std::env::temp_dir().join("x.deb");
        assert_eq!(for_root(&f), (f, None));
    }

    #[test]
    fn cartella_fuori_dalla_home() {
        use std::os::unix::fs::MetadataExt;
        let d = outside().unwrap();
        assert!(d.starts_with("/var/tmp"));
        assert_eq!(std::fs::metadata(d.parent().unwrap()).unwrap().mode() & 0o777, 0o700);
        remove_outside(&d);
        assert!(!d.exists());
    }

    /// In una home cifrata vera: `CI_CIFRATA=/home/x cargo test -- --ignored home_cifrata`
    #[test]
    #[ignore]
    fn home_cifrata() {
        let home = PathBuf::from(std::env::var("CI_CIFRATA").unwrap());
        assert!(is_ecryptfs(&home) && short(&home) == Some(143));
        let (from, to) = (outside().unwrap(), home.join("ci-prova-copia"));
        std::fs::create_dir_all(&to).unwrap();
        std::fs::write(from.join("n".repeat(150)), "x").unwrap();
        std::fs::write(from.join("a.c"), "x").unwrap();
        let t = sh(vec!["-c".into(), copy_script(&to, "--exclude='_build-ci*'"), "sh".into(), from.display().to_string(), to.display().to_string()]);
        assert!(t.contains("File saltati: 1") && to.join("a.c").exists(), "{t}");
        assert!(crate::cleanup::size_of(&to) >= 12288);
        remove_outside(&from);
        std::fs::remove_dir_all(&to).unwrap();
    }

    #[test]
    fn nomi_troppo_lunghi_saltati() {
        let d = std::env::temp_dir().join(format!("ci-nomi-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let long = format!("prova[1]{}", "x".repeat(150));
        let shown = crate::runner::Step::user("x", "sh", extract(143, true, "a.zip", "b"), None).display();
        assert_eq!(shown, "sh -c '(salta i nomi troppo lunghi)' sh a.zip b");
        for r in ["sotto", "sopra"] {
            std::fs::create_dir_all(d.join(r).join("prove")).unwrap();
            std::fs::write(d.join(r).join("a.c"), "x").unwrap();
            std::fs::write(d.join(r).join("prove").join(&long), "x").unwrap();
        }
        let git = |dir: &str, args: &[&str]| {
            let base = ["-c", "user.name=a", "-c", "user.email=a@b", "-c", "protocol.file.allow=always"];
            assert!(Command::new("git").current_dir(d.join(dir)).args(base).args(args).output().unwrap().status.success(), "{args:?}");
        };
        for r in ["sotto", "sopra"] {
            git(r, &["init", "-q"]);
        }
        git("sotto", &["add", "."]);
        git("sotto", &["commit", "-qm", "a"]);
        let sub = d.join("sotto").display().to_string();
        git("sopra", &["submodule", "add", "-q", &sub, "lib"]);
        git("sopra", &["add", "."]);
        git("sopra", &["commit", "-qm", "a"]);
        let check = |to: &Path, text: &str, sub: bool| {
            assert!(text.contains("al massimo 143"), "{text}");
            assert!(to.join("a.c").exists() && !to.join("prove").join(&long).exists());
            assert!(!sub || to.join("lib/a.c").exists() && !to.join("lib/prove").join(&long).exists());
        };
        let url = format!("file://{}", d.join("sopra").display());
        let to = d.join("copia");
        check(&to, &sh(clone(143, &url, None, &to)), true);
        let to = d.join("data");
        check(&to, &sh(clone_at(143, &url, "", "@9999999999", &to)), true);
        let run = |c: &str| assert!(Command::new("sh").current_dir(&d).args(["-c", c]).status().unwrap().success());
        run("tar -C sopra -cf a.tar a.c prove; cd sopra; if command -v zip >/dev/null; then zip -qr ../a.zip a.c prove; fi");
        for (name, zip) in [("a.tar", false), ("a.zip", true)] {
            if d.join(name).exists() {
                let to = d.join(format!("da-{name}"));
                std::fs::create_dir_all(&to).unwrap();
                check(&to, &sh(extract(143, zip, &d.join(name).display().to_string(), &to.display().to_string())), false);
            }
        }
        std::fs::remove_dir_all(&d).unwrap();
    }
}
