//! Recupero del sorgente: cartella locale, archivio, link a un archivio o repository git.

use std::path::{Path, PathBuf};

use crate::runner::{Ctx, Step, run_steps};

pub const ARCHIVE_EXT: [&str; 10] = [
    ".tar.gz", ".tgz", ".tar.xz", ".txz", ".tar.bz2", ".tbz2", ".tar.zst", ".tzst", ".tar", ".zip",
];

pub fn cache_dir() -> PathBuf {
    crate::folders::Folder::Work.path()
}

/// Nel contenitore: «1» se la cartella del progetto è una copia fatta dall'app (il percorso è
/// quello del PC, che da dentro non si riconosce).
pub const OURS_ENV: &str = "COMPILA_INSTALLA_COPIA_NOSTRA";

/// La cartella è una copia dell'app (sorgenti scaricati o estratti) e non dell'utente?
pub fn is_ours(dir: &Path) -> bool {
    dir.starts_with(cache_dir().join("sorgenti"))
        || (crate::container::inside() && std::env::var(OURS_ENV).as_deref() == Ok("1"))
}

/// Componenti QML che un file .qml incluso nel programma usa e che stanno nella stessa cartella,
/// ma che l'elenco delle risorse (.qrc) ha dimenticato: il programma compila e poi si ferma con
/// «Foo is not a type». Si aggiungono all'elenco. Ritorna i loro nomi.
pub fn complete_qml_resources(dir: &Path) -> Vec<String> {
    let mut added = Vec::new();
    for rel in crate::package::list_files(dir) {
        if rel.extension().is_none_or(|e| e != "qrc") || rel.starts_with("_pkg-ci") || rel.starts_with(crate::detect::BUILD_DIR) {
            continue;
        }
        let file = dir.join(&rel);
        let Ok(mut text) = std::fs::read_to_string(&file) else { continue };
        let here = file.parent().unwrap_or(dir).to_path_buf();
        let mut listed: Vec<String> = text
            .lines()
            .filter_map(|l| Some(l.split_once("<file")?.1.split_once('>')?.1.split_once("</file>")?.0.trim().to_string()))
            .filter(|f| f.ends_with(".qml"))
            .collect();
        let mut i = 0;
        let mut changed = false;
        while i < listed.len() {
            let one = listed[i].clone();
            i += 1;
            let code = std::fs::read_to_string(here.join(&one)).unwrap_or_default();
            let folder = Path::new(&one).parent().map(Path::to_path_buf).unwrap_or_default();
            for e in std::fs::read_dir(here.join(&folder)).into_iter().flatten().flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                let Some(kind) = name.strip_suffix(".qml").filter(|k| k.starts_with(|c: char| c.is_ascii_uppercase())) else { continue };
                let path = folder.join(&name).display().to_string();
                let used = code.lines().any(|l| l.trim_start().strip_prefix(kind).is_some_and(|r| r.trim_start().starts_with('{')));
                if !used || listed.contains(&path) {
                    continue;
                }
                let line = format!("<file>{one}</file>");
                if !text.contains(&line) {
                    continue;
                }
                text = text.replacen(&line, &format!("{line}\n        <file>{path}</file>"), 1);
                listed.push(path);
                added.push(name);
                changed = true;
            }
        }
        if changed && std::fs::write(&file, text).is_err() {
            return vec![];
        }
    }
    added
}

/// Nel contenitore: copia della cartella dell'utente, per applicare le correzioni della distro
/// senza toccare i suoi file.
pub fn working_copy(dir: &Path, ctx: &Ctx) -> Option<PathBuf> {
    // Anche le cartelle accanto, se il progetto è una parte di un archivio.
    let top = archive_top(dir);
    let mut dest = cache_dir().join("sorgenti/copie").join(top.file_name()?);
    if dest.starts_with(&top) || top.starts_with(&dest) {
        dest.set_file_name(format!("{}-correzioni", top.file_name()?.to_string_lossy()));
    }
    fresh_dir(&dest).ok()?;
    let step = Step::user(
        "Copia del progetto per le correzioni",
        "sh",
        vec![
            "-c".into(),
            crate::longnames::copy_script(&dest, "--exclude='_build-ci*' --exclude='_pkg-ci*'"),
            "sh".into(),
            top.display().to_string(),
            dest.display().to_string(),
        ],
        None,
    );
    run_steps(&[step], ctx).then(|| dest.join(dir.strip_prefix(&top).unwrap_or(Path::new(""))))
}

/// La cartella intera da cui viene il progetto: quella dell'archivio estratto, o del repository.
/// Il progetto può esserne solo una parte e usare i file accanto (Nomacs legge
/// «../scripts/utils/version.cache»). Se non si capisce, è quella del progetto.
pub fn archive_top(dir: &Path) -> PathBuf {
    let root = cache_dir().join("sorgenti");
    if let Ok(rel) = dir.strip_prefix(&root) {
        let copies = rel.starts_with("copie");
        let top: PathBuf = rel.components().take(if copies { 2 } else { 1 }).collect();
        if !top.as_os_str().is_empty() && top != Path::new("copie") {
            return root.join(top);
        }
        return dir.to_path_buf();
    }
    // Mai la home intera (chi tiene lì un repository per le impostazioni): questa cartella si apre
    // al contenitore.
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    dir.ancestors()
        .take(4)
        .take_while(|d| *d == dir || !home.starts_with(d))
        .find(|d| d.join(".git").exists())
        .unwrap_or(dir)
        .to_path_buf()
}

/// Il nome (o il link) finisce con un'estensione di archivio?
pub fn archive_name(s: &str) -> bool {
    let last = s.trim_end_matches('/').rsplit('/').next().unwrap_or(s);
    let last = last.split(['?', '#']).next().unwrap_or(last);
    archive_stem(last).is_some()
}

fn archive_stem(name: &str) -> Option<String> {
    let lower = name.to_lowercase();
    ARCHIVE_EXT
        .iter()
        .find(|e| lower.ends_with(*e))
        .map(|e| name[..name.len() - e.len()].to_string())
}

fn is_url(s: &str) -> bool {
    s.starts_with("http://")
        || s.starts_with("https://")
        || s.starts_with("git@")
        || s.starts_with("git://")
}

/// Un link e nient'altro: niente testo prima o dopo.
pub fn is_link(s: &str) -> bool {
    is_url(s) && !s.contains(char::is_whitespace)
}

