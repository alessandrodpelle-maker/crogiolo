//! Una libreria della distro è più nuova del progetto e ha cambiato il suo modo di essere usata
//! (Inkscape 1.4.4 con Poppler 26): il compilatore si ferma nel codice del progetto, non manca
//! nessun pacchetto e aggiungere dipendenze non serve. Qui si riconosce il caso, si trova la
//! libreria e si applicano le correzioni che un'altra distribuzione usa per la stessa versione del
//! programma. Le correzioni si leggono, non si eseguono: toccano solo il codice, mai gli script.
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Errori di compilazione dovuti a un modo diverso di usare una libreria.
#[derive(Debug, Default, PartialEq)]
pub struct Mismatch {
    /// File del progetto con gli errori, senza «../» iniziali.
    pub files: Vec<String>,
    /// Intestazioni di /usr/include citate nelle note, dalla più citata.
    pub headers: Vec<String>,
    /// Il primo errore, per la spiegazione.
    pub example: String,
}

const SOURCE: &[&str] = &["c", "cc", "cpp", "cxx", "h", "hh", "hpp", "hxx", "C", "H"];

fn is_source(path: &str) -> bool {
    Path::new(path).extension().is_some_and(|e| SOURCE.iter().any(|s| e == *s))
}

/// Messaggi di GCC e Clang quando nomi, tipi o parametri non sono quelli che il codice si aspetta.
const CHANGED: &[&str] = &[
    "has no member named",
    "no member named",
    "is not a member of",
    "cannot convert",
    "no viable conversion",
    "no matching function for call",
    "no matching member function",
    "no declaration matches",
    "invalid conversion from",
    "invalid use of incomplete type",
    "too few arguments to",
    "too many arguments to",
    "too few arguments for",
    "too many arguments for",
    "marked 'override', but does not override",
    "marked ‘override’, but does not override",
    "conflicting return type specified for",
    "passing 'const ",
    "passing ‘const ",
    "incompatible pointer type",
    "incompatible type",
    "undeclared (first use in this function)",
    "was not declared in this scope",
    "discards qualifiers",
];

/// «/usr/include/poppler/GfxState.h:272:41: note: …»: l'intestazione di una libreria citata per
/// spiegare un errore. Quelle del compilatore e del sistema di base non dicono niente.
pub fn library_note(line: &str) -> Option<&str> {
    let t = line.trim_start_matches(['│', ' ']);
    let (at, _) = t.split_once(": note: ")?;
    let path = at.split(':').next()?;
    let base = ["/usr/include/c++/", "/usr/include/bits/", "/usr/include/sys/", "/usr/include/asm", "/usr/include/linux/"];
    (path.starts_with("/usr/include/") && !base.iter().any(|b| path.starts_with(b))).then_some(path)
}

/// Gli errori sono tutti di questo tipo? None se manca un'intestazione o se nessuna nota indica una
/// libreria: allora la causa è un'altra.
pub fn mismatch(output: &[String]) -> Option<Mismatch> {
    if output.iter().any(|l| l.contains("fatal error:") && l.contains("No such file or directory")) {
        return None;
    }
    let mut m = Mismatch::default();
    let (mut changed, mut other) = (0, 0);
    let mut headers: Vec<(String, usize)> = Vec::new();
    for l in output {
        if let Some(h) = library_note(l) {
            match headers.iter_mut().find(|(x, _)| x == h) {
                Some((_, n)) => *n += 1,
                None => headers.push((h.to_string(), 1)),
            }
            continue;
        }
        let t = l.trim_start_matches(['│', ' ']);
        let Some((at, msg)) = t.split_once(": error: ") else { continue };
        let file = at.split(':').next().unwrap_or("").trim_start_matches("../").trim_start_matches("./");
        if !is_source(file) || file.starts_with("/usr/") {
            continue;
        }
        if !CHANGED.iter().any(|c| msg.contains(c)) {
            other += 1;
            continue;
        }
        changed += 1;
        if m.example.is_empty() {
            m.example = t.to_string();
        }
        if !m.files.iter().any(|f| f == file) {
            m.files.push(file.to_string());
        }
    }
    headers.sort_by_key(|h| std::cmp::Reverse(h.1));
    m.headers = headers.into_iter().map(|(h, _)| h).collect();
    // Qualche errore a cascata è normale, purché non sia la maggioranza.
    (changed > 0 && changed >= other && !m.headers.is_empty()).then_some(m)
}

