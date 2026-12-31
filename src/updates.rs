//! Aggiornamento delle app installate con Crogiolo.
//!
//! Per ogni app l'utente indica (o l'app ricorda da sola, se il sorgente era un link) da dove
//! arriva: pagina GitHub o GitLab, repository git, oppure link a un archivio. Il controllo
//! delle nuove versioni parte solo quando lo chiedi tu, o all'avvio se attivi l'opzione.
//! Niente telemetria: si contatta solo il sito del progetto (GitHub, GitLab, il server git o
//! quello dell'archivio), con curl o git, come faresti dal browser.

use std::path::PathBuf;

/// Da dove arriva un'app e quale versione è installata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Origin {
    pub source: String,
    pub version: String,
}

/// Una versione più recente trovata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Available {
    pub name: String,
    pub version: String,
    /// Cosa passare a «Prepara»: link all'archivio, oppure `repository#tag` per git.
    pub input: String,
}

fn config_path() -> PathBuf {
    crate::config::dir().join("aggiornamenti.toml")
}

fn load() -> toml::Table {
    crate::config::load_file(&config_path())
}

fn save(t: &toml::Table) {
    crate::config::save_file(&config_path(), t)
}

/// Controllare gli aggiornamenti all'avvio?
pub fn auto_check() -> bool {
    load()
        .get("controllo_automatico")
        .and_then(|v| v.as_bool())
        // Predefinito: sì. Si contatta solo il sito di ciascun progetto.
        .unwrap_or(true)
}

pub fn set_auto_check(on: bool) {
    let mut t = load();
    t.insert("controllo_automatico".into(), toml::Value::Boolean(on));
    save(&t);
}

fn apps(t: &toml::Table) -> toml::Table {
    t.get("app")
        .and_then(|v| v.as_table())
        .cloned()
        .unwrap_or_default()
}

pub fn origin(name: &str) -> Option<Origin> {
    let t = load();
    let a = apps(&t);
    let e = a.get(name)?.as_table()?;
    Some(Origin {
        source: e.get("sorgente")?.as_str()?.to_string(),
        version: e
            .get("versione")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
    })
}

/// Ricorda (o cambia) da dove arriva un'app. `source` vuoto la dimentica.
pub fn remember(name: &str, source: &str, version: &str) {
    let mut t = load();
    let mut a = apps(&t);
    let source = source.trim();
    if source.is_empty() {
        a.remove(name);
    } else {
        let mut e = toml::Table::new();
        e.insert("sorgente".into(), toml::Value::String(source.into()));
        e.insert("versione".into(), toml::Value::String(version.into()));
        a.insert(name.into(), toml::Value::Table(e));
    }
    t.insert("app".into(), toml::Value::Table(a));
    save(&t);
}

/// Link utile come origine per gli aggiornamenti? (Le cartelle locali no.)
pub fn is_remote(input: &str) -> bool {
    let s = input.trim();
    s.starts_with("https://")
        || s.starts_with("http://")
        || s.starts_with("git@")
        || s.starts_with("git://")
}