/// Il link di un progetto o di un archivio, senza credenziali né parametri, che possono essere
/// segreti. None per gli altri link: anche il solo indirizzo di un documento può essere privato.
pub fn project_link(url: &str) -> Option<String> {
    if url.starts_with("git@") {
        return Some(url.split(['?', '#']).next()?.to_string());
    }
    let (scheme, rest) = url.split_once("://")?;
    let (rest, tag) = rest.split_once('#').map_or((rest, None), |(r, t)| (r, Some(t)));
    let rest = rest.split('?').next()?;
    let (host, path) = rest.split_once('/')?;
    let host = host.rsplit('@').next()?.to_lowercase();
    let clean = format!("{scheme}://{host}/{path}");
    if archive_name(&clean) {
        return Some(clean);
    }
    let forge = ["github", "gitlab", "gitea", "forgejo", "codeberg", "bitbucket", "sourceforge", "launchpad", "pagure", "savannah"].iter().any(|h| host.contains(h))
        || host.starts_with("git.")
        || ["git.sr.ht", "invent.kde.org", "salsa.debian.org"].contains(&host.as_str());
    let project = !host.starts_with("gist.") && path.split('/').filter(|p| !p.is_empty()).count() >= 2;
    if !(scheme == "git" || path.trim_end_matches('/').ends_with(".git") || forge && project) {
        return None;
    }
    // «#versione»: la usa l'app per scaricare proprio quella.
    let tag = tag.filter(|t| !t.is_empty() && t.len() <= 60 && t.chars().all(|c| c.is_ascii_alphanumeric() || "._+-/".contains(c)));
    Some(tag.map_or(clean.clone(), |t| format!("{clean}#{t}")))
}

/// Si può usare come sorgente? Un link, oppure un percorso che esiste.
pub fn usable(input: &str) -> bool {
    is_link(input) || !is_url(input) && Path::new(input.trim_start_matches("file://")).exists()
}

/// Il testo non si ripete: può essere stato incollato per sbaglio, e i messaggi vanno nei log.
pub const NOT_A_SOURCE: &str =
    "✘ Nel campo non c'è un link, né una cartella o un archivio che esiste. Incolla solo il link del progetto, per esempio https://github.com/autore/progetto";

/// Pagina di un sito di repository (GitHub, GitLab, Codeberg/Gitea…) → repository e versione:
/// «…/progetto/releases/tag/v1.2», «…/progetto/-/tree/main», «…/progetto/src/branch/main».
fn web_page_repo(url: &str) -> Option<(String, Option<String>)> {
    if archive_name(url) {
        return None;
    }
    let url = url.split('?').next().unwrap_or(url).trim_end_matches('/');
    let version = |t: &str| (!t.is_empty()).then(|| t.to_string());
    // GitLab mette «/-/» tra il progetto (che può stare in più gruppi) e la pagina.
    if let Some((repo, page)) = url.split_once("/-/") {
        let v = ["tree/", "tags/", "releases/", "commits/"].iter().find_map(|p| page.strip_prefix(p));
        return Some((repo.to_string(), v.and_then(version)));
    }
    let (scheme, rest) = url.split_once("://")?;
    let mut parts = rest.splitn(4, '/');
    let (host, owner, repo, page) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    const PAGES: &[&str] = &[
        "tree", "blob", "releases", "tags", "commits", "commit", "src", "wiki", "issues", "pulls", "pull", "actions",
        "branches", "discussions",
    ];
    if !(host.contains("github") || host == "codeberg.org" || host.contains("gitea") || host.contains("forgejo"))
        || !PAGES.contains(&page.split('/').next().unwrap_or(""))
    {
        return None;
    }
    let v = ["releases/tag/", "tree/", "commits/", "src/branch/", "src/tag/"].iter().find_map(|p| page.strip_prefix(p));
    Some((format!("{scheme}://{host}/{owner}/{repo}"), v.and_then(version)))
}

/// Svuota (solo dentro la cache!) e ricrea una cartella di destinazione.
fn fresh_dir(p: &Path) -> std::io::Result<()> {
    if p.starts_with(cache_dir()) && p.exists() {
        std::fs::remove_dir_all(p)?;
    }
    let _ = std::fs::remove_file(origin_mark(p));
    std::fs::create_dir_all(p)
}

/// Dove si scrive da quale sorgente viene una cartella: accanto, per non aggiungere file al progetto.
fn origin_mark(dest: &Path) -> PathBuf {
    let name = dest.file_name().unwrap_or_default().to_string_lossy();
    dest.with_file_name(format!(".{name}.origine"))
}

/// Con un'app aggiornata si riparte dai sorgenti puliti: le correzioni possono essere cambiate.
fn app_mark() -> String {
    let m = std::env::current_exe().and_then(std::fs::metadata);
    let secs = m.and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    format!("{} {secs}", env!("CARGO_PKG_VERSION"))
}

/// Un archivio si riconosce da percorso, dimensione e data.
fn archive_id(file: &Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::metadata(file).ok()?;
    Some(format!("{}\n{} {}.{}\n{}", file.display(), m.len(), m.mtime(), m.mtime_nsec(), app_mark()))
}

/// La stessa versione del repository («url» e commit).
fn clone_id(url: &str, commit: &str) -> String {
    format!("{url}\n{commit}\n{}", app_mark())
}

/// Commit a cui punta oggi un tag, un ramo o il ramo principale: dall'uscita di «git ls-remote».
/// Per un tag annotato conta la riga con «^{}».
fn remote_commit(listed: &str) -> Option<String> {
    let rows: Vec<(&str, &str)> = listed.lines().filter_map(|l| l.split_once('\t')).collect();
    let row = rows.iter().find(|(_, r)| r.ends_with("^{}")).or_else(|| (rows.len() == 1).then(|| &rows[0]))?;
    (row.0.len() >= 40).then(|| row.0.to_string())
}

/// La cartella viene già da questo sorgente e la compilazione era iniziata: si riprende da lì
/// invece di riscaricare, riestrarre e ricompilare tutto.
fn started_already(dest: &Path, id: &str) -> Option<PathBuf> {
    if std::fs::read_to_string(origin_mark(dest)).ok()? != id {
        return None;
    }
    let root = crate::detect::project_root(dest);
    let started = ["_build-ci/.origine", "build/.origine-ci"].iter().any(|f| root.join(f).is_file());
    started.then_some(root)
}

const RESUMED: &str = "  Stesso sorgente dell'ultima volta: riprendo dalla compilazione già iniziata, senza ricominciare da capo.";

/// Il percorso non ha caratteri che rompono i sistemi di compilazione? Molti script
/// (regole di waf, Makefile, configure, libtool) mettono il percorso in un comando della
/// shell senza virgolette: uno spazio o un carattere speciale lo spezza.
pub fn path_is_safe(p: &Path) -> bool {
    p.to_string_lossy()
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "/._-+@,=:%".contains(c))
}