/// File toccati da una correzione, senza la prima cartella («a/», «b/»). None se ne tocca anche
/// uno che non è codice C o C++, o fuori dal progetto.
fn touched(patch: &str) -> Option<Vec<String>> {
    let mut v = Vec::new();
    for l in patch.lines() {
        // «diff --git» nomina anche i file che la correzione rinomina o crea vuoti.
        let paths: Vec<&str> = if let Some(p) = l.strip_prefix("+++ ").or_else(|| l.strip_prefix("--- ").filter(|p| p.contains('/'))) {
            vec![p.split('\t').next().unwrap_or(p).trim()]
        } else if let Some(r) = l.strip_prefix("diff --git ") {
            r.split(' ').collect()
        } else if l.starts_with("GIT binary patch") {
            return None;
        } else {
            continue;
        };
        for p in paths.into_iter().filter(|p| *p != "/dev/null") {
            let (_, rel) = p.split_once('/')?;
            if !is_source(rel) || rel.starts_with('/') || rel.split('/').any(|c| c == "..") {
                return None;
            }
            if !v.iter().any(|x| x == rel) {
                v.push(rel.to_string());
            }
        }
    }
    (!v.is_empty()).then_some(v)
}

/// Le correzioni da provare: solo codice, e nelle cartelle dove il compilatore si è fermato.
pub fn useful(patches: Vec<(String, String)>, m: &Mismatch) -> Vec<(String, String)> {
    let folder = |f: &str| Path::new(f).parent().unwrap_or(Path::new("")).to_path_buf();
    let folders: BTreeSet<PathBuf> = m.files.iter().map(|f| folder(f)).collect();
    // CMake passa al compilatore percorsi assoluti: basta che finiscano con la cartella corretta.
    let here = |f: &str| {
        let d = folder(f);
        folders.iter().any(|x| *x == d || (x.is_absolute() && !d.as_os_str().is_empty() && x.ends_with(&d)))
    };
    patches.into_iter().filter(|(_, text)| touched(text).is_some_and(|v| v.iter().any(|f| here(f)))).collect()
}

/// Un'intestazione che la libreria installata non ha più: (riga dell'errore, file del progetto).
/// Il pacchetto giusto c'è già, quindi installarlo di nuovo non serve (KiCad con nng 2).
pub fn gone_header(output: &[String], header: &str) -> Option<Mismatch> {
    let m = output.iter().find_map(|l| {
        let t = l.trim_start_matches(['│', ' ']);
        let (at, msg) = t.split_once(": fatal error: ")?;
        let file = at.split(':').next()?.trim_start_matches("../").trim_start_matches("./");
        (msg.strip_prefix(header)?.starts_with(": No such file") || msg.contains(&format!("'{header}' file not found")))
            .then(|| Mismatch { files: vec![file.to_string()], headers: vec![], example: t.to_string() })
    })?;
    is_source(&m.files[0]).then_some(m)
}

/// Correzioni applicate, per poterle togliere se non bastano.
#[derive(Default)]
pub struct Applied {
    files: Vec<PathBuf>,
}