/// Da dove arriva un progetto in una cartella locale, per gli aggiornamenti:
/// 1. il repository git da cui è stato clonato;
/// 2. il link GitHub/GitLab nei metadati (metainfo/appdata, CMakeLists, meson.build);
/// 3. un link GitHub/GitLab nel README il cui nome contiene quello del progetto.
pub fn guess_origin(dir: &std::path::Path, name: &str) -> Option<String> {
    if dir.join(".git").exists()
        && let Some(url) = crate::runner::capture(
            "git",
            &[
                "-C",
                &dir.display().to_string(),
                "remote",
                "get-url",
                "origin",
            ],
        )
        && is_remote(url.trim())
    {
        return Some(url.trim().to_string());
    }
    let mut texts: Vec<String> = Vec::new();
    let mut readmes: Vec<String> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_lowercase();
            if n.starts_with("readme") {
                readmes.extend(std::fs::read_to_string(e.path()).ok());
            } else if n == "cmakelists.txt" || n == "meson.build" || n == "wscript" {
                texts.extend(std::fs::read_to_string(e.path()).ok());
            }
        }
    }
    for sub in ["", "data", "res", "share", "dist", "packaging"] {
        if let Ok(rd) = std::fs::read_dir(dir.join(sub)) {
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().to_lowercase();
                if n.ends_with(".metainfo.xml")
                    || n.ends_with(".appdata.xml")
                    || n.ends_with(".metainfo.xml.in")
                    || n.ends_with(".appdata.xml.in")
                {
                    texts.extend(std::fs::read_to_string(e.path()).ok());
                }
            }
        }
    }
    let want = name.to_lowercase();
    let pick = |t: &str, strict: bool| -> Option<String> {
        repo_links(t).into_iter().find(|u| {
            let repo = u.rsplit('/').next().unwrap_or("").to_lowercase();
            !strict || repo.contains(&want) || want.contains(&repo)
        })
    };
    texts
        .iter()
        .find_map(|t| pick(t, true).or_else(|| pick(t, false)))
        .or_else(|| readmes.iter().find_map(|t| pick(t, true)))
}

