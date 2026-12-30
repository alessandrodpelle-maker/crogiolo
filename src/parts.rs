//! Parti facoltative che il progetto tiene in un altro repository, senza sottomoduli git: il
//! Makefile le installa «se la cartella c'è» e uno script del progetto dice da dove prenderle.
//! Negli archivi mancano, e il programma parte con la grafica ridotta (le icone del menù di
//! RetroArch). Lo script si legge e basta: si scaricano solo le cartelle che il Makefile installa.
use std::path::{Path, PathBuf};

use crate::runner::{Ctx, Step, run_steps};

#[derive(Debug, PartialEq)]
pub struct Part {
    /// Cartella nel progetto («media/assets»).
    pub path: String,
    pub url: String,
    /// Sottocartelle che servono; vuoto = tutto.
    pub folders: Vec<String>,
}

fn plain(p: &str) -> bool {
    !p.is_empty() && !p.starts_with(['/', '-', '.']) && !p.split('/').any(|c| c == ".." || c.is_empty()) && p.chars().all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c))
}

fn words(t: &str) -> impl Iterator<Item = &str> {
    t.split(|c: char| c.is_whitespace() || "\"';()[]".contains(c)).filter(|w| !w.is_empty())
}

/// Cartelle che il Makefile installa solo se ci sono («test -d X», poi «cp -r X/…»), con le
/// sottocartelle nominate.
fn installed_if_present(makefile: &str) -> Vec<(String, Vec<String>)> {
    let all: Vec<&str> = words(makefile).collect();
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    for w in all.windows(2).filter(|w| w[0] == "-d" && plain(w[1])) {
        let path = w[1].trim_end_matches('/');
        if out.iter().any(|(p, _)| p == path) {
            continue;
        }
        let copied: Vec<&str> = makefile
            .lines()
            .filter(|l| words(l).any(|w| ["cp", "install", "$(INSTALL)", "$(INSTALL_DATA)", "$(CP)"].contains(&w.trim_start_matches('@'))))
            .flat_map(words)
            .filter_map(|w| w.strip_prefix(path))
            .filter(|r| r.is_empty() || r.starts_with('/'))
            .collect();
        if copied.is_empty() {
            continue;
        }
        let mut folders: Vec<String> = Vec::new();
        // Una copia di tutto, o con caratteri jolly: serve tutta la cartella.
        let whole = copied.iter().any(|r| r.trim_matches('/').is_empty() || r.contains(['*', '$', '?']) || *r == "/.");
        if !whole {
            for r in &copied {
                let first = r.trim_matches('/').split('/').next().unwrap_or("");
                let is_dir = r.ends_with('/') || r.trim_matches('/').contains('/');
                if is_dir && plain(first) && !folders.iter().any(|f| f == first) {
                    folders.push(first.to_string());
                }
            }
        }
        out.push((path.to_string(), folders));
    }
    out
}

/// «fetch_git "https://…/x.git" "media/assets"»: l'indirizzo che lo script abbina a una cartella.
fn source_in(script: &str, path: &str) -> Option<String> {
    script.lines().filter(|l| !l.trim_start().starts_with('#')).find_map(|l| {
        let w: Vec<&str> = words(l).collect();
        let at = w.iter().position(|x| x.trim_end_matches('/') == path)?;
        w[..at].iter().rfind(|u| u.starts_with("https://") && u.len() < 200 && u.chars().all(|c| c.is_ascii_alphanumeric() || "-_./:+~".contains(c)) && u.ends_with(".git")).map(|u| u.to_string())
    })
}