/// Nome senza caratteri a rischio (spazi e simboli diventano «-»).
fn safe_name(n: &str) -> String {
    let s: String = n
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || "._-+".contains(c) { c } else { '-' })
        .collect();
    let s = s.trim_matches('-').to_string();
    if s.is_empty() { "progetto".into() } else { s }
}

/// Se il percorso del progetto contiene spazi o caratteri speciali si lavora su una copia
/// in un percorso sicuro, dentro la cartella dei file di lavoro (le compilazioni già fatte
/// nella cartella originale non si copiano). Vale per qualsiasi progetto e sistema.
fn ensure_safe_path(root: PathBuf, ctx: &Ctx) -> Option<PathBuf> {
    ensure_copy(root, false, ctx)
}

/// Copia del progetto nella cartella di lavoro se il percorso ha spazi, o sempre con
/// `force` (si devono aggiungere file, come i sottomoduli, senza toccare la cartella tua).
fn ensure_copy(root: PathBuf, force: bool, ctx: &Ctx) -> Option<PathBuf> {
    if path_is_safe(&root) && (!force || root.starts_with(cache_dir())) {
        return Some(root);
    }
    let src_root = cache_dir().join("sorgenti");
    if !path_is_safe(&src_root) {
        ctx.line(format!(
            "⚠ Il percorso {} contiene spazi o caratteri speciali che molti sistemi di compilazione non reggono, \
             e anche la cartella dei file di lavoro ({}) li contiene: sceglila senza spazi nelle Impostazioni.",
            root.display(),
            src_root.display()
        ));
        return Some(root);
    }
    let name = root
        .file_name()
        .map(|n| safe_name(&n.to_string_lossy()))
        .unwrap_or_else(|| "progetto".into());
    // Stesso nome della cartella originale (il nome e la versione del pacchetto si ricavano
    // da lì), dentro «copie» per non scontrarsi con gli archivi estratti.
    let dest = src_root.join("copie").join(&name);
    if path_is_safe(&root) {
        ctx.line(format!(
            "  Lavoro su una copia in {} per aggiungere le parti mancanti (la tua cartella non viene toccata).",
            dest.display()
        ));
    } else {
        ctx.line(format!(
            "⚠ Il percorso {} contiene spazi o caratteri speciali: molti sistemi di compilazione \
             (waf, make, configure) si rompono. Lavoro su una copia in {} (la tua cartella non viene toccata).",
            root.display(),
            dest.display()
        ));
    }
    // Se la copia è già di questo progetto si aggiorna sopra (tar mantiene le date dei file,
    // quindi la compilazione già fatta nella copia resta valida e riparte da dove era).
    let mark = dest.join(".origine-copia-ci");
    let same = std::fs::read_to_string(&mark).is_ok_and(|s| s.trim() == root.display().to_string());
    if !same {
        if let Err(e) = fresh_dir(&dest) {
            ctx.line(format!("✘ Non posso preparare {}: {e}", dest.display()));
            return None;
        }
        let _ = std::fs::write(&mark, root.display().to_string());
    }
    // Cartelle di compilazione già presenti: non servono nella copia.
    let mut excl: Vec<String> = vec![
        "--exclude=./_build-ci*".into(),
        "--exclude=./_pkg-ci*".into(),
        "--exclude=./.lock-waf*".into(),
    ];
    for b in ["build", "builddir", "_build", "cmake-build-release", "cmake-build-debug"] {
        let d = root.join(b);
        if d.join("c4che").is_dir() || d.join("CMakeCache.txt").is_file() || d.join("meson-private").is_dir() {
            excl.push(format!("--exclude=./{b}"));
        }
    }
    let script = crate::longnames::copy_script(&dest, &excl.join(" "));
    let step = Step::user(
        "Copia del progetto in un percorso senza spazi",
        "sh",
        vec![
            "-c".into(),
            script,
            "sh".into(),
            root.display().to_string(),
            dest.display().to_string(),
        ],
        None,
    );
    run_steps(&[step], ctx).then_some(dest)
}

/// Prepara il sorgente e restituisce la cartella del progetto.
pub fn prepare(input: &str, ctx: &Ctx) -> Option<PathBuf> {
    let root = prepare_sources(input, ctx)?;
    let parts = crate::parts::missing(&root);
    if parts.is_empty() {
        return Some(root);
    }
    let names: Vec<&str> = parts.iter().map(|p| p.path.as_str()).collect();
    if crate::detect::which("git").is_none() {
        ctx.line(format!("  ℹ Il progetto ha parti facoltative in un altro repository ({}), ma senza git non le scarico: il programma può avere meno grafica.", names.join(", ")));
        return Some(root);
    }
    ctx.line(format!("▶ Il progetto installa anche file che tiene in un altro repository e che qui mancano ({}): li aggiungo.", names.join(", ")));
    let root = ensure_copy(root, true, ctx)?;
    if !crate::parts::add(&root, &parts, ctx) {
        ctx.line("  ⚠ Non sono riuscito a scaricarli: il programma si compila lo stesso, ma può avere meno grafica.");
    }
    Some(root)
}

