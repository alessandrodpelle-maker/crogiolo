//! Lettura di README, INSTALL e BUILDING: l'app ricava da sola i pacchetti che il progetto
//! chiede di installare (righe come `sudo apt install …`, `dnf install …`, `pacman -S …`,
//! `zypper in …`) e li traduce per la distro in uso.
//!
//! Per sicurezza NON esegue i comandi scritti nel README: ne prende solo i nomi dei pacchetti,
//! che poi passano dal normale gestore dei pacchetti (con la password e il log visibile).

use std::path::Path;

use crate::pkgmgr::Pm;

const DOC_NAMES: &[&str] = &[
    "readme",
    "readme.md",
    "readme.txt",
    "readme.rst",
    "install",
    "install.md",
    "install.txt",
    "building",
    "building.md",
    "build.md",
    "compiling",
    "compiling.md",
    "hacking.md",
];

/// Documenti di compilazione nella cartella principale e in doc/ o docs/.
fn doc_files(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for d in [dir.to_path_buf(), dir.join("doc"), dir.join("docs")] {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        let mut v: Vec<_> = rd
            .flatten()
            .filter(|e| {
                let n = e.file_name().to_string_lossy().to_lowercase();
                DOC_NAMES.contains(&n.as_str()) && e.path().is_file()
            })
            .map(|e| e.path())
            .collect();
        v.sort();
        out.extend(v);
    }
    out
}

/// Gestore e pacchetti di una riga di installazione, se la riga lo è.
pub fn parse_install_line(line: &str) -> Option<(Pm, Vec<String>)> {
    // Togli prompt e backtick; prova ogni comando della riga («update && install …»).
    let line = line.trim().trim_start_matches(['$', '#', '>', '`', ' ']);
    line.split("&&")
        .chain(line.split(';'))
        .find_map(|part| parse_command(part.trim().trim_end_matches(['`', '\\']).trim()))
}

fn parse_command(l: &str) -> Option<(Pm, Vec<String>)> {
    let words: Vec<&str> = l.split_whitespace().filter(|w| *w != "sudo").collect();
    let (pm, rest): (Pm, &[&str]) = match words.as_slice() {
        ["apt" | "apt-get" | "aptitude", "install", rest @ ..] => (Pm::Apt, rest),
        ["dnf" | "yum", "install", rest @ ..] => (Pm::Dnf, rest),
        ["zypper", "in" | "install", rest @ ..] => (Pm::Zypper, rest),
        ["pacman", flags, rest @ ..] if flags.starts_with("-S") && !flags.contains('s') => {
            (Pm::Pacman, rest)
        }
        _ => return None,
    };
    let pkgs: Vec<String> = rest
        .iter()
        .take_while(|w| !w.starts_with(['|', ';', '#', '<', '>']))
        .filter(|w| !w.starts_with('-'))
        .map(|w| w.trim_matches(|c: char| "`'\",".contains(c)).to_string())
        .filter(|w| {
            !w.is_empty()
                && w.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "+-._:()@".contains(c))
        })
        .collect();
    (!pkgs.is_empty()).then_some((pm, pkgs))
}

/// Strumenti di compilazione che si possono prendere da un README anche senza «-dev».
const BUILD_TOOLS: &[&str] = &[
    "build-essential",
    "base-devel",
    "gcc",
    "g++",
    "gcc-c++",
    "clang",
    "make",
    "cmake",
    "extra-cmake-modules",
    "meson",
    "ninja",
    "ninja-build",
    "pkg-config",
    "pkgconf",
    "pkgconf-pkg-config",
    "autoconf",
    "automake",
    "libtool",
    "autoconf-archive",
    "gettext",
    "intltool",
    "git",
    "help2man",
    "gperf",
    "bison",
    "flex",
    "nasm",
    "yasm",
    "python3",
    "python3-pip",
    "python3-setuptools",
    "python3-venv",
    "doxygen",
    "gtk-doc-tools",
    "itstool",
    "desktop-file-utils",
    "appstream",
    "libglib2.0-bin",
    "glib2-devel",
    "cargo",
    "rustc",
    "golang",
    "go",
    "qt6-tools-dev-tools",
    "qttools5-dev-tools",
];

