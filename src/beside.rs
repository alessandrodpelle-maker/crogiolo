//! Programmi in Rust e in Go che cercano i loro file accanto all'eseguibile.
//!
//! «cargo» e «go» non installano niente oltre al programma: traduzioni, immagini e dati restano nei
//! sorgenti. Chi li legge a programma avviato (`current_exe()` in Rust, `os.Executable()` in Go) scrive
//! nel README di copiarli a mano accanto al programma, e senza si chiude subito. Qui si trovano leggendo
//! i sorgenti e le istruzioni, senza eseguire niente, e si mettono con il programma in /usr/lib/<nome>.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Cartelle che non contengono sorgenti del programma, o che non sono suoi dati.
const SKIP: &[&str] = &[
    "target", "vendor", "node_modules", "tests", "test", "testdata", "examples", "example", "benches", "bench", "third_party", "src", "docs", "doc", "debian",
    "flatpak", "snap", "screenshots", "cmd", "pkg", "internal",
];

/// Oltre questa misura non sono i dati di un programma, ma qualcos'altro finito nella cartella.
const MAX_SIZE: u64 = 400_000_000;

fn read_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let n = e.file_name().to_string_lossy().to_string();
        let Ok(t) = e.file_type() else { continue };
        if t.is_dir() {
            let code = ["src", "cmd", "pkg", "internal"].contains(&n.as_str());
            if depth > 0 && !n.starts_with(['.', '_']) && (code || !SKIP.contains(&n.as_str())) {
                read_files(&e.path(), depth - 1, out);
            }
        } else if (n.ends_with(".rs") && n != "build.rs") || (n.ends_with(".go") && !n.ends_with("_test.go")) {
            out.push(e.path());
        }
    }
}