fn prepare_sources(input: &str, ctx: &Ctx) -> Option<PathBuf> {
    let root = prepare_raw(input, ctx)?;
    let missing = missing_submodules(&root);
    if missing.is_empty() {
        return ensure_safe_path(root, ctx);
    }
    // Sottomoduli git vuoti (archivi «Download ZIP» / tag di GitHub e GitLab non li
    // contengono): si recuperano nella versione giusta, se si capisce da dove.
    let names: Vec<String> = missing.iter().map(|(p, _)| p.clone()).collect();
    ctx.line(format!(
        "⚠ Mancano parti del progetto (sottomoduli git, vuoti negli archivi scaricati da GitHub/GitLab): {}",
        names.join(", ")
    ));
    if root.join(".git").exists() {
        let ok = run_steps(
            &[Step::user(
                "Recupero dei sottomoduli",
                "git",
                vec!["-C".into(), root.display().to_string(), "submodule".into(), "update".into(), "--init".into(), "--recursive".into(), "--depth".into(), "1".into()],
                None,
            )],
            ctx,
        );
        if ok {
            return ensure_safe_path(root, ctx);
        }
    }
    let root = ensure_copy(root, true, ctx)?;
    let git = crate::detect::which("git").is_some();
    let known = upstream_of(&root);
    if known.is_none() {
        // Non si capisce da quale repository viene il progetto, ma .gitmodules dice dove stanno
        // le parti mancanti: si prende la versione che avevano alla data del progetto.
        let date = std::fs::metadata(root.join(".gitmodules")).ok().and_then(|m| m.modified().ok());
        let secs = date.and_then(|d| d.duration_since(std::time::UNIX_EPOCH).ok()).map_or(u64::MAX, |d| d.as_secs());
        if git && missing.iter().all(|(p, u)| submodule_by_date(u, submodule_branch(&root, p), &root.join(p), p, secs, ctx)) {
            ctx.line("✔ Sottomoduli recuperati, nella versione che avevano alla data di questo progetto");
            return Some(root);
        }
    }
    match known {
        // Senza git, da GitHub: ogni sottomodulo si scarica come archivio della sua versione
        // esatta (l'API dice a quale commit punta il tag).
        Some((repo, tag)) if !git && repo.starts_with("https://github.com/") => {
            let mut copied = 0;
            for (path, _) in &missing {
                if github_submodule(&repo, &tag, path, &root.join(path), ctx) {
                    copied += 1;
                }
            }
            if copied == missing.len() {
                ctx.line(format!("✔ Sottomoduli recuperati da {repo} (versione {tag})"));
            } else {
                submodules_advice(Some((&repo, &tag)), ctx);
            }
        }
        Some((repo, tag)) => {
            let tmp = cache_dir().join("sorgenti").join("sottomoduli-tmp");
            let _ = fresh_dir(&tmp);
            const TITLE: &str = "Recupero dei sottomoduli";
            let step = match crate::longnames::short(&tmp) {
                Some(max) => Step::user(TITLE, "sh", crate::longnames::clone(max, &repo, Some(&tag), &tmp), None),
                None => Step::user(
                    TITLE,
                    "git",
                    vec![
                        "clone".into(), "--progress".into(), "--depth".into(), "1".into(),
                        "--branch".into(), tag.clone(), "--recurse-submodules".into(),
                        "--shallow-submodules".into(), repo.clone(), tmp.display().to_string(),
                    ],
                    None,
                ),
            };
            let ok = run_steps(&[step], ctx);
            let mut copied = 0;
            if ok {
                for (path, _) in &missing {
                    let (from, to) = (tmp.join(path), root.join(path));
                    if from.is_dir() && copy_tree(&from, &to) {
                        copied += 1;
                    }
                }
            }
            let _ = std::fs::remove_dir_all(&tmp);
            if copied == missing.len() {
                ctx.line(format!("✔ Sottomoduli recuperati da {repo} (versione {tag})"));
            } else {
                submodules_advice(Some((&repo, &tag)), ctx);
            }
        }
        None => submodules_advice(None, ctx),
    }
    Some(root)
}

/// Ramo che .gitmodules chiede per un sottomodulo («branch = master»): non sempre è quello
/// principale (le traduzioni di Inkscape hanno lì solo un README). Vuoto = quello principale.
fn submodule_branch(root: &Path, path: &str) -> String {
    let text = std::fs::read_to_string(root.join(".gitmodules")).unwrap_or_default();
    let get = |block: &str, key: &str| {
        block.lines().filter_map(|l| l.split_once('=')).find(|(k, _)| k.trim() == key).map(|(_, v)| v.trim().to_string())
    };
    text.split("[submodule")
        .find(|b| get(b, "path").as_deref() == Some(path))
        .and_then(|b| get(b, "branch"))
        // «.» = lo stesso ramo del progetto, che da un archivio non si sa.
        .filter(|b| b != ".")
        .unwrap_or_default()
}

/// Sottomodulo già scaricato, completo e dal ramo richiesto (vuoto = quello principale).
fn submodule_ready(dest: &Path, branch: &str) -> bool {
    let config = std::fs::read_to_string(dest.join(".git/config")).unwrap_or_default();
    (branch.is_empty() || config.contains(&format!("[branch \"{branch}\"]")))
        && config.contains("[remote")
        && crate::runner::capture("git", &["-C", &dest.display().to_string(), "status", "--porcelain", "--untracked-files=no"])
            .is_some_and(|o| o.trim().is_empty())
}

/// Scarica un sottomodulo dal suo repository, all'ultima modifica prima di `secs`.
fn submodule_by_date(url: &str, branch: String, dest: &Path, path: &str, secs: u64, ctx: &Ctx) -> bool {
    if !url.starts_with("https://") && !url.starts_with("http://") && !url.starts_with("git://") {
        return false;
    }
    // La copia di lavoro può averlo già da una prova precedente: se è intero e del ramo giusto si
    // tiene, altrimenti git rifiuterebbe la cartella non vuota.
    if std::fs::read_dir(dest).is_ok_and(|mut r| r.next().is_some()) {
        if submodule_ready(dest, &branch) {
            ctx.line(format!("  Sottomodulo {path}: già scaricato la volta scorsa"));
            return true;
        }
        let _ = std::fs::remove_dir_all(dest);
    }
    const SCRIPT: &str = "git clone --progress --filter=blob:none --no-checkout ${4:+--branch \"$4\"} \"$1\" \"$2\" && cd \"$2\" && \
        c=$(git rev-list -1 --before=\"$3\" HEAD) && git checkout -q \"${c:-HEAD}\" && \
        git submodule update --init --recursive --depth 1";
    let date = format!("@{}", secs.saturating_add(86400).min(9_999_999_999));
    let args = match crate::longnames::short(dest) {
        Some(max) => crate::longnames::clone_at(max, url, &branch, &date, dest),
        None => vec!["-c".into(), SCRIPT.into(), "sh".into(), url.into(), dest.display().to_string(), date, branch],
    };
    run_steps(
        &[Step::user(&format!("Sottomodulo {path}"), "sh", args, None)
        .env("GIT_TERMINAL_PROMPT", "0")],
        ctx,
    )
}

/// Il percorso scritto in un file del progetto resta dentro il progetto? No se è assoluto, se
/// risale con «..» o se passa da un collegamento: un archivio ostile farebbe scrivere altrove.
fn stays_inside(root: &Path, rel: &str) -> bool {
    use std::path::Component;
    let mut at = root.to_path_buf();
    !rel.is_empty()
        && Path::new(rel).components().all(|c| match c {
            Component::CurDir => true,
            Component::Normal(n) => {
                at.push(n);
                !at.is_symlink()
            }
            _ => false,
        })
}