/// Link a repository GitHub/GitLab («https://github.com/proprietario/progetto») nel testo.
fn repo_links(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for host in ["https://github.com/", "https://gitlab.com/"] {
        for part in text.split(host).skip(1) {
            let path: String = part
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || "-_./".contains(*c))
                .collect();
            let segs: Vec<&str> = path.split('/').filter(|x| !x.is_empty()).collect();
            if segs.len() >= 2 {
                let repo = segs[1].trim_end_matches(".git").trim_end_matches('.');
                if !repo.is_empty() {
                    let u = format!("{host}{}/{repo}", segs[0]);
                    if !out.contains(&u) {
                        out.push(u);
                    }
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Versioni

/// Parti numeriche di una versione: «v1.10.2» → [1, 10, 2]; «xournalpp-1.2.3» → [1, 2, 3].
pub fn version_key(v: &str) -> Vec<u64> {
    let start = v.find(|c: char| c.is_ascii_digit()).unwrap_or(v.len());
    v[start..]
        .split(|c: char| !c.is_ascii_digit())
        .take_while(|p| !p.is_empty())
        .filter_map(|p| p.parse().ok())
        .collect()
}

/// Versione di prova (alpha, beta, rc, nightly…): non la proponiamo. Prima del numero conta solo
/// una parola intera: «marco-1.28» e «latest-2.0» sono versioni normali, «beta-2» no.
fn is_prerelease(v: &str) -> bool {
    const WORDS: [&str; 8] = ["alpha", "beta", "rc", "pre", "dev", "nightly", "snapshot", "test"];
    let l = v.to_lowercase();
    let (name, number) = l.split_at(l.find(|c: char| c.is_ascii_digit()).unwrap_or(l.len()));
    name.split(|c: char| !c.is_alphanumeric()).any(|w| WORDS.contains(&w)) || WORDS.iter().any(|k| number.contains(k))
}

pub fn newer(candidate: &str, installed: &str) -> bool {
    let (c, i) = (version_key(candidate), version_key(installed));
    // «26.12» e «26.12.0» sono la stessa versione.
    let end = |v: &[u64]| v.iter().rposition(|n| *n != 0).map_or(0, |i| i + 1);
    // La versione finale è più nuova di quella di prova con lo stesso numero («3.6.0~dev»).
    !c.is_empty() && (c[..end(&c)] > i[..end(&i)] || c[..end(&c)] == i[..end(&i)] && crate::gitversion::is_trial(installed) && !is_prerelease(candidate))
}

/// Versione del programma dentro quella del pacchetto: «1:26.12-1+debian13» → «26.12».
/// Senza, il «-1» conterebbe come una parte in più e «26.12.1» non risulterebbe più nuova.
pub fn program_version(package: &str) -> &str {
    let v = match package.split_once(':') {
        Some((epoch, rest)) if !epoch.is_empty() && epoch.chars().all(|c| c.is_ascii_digit()) => rest,
        _ => package,
    };
    v.rsplit_once('-').map_or(v, |(v, _)| v)
}

impl Available {
    /// Serve ancora, con il pacchetto installato adesso? Il controllo può essere di prima
    /// dell'aggiornamento.
    pub fn needed(&self, package: &str) -> bool {
        newer(&self.version, program_version(package))
    }
}

/// Versione «pulita» per il pacchetto: «v1.2.3» → «1.2.3».
pub fn clean_version(tag: &str) -> String {
    let start = tag.find(|c: char| c.is_ascii_digit()).unwrap_or(0);
    let v = &tag[start..];
    // «INKSCAPE_1_4_2» → «1.4.2»
    if v.contains('.') {
        v.to_string()
    } else {
        v.replace('_', ".")
    }
}

/// Tag di un repository git (senza scaricarlo), il più recente in ordine di versione.
fn git_latest_tag(url: &str) -> Option<String> {
    let out = crate::runner::capture("git", &["ls-remote", "--tags", "--refs", url])?;
    best_tag(
        out.lines()
            .filter_map(|l| l.split('\t').nth(1))
            .filter_map(|r| r.strip_prefix("refs/tags/")),
    )
}

fn best_tag<'a>(tags: impl Iterator<Item = &'a str>) -> Option<String> {
    tags.filter(|t| !is_prerelease(t) && !version_key(t).is_empty())
        .max_by_key(|t| version_key(t))
        .map(str::to_string)
}

// ---------------------------------------------------------------------------------------------
// Siti

#[derive(Debug, PartialEq, Eq)]
enum Kind {
    GitHub { owner: String, repo: String },
    GitLab { host: String, path: String },
    Archive { url: String },
    Git { url: String },
}

fn classify(source: &str) -> Kind {
    let s = source.trim().trim_end_matches('/');
    let s = s.split('#').next().unwrap_or(s);
    let lower = s.to_lowercase();
    if let Some(rest) = lower.strip_prefix("https://github.com/") {
        let parts: Vec<&str> = rest.split('/').collect();
        if parts.len() >= 2 {
            let off = "https://github.com/".len();
            let orig: Vec<&str> = s[off..].split('/').collect();
            return Kind::GitHub {
                owner: orig[0].into(),
                repo: orig[1].trim_end_matches(".git").into(),
            };
        }
    }
    if let Some(rest) = s.strip_prefix("https://")
        && let Some((host, path)) = rest.split_once('/')
        && host.contains("gitlab")
    {
        let path = path
            .split("/-/")
            .next()
            .unwrap_or(path)
            .trim_end_matches(".git");
        return Kind::GitLab {
            host: host.into(),
            path: path.into(),
        };
    }
    if crate::source::archive_name(s) {
        return Kind::Archive { url: s.into() };
    }
    Kind::Git { url: s.into() }
}

fn http_get(url: &str) -> Option<String> {
    crate::runner::capture(
        "curl",
        &[
            "-fsSL",
            "--proto",
            "=https,http",
            "--max-time",
            "20",
            "-H",
            "Accept: application/json, text/html;q=0.9",
            url,
        ],
    )
}

/// Valori di una chiave in un JSON semplice («"tag_name": "v1.2"»), senza librerie in più.
fn json_strings(json: &str, key: &str) -> Vec<String> {
    let pat = format!("\"{key}\"");
    let mut out = Vec::new();
    let mut rest = json;
    while let Some(i) = rest.find(&pat) {
        rest = &rest[i + pat.len()..];
        let r = rest.trim_start();
        let Some(r) = r.strip_prefix(':') else {
            continue;
        };
        let r = r.trim_start();
        if let Some(r) = r.strip_prefix('"')
            && let Some(end) = r.find('"')
        {
            out.push(r[..end].to_string());
        }
    }
    out
}

fn url_encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Archivi della stessa app elencati nella pagina della cartella (per esempio
/// https://ftp.gnu.org/gnu/hello/): «nome-VERSIONE.estensione».
fn archive_versions(page: &str, stem: &str, ext: &str) -> Vec<String> {
    let mut out = Vec::new();
    let prefix = format!("{stem}-");
    let mut rest = page;
    while let Some(i) = rest.find(&prefix) {
        let after = &rest[i + prefix.len()..];
        rest = after;
        let Some(end) = after.find(ext) else { continue };
        let ver = &after[..end];
        if !ver.is_empty()
            && ver.len() < 30
            && ver
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
            && !out.iter().any(|x| x == ver)
        {
            out.push(ver.to_string());
        }
    }
    out
}

/// Ultima versione disponibile e cosa scaricare.
pub fn latest(name: &str, source: &str) -> Result<(String, String), String> {
    match classify(source) {
        Kind::GitHub { owner, repo } => {
            let api = format!("https://api.github.com/repos/{owner}/{repo}");
            let tag = http_get(&format!("{api}/releases/latest"))
                .and_then(|j| json_strings(&j, "tag_name").into_iter().next())
                .filter(|t| !is_prerelease(t))
                .or_else(|| {
                    http_get(&format!("{api}/tags?per_page=100"))
                        .and_then(|j| best_tag(json_strings(&j, "name").iter().map(String::as_str)))
                })
                // Senza API (limite di richieste raggiunto): i tag direttamente dal repository.
                .or_else(|| git_latest_tag(&format!("https://github.com/{owner}/{repo}.git")))
                .ok_or("GitHub non ha risposto o il progetto non ha versioni pubblicate")?;
            let url = format!("https://github.com/{owner}/{repo}/archive/refs/tags/{tag}.tar.gz");
            Ok((clean_version(&tag), url))
        }
        Kind::GitLab { host, path } => {
            let api = format!("https://{host}/api/v4/projects/{}", url_encode(&path));
            let tag = http_get(&format!("{api}/releases?per_page=20"))
                .and_then(|j| best_tag(json_strings(&j, "tag_name").iter().map(String::as_str)))
                .or_else(|| {
                    http_get(&format!("{api}/repository/tags?per_page=100"))
                        .and_then(|j| best_tag(json_strings(&j, "name").iter().map(String::as_str)))
                })
                .ok_or("GitLab non ha risposto o il progetto non ha versioni pubblicate")?;
            let proj = path.rsplit('/').next().unwrap_or(name);
            let url = format!("https://{host}/{path}/-/archive/{tag}/{proj}-{tag}.tar.gz");
            Ok((clean_version(&tag), url))
        }
        Kind::Git { url } => {
            let tag = git_latest_tag(&url)
                .ok_or("il repository non risponde o non ha tag di versione")?;
            Ok((clean_version(&tag), format!("{url}#{tag}")))
        }
        Kind::Archive { url } => {
            let (dir, file) = url.rsplit_once('/').ok_or("link non valido")?;
            let ext = crate::source::ARCHIVE_EXT
                .iter()
                .find(|e| file.to_lowercase().ends_with(*e))
                .ok_or("non è un archivio")?;
            let base = &file[..file.len() - ext.len()];
            // «hello-2.12.1» → nome «hello»
            let cut = base
                .char_indices()
                .find(|(i, c)| c.is_ascii_digit() && *i > 0 && base[..*i].ends_with('-'))
                .map(|(i, _)| i - 1)
                .ok_or("dal nome dell'archivio non capisco la versione")?;
            let stem = &base[..cut];
            let page =
                http_get(&format!("{dir}/")).ok_or("la pagina della cartella non risponde")?;
            let ver = best_tag(
                archive_versions(&page, stem, ext)
                    .iter()
                    .map(String::as_str),
            )
            .ok_or("nella cartella non trovo altre versioni")?;
            Ok((ver.clone(), format!("{dir}/{stem}-{ver}{ext}")))
        }
    }
}

/// Controlla tutte le app con un'origine. Ritorna gli aggiornamenti e le righe per il log.
pub fn check_all(installed: &[(String, String)]) -> (Vec<Available>, Vec<String>) {
    // Le app con un'origine registrata, nell'ordine dell'elenco.
    let jobs: Vec<(String, String, Origin)> = installed
        .iter()
        .filter_map(|(n, v)| origin(n).map(|o| (n.clone(), v.clone(), o)))
        .collect();
    // Fino a 4 siti interrogati insieme: con molte app il controllo dura molto meno.
    let results: Vec<Result<(String, String), String>> = std::thread::scope(|sc| {
        let mut out: Vec<Option<Result<(String, String), String>>> = vec![None; jobs.len()];
        for (chunk_out, chunk) in out.chunks_mut(4).zip(jobs.chunks(4)) {
            let handles: Vec<_> = chunk
                .iter()
                .map(|(name, _, o)| sc.spawn(move || latest(name, &o.source)))
                .collect();
            for (slot, h) in chunk_out.iter_mut().zip(handles) {
                *slot = Some(h.join().unwrap_or_else(|_| Err("errore interno".into())));
            }
        }
        out.into_iter()
            .map(|r| r.unwrap_or_else(|| Err(String::new())))
            .collect()
    });
    let mut found = Vec::new();
    let mut log = Vec::new();
    for ((name, pkg_version, _), res) in jobs.into_iter().zip(results) {
        // Conta il pacchetto installato, non la versione annotata con l'origine: quella resta
        // indietro se il programma si aggiorna in un altro modo.
        let current = program_version(&pkg_version).to_string();
        match res {
            Ok((v, input)) if newer(&v, &current) => {
                log.push(format!("  ⬆ {name}: {current} → {v}"));
                found.push(Available {
                    name,
                    version: v,
                    input,
                });
            }
            Ok((v, _)) => log.push(format!("  ✔ {name}: aggiornato ({v})")),
            Err(e) => log.push(format!("  ⚠ {name}: {e}")),
        }
    }
    (found, log)
}

#[cfg(test)]
mod tests_prerelease {
    #[test]
    fn il_nome_del_programma_non_conta() {
        for t in ["marco-1.28", "latest-2.0", "search-3.1", "v1.2.3", "alphabet-4.0"] {
            assert!(!super::is_prerelease(t), "{t}");
        }
        for t in ["v1.2-rc1", "1.0beta2", "beta-3.0", "2.0-alpha", "nightly-2026.12.1", "3.0.0-dev"] {
            assert!(super::is_prerelease(t), "{t}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(version_key("v1.10.2"), vec![1, 10, 2]);
        assert_eq!(version_key("xournalpp-1.2.3"), vec![1, 2, 3]);
        assert!(newer("1.10.0", "1.9.9"));
        assert!(!newer("1.2.3", "1.2.3"));
        assert!(newer("v3.5.4", "3.5.3"));
        assert!(!newer("26.12.0", "26.12") && !newer("26.12", "26.12.0") && newer("26.12.1", "26.12"));
        assert_eq!(clean_version("v1.2.3"), "1.2.3");
        assert_eq!(clean_version("INKSCAPE_1_4_2"), "1.4.2");
        assert_eq!(
            best_tag(["v1.2.0", "v1.10.0-rc1", "v1.9.0", "nightly"].into_iter()),
            Some("v1.9.0".into())
        );
    }

    #[test]
    fn avviso_solo_se_serve() {
        assert_eq!(program_version("26.12-1"), "26.12");
        assert_eq!(program_version("1:26.12-1+debian13"), "26.12");
        assert_eq!(program_version("26.12"), "26.12");
        let av = |v: &str| Available { name: "x".into(), version: v.into(), input: String::new() };
        assert!(av("26.12").needed("26.11-1"));
        assert!(!av("26.12").needed("26.12-1"));
        assert!(!av("26.12").needed("26.12-1.fc45"));
        // Il numero del pacchetto non nasconde una correzione vera.
        assert!(av("26.12.1").needed("26.12-1"));
    }

    #[test]
    fn sites() {
        assert_eq!(
            classify("https://github.com/xournalpp/xournalpp"),
            Kind::GitHub {
                owner: "xournalpp".into(),
                repo: "xournalpp".into()
            }
        );
        assert_eq!(
            classify("https://github.com/htop-dev/htop.git"),
            Kind::GitHub {
                owner: "htop-dev".into(),
                repo: "htop".into()
            }
        );
        assert_eq!(
            classify("https://gitlab.com/inkscape/inkscape/-/releases"),
            Kind::GitLab {
                host: "gitlab.com".into(),
                path: "inkscape/inkscape".into()
            }
        );
        assert!(matches!(
            classify("https://ftp.gnu.org/gnu/hello/hello-2.12.1.tar.gz"),
            Kind::Archive { .. }
        ));
        assert!(matches!(
            classify("https://git.sr.ht/~x/y"),
            Kind::Git { .. }
        ));
        // Un archivio di GitHub resta GitHub: le versioni si cercano dalle release.
        assert!(matches!(
            classify("https://github.com/htop-dev/htop/archive/refs/tags/3.5.3.tar.gz"),
            Kind::GitHub { .. }
        ));
    }

    #[test]
    fn parsing() {
        let j = r#"{"url":"x","tag_name": "v1.2.3","name":"Release"}"#;
        assert_eq!(json_strings(j, "tag_name"), vec!["v1.2.3"]);
        let page = r#"<a href="hello-2.10.tar.gz">hello-2.10.tar.gz</a> <a href="hello-2.12.1.tar.gz.sig">x</a>
                      <a href="hello-2.9.tar.gz">"#;
        let v = archive_versions(page, "hello", ".tar.gz");
        assert_eq!(
            best_tag(v.iter().map(String::as_str)),
            Some("2.12.1".into())
        );
        assert_eq!(url_encode("group/sub proj"), "group%2Fsub%20proj");
    }
}

#[cfg(test)]
mod real {
    /// Prova sui siti veri: `cargo test -- --ignored latest_real --nocapture`.
    #[test]
    #[ignore]
    fn latest_real() {
        for (n, s) in [
            ("htop", "https://github.com/htop-dev/htop"),
            ("inkscape", "https://gitlab.com/inkscape/inkscape"),
            ("hello", "https://ftp.gnu.org/gnu/hello/hello-2.10.tar.gz"),
            ("xournalpp", "https://github.com/xournalpp/xournalpp.git"),
        ] {
            eprintln!("{n}: {:?}", super::latest(n, s));
        }
    }

    #[test]
    fn origin_from_metadata() {
        let t = "<url type=\"homepage\">https://example.org</url>\n\
                 <url type=\"vcs-browser\">https://github.com/MX-Linux/mx-tools</url>\n\
                 see https://github.com/other/thing.git and https://gitlab.com/a/b/-/issues";
        assert_eq!(
            super::repo_links(t),
            vec![
                "https://github.com/MX-Linux/mx-tools",
                "https://github.com/other/thing",
                "https://gitlab.com/a/b"
            ]
        );
        let d = std::env::temp_dir().join(format!("ci-origin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            d.join("README.md"),
            "Badge https://github.com/badges/shields\nCode: https://github.com/htop-dev/htop\n",
        )
        .unwrap();
        assert_eq!(
            super::guess_origin(&d, "htop").as_deref(),
            Some("https://github.com/htop-dev/htop")
        );
        assert_eq!(super::guess_origin(&d, "altro"), None);
        let _ = std::fs::remove_dir_all(&d);
    }
}