/// Parti che mancano e che si sa dove prendere.
pub fn missing(root: &Path) -> Vec<Part> {
    let wanted: Vec<(String, Vec<String>)> = ["Makefile", "GNUmakefile", "makefile", "Makefile.in", "Makefile.am"]
        .iter()
        .filter_map(|f| std::fs::read_to_string(root.join(f)).ok())
        .flat_map(|t| installed_if_present(&t))
        .filter(|(p, _)| std::fs::read_dir(root.join(p)).map_or(true, |mut d| d.next().is_none()))
        .collect();
    if wanted.is_empty() {
        return vec![];
    }
    let scripts: Vec<String> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "sh") && p.metadata().is_ok_and(|m| m.is_file() && m.len() < 200_000))
        .filter_map(|p| std::fs::read_to_string(p).ok())
        .collect();
    let mut out: Vec<Part> = Vec::new();
    for (path, folders) in wanted {
        if !out.iter().any(|p| p.path == path)
            && let Some(url) = scripts.iter().find_map(|s| source_in(s, &path))
        {
            out.push(Part { path, url, folders });
        }
    }
    out
}

/// Scarica le parti nella versione che avevano alla data del progetto. Falso se una non si scarica:
/// il programma si compila lo stesso.
pub fn add(root: &Path, list: &[Part], ctx: &Ctx) -> bool {
    const SCRIPT: &str = "u=$1 d=$2 t=$3; shift 3; rm -rf \"$d\"; mkdir -p \"$(dirname \"$d\")\" && \
        git clone --progress --filter=blob:none --no-checkout --shallow-since=\"@$((t - 31536000))\" \"$u\" \"$d\" || \
        { rm -rf \"$d\"; git clone --progress --depth 1 --filter=blob:none --no-checkout \"$u\" \"$d\"; } && cd \"$d\" && \
        { [ $# = 0 ] || git sparse-checkout set \"$@\"; } && \
        c=$(git rev-list -1 --before=\"@$((t + 86400))\" HEAD) && git checkout --progress \"${c:-HEAD}\" && \
        printf '⬇ %s\\n' \"$(du -sh .git | cut -f1)\"; r=$?; [ $r = 0 ] && rm -rf .git; exit $r";
    let date = ["Makefile", "GNUmakefile", "makefile", "Makefile.in", "Makefile.am"]
        .iter()
        .find_map(|f| std::fs::metadata(root.join(f)).ok()?.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    list.iter().fold(true, |ok, p| {
        let dest: PathBuf = root.join(&p.path);
        let mut args = vec!["-c".into(), SCRIPT.into(), "sh".into(), p.url.clone(), dest.display().to_string(), date.to_string()];
        args.extend(p.folders.iter().cloned());
        let done = run_steps(&[Step::user(&format!("Parte facoltativa del progetto: {}", p.path), "sh", args, None).env("GIT_TERMINAL_PROMPT", "0")], ctx);
        if !done {
            let _ = std::fs::remove_dir_all(&dest);
        }
        ok && done
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cartella_installata_solo_se_c_e() {
        let mk = "install:\n\t@if test -d media/assets && test $(HAVE); then \\\n\t\tcp -r media/assets/glui/ $(D)/assets; \\\n\t\tcp -r media/assets/xmb/ $(D)/assets; \\\n\t\tcp media/assets/COPYING $(D)/doc; \\\n\tfi\n\t[ -d build ] || mkdir build\n\tif [ -d temi ]; then cp -r temi/* $(D); fi\n";
        assert_eq!(installed_if_present(mk), [("media/assets".to_string(), vec!["glui".to_string(), "xmb".to_string()]), ("temi".to_string(), vec![])]);
        let sh = "# fetch \"https://example.org/no.git\" \"media/assets\"\nfetch_git \"https://github.com/x/assets.git\" \"media/assets\"\nfetch_git \"https://github.com/x/altro.git\" \"media/altro\"\n";
        assert_eq!(source_in(sh, "media/assets").as_deref(), Some("https://github.com/x/assets.git"));
        assert_eq!(source_in(sh, "media"), None);
        let dir = std::env::temp_dir().join(format!("ci-parti-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Makefile"), mk).unwrap();
        std::fs::write(dir.join("fetch.sh"), sh).unwrap();
        assert_eq!(missing(&dir).into_iter().map(|p| p.path).collect::<Vec<_>>(), ["media/assets"]);
        std::fs::create_dir_all(dir.join("media/assets/glui")).unwrap();
        assert!(missing(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