/// Sottomoduli dichiarati in .gitmodules la cui cartella manca o è vuota: (percorso, url).
pub fn missing_submodules(root: &Path) -> Vec<(String, String)> {
    let Ok(text) = std::fs::read_to_string(root.join(".gitmodules")) else { return vec![] };
    let mut out = Vec::new();
    let (mut path, mut url) = (None::<String>, None::<String>);
    let flush = |path: &mut Option<String>, url: &mut Option<String>, out: &mut Vec<(String, String)>| {
        if let (Some(p), Some(u)) = (path.take(), url.take()) {
            let d = root.join(&p);
            let empty = std::fs::read_dir(&d).map_or(true, |mut r| r.next().is_none());
            if empty && stays_inside(root, &p) {
                out.push((p, u));
            }
        }
    };
    for l in text.lines() {
        let l = l.trim();
        if l.starts_with("[submodule") {
            flush(&mut path, &mut url, &mut out);
        } else if let Some((k, v)) = l.split_once('=') {
            match k.trim() {
                "path" => path = Some(v.trim().to_string()),
                "url" => url = Some(v.trim().to_string()),
                _ => {}
            }
        }
    }
    flush(&mut path, &mut url, &mut out);
    out
}

/// Repository e tag da cui viene un archivio di GitHub/GitLab: il nome della cartella è
/// «<progetto>-<tag>», il repository è il link «github.com/<chi>/<progetto>» (o gitlab)
/// che compare più spesso nei file del progetto (README, metainfo, CMake…).
fn upstream_of(root: &Path) -> Option<(String, String)> {
    let dir = root.file_name()?.to_string_lossy().to_string();
    let mut counts: Vec<(String, String, usize)> = Vec::new();
    let mut files: Vec<PathBuf> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(root) {
        files.extend(rd.flatten().map(|e| e.path()).filter(|p| p.is_file()));
    }
    for sub in ["share", "data", "linux", "packaging", "buildscripts", "dist"] {
        if let Ok(rd) = std::fs::read_dir(root.join(sub)) {
            files.extend(rd.flatten().map(|e| e.path()).filter(|p| p.is_file()));
        }
    }
    for f in files.iter().take(400) {
        if std::fs::metadata(f).map_or(true, |m| m.len() > 2_000_000) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(f) else { continue };
        for host in ["github.com/", "gitlab.com/", "codeberg.org/"] {
            for part in text.split(host).skip(1) {
                let mut it = part.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' || c == '/'));
                let path = it.next().unwrap_or("");
                let mut segs = path.split('/');
                let (Some(owner), Some(repo)) = (segs.next(), segs.next()) else { continue };
                let repo = repo.trim_end_matches(".git");
                if owner.is_empty() || repo.is_empty() {
                    continue;
                }
                // Il nome della cartella deve cominciare con «<progetto>-».
                let prefix = format!("{}-", repo.to_ascii_lowercase());
                if !dir.to_ascii_lowercase().starts_with(&prefix) || dir.len() <= prefix.len() {
                    continue;
                }
                let url = format!("https://{host}{owner}/{repo}");
                match counts.iter_mut().find(|(u, _, _)| *u == url) {
                    Some(c) => c.2 += 1,
                    None => counts.push((url, dir[prefix.len()..].to_string(), 1)),
                }
            }
        }
    }
    counts.sort_by_key(|c| std::cmp::Reverse(c.2));
    for (url, ver, _) in counts.into_iter().take(3) {
        // Il tag può essere «4.0.2», «v4.0.2» o «Audacity-4.0.2»: il primo che esiste.
        if let Some(tag) = existing_tag(&url, &ver) {
            return Some((url, tag));
        }
    }
    None
}

/// Contenuto di un indirizzo (curl), None se fallisce.
fn fetch(url: &str) -> Option<String> {
    let out = std::process::Command::new("curl")
        .args(["-fsSL", "--max-time", "30", "-H", "Accept: application/vnd.github+json", url])
        .output()
        .ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).to_string())
}

/// Valore di una chiave stringa in un JSON semplice («"sha": "abc"»).
fn json_str(text: &str, key: &str) -> Option<String> {
    let i = text.find(&format!("\"{key}\""))?;
    let rest = &text[i + key.len() + 2..];
    let rest = rest[rest.find(':')? + 1..].trim_start().strip_prefix('"')?;
    Some(rest[..rest.find('"')?].to_string())
}

/// «https://github.com/chi/progetto» → «chi/progetto».
fn github_slug(url: &str) -> Option<String> {
    let s = url.trim_end_matches('/').trim_end_matches(".git");
    let s = s.split("github.com/").nth(1).or_else(|| s.split("github.com:").nth(1))?;
    let mut it = s.split('/');
    Some(format!("{}/{}", it.next()?, it.next()?))
}

fn github_submodule(repo: &str, tag: &str, path: &str, dest: &Path, ctx: &Ctx) -> bool {
    let Some(slug) = github_slug(repo) else { return false };
    let Some(info) = fetch(&format!("https://api.github.com/repos/{slug}/contents/{path}?ref={tag}")) else {
        return false;
    };
    let (Some(sha), Some(sub_url)) = (json_str(&info, "sha"), json_str(&info, "submodule_git_url")) else {
        return false;
    };
    let Some(sub) = github_slug(&sub_url) else { return false };
    // Vengono dai file del progetto e finiscono in un comando: solo i caratteri di un nome vero.
    if !sub.chars().all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c)) || !sha.chars().all(|c| c.is_ascii_hexdigit()) {
        return false;
    }
    let _ = std::fs::create_dir_all(dest);
    let skip = crate::longnames::short(dest).map(crate::longnames::tar_skip).unwrap_or_default();
    // L'indirizzo lo scrive il progetto: passa come argomento, mai dentro il testo dello script.
    let from = format!("https://codeload.github.com/{sub}/tar.gz/{sha}");
    let cmd = format!("curl -fsSL --max-time 600 \"$2\" | tar -xz {skip} --strip-components=1 -C \"$1\"");
    run_steps(
        &[Step::user(
            &format!("Sottomodulo {path}"),
            "sh",
            vec!["-c".into(), cmd, "sh".into(), dest.display().to_string(), from],
            None,
        )],
        ctx,
    )
}

fn existing_tag(url: &str, ver: &str) -> Option<String> {
    let cands = [ver.to_string(), format!("v{ver}")];
    if crate::detect::which("git").is_none() {
        let slug = github_slug(url)?;
        return cands
            .into_iter()
            .find(|t| fetch(&format!("https://api.github.com/repos/{slug}/git/ref/tags/{t}")).is_some());
    }
    let out = std::process::Command::new("git")
        .args(["ls-remote", "--tags", url])
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let tags: Vec<&str> = text
        .lines()
        .filter_map(|l| l.split("refs/tags/").nth(1))
        .map(|t| t.trim_end_matches("^{}"))
        .collect();
    cands.into_iter().find(|t| tags.contains(&t.as_str()))
}