/// Il pacchetto è una dipendenza di compilazione (e non il programma già pronto)?
/// `build_section`: la riga sta sotto un titolo che parla di compilazione o dipendenze.
fn is_build_dep(pkg: &str, project: &str, build_section: bool) -> bool {
    let p = pkg.to_lowercase();
    let project = project.to_lowercase();
    // Mai il programma stesso dalla distro: è proprio ciò che vogliamo compilare.
    if !project.is_empty()
        && (p == project
            || p.strip_prefix(&project)
                .is_some_and(|r| r.is_empty() || r.starts_with(['-', '.']) && !is_dev_name(&p)))
    {
        return false;
    }
    is_dev_name(&p) || BUILD_TOOLS.contains(&p.as_str()) || build_section
}

fn is_dev_name(p: &str) -> bool {
    p.ends_with("-dev")
        || p.ends_with("-devel")
        || p.ends_with("-headers")
        || p.contains("-dev:")
        || p.starts_with("pkgconfig(")
        || p.starts_with("cmake(")
        || p.starts_with("devel(")
}

/// Titolo di sezione che parla di compilazione o di dipendenze?
fn is_build_heading(h: &str) -> bool {
    let h = h.to_lowercase();
    [
        "build",
        "compil",
        "depend",
        "develop",
        "requirement",
        "prerequisit",
        "from source",
        "sorgent",
    ]
    .iter()
    .any(|k| h.contains(k))
}

/// Pacchetti consigliati dai documenti del progetto, già tradotti per `pm`.
/// Ritorna anche le righe da cui li ha ricavati (da mostrare nel log).
pub fn suggested_packages(dir: &Path, pm: Pm) -> (Vec<String>, Vec<String>) {
    let project = crate::detect::guess_name_version(dir, crate::detect::detect(dir)).0;
    let mut same: Vec<String> = Vec::new();
    let mut other: Vec<(Pm, String)> = Vec::new();
    let mut sources: Vec<String> = Vec::new();
    for f in doc_files(dir) {
        let Ok(text) = std::fs::read_to_string(&f) else {
            continue;
        };
        let fname = f
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        // Righe spezzate con «\» nei blocchi di codice: le uniamo.
        let joined = text.replace("\\\n", " ");
        let lines: Vec<&str> = joined.lines().collect();
        let mut in_code = false;
        let mut build_section = false;
        for (i, line) in lines.iter().enumerate() {
            let t = line.trim();
            if t.starts_with("```") || t.starts_with("~~~") {
                in_code = !in_code;
                continue;
            }
            // Titoli Markdown («## Building») o sottolineati («Building\n====»).
            let underlined = lines
                .get(i + 1)
                .is_some_and(|n| n.len() >= 3 && n.trim().chars().all(|c| c == '=' || c == '-'));
            if !in_code && (t.starts_with('#') || (underlined && !t.is_empty())) {
                build_section = is_build_heading(t);
                continue;
            }
            if let Some((from, pkgs)) = parse_install_line(line) {
                let pkgs: Vec<String> = pkgs
                    .into_iter()
                    .filter(|p| is_build_dep(p, &project, build_section))
                    .collect();
                if pkgs.is_empty() {
                    continue; // per esempio «sudo apt install xournalpp»: il programma pronto
                }
                sources.push(format!("{fname}: {}", line.trim()));
                for p in pkgs {
                    if from == pm {
                        if !same.contains(&p) {
                            same.push(p);
                        }
                    } else {
                        other.push((from, p));
                    }
                }
            }
        }
    }
    // Nomi per altre distro: tradotti con la tabella interna, se li conosce.
    let mut out = same;
    for (from, p) in other {
        if let Some(t) = crate::known::translate(&p, from, pm)
            && !out.iter().any(|x| x == t)
        {
            out.push(t.to_string());
        }
    }
    // Solo nomi che esistono davvero nei repository (verifica locale, una chiamata).
    let out = pm.available(&out);
    (out, sources)
}