/// Testi tra virgolette del sorgente, senza i commenti e senza quelli già inclusi nel programma
/// durante la compilazione (`include_str!`, `include_bytes!`…).
fn literals(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut before = String::new();
    let (mut inside, mut escaped) = (false, false);
    let mut cur = String::new();
    let code: String = text.lines().filter(|l| !l.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n");
    let mut chars = code.chars().peekable();
    while let Some(c) = chars.next() {
        if inside {
            if escaped {
                escaped = false;
                cur.push(c);
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                inside = false;
                let embedded = before.trim_end().strip_suffix('(').is_some_and(|b| b.trim_end().ends_with('!') && b.rsplit(|c: char| c.is_whitespace()).next().is_some_and(|w| w.contains("include")));
                let s = std::mem::take(&mut cur);
                if !embedded {
                    out.push(s);
                }
                before.clear();
            } else {
                cur.push(c);
            }
        } else if c == '\'' && chars.peek() == Some(&'"') {
            // '"' è un carattere, non l'inizio di un testo.
            chars.next();
        } else if c == '\\' {
            chars.next();
        } else if c == '"' {
            inside = true;
        } else {
            before.push(c);
        }
    }
    out
}

/// Il percorso nominato in un testo, se può essere un file del progetto.
fn relative(s: &str) -> Option<&str> {
    let s = s.trim_start_matches("./").trim_end_matches('/');
    let ok = s.len() >= 3 && s.len() < 200 && !s.starts_with(['/', '.', '-']) && !s.contains("..") && !s.contains("//") && s.chars().all(|c| c.is_alphanumeric() || "-_./@+".contains(c));
    ok.then_some(s)
}

/// Cartelle da cui il programma può contare i suoi percorsi: il progetto e la cartella del suo crate.
fn bases(dir: &Path, file: &Path) -> Vec<PathBuf> {
    let mut v = vec![dir.to_path_buf()];
    if let Some(c) = file.ancestors().skip(1).take_while(|a| a.starts_with(dir)).find(|a| a.join("Cargo.toml").is_file())
        && c != dir
    {
        v.push(c.to_path_buf());
    }
    v
}

/// Cosa va accanto al programma: nome → dove sta nei sorgenti. Con `all` valgono tutti i percorsi nominati
/// nei sorgenti, non solo quelli dei file che chiedono dov'è l'eseguibile.
fn wanted(dir: &Path, all: bool) -> BTreeMap<String, PathBuf> {
    let mut found: BTreeMap<String, PathBuf> = copies_in_readme(dir);
    let mut files = Vec::new();
    read_files(dir, 8, &mut files);
    for f in files {
        let Ok(text) = std::fs::read_to_string(&f) else { continue };
        if !all && !text.contains("current_exe(") && !text.contains("os.Executable(") {
            continue;
        }
        let bases = bases(dir, &f);
        for l in literals(&text) {
            let Some(l) = relative(&l) else { continue };
            let first = l.split('/').next().unwrap_or(l);
            if SKIP.contains(&first) || found.contains_key(first) {
                continue;
            }
            let Some(base) = bases.iter().find(|b| b.join(l).exists()) else { continue };
            let from = base.join(first);
            // Un file da solo serve di rado, e una configurazione d'esempio accanto al programma prende il
            // posto di quella dell'utente (Halloy): solo se senza non parte.
            let source = [".rs", ".go", ".md", ".lock", ".mod", ".sum", ".nix"].iter().any(|x| first.ends_with(x)) || first == "Cargo.toml" || first.starts_with("config") || first.starts_with("settings");
            // Una cartella con il suo Cargo.toml è codice.
            if from.is_dir() && !from.join("Cargo.toml").exists() || all && from.is_file() && first.contains('.') && !source {
                found.insert(first.to_string(), from);
            }
        }
    }
    found
}

/// «cp -a data gui/interfaces locales target/release»: le istruzioni del progetto stesso.
fn copies_in_readme(dir: &Path) -> BTreeMap<String, PathBuf> {
    let mut found = BTreeMap::new();
    let Ok(rd) = std::fs::read_dir(dir) else { return found };
    for e in rd.flatten() {
        let n = e.file_name().to_string_lossy().to_lowercase();
        if !(n.starts_with("readme") || n.starts_with("install") || n.starts_with("building") || n == "makefile" || n == "justfile") {
            continue;
        }
        for l in std::fs::read_to_string(e.path()).unwrap_or_default().lines() {
            let words: Vec<&str> = l.trim().trim_start_matches(['$', '`', '@', '>']).trim_end_matches('`').split_whitespace().collect();
            let [cmd, args @ .., to] = words.as_slice() else { continue };
            if *cmd != "cp" || !["target/release", "target/debug"].contains(&to.trim_start_matches("./").trim_end_matches(['/', '.'])) {
                continue;
            }
            for a in args.iter().filter_map(|a| relative(a)) {
                let from = dir.join(a);
                if let Some(n) = from.file_name().map(|n| n.to_string_lossy().to_string())
                    && !a.starts_with("target")
                    && from.exists()
                {
                    found.insert(n, from);
                }
            }
        }
    }
    found
}

/// Comandi che in un PC ci sono sempre, o che devono essere quelli del PC: preso da un'altra distro un
/// gestore di pacchetti o il comando che cambia utente non funziona.
const SYSTEM_COMMANDS: &[&str] = &[
    "sh", "bash", "env", "kill", "killall", "pkill", "sudo", "su", "pkexec", "doas", "open", "xdg-open", "git", "cargo", "rustc", "rustup", "go", "gcc", "cc", "make",
    "apt", "apt-get", "dpkg", "dnf", "rpm", "zypper", "pacman", "flatpak", "flatpak-spawn", "snap", "snapctl", "systemctl", "docker", "podman", "ssh", "tmux", "screen", "zellij", "man", "less", "vi", "vim", "nvim", "nano", "Xvfb", "xvfb-run",
     "taskkill", "cmd",
    "powershell", "explorer", "osascript", "firefox", "chromium",
];

/// Comandi esterni che un programma in Rust o in Go avvia per nome (`Command::new("ffmpeg")`,
/// `exec.Command("xwininfo", …)`): la compilazione non li vede, e senza il programma si apre a metà.
pub fn called_commands(dir: &Path) -> Vec<String> {
    let mut files = Vec::new();
    read_files(dir, 8, &mut files);
    let mut out = std::collections::BTreeSet::new();
    for f in files {
        // I file per altri sistemi: «ffmpeg_windows.rs», «open_darwin.go».
        let n = f.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
        if ["windows", "win32", "macos", "darwin"].iter().any(|x| n.contains(x)) || n == "tests" || n.ends_with("_test") || n.ends_with("_tests") {
            continue;
        }
        let text: String = std::fs::read_to_string(&f).unwrap_or_default().lines().filter(|l| !l.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n");
        // In fondo ai sorgenti Rust stanno le prove.
        let text = text.split("#[cfg(test)]\nmod ").next().unwrap_or("");
        for call in ["Command::new(\"", "exec.Command(\""] {
            for r in text.split(call).skip(1) {
                let c = r.split('"').next().unwrap_or("");
                let plain = c.len() > 1 && c.len() < 40 && c.chars().all(|c| c.is_ascii_alphanumeric() || "-_.+".contains(c)) && !c.ends_with(".exe");
                if plain && !SYSTEM_COMMANDS.contains(&c) {
                    out.insert(c.to_string());
                }
            }
        }
    }
    out.into_iter().collect()
}

fn copy(from: &Path, to: &Path, size: &mut u64) -> std::io::Result<()> {
    let m = std::fs::metadata(from)?;
    if m.is_dir() {
        std::fs::create_dir_all(to)?;
        for e in std::fs::read_dir(from)?.flatten() {
            // Un link può uscire dal progetto o tornare su se stesso.
            if e.file_name() != ".git" && !e.file_type()?.is_symlink() {
                copy(&e.path(), &to.join(e.file_name()), size)?;
            }
        }
        return Ok(());
    }
    *size += m.len();
    if *size > MAX_SIZE {
        return Err(std::io::Error::other("troppi dati"));
    }
    std::fs::copy(from, to).map(|_| ())
}

/// Mette i file accanto ai programmi di `usr`/bin, spostandoli in `usr`/lib/<name> con uno script al loro
/// posto: file e cartelle in /usr/bin non sono ammessi in un .deb. Ritorna i nomi aggiunti ora.
pub fn place(dir: &Path, usr: &Path, name: &str, all: bool) -> Vec<String> {
    use std::os::unix::fs::PermissionsExt;
    let name: String = name.chars().filter(|c| c.is_ascii_alphanumeric() || "-_.+".contains(*c)).collect();
    if name.trim_matches('.').is_empty() {
        return vec![];
    }
    let home = usr.join("lib").join(&name);
    let mut size = 0;
    let mut added = Vec::new();
    for (n, from) in wanted(dir, all) {
        let to = home.join(&n);
        if to.exists() {
            continue;
        }
        if std::fs::create_dir_all(&home).is_ok() && copy(&from, &to, &mut size).is_ok() {
            added.push(n);
        } else {
            let _ = std::fs::remove_dir_all(&to);
        }
    }
    if added.is_empty() {
        let _ = std::fs::remove_dir(&home);
        return added;
    }
    let bin = usr.join("bin");
    for e in std::fs::read_dir(&bin).into_iter().flatten().flatten() {
        let p = e.path();
        let prog = home.join(e.file_name());
        let n = e.file_name().to_string_lossy().to_string();
        if !prog.is_file() && (prog.exists() || !crate::package::is_elf(&p) || std::fs::rename(&p, &prog).is_err()) {
            continue;
        }
        // Chi nomina i suoi file senza dire da dove li conta dalla cartella corrente. Con un file da
        // aprire come argomento quella dell'utente non si tocca.
        let cd = if all { "[ $# = 0 ] && cd \"$d\"\n" } else { "" };
        let script = format!("#!/bin/sh\n# Il programma cerca i suoi file accanto a sé\nd=$(dirname \"$(readlink -f \"$0\")\")/../lib/{name}\n{cd}exec \"$d/{n}\" \"$@\"\n");
        let _ = std::fs::remove_file(&p);
        if std::fs::write(&p, script).is_ok() {
            let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755));
        }
    }
    added
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ci-accanto-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for (f, t) in files {
            let p = d.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, t).unwrap();
        }
        d
    }

    #[test]
    fn file_accanto_al_programma() {
        let d = project(
            "rust",
            &[
                ("Cargo.toml", "[workspace]"),
                ("gui/Cargo.toml", "[package]"),
                ("gui/src/a.rs", "// \"commento\"\nlet p = std::env::current_exe().unwrap().join(Path::new(\"locales\")); let i = \"icons/a.svg\"; if c == '\"' {} let s = include_str!(\"../ui/x.ui\"); let t = \"tests\";"),
                ("gui/src/b.rs", "File::open(\"assets/x.png\")"),
                ("locales/en.ftl", "a = b"),
                ("commento/x", ""),
                ("tests/x", ""),
                ("gui/icons/a.svg", "<svg/>"),
                ("assets/x.png", "x"),
                ("extra/y", "y"),
                ("README.md", "Build:\n```\ncargo build --release\ncp -a extra ../fuori target/release\n```\n"),
            ],
        );
        let names = |all| wanted(&d, all).into_keys().collect::<Vec<_>>();
        assert_eq!(names(false), ["extra", "icons", "locales"]);
        assert_eq!(names(true), ["assets", "extra", "icons", "locales"]);
        let usr = d.join("_pkg-ci/usr");
        std::fs::create_dir_all(usr.join("bin")).unwrap();
        std::fs::write(usr.join("bin/app"), b"\x7fELF...").unwrap();
        assert_eq!(place(&d, &usr, "app", false), ["extra", "icons", "locales"]);
        assert!(usr.join("lib/app/locales/en.ftl").is_file() && usr.join("lib/app/app").is_file());
        let s = std::fs::read_to_string(usr.join("bin/app")).unwrap();
        assert!(s.contains("/../lib/app\nexec \"$d/app\" \"$@\""), "{s}");
        // Se così non parte si aggiunge il resto e si parte da quella cartella; poi basta.
        assert_eq!(place(&d, &usr, "app", true), ["assets"]);
        assert!(std::fs::read_to_string(usr.join("bin/app")).unwrap().contains("&& cd"));
        assert!(place(&d, &usr, "app", true).is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Su sorgenti veri: `CI_DIRS=/cartella cargo test progetti_veri -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn progetti_veri() {
        for e in std::fs::read_dir(std::env::var("CI_DIRS").unwrap()).unwrap().flatten() {
            let d = e.path();
            let names = |all| wanted(&d, all).into_keys().collect::<Vec<_>>();
            println!("{:?}: accanto {:?}; se non parte {:?}; comandi {:?}", e.file_name(), names(false), names(true), called_commands(&d));
        }
    }

    #[test]
    fn comandi_chiamati() {
        let d = project(
            "comandi",
            &[
                ("src/a.rs", "// Command::new(\"no\")\nCommand::new(\"xwininfo\").arg(\"-root\"); Command::new(\"kill\"); std::process::Command::new(\"ffmpeg\"); Command::new(\"/bin/x\")\n#[cfg(test)]\nmod tests { Command::new(\"prova\") }"),
                ("src/b_windows.rs", "Command::new(\"tasklist\")"),
                ("cmd/m.go", "exec.Command(\"pactl\", \"info\")"),
            ],
        );
        assert_eq!(called_commands(&d), ["ffmpeg", "pactl", "xwininfo"]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn programma_senza_file_suoi() {
        let d = project("go", &[("go.mod", "module x"), ("main.go", "fmt.Println(\"data\")"), ("data/x", "x")]);
        assert!(wanted(&d, false).is_empty());
        std::fs::write(d.join("main.go"), "e, _ := os.Executable()\nfilepath.Join(filepath.Dir(e), \"data\")").unwrap();
        assert_eq!(wanted(&d, false).into_keys().collect::<Vec<_>>(), ["data"]);
        let _ = std::fs::remove_dir_all(&d);
    }
}