fn copy_tree(from: &Path, to: &Path) -> bool {
    let _ = std::fs::create_dir_all(to);
    std::process::Command::new("cp")
        .args(["-a", "--no-target-directory"])
        .arg(from)
        .arg(to)
        .status()
        .is_ok_and(|s| s.success())
}

/// Riga per la Diagnosi quando i sottomoduli non si recuperano da soli.
fn submodules_advice(repo: Option<(&str, &str)>, ctx: &Ctx) {
    match repo {
        Some((r, t)) => ctx.line(format!(
            "  ➜ Soluzione più semplice: usa come Sorgente {r}#{t}: l'app scarica il repository con tutti i sottomoduli."
        )),
        None => ctx.line(
            "  ➜ Soluzione più semplice: usa come Sorgente il link del repository git seguito da #versione \
             (per esempio https://github.com/chi/progetto#v1.2): l'app lo scarica con tutti i sottomoduli. \
             Gli archivi «Download ZIP» e quelli dei tag di GitHub/GitLab non li contengono.",
        ),
    }
}

/// Testo incollato nel campo Sorgente: si tiene solo il link o il percorso. Con più righe
/// (testo copiato insieme al link) la prima che è un link o un percorso esistente, altrimenti
/// la prima non vuota; senza spazi attorno né virgolette.
pub fn clean_input(raw: &str) -> String {
    let unquote = |l: &str| {
        l.trim()
            .trim_matches(|c| c == '"' || c == '\'' || c == '<' || c == '>' || c == '«' || c == '»')
            .trim()
            .to_string()
    };
    let lines: Vec<String> = raw.lines().map(unquote).filter(|l| !l.is_empty()).collect();
    if lines.len() <= 1 {
        return lines.into_iter().next().unwrap_or_default();
    }
    let good = |l: &String| {
        is_link(l) || Path::new(l.trim_start_matches("file://")).exists()
    };
    lines.iter().find(|l| good(l)).or(lines.first()).cloned().unwrap_or_default()
}