fn patch(dir: &Path, file: &Path, extra: &[&str]) -> bool {
    Command::new("patch")
        .args(["-p1", "--batch", "--silent", "--no-backup-if-mismatch", "-r", "-"])
        .args(extra)
        .arg("-i")
        .arg(file)
        .current_dir(dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

impl Applied {
    /// Applica in ordine le correzioni che entrano senza conflitti. Ritorna i loro nomi.
    pub fn apply(&mut self, patches: &[(String, String)], dir: &Path, work: &Path) -> Vec<String> {
        let mut names = Vec::new();
        if std::fs::create_dir_all(work).is_err() {
            return names;
        }
        for (name, text) in patches {
            let f = work.join(name);
            if std::fs::write(&f, text).is_ok() && patch(dir, &f, &["--forward", "--dry-run"]) && patch(dir, &f, &["--forward"]) {
                self.files.push(f);
                names.push(name.clone());
            }
        }
        names
    }

    /// Rimette il codice com'era.
    pub fn undo(&mut self, dir: &Path) {
        while let Some(f) = self.files.pop() {
            patch(dir, &f, &["-R"]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(t: &str) -> Vec<String> {
        t.lines().map(String::from).collect()
    }

    #[test]
    fn libreria_piu_nuova_del_progetto() {
        let m = mismatch(&lines(
            "../src/extension/internal/pdfinput/pdf-parser.cpp:2300:31: error: invalid use of incomplete type 'class OCGs'\n\
             /usr/include/poppler/Catalog.h:66:7: note: forward declaration of 'class OCGs'\n\
             ../src/extension/internal/pdfinput/svg-builder.cpp:400:9: error: cannot convert 'GfxColor*' to 'const GfxColor&'\n\
             /usr/include/poppler/GfxState.h:272:41: note: initializing argument 1 of 'void GfxColorSpace::getRGB(const GfxColor&)'\n\
             /usr/include/poppler/GfxState.h:272:41: note: initializing argument 1 of 'void GfxColorSpace::getRGB(const GfxColor&)'\n\
             /usr/include/c++/16/bits/locale_conv.h:265:33: note: declared here",
        ))
        .unwrap();
        assert_eq!(m.headers, ["/usr/include/poppler/GfxState.h", "/usr/include/poppler/Catalog.h"]);
        assert_eq!(m.files, ["src/extension/internal/pdfinput/pdf-parser.cpp", "src/extension/internal/pdfinput/svg-builder.cpp"]);
        // Manca un'intestazione, oppure è un errore solo del progetto.
        assert!(mismatch(&lines("a.c:1:1: error: too few arguments to function 'f'\n/usr/include/x.h:1:1: note: declared here\nb.c:1:10: fatal error: y.h: No such file or directory")).is_none());
        assert!(mismatch(&lines("a.c:1:1: error: too few arguments to function 'f'\na.h:3:1: note: declared here")).is_none());
        assert!(mismatch(&lines("a.c:1:1: error: expected ';' before 'x'\n/usr/include/x.h:1:1: note: declared here")).is_none());
    }

    #[test]
    fn solo_correzioni_al_codice_che_non_compila() {
        let m = Mismatch { files: vec!["src/pdf/parser.cpp".into()], ..Default::default() };
        let p = |f: &str| format!("Descrizione\n---\ndiff --git a/{f} b/{f}\n--- a/{f}\n+++ b/{f}\n@@ -1 +1 @@\n-a\n+b\n");
        let list = vec![
            ("codice.patch".to_string(), p("src/pdf/font.cpp")),
            ("altrove.patch".to_string(), p("src/ui/window.cpp")),
            ("cmake.patch".to_string(), p("src/pdf/font.cpp") + &p("CMakeLists.txt")),
            ("fuori.patch".to_string(), p("src/pdf/../../../x.cpp")),
            ("vuota.patch".to_string(), String::new()),
        ];
        assert_eq!(useful(list, &m).into_iter().map(|(n, _)| n).collect::<Vec<_>>(), ["codice.patch"]);
    }

    #[test]
    fn intestazione_tolta_da_una_libreria_nuova() {
        let out: Vec<String> = ["   ", "/p/kicad/libs/kinng/src/kinng.cpp:23:10: fatal error: nng/protocol/reqrep0/rep.h: No such file or directory"].map(String::from).to_vec();
        let m = gone_header(&out, "nng/protocol/reqrep0/rep.h").unwrap();
        assert_eq!(m.files, ["/p/kicad/libs/kinng/src/kinng.cpp"]);
        assert!(gone_header(&out, "altro.h").is_none());
        let diff = |f: &str| format!("--- a/{f}\n+++ b/{f}\n@@ -1 +1 @@\n-a\n+b\n");
        let list = vec![("nng2.patch".to_string(), diff("libs/kinng/src/kinng.cpp")), ("altro.patch".to_string(), diff("common/a.cpp"))];
        assert_eq!(useful(list, &m).into_iter().map(|(n, _)| n).collect::<Vec<_>>(), ["nng2.patch"]);
    }

    #[test]
    fn si_applica_e_si_toglie() {
        let dir = std::env::temp_dir().join(format!("ci-api-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/a.c"), "uno\ndue\ntre\n").unwrap();
        let good = "--- a/src/a.c\n+++ b/src/a.c\n@@ -1,3 +1,3 @@\n uno\n-due\n+DUE\n tre\n";
        let bad = "--- a/src/a.c\n+++ b/src/a.c\n@@ -1,3 +1,3 @@\n sette\n-otto\n+OTTO\n nove\n";
        let mut a = Applied::default();
        let names = a.apply(&[("buona.patch".into(), good.into()), ("cattiva.patch".into(), bad.into())], &dir, &dir.join("lavoro"));
        assert_eq!(names, ["buona.patch"]);
        assert_eq!(std::fs::read_to_string(dir.join("src/a.c")).unwrap(), "uno\nDUE\ntre\n");
        a.undo(&dir);
        assert_eq!(std::fs::read_to_string(dir.join("src/a.c")).unwrap(), "uno\ndue\ntre\n");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