/// Cartella con solo README, immagini e simili: niente da compilare. Ritorna i siti dei sorgenti
/// nominati nei README (anche nessuno), o None se dentro c'è codice.
pub fn without_code(dir: &Path) -> Option<Vec<String>> {
    // Solo tipi che di sicuro non sono sorgenti: al primo file diverso si considera un progetto.
    const DOCS: [&str; 26] = [
        "md", "markdown", "rst", "txt", "adoc", "org", "pdf", "html", "htm", "css", "png", "jpg", "jpeg", "gif", "svg", "webp", "ico",
        "bmp", "mp4", "webm", "mov", "yml", "yaml", "json", "odt", "license",
    ];
    const NAMES: [&str; 14] = [
        "README", "LICENSE", "LICENCE", "COPYING", "AUTHORS", "CONTRIBUTORS", "NEWS", "ChangeLog", "CHANGELOG", "CODEOWNERS", "THANKS", "FUNDING",
        "CONTRIBUTING", "TODO",
    ];
    // Descrivono come compilare: con questi un progetto c'è anche se il codice ha nomi insoliti.
    const BUILD: [&str; 4] = ["CMakeLists.txt", "package.json", "meson_options.txt", "requirements.txt"];
    let mut readmes = Vec::new();
    let mut todo = vec![(dir.to_path_buf(), 0)];
    let mut seen = 0;
    while let Some((d, depth)) = todo.pop() {
        for e in std::fs::read_dir(&d).ok()?.flatten() {
            seen += 1;
            if seen > 2000 {
                return None;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            // .git, .github e simili non sono sorgenti.
            if name.starts_with('.') {
                continue;
            }
            let path = e.path();
            if path.is_dir() {
                if depth >= 6 {
                    return None;
                }
                todo.push((path, depth + 1));
                continue;
            }
            let ext = path.extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default();
            if BUILD.contains(&name.as_str()) || !(NAMES.contains(&name.as_str()) || DOCS.contains(&ext.as_str())) {
                return None;
            }
            if name.to_lowercase().starts_with("readme") {
                readmes.push((depth, path));
            }
        }
    }
    if seen == 0 {
        return None;
    }
    readmes.sort();
    let text: String = readmes.iter().filter_map(|(_, p)| std::fs::read_to_string(p).ok()).collect::<Vec<_>>().join("\n");
    Some(source_links(&text))
}

/// Progetti su siti di codice nominati in un testo, prima quelli presentati come sorgenti.
fn source_links(text: &str) -> Vec<String> {
    const SITES: [&str; 8] =
        ["github.com", "gitlab.com", "codeberg.org", "bitbucket.org", "git.sr.ht", "invent.kde.org", "gitlab.gnome.org", "gitlab.freedesktop.org"];
    const NOT_PROJECTS: [&str; 9] = ["orgs", "sponsors", "users", "topics", "features", "apps", "marketplace", "about", "groups"];
    let mut found: Vec<(bool, String)> = Vec::new();
    for line in text.lines() {
        let low = line.to_lowercase();
        let about_code = ["source", "sorgent", "repository", "code is", "clone", "development", "mirror", "moved"].iter().any(|k| low.contains(k));
        for part in line.split("https://").skip(1) {
            let url = part.split(|c: char| c.is_whitespace() || "()[]<>\"'`,|".contains(c)).next().unwrap_or("");
            let mut it = url.trim_end_matches(['.', ';', ':']).split(['/', '?', '#']).filter(|x| !x.is_empty());
            let (Some(site), Some(owner), Some(name)) = (it.next(), it.next(), it.next()) else { continue };
            if !SITES.contains(&site) || NOT_PROJECTS.contains(&owner) || name == "-" {
                continue;
            }
            let link = format!("https://{site}/{owner}/{}", name.trim_end_matches(".git"));
            match found.iter_mut().find(|(_, l)| *l == link) {
                Some(f) => f.0 |= about_code,
                None => found.push((about_code, link)),
            }
        }
    }
    found.sort_by_key(|(code, _)| !code);
    found.into_iter().map(|(_, l)| l).take(3).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_lines() {
        assert_eq!(
            parse_install_line("$ sudo apt install -y libgtk-3-dev cmake \\"),
            Some((Pm::Apt, vec!["libgtk-3-dev".into(), "cmake".into()]))
        );
        assert_eq!(
            parse_install_line("sudo dnf install gtk3-devel 'pkgconfig(libzip)'"),
            Some((
                Pm::Dnf,
                vec!["gtk3-devel".into(), "pkgconfig(libzip)".into()]
            ))
        );
        assert_eq!(
            parse_install_line("pacman -S --needed base-devel poppler-glib"),
            Some((Pm::Pacman, vec!["base-devel".into(), "poppler-glib".into()]))
        );
        assert_eq!(parse_install_line("pacman -Ss gtk"), None);
        assert_eq!(parse_install_line("Run cmake to configure"), None);
        assert_eq!(
            parse_install_line("sudo apt-get update && sudo apt-get install libzip-dev"),
            Some((Pm::Apt, vec!["libzip-dev".into()]))
        );
    }

    #[test]
    fn only_build_deps() {
        // Il programma pronto della distro non è una dipendenza.
        assert!(!is_build_dep("xournalpp", "xournalpp", false));
        assert!(!is_build_dep("xournalpp", "xournalpp", true));
        assert!(!is_build_dep("firefox", "xournalpp", false));
        assert!(is_build_dep("libgtk-3-dev", "xournalpp", false));
        assert!(is_build_dep("cmake", "xournalpp", false));
        assert!(is_build_dep("poppler-glib", "xournalpp", true)); // pacman, sezione Build
        assert!(is_build_dep("libxournalpp-dev", "xournalpp", false));

        let d = std::env::temp_dir().join(format!("ci-readme2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            d.join("README.md"),
            "# Installing\n```sh\n# Ubuntu\nsudo apt install xournalpp\n```\n\
             # Building\n```\nsudo apt install cmake libgtk-3-dev\n```\n",
        )
        .unwrap();
        let (_, src) = suggested_packages(&d, Pm::Apt);
        assert_eq!(src.len(), 1, "{src:?}");
        assert!(src[0].contains("libgtk-3-dev"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn readme_translation() {
        let d = std::env::temp_dir().join(format!("ci-readme-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            d.join("README.md"),
            "## Fedora\n```\nsudo dnf install poppler-glib-devel libzip-devel\n```\n",
        )
        .unwrap();
        let (_, src) = suggested_packages(&d, Pm::Pacman);
        assert_eq!(src.len(), 1);
        assert_eq!(
            crate::known::translate("poppler-glib-devel", Pm::Dnf, Pm::Apt),
            Some("libpoppler-glib-dev")
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn cartella_senza_codice() {
        let d = std::env::temp_dir().join(format!("ci-senza-codice-{}", std::process::id()));
        std::fs::create_dir_all(d.join("img")).unwrap();
        std::fs::write(d.join("img/logo.png"), "x").unwrap();
        let t = "[![CI](https://github.com/altro/badge/actions)](x)\nLa source code is on [GitLab](https://gitlab.com/inkscape/inkscape.git).\nhttps://github.com/sponsors/tizio/x\n";
        std::fs::write(d.join("README.md"), t).unwrap();
        assert_eq!(super::without_code(&d).unwrap(), ["https://gitlab.com/inkscape/inkscape", "https://github.com/altro/badge"]);
        std::fs::write(d.join("img/gioco.pas"), "x").unwrap();
        assert!(super::without_code(&d).is_none());
        std::fs::remove_dir_all(&d).unwrap();
    }
}