fn prepare_raw(input: &str, ctx: &Ctx) -> Option<PathBuf> {
    let input = clean_input(input);
    let input = input.trim_start_matches("file://");
    if input.is_empty() {
        ctx.line("✘ Indica una cartella, un archivio o un link.");
        return None;
    }
    let src_root = cache_dir().join("sorgenti");
    let _ = std::fs::create_dir_all(&src_root);

    if is_link(input) {
        // «repository#tag»: una versione precisa (lo usa l'aggiornamento delle app).
        let (input, mut git_tag) = match input.split_once('#') {
            Some((u, t)) if !t.is_empty() && !t.starts_with('/') && !t.contains(' ') && !archive_name(u) => {
                (u, Some(t.to_string()))
            }
            _ => (input, None),
        };
        // Indirizzo di una pagina del sito (una release, una cartella dei sorgenti…): il
        // repository è la prima parte, la versione sta in fondo.
        let page = web_page_repo(input);
        if let Some((_, Some(t))) = &page
            && git_tag.is_none()
        {
            git_tag = Some(t.clone());
        }
        let input = page.as_ref().map_or(input, |(r, _)| r.as_str());
        // Un link copiato dal sito può finire con il nome di un paragrafo («#readme»).
        if let Some(t) = &git_tag
            && let Some(refs) = crate::runner::capture("git", &["ls-remote", input, t])
            && refs.trim().is_empty()
        {
            ctx.line(format!("  ⚠ «{t}» non è una versione né un ramo del progetto: scarico il ramo principale."));
            git_tag = None;
        }
        let last = input
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or("sorgente");
        let last = last.split(['?', '#']).next().unwrap_or(last);
        if input.starts_with("http://") || input.starts_with("git://") {
            ctx.line("  ⚠ Il link non è protetto (http o git): qualcuno sulla rete potrebbe cambiare i sorgenti. Se il sito lo permette usa https://.");
        }
        if archive_stem(last).is_some() {
            // Link diretto a un archivio: scarica e poi estrai.
            let dl = cache_dir().join("download");
            let _ = std::fs::create_dir_all(&dl);
            let file = dl.join(last);
            let step = if crate::detect::which("curl").is_some() {
                // Se il file sul sito è lo stesso dell'ultima volta (ETag o data) non si riscarica.
                // Barra «####  45.2%»: l'app la segue per la barra di avanzamento.
                const GET: &str = "f=\"$1\"; e=\"$f.etag\"; [ -s \"$f\" ] || rm -f \"$f\" \"$e\"
if [ -s \"$f\" ]; then
  if [ -s \"$e\" ]; then set -- \"$f\" \"$2\" --etag-compare \"$e\"; else set -- \"$f\" \"$2\" -z \"$f\"; fi
fi
u=\"$2\"; shift 2
rm -f \"$f.nuovo\" \"$e.nuovo\"
case \"$u\" in https://*) set -- \"$@\" --proto-redir =https ;; esac
curl -fL -R --progress-bar --etag-save \"$e.nuovo\" -o \"$f.nuovo\" \"$@\" \"$u\" || exit $?
if [ -s \"$f.nuovo\" ]; then mv \"$f.nuovo\" \"$f\"; rm -f \"$e\"; [ ! -s \"$e.nuovo\" ] || mv \"$e.nuovo\" \"$e\"
elif [ -s \"$f\" ]; then echo '  Il file non è cambiato: non lo riscarico.'
else exit 1; fi
rm -f \"$f.nuovo\" \"$e.nuovo\"";
                Step::user("Download", "sh", vec!["-c".into(), GET.into(), "sh".into(), file.display().to_string(), input.into()], None)
            } else {
                Step::user(
                    "Download",
                    "wget",
                    vec!["-O".into(), file.display().to_string(), input.into()],
                    None,
                )
            };
            if !run_steps(&[step], ctx) {
                return None;
            }
            return extract(&file, &src_root, ctx);
        }
        // Altrimenti è un repository git.
        let name = last.trim_end_matches(".git");
        let name = if name.is_empty() { "repo".to_string() } else { safe_name(name) };
        let dest = src_root.join(name);
        let peeled = git_tag.as_ref().map(|t| format!("{t}^{{}}"));
        let id = origin_mark(&dest)
            .is_file()
            .then(|| {
                let mut args = vec!["ls-remote", input, git_tag.as_deref().unwrap_or("HEAD")];
                args.extend(peeled.as_deref());
                crate::runner::capture("git", &args)
            })
            .flatten()
            .and_then(|t| remote_commit(&t))
            .map(|c| clone_id(input, &c));
        if let Some(root) = id.and_then(|id| started_already(&dest, &id)) {
            ctx.line(RESUMED);
            return Some(root);
        }
        if let Err(e) = fresh_dir(&dest) {
            ctx.line(format!("✘ Non posso preparare {}: {e}", dest.display()));
            return None;
        }
        let _ = std::fs::remove_dir(&dest); // git clone vuole una cartella inesistente
        const CLONE: &str = "Scaricamento del repository (git clone)";
        if let Some(max) = crate::longnames::short(&src_root) {
            let step = Step::user(CLONE, "sh", crate::longnames::clone(max, input, git_tag.as_deref(), &dest), None);
            return cloned(run_steps(&[step], ctx), input, &dest);
        }
        let step = Step::user(
            CLONE,
            "git",
            vec![
                "clone".into(),
                // Percentuale anche senza terminale: la segue la barra di avanzamento.
                "--progress".into(),
                "--depth".into(),
                "1".into(),
                "--recurse-submodules".into(),
                "--shallow-submodules".into(),
            ]
            .into_iter()
            .chain(
                git_tag
                    .iter()
                    .flat_map(|t| ["--branch".to_string(), t.clone()]),
            )
            .chain([input.to_string(), dest.display().to_string()])
            .collect(),
            None,
        );
        return cloned(run_steps(&[step], ctx), input, &dest);
    }

    let p = PathBuf::from(input);
    if p.is_dir() {
        ctx.line(format!("Uso la cartella {}", p.display()));
        return Some(crate::detect::project_root(&p));
    }
    if p.is_file() {
        return extract(&p, &src_root, ctx);
    }
    ctx.line(NOT_A_SOURCE);
    None
}

/// Dopo «git clone»: si segna quale versione è stata scaricata.
fn cloned(ok: bool, url: &str, dest: &Path) -> Option<PathBuf> {
    if !ok {
        return None;
    }
    crate::gitversion::remember_tags(dest, url);
    if let Some(c) = crate::runner::capture("git", &["-C", &dest.display().to_string(), "rev-parse", "HEAD"]) {
        let _ = std::fs::write(origin_mark(dest), clone_id(url, c.trim()));
    }
    Some(crate::detect::project_root(dest))
}

fn extract(file: &Path, src_root: &Path, ctx: &Ctx) -> Option<PathBuf> {
    let fname = file.file_name()?.to_string_lossy().to_string();
    let Some(stem) = archive_stem(&fname) else {
        ctx.line(format!(
            "✘ «{fname}» non è un archivio che so aprire (tar.gz, tar.xz, tar.bz2, tar.zst, zip)."
        ));
        return None;
    };
    let dest = src_root.join(safe_name(&stem));
    let id = archive_id(file);
    if let Some(root) = id.as_ref().and_then(|id| started_already(&dest, id)) {
        ctx.line(RESUMED);
        return Some(root);
    }
    if let Err(e) = fresh_dir(&dest) {
        ctx.line(format!("✘ Non posso preparare {}: {e}", dest.display()));
        return None;
    }
    let f = file.display().to_string();
    let d = dest.display().to_string();
    let zip = fname.to_lowercase().ends_with(".zip");
    let step = if let Some(max) = crate::longnames::short(&dest) {
        Step::user("Estrazione dell'archivio", "sh", crate::longnames::extract(max, zip, &f, &d), None)
    } else if zip {
        Step::user(
            "Estrazione dell'archivio",
            "unzip",
            vec!["-q".into(), f, "-d".into(), d],
            None,
        )
    } else {
        Step::user(
            "Estrazione dell'archivio",
            "tar",
            vec!["-xf".into(), f, "-C".into(), d],
            None,
        )
    };
    run_steps(&[step], ctx).then(|| {
        if let Some(id) = &id {
            let _ = std::fs::write(origin_mark(&dest), id);
        }
        crate::detect::project_root(&dest)
    })
}

#[cfg(test)]
mod tests_percorsi {
    use super::*;

    /// Un .gitmodules ostile non fa scrivere fuori dal progetto.
    #[test]
    fn sottomoduli_solo_dentro_il_progetto() {
        let d = std::env::temp_dir().join(format!("ci-sottomoduli-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("p")).unwrap();
        std::os::unix::fs::symlink(&d, d.join("p/fuori")).unwrap();
        let text: String = ["libs/ok", "/tmp/ci-assoluto", "../accanto", "a/../../b", "fuori/x", "fuori"]
            .iter()
            .map(|p| format!("[submodule \"x\"]\n\tpath = {p}\n\turl = https://example.org/x.git\n"))
            .collect();
        std::fs::write(d.join("p/.gitmodules"), text).unwrap();
        let got: Vec<String> = missing_submodules(&d.join("p")).into_iter().map(|(p, _)| p).collect();
        std::fs::remove_dir_all(&d).unwrap();
        assert_eq!(got, ["libs/ok"]);
    }

    /// Prova vera (rete): lo stesso archivio si scarica una volta sola.
    #[test]
    #[ignore]
    fn archivio_scaricato_una_volta() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let ctx = crate::runner::Ctx::new(tx, Default::default());
        for url in ["https://github.com/jarun/nnn/archive/refs/tags/v5.0.tar.gz", "https://archive.apache.org/dist/apr/apr-1.7.5.tar.gz"] {
            let a = prepare_raw(url, &ctx).unwrap();
            let file = cache_dir().join("download").join(url.rsplit('/').next().unwrap());
            let id = archive_id(&file);
            std::fs::create_dir_all(a.join("_build-ci")).unwrap();
            std::fs::write(a.join("_build-ci/.origine"), "sistema").unwrap();
            assert_eq!(prepare_raw(url, &ctx), Some(a.clone()));
            assert_eq!(archive_id(&file), id);
            assert!(a.join("_build-ci/.origine").exists());
        }
        // Lo stesso per un repository, con un tag; un altro tag si scarica.
        let a = prepare_raw("https://github.com/jarun/nnn#v5.0", &ctx).unwrap();
        std::fs::create_dir_all(a.join("_build-ci")).unwrap();
        std::fs::write(a.join("_build-ci/.origine"), "sistema").unwrap();
        assert!(prepare_raw("https://github.com/jarun/nnn#v5.0", &ctx).unwrap().join("_build-ci/.origine").exists());
        assert!(!prepare_raw("https://github.com/jarun/nnn#v5.1", &ctx).unwrap().join("_build-ci/.origine").exists());
    }

    #[test]
    fn commit_remoto() {
        let (a, b) = ("a".repeat(40), "b".repeat(40));
        assert_eq!(remote_commit(&format!("{a}\tHEAD\n")), Some(a.clone()));
        assert_eq!(remote_commit(&format!("{a}\trefs/tags/1.0\n{b}\trefs/tags/1.0^{{}}\n")), Some(b));
        assert_eq!(remote_commit(&format!("{a}\trefs/heads/x\n{a}\trefs/remotes/x\n")), None);
        assert_eq!(remote_commit(""), None);
    }

    #[test]
    fn ripresa_dello_stesso_sorgente() {
        let d = std::env::temp_dir().join(format!("ci-origine-{}", std::process::id()));
        let dest = d.join("prog-1.0");
        std::fs::create_dir_all(dest.join("_build-ci")).unwrap();
        std::fs::write(dest.join("CMakeLists.txt"), "project(prog)\n").unwrap();
        assert_eq!(started_already(&dest, "x"), None);
        std::fs::write(origin_mark(&dest), "x").unwrap();
        // Estratta ma mai compilata: si riparte pulita.
        assert_eq!(started_already(&dest, "x"), None);
        std::fs::write(dest.join("_build-ci/.origine"), "sistema").unwrap();
        assert_eq!(started_already(&dest, "x"), Some(dest.clone()));
        assert_eq!(started_already(&dest, "y"), None);
        fresh_dir(&dest).unwrap();
        assert!(!origin_mark(&dest).exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn pagine_dei_siti_git() {
        let f = |u: &str| web_page_repo(u).map(|(r, v)| (r, v.unwrap_or_default()));
        let gh = "https://github.com/chi/progetto";
        assert_eq!(f(&format!("{gh}/releases/tag/v1.2")), Some((gh.into(), "v1.2".into())));
        assert_eq!(f(&format!("{gh}/tree/release/3.0")), Some((gh.into(), "release/3.0".into())));
        assert_eq!(f(&format!("{gh}/releases")), Some((gh.into(), "".into())));
        assert_eq!(f(&format!("{gh}/issues?q=x")), Some((gh.into(), "".into())));
        assert_eq!(f(gh), None);
        assert_eq!(f(&format!("{gh}/releases/download/v1/progetto-1.tar.xz")), None);
        assert_eq!(f(&format!("{gh}/archive/refs/tags/v1.zip")), None);
        assert_eq!(
            f("https://gitlab.gnome.org/GNOME/loupe/-/tree/main?ref_type=heads"),
            Some(("https://gitlab.gnome.org/GNOME/loupe".into(), "main".into()))
        );
        assert_eq!(
            f("https://codeberg.org/chi/progetto/src/branch/main"),
            Some(("https://codeberg.org/chi/progetto".into(), "main".into()))
        );
    }

    #[test]
    fn percorsi_sicuri() {
        assert!(path_is_safe(Path::new("/home/a/Programmi/Ardour-9.11.0")));
        assert!(path_is_safe(Path::new("/home/a/x_y+z@1,2=3:4%")));
        assert!(!path_is_safe(Path::new("/home/a/Programmi Prova/ardour")));
        assert!(!path_is_safe(Path::new("/home/a/Scrivania/città/x")));
        assert!(!path_is_safe(Path::new("/home/a/x'y")));
        assert!(!path_is_safe(Path::new("/home/a/x$(y)")));
        assert_eq!(safe_name("Programmi Prova"), "Programmi-Prova");
        assert_eq!(safe_name("città (2)"), "citt---2");
        assert_eq!(safe_name("  "), "progetto");
        assert!(path_is_safe(Path::new(&safe_name("a b'c$d\"e"))));
    }
}

#[cfg(test)]
mod tests_incollato {
    use super::clean_input;

    #[test]
    fn testo_incollato() {
        assert_eq!(
            clean_input("https://github.com/audacity/audacity#Audacity-4.0.2\nbash: https://github.com/audacity/audacity#Audacity-4.0.2: File o directory non esistente"),
            "https://github.com/audacity/audacity#Audacity-4.0.2"
        );
        assert_eq!(clean_input("  \"/tmp\"  "), "/tmp");
        assert_eq!(clean_input("Scarica da:\n https://example.org/x.tar.gz \n"), "https://example.org/x.tar.gz");
        assert_eq!(clean_input(""), "");
    }
}

#[cfg(test)]
mod tests_sottomoduli {
    #[test]
    fn risposta_github() {
        let j = r#"{"name":"muse","path":"muse","sha":"0123abcd","size":0,"type":"submodule","submodule_git_url":"https://github.com/musescore/muse_framework.git"}"#;
        assert_eq!(super::json_str(j, "sha").as_deref(), Some("0123abcd"));
        assert_eq!(
            super::json_str(j, "submodule_git_url").and_then(|u| super::github_slug(&u)).as_deref(),
            Some("musescore/muse_framework")
        );
        assert_eq!(super::github_slug("git@github.com:a/b.git").as_deref(), Some("a/b"));
    }

    /// Archivio vero: CI_ARCHIVIO=/percorso/progetto-tag.tar.gz cargo test sottomoduli_veri -- --ignored --nocapture
    #[test]
    fn componenti_qml_dimenticati() {
        let d = std::env::temp_dir().join(format!("ci-qrc-{}", std::process::id()));
        std::fs::create_dir_all(d.join("qml")).unwrap();
        std::fs::write(d.join("a.qrc"), "<RCC>\n<file>qml/Main.qml</file>\n</RCC>\n").unwrap();
        std::fs::write(d.join("qml/Main.qml"), "Item {\n  Number {\n }\n}\n").unwrap();
        std::fs::write(d.join("qml/Number.qml"), "Text {}\n").unwrap();
        std::fs::write(d.join("qml/Other.qml"), "Text {}\n").unwrap();
        assert_eq!(super::complete_qml_resources(&d), ["Number.qml"]);
        assert!(std::fs::read_to_string(d.join("a.qrc")).unwrap().contains("<file>qml/Number.qml</file>"));
        assert!(super::complete_qml_resources(&d).is_empty());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    #[ignore]
    fn sottomoduli_veri() {
        let a = std::env::var("CI_ARCHIVIO").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = crate::runner::Ctx::new(tx, Default::default());
        let r = super::prepare(&a, &ctx);
        while let Ok(m) = rx.try_recv() {
            if let crate::runner::Msg::Line(l) = m {
                println!("{l}");
            }
        }
        let r = r.unwrap();
        println!("PROGETTO {} mancanti {:?}", r.display(), super::missing_submodules(&r));
    }
}
