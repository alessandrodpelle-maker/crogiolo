//! Creazione dei pacchetti: .deb, .rpm e AppImage.
//!
//! Il programma compilato viene prima installato come utente normale in una cartella di
//! appoggio («staging», con DESTDIR): niente root e niente file sparsi nel sistema.
//! Da lì ogni formato crea il suo pacchetto. La password serve solo se poi si sceglie di
//! installare il .deb.

use std::path::{Path, PathBuf};

use crate::detect::{BUILD_DIR, BuildSystem};
use crate::runner::{Ctx, Step, run_steps};

/// Prefisso usato per compilare: i pacchetti installano in /usr/local, così non si
/// scontrano con i file dei pacchetti della distribuzione.
pub const PREFIX: &str = "/usr/local";
const DESCRIPTION: &str = "Compilato da sorgente con Crogiolo";

/// URL ufficiale di linuxdeploy (include il plugin che crea l'AppImage): una versione
/// fissa, non «continuous», così l'impronta SHA-256 qui sotto resta valida.
const LINUXDEPLOY_URL: &str = "https://github.com/linuxdeploy/linuxdeploy/releases/download/1-alpha-20251107-1/linuxdeploy-x86_64.AppImage";
/// Impronta SHA-256 di quel file: se non coincide, il file non si usa.
const LINUXDEPLOY_SHA256: &str = "c20cd71e3a4e3b80c3483cef793cda3f4e990aca14014d23c544ca3ce1270b4d";
/// Plugin ufficiale per i programmi Qt: mette nell'AppImage plugin di Qt e moduli QML.
const LINUXDEPLOY_QT_URL: &str = "https://github.com/linuxdeploy/linuxdeploy-plugin-qt/releases/download/1-alpha-20250213-1/linuxdeploy-plugin-qt-x86_64.AppImage";
const LINUXDEPLOY_QT_SHA256: &str =
    "15106be885c1c48a021198e7e1e9a48ce9d02a86dd0a1848f00bdbf3c1c92724";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    Deb,
    Rpm,
    AppImage,
    /// Installazione diretta in /usr/local, senza pacchetto.
    Direct,
}

impl Format {
    pub const ALL: [Format; 4] = [Format::Deb, Format::Rpm, Format::AppImage, Format::Direct];

    pub fn label(self) -> &'static str {
        match self {
            Format::Deb => "Pacchetto .deb (Debian, Ubuntu, Mint, MX…)",
            Format::Rpm => "Pacchetto .rpm (Fedora, openSUSE…)",
            Format::AppImage => "AppImage (portabile, nessuna installazione)",
            Format::Direct => "Nessun pacchetto: installa direttamente in /usr/local",
        }
    }
}

/// Dati del pacchetto scelti dall'utente.
#[derive(Clone, Debug, Default)]
pub struct Meta {
    pub name: String,
    pub version: String,
    /// Pacchetti che servono all'avvio (moduli QML, plugin Qt…): dpkg-shlibdeps non li vede.
    pub runtime: Vec<String>,
}

fn work_dir(dir: &Path) -> PathBuf {
    dir.join("_pkg-ci")
}

pub fn staging_dir(dir: &Path) -> PathBuf {
    work_dir(dir).join("root")
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

/// Toglie le cartelle vuote sotto `dir` (non `dir` stessa).
fn remove_empty_dirs(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())) {
        remove_empty_dirs(&e.path());
        // Fallisce, com'è giusto, se dentro c'è qualcosa.
        let _ = std::fs::remove_dir(e.path());
    }
}

/// Installazione che non ha lasciato programmi nella cartella di staging: il Makefile ignora
/// DESTDIR e ha scritto nel sistema (nel contenitore si recuperano i file appena arrivati), oppure
/// il progetto non installa niente (si prendono i programmi compilati).
fn rescue_install(dir: &Path, root: &Path, started: std::time::SystemTime, ctx: &Ctx) {
    let mut files = list_files(root);
    // DESTDIR usata solo da una parte dei comandi: il programma è al suo posto, ma i dati sono
    // finiti in /usr/local. Qui nel contenitore il programma li troverebbe, su un altro PC no.
    if !files.is_empty() && crate::container::inside() {
        let n = take_from_system(&["/usr/local", "/opt"], root, started);
        if n > 0 {
            ctx.line(format!("  Una parte dei file ({n}) è stata installata direttamente nel sistema (ignora DESTDIR): li recupero."));
            files = list_files(root);
        }
    }
    let has = |s: &str| files.iter().any(|f| format!("/{}", f.display()).contains(s));
    // Una libreria con i suoi programmi di contorno, compilati ma dimenticati dall'installazione:
    // la prova è la pagina di manuale installata con lo stesso nome.
    if !["/bin/", "/sbin/", "/games/", "/libexec/"].iter().any(|s| has(s)) {
        let manuals = manual_names(&files);
        let forgotten: Vec<PathBuf> = if manuals.is_empty() {
            vec![]
        } else {
            built_programs(dir)
                .into_iter()
                .filter(|p| p.file_name().is_some_and(|n| manuals.contains(&n.to_string_lossy().to_string())))
                .collect()
        };
        if !forgotten.is_empty() {
            copy_programs(forgotten, root, ctx);
            return;
        }
    }
    // Programmi già al loro posto, oppure una libreria o un componente: niente da recuperare.
    if ["/bin/", "/sbin/", "/games/", "/lib/", "/lib64/", "/libexec/", "/include/", "/extensions/"].iter().any(|s| has(s)) {
        return;
    }
    if files.is_empty() && crate::container::inside() {
        let n = take_from_system(&["/usr", "/opt", "/etc"], root, started);
        if n > 0 {
            ctx.line(format!("  Il progetto installa direttamente nel sistema (ignora DESTDIR): nel contenitore recupero i {n} file installati."));
            return;
        }
    }
    copy_programs(built_programs(dir), root, ctx);
}

/// Programmi arrivati direttamente nel sistema (l'installazione ignora DESTDIR).
fn installed_since(started: std::time::SystemTime) -> bool {
    let from = started - std::time::Duration::from_secs(1);
    ["/usr/local/bin", "/usr/local/sbin", "/usr/local/games"].iter().any(|d| {
        std::fs::read_dir(d).into_iter().flatten().flatten().any(|e| {
            use std::os::unix::fs::MetadataExt;
            e.metadata().is_ok_and(|m| m.is_file() && m.ctime() >= from.duration_since(std::time::UNIX_EPOCH).map_or(i64::MAX, |t| t.as_secs() as i64))
        })
    })
}

/// Copia nella cartella di staging i file arrivati nel sistema dopo `started`, se lì non ci sono
/// già. Restano fuori gli indici che il sistema aggiorna da solo.
fn take_from_system(dirs: &[&str], root: &Path, started: std::time::SystemTime) -> usize {
    let since = started.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let mut find = std::process::Command::new("find");
    find.args(dirs)
        .args(["-xdev", "(", "-type", "f", "-o", "-type", "l", ")", "-newerct"])
        .arg(format!("@{since}"))
        .args(["-not", "-path", "*/__pycache__/*"]);
    for name in ["*.cache", "gschemas.compiled"] {
        find.args(["-not", "-name", name]);
    }
    let Ok(o) = find.output() else { return 0 };
    let mut n = 0;
    for p in String::from_utf8_lossy(&o.stdout).lines() {
        let dest = root.join(p.trim_start_matches('/'));
        if std::fs::symlink_metadata(&dest).is_ok() {
            continue;
        }
        if let Some(d) = dest.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        n += usize::from(std::process::Command::new("cp").arg("-a").arg(p).arg(&dest).status().is_ok_and(|s| s.success()));
    }
    n
}

/// Nomi dei programmi descritti dalle pagine di manuale installate (sezioni 1, 6 e 8).
fn manual_names(files: &[PathBuf]) -> Vec<String> {
    files
        .iter()
        .filter(|f| {
            f.parent().and_then(|d| d.file_name()).is_some_and(|d| matches!(&*d.to_string_lossy(), "man1" | "man6" | "man8"))
        })
        .filter_map(|f| {
            let n = f.file_name()?.to_string_lossy().trim_end_matches(".gz").to_string();
            n.rsplit_once('.').map(|(n, _)| n.to_string())
        })
        .collect()
}

fn copy_programs(programs: Vec<PathBuf>, root: &Path, ctx: &Ctx) {
    if programs.is_empty() {
        return;
    }
    let bin = root.join(&PREFIX[1..]).join("bin");
    let mut names = Vec::new();
    let mut from = String::new();
    for p in programs {
        let Some(n) = p.file_name() else { continue };
        if std::fs::create_dir_all(&bin).is_ok() && std::fs::copy(&p, bin.join(n)).is_ok() {
            names.push(n.to_string_lossy().to_string());
            from.push_str(&format!("{}\n", p.display()));
        }
    }
    // Serve a portable_layout, se il programma così non parte.
    if let Some(work) = root.parent() {
        let _ = std::fs::write(work.join(NOT_INSTALLED), from);
    }
    ctx.line(format!("  Il progetto non installa i suoi programmi: li prendo da dove sono stati compilati ({}).", names.join(", ")));
}

/// Elenco dei programmi presi da dove sono stati compilati.
const NOT_INSTALLED: &str = "programmi-non-installati";

/// Un progetto senza installazione si usa dalla sua cartella: lì il programma trova immagini,
/// configurazione e dati. Se da solo non parte, nell'AppImage si rifà quella cartella (senza
/// sorgenti e file intermedi) e il programma si avvia da lì. Ritorna quanti file di dati ha messo.
fn portable_layout(dir: &Path, root: &Path) -> usize {
    use std::os::unix::fs::PermissionsExt;
    const SOURCES: &[&str] = &[
        "c", "h", "cc", "cpp", "cxx", "hh", "hpp", "hxx", "inl", "s", "asm", "o", "a", "d", "lo", "la", "obj", "gch", "pro", "pri", "ui", "qrc", "ts",
        "m4", "ac", "am", "in", "cmake", "mk", "sln", "vcxproj", "filters", "rc", "psd", "xcf", "md", "log", "java", "patch", "diff", "tgz", "zip",
    ];
    let list = root.parent().map(|w| w.join(NOT_INSTALLED));
    let Some(text) = list.as_ref().and_then(|l| std::fs::read_to_string(l).ok()) else { return 0 };
    let usr = root.join(&PREFIX[1..]);
    let home = Path::new("lib/compila-installa-programma");
    let mut n = 0;
    let mut size = 0;
    for rel in list_files(dir) {
        let low = rel.to_string_lossy().to_lowercase();
        let skip_dir = low.split('/').any(|p| p.starts_with('.') || p.starts_with("_pkg-ci") || matches!(p, "debian" | "android" | "cmakefiles" | "tests" | "test"));
        let ext = rel.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let from = dir.join(&rel);
        if skip_dir || SOURCES.contains(&ext.as_str()) || low.ends_with("makefile") || (ext.is_empty() && is_elf(&from)) {
            continue;
        }
        size += std::fs::metadata(&from).map(|m| m.len()).unwrap_or(0);
        if size > 400_000_000 {
            break;
        }
        let to = usr.join(home).join(&rel);
        if std::fs::create_dir_all(to.parent().unwrap_or(&usr)).is_ok() && std::fs::copy(&from, &to).is_ok() {
            n += 1;
        }
    }
    if n == 0 {
        return 0;
    }
    for p in text.lines().map(Path::new) {
        let (Some(name), Ok(rel)) = (p.file_name().map(|n| n.to_string_lossy().to_string()), p.strip_prefix(dir)) else { continue };
        // Nella cartella di compilazione a parte ci sono solo i programmi: i dati sono nei sorgenti.
        let rel = rel.strip_prefix(BUILD_DIR).unwrap_or(rel);
        let to = usr.join(home).join(rel);
        let bin = usr.join("bin").join(&name);
        if std::fs::create_dir_all(to.parent().unwrap_or(&usr)).is_err() || std::fs::rename(&bin, &to).is_err() {
            continue;
        }
        let script = format!(
            "#!/bin/sh\n# Il programma si aspetta di partire dalla sua cartella, dove stanno i suoi dati\n\
             d=$(dirname \"$(readlink -f \"$0\")\")/../{home}\n\
             [ $# = 0 ] && cd \"$d\"\nexec \"$d/{rel}\" \"$@\"\n",
            home = home.display(),
            rel = rel.display()
        );
        if std::fs::write(&bin, script).is_ok() {
            let _ = std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755));
        }
    }
    let _ = list.map(std::fs::remove_file);
    n
}

/// Programmi ELF compilati nella cartella del progetto, senza prove, esempi e controlli di
/// configurazione.
fn built_programs(dir: &Path) -> Vec<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let mut out: Vec<PathBuf> = Vec::new();
    for rel in list_files(dir) {
        let s = rel.to_string_lossy().to_lowercase();
        if rel.extension().is_some()
            || s.starts_with("_pkg-ci")
            || ["cmakefiles", "test", "example", "demo", "bench", "sample", "meson-private", ".git/", "third_party", "3rdparty", "external/"]
                .iter()
                .any(|x| s.contains(x))
        {
            continue;
        }
        let p = dir.join(&rel);
        if std::fs::symlink_metadata(&p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            && is_elf(&p)
            && !out.iter().any(|o| o.file_name() == p.file_name())
        {
            out.push(p);
        }
    }
    out
}

/// Collegamenti che il progetto crea con il percorso intero («bin/foo → /usr/local/share/foo/foo.py»):
/// nella cartella di staging e nell'AppImage non portano da nessuna parte, si fanno relativi.
fn relative_links(root: &Path) {
    for rel in list_files(root) {
        let link = root.join(&rel);
        let Ok(target) = std::fs::read_link(&link) else { continue };
        let Ok(inside) = target.strip_prefix("/") else { continue };
        if std::fs::symlink_metadata(root.join(inside)).is_err() {
            continue;
        }
        // Solo la parte diversa del percorso: «usr/local» poi diventa «usr» nell'AppImage.
        let same = rel.components().zip(inside.components()).take_while(|(a, b)| a == b).count();
        let up = "../".repeat(rel.components().count() - 1 - same.min(rel.components().count() - 1));
        let rest: PathBuf = inside.components().skip(same).collect();
        if std::fs::remove_file(&link).is_ok() {
            let _ = std::os::unix::fs::symlink(format!("{up}{}", rest.display()), &link);
        }
        // «bin/gioco → share/gioco/gioco.py» installato come un dato, senza permesso di avvio.
        let real = root.join(inside);
        if rel.components().any(|c| c.as_os_str() == "bin" || c.as_os_str() == "games")
            && std::fs::read(&real).is_ok_and(|b| b.starts_with(b"#!"))
            && let Ok(m) = std::fs::metadata(&real)
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&real, std::fs::Permissions::from_mode(m.permissions().mode() | 0o111));
        }
    }
}

/// Comandi che installano il programma compilato nella cartella di staging (come utente).
/// Per Cargo restituisce None: i file li copia [`stage`] direttamente.
fn stage_steps(sys: BuildSystem, dir: &Path, root: &Path) -> Result<Option<Vec<Step>>, String> {
    let d = Some(dir.to_path_buf());
    let r = root.display().to_string();
    let user =
        |title: &str, prog: &str, args: Vec<String>| Step::user(title, prog, args, d.clone());
    Ok(Some(match sys {
        BuildSystem::Cargo | BuildSystem::Go => return Ok(None),
        BuildSystem::QMake => vec![user(
            "Installazione nella cartella di staging (make install)",
            "make",
            vec!["install".into(), format!("INSTALL_ROOT={r}"), format!("DESTDIR={r}")],
        )],
        BuildSystem::Meson => vec![user(
            "Installazione nella cartella di staging (meson)",
            "meson",
            vec![
                "install".into(),
                "-C".into(),
                BUILD_DIR.into(),
                "--no-rebuild".into(),
                "--destdir".into(),
                r,
            ],
        )],
        BuildSystem::CMake => vec![
            user(
                "Installazione nella cartella di staging (cmake)",
                "cmake",
                // Chi chiama make durante l'installazione se lo aspetta nella cartella di compilazione.
                if crate::detect::cmake_calls_make(dir) { s(&["--build", BUILD_DIR, "--target", "install"]) } else { s(&["--install", BUILD_DIR]) },
            )
            .env("DESTDIR", &r),
        ],
        BuildSystem::Waf => vec![user(
            "Installazione nella cartella di staging (waf)",
            "python3",
            vec!["./waf".into(), "install".into(), format!("--destdir={r}")],
        )],
        BuildSystem::Autotools | BuildSystem::Autogen => vec![user(
            "Installazione nella cartella di staging (make install)",
            "make",
            vec!["install".into(), format!("DESTDIR={r}")],
        )],
        BuildSystem::Makefile => vec![user(
            "Installazione nella cartella di staging (make install)",
            "make",
            [
                vec!["install".into(), format!("PREFIX={PREFIX}"), format!("DESTDIR={r}")],
                crate::detect::gnustep_args(dir),
                crate::detect::make_shell(dir),
            ]
            .concat(),
        )],
        BuildSystem::Python | BuildSystem::Unknown => {
            return Err("con questo sistema di compilazione non posso creare pacchetti".into());
        }
    }))
}

/// File e cartelle del sistema che l'installazione del progetto vuole copiare e non trova (Blender
/// con il modulo Python Cython): si installa il pacchetto che li ha. Per una cartella che nessuno
/// ha ne basta una vuota, così l'installazione arriva in fondo con tutto il resto.
fn provide_install_files(output: &[String], ctx: &Ctx) -> bool {
    use crate::deps::Missing;
    let mut done = false;
    for p in crate::bundled::uninstallable(output) {
        let path = Path::new(&p);
        if path.exists() {
            continue;
        }
        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let missing = if p.contains("/dist-packages/") || p.contains("/site-packages/") {
            Missing::PyModule(name.trim_end_matches(".py").to_string())
        } else {
            Missing::File(p.clone())
        };
        ctx.line(format!("  L'installazione del progetto vuole copiare anche {p}, che qui non c'è."));
        let packages = crate::chosen_packages(&crate::deps::resolve(&[missing]));
        if !packages.is_empty() {
            crate::install_for_build(packages, "Installazione di ciò che il progetto copia nel programma", ctx);
        }
        if path.exists() {
            done = true;
        } else if !name.contains('.') && std::fs::create_dir_all(path).is_ok() {
            ctx.line("  Nessun pacchetto la porta: la creo vuota, il resto dell'installazione non ne ha bisogno.");
            done = true;
        }
    }
    done
}

/// Svuota la cartella di staging e ci installa il programma. Ritorna la cartella.
pub fn stage(sys: BuildSystem, dir: &Path, ctx: &Ctx) -> Option<PathBuf> {
    let root = staging_dir(dir);
    if root.exists()
        && let Err(e) = std::fs::remove_dir_all(&root)
    {
        ctx.line(format!("✘ Non posso svuotare {}: {e}", root.display()));
        return None;
    }
    if let Err(e) = std::fs::create_dir_all(&root) {
        ctx.line(format!("✘ Non posso creare {}: {e}", root.display()));
        return None;
    }
    if sys == BuildSystem::Python {
        if !stage_python(dir, &root, ctx) {
            return None;
        }
        distro_layout(dir, &root, ctx);
        let menu = add_project_menu(dir, &root);
        if !menu.is_empty() {
            ctx.line(format!("✔ Voce di menù e icona prese dai file del progetto: {}", menu.join(", ")));
        }
        let n = list_files(&root).len();
        ctx.line(format!("✔ {n} file pronti per il pacchetto"));
        return Some(root);
    }
    match stage_steps(sys, dir, &root) {
        Err(e) => {
            ctx.line(format!("✘ {e}"));
            return None;
        }
        Ok(Some(steps)) => {
            ctx.take_output();
            // Molti Makefile copiano i file senza creare prima le cartelle: su un sistema vero
            // ci sono già. Nel contenitore anche in /usr/local, per chi ignora DESTDIR.
            if matches!(sys, BuildSystem::Makefile | BuildSystem::Autotools) {
                for d in ["bin", "sbin", "lib", "libexec", "etc", "games", "include", "share/man/man1", "share/applications", "share/icons", "share/pixmaps", "share/doc"] {
                    let _ = std::fs::create_dir_all(root.join(&PREFIX[1..]).join(d));
                    if crate::container::inside() {
                        let _ = std::fs::create_dir_all(Path::new(PREFIX).join(d));
                    }
                }
            }
            let started = std::time::SystemTime::now();
            let mut ok = run_steps(&steps, ctx);
            let mut failed = ctx.take_output();
            // L'installazione copia nel programma anche file del sistema che qui non ci sono.
            for _ in 0..4 {
                if ok || !crate::container::inside() || !provide_install_files(&failed, ctx) {
                    break;
                }
                ok = run_steps(&steps, ctx);
                failed = ctx.take_output();
            }
            if !ok {
                let no_rule = failed.iter().any(|l| l.contains("No rule to make target") && l.contains("install"));
                // Con i programmi già al loro posto manca solo un passo finale (nodi in /dev,
                // utenti, servizi: cose da root che a un'AppImage non servono).
                let programs = list_files(&root).iter().any(|f| {
                    let f = format!("/{}", f.display());
                    ["/bin/", "/sbin/", "/games/"].iter().any(|d| f.contains(d))
                }) || crate::container::inside() && installed_since(started);
                if !(no_rule || programs || sys == BuildSystem::Makefile) || ctx.cancel.load(std::sync::atomic::Ordering::SeqCst) {
                    return None;
                }
                ctx.line(if no_rule {
                    "  Il progetto non ha l'installazione: prendo i programmi dalla cartella in cui sono stati compilati."
                } else {
                    "  ⚠ L'installazione del progetto si è fermata prima della fine: uso i file già installati e i programmi compilati."
                });
            }
            rescue_install(dir, &root, started, ctx);
            relative_links(&root);
            if matches!(sys, BuildSystem::Makefile | BuildSystem::Autotools) {
                remove_empty_dirs(&root);
            }
        }
        Ok(None) => {
            let from = if sys == BuildSystem::Go { crate::detect::GO_BUILD } else { "target/release" };
            ctx.line("▶ Copia degli eseguibili");
            let bin = root.join(&PREFIX[1..]).join("bin");
            match copy_cargo_binaries(&dir.join(from), &bin) {
                Ok(0) => {
                    ctx.line(format!("✘ Nessun eseguibile in {from}: hai compilato?"));
                    return None;
                }
                Ok(n) => {
                    if sys == BuildSystem::Go
                        && n == 1
                        && let Some(name) = rename_generic(&bin, &crate::detect::guess_name_version(dir, sys).0)
                    {
                        ctx.line(format!("  Il programma prende il nome del progetto: {name}"));
                    }
                    ctx.line(format!("✔ {n} eseguibili copiati"));
                    let added = crate::beside::place(dir, &root.join(&PREFIX[1..]), &crate::detect::guess_name_version(dir, sys).0, false);
                    if !added.is_empty() {
                        ctx.line(format!("✔ Il programma cerca questi suoi file accanto a sé e nessuno li installa: li metto insieme a lui ({})", added.join(", ")));
                    }
                }
                Err(e) => {
                    ctx.line(format!("✘ Copia non riuscita: {e}"));
                    return None;
                }
            }
        }
    }
    let menu = add_project_menu(dir, &root);
    if !menu.is_empty() {
        ctx.line(format!(
            "✔ Voce di menù e icona prese dai file del progetto (il sistema di compilazione non le installa): {}",
            menu.join(", ")
        ));
    }
    let extra = add_debian_install(dir, &root);
    if extra > 0 {
        ctx.line(format!(
            "✔ {extra} file in più indicati in debian/install (il sistema di compilazione non li installa: .desktop, icone, dati, traduzioni…)"
        ));
    }
    distro_layout(dir, &root, ctx);
    let files = list_files(&root);
    if files.is_empty() {
        ctx.line("✘ L'installazione non ha prodotto file. Il Makefile del progetto forse ignora DESTDIR: prova «Nessun pacchetto».");
        return None;
    }
    ctx.line(format!("✔ {} file pronti per il pacchetto", files.len()));
    Some(root)
}

/// Molti programmi in Rust, Go o con un semplice Makefile hanno il .desktop e l'icona nei
/// sorgenti ma nessuno li installa: il programma non comparirebbe nel menù. Se nello staging
/// non c'è un .desktop, si prende dal progetto quello che avvia un programma installato, con
/// la sua icona. Ritorna i file aggiunti.
fn add_project_menu(dir: &Path, root: &Path) -> Vec<String> {
    let usr = root.join(&PREFIX[1..]);
    // Non contano quelli tra i dati del programma, in lib/<nome> (Blue Recorder).
    let has_desktop = list_files(root).iter().any(|f| f.extension().is_some_and(|x| x == "desktop") && !f.starts_with(Path::new(&PREFIX[1..]).join("lib")));
    if has_desktop {
        return vec![];
    }
    let files = menu_files(dir);
    let mut added = Vec::new();
    for d in files.iter().filter(|p| p.extension().is_some_and(|x| x == "desktop")) {
        let Ok(text) = std::fs::read_to_string(d) else { continue };
        let Some(prog) = desktop_value(&text, "Exec").and_then(|e| exec_program(&e)) else { continue };
        if desktop_value(&text, "Type").as_deref() != Some("Application") {
            continue;
        }
        if !usr.join("bin").join(&prog).is_file() {
            if !add_start_script(&d.with_file_name(&prog), &usr.join("bin")) {
                continue;
            }
            added.push(prog);
        }
        let apps = usr.join("share/applications");
        let Some(name) = d.file_name() else { continue };
        if std::fs::create_dir_all(&apps).is_err() || std::fs::write(apps.join(name), &text).is_err() {
            continue;
        }
        added.push(name.to_string_lossy().to_string());
        // Icona con lo stesso nome (senza percorso né estensione); l'SVG, o il PNG più grande.
        let icon = desktop_value(&text, "Icon").unwrap_or_default();
        let icon = icon.rsplit('/').next().unwrap_or("").trim_end_matches(".png").trim_end_matches(".svg").to_string();
        if let Some(file) = put_icon(&files, &icon, &usr) {
            added.push(file);
        }
    }
    added
}

/// File .desktop e immagini nei sorgenti, dove possono stare la voce di menù e l'icona.
fn menu_files(dir: &Path) -> Vec<PathBuf> {
    fn walk(d: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        const SKIP: &[&str] = &["target", "vendor", "node_modules", "test", "tests", "testdata", "example", "examples", "debian", "flatpak", "snap"];
        let Ok(rd) = std::fs::read_dir(d) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let n = e.file_name().to_string_lossy().to_lowercase();
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                if depth > 0 && !n.starts_with(['.', '_']) && !SKIP.contains(&n.as_str()) {
                    walk(&p, depth - 1, out);
                }
            } else if [".desktop", ".svg", ".png"].iter().any(|x| n.ends_with(x)) {
                out.push(p);
            }
        }
    }
    let mut files = Vec::new();
    walk(dir, 5, &mut files);
    files.sort();
    files
}

/// Copia in `usr` l'icona con questo nome presa dai sorgenti: l'SVG, o il PNG quadrato più grande.
fn put_icon(files: &[PathBuf], icon: &str, usr: &Path) -> Option<String> {
    let (w, p) = files
        .iter()
        // Anche con la misura nel nome («unetbootin_512.png»).
        .filter(|p| {
            let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let sized = |r: &str| r.starts_with(['_', '-']) && r.len() > 1 && r[1..].chars().all(|c| c.is_ascii_digit() || c == 'x');
            !icon.is_empty() && stem.strip_prefix(icon).is_some_and(|r| r.is_empty() || sized(r))
        })
        .filter_map(|p| match p.extension()?.to_str()? {
            "svg" => Some((u32::MAX, p)),
            "png" => png_size(p).filter(|(w, h)| w == h).map(|(w, _)| (w, p)),
            _ => None,
        })
        .max_by_key(|(w, _)| *w)?;
    let (sub, ext) = if w == u32::MAX { ("scalable".to_string(), "svg") } else { (format!("{w}x{w}"), "png") };
    let to = usr.join("share/icons/hicolor").join(sub).join("apps");
    let file = format!("{icon}.{ext}");
    (std::fs::create_dir_all(&to).is_ok() && std::fs::copy(p, to.join(&file)).is_ok()).then_some(file)
}

/// Lo script che il .desktop avvia, accanto a lui nei sorgenti (UNetbootin: «unetbootin_asroot», che
/// chiede la password e poi apre il programma): si installa se nomina un programma installato.
fn add_start_script(script: &Path, bin: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let Ok(text) = std::fs::read_to_string(script) else { return false };
    let shell = text.lines().next().is_some_and(|l| l.starts_with("#!") && l.trim_end().ends_with("sh"));
    let starts = text
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .flat_map(|l| l.split(|c: char| c.is_whitespace() || "\"';&|()`".contains(c)))
        .map(|w| w.rsplit('/').next().unwrap_or(w))
        .any(|w| w.len() > 1 && bin.join(w).is_file());
    let to = bin.join(script.file_name().unwrap_or_default());
    shell && starts && std::fs::write(&to, &text).is_ok() && std::fs::set_permissions(&to, std::fs::Permissions::from_mode(0o755)).is_ok()
}

/// Larghezza e altezza di un PNG (dall'intestazione).
fn png_size(p: &Path) -> Option<(u32, u32)> {
    use std::io::Read;
    let mut b = [0u8; 24];
    std::fs::File::open(p).ok()?.read_exact(&mut b).ok()?;
    if &b[..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let n = |i: usize| u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    Some((n(16), n(20)))
}

/// File che il progetto installa solo con le sue regole Debian (debian/install,
/// debian/<pacchetto>.install: «sorgente… cartella»), non con cmake/meson/make install.
/// Si copiano nello staging se non ci sono già; «usr/…» va sotto il prefisso usato
/// (così entrano anche nell'AppImage). Ritorna quanti file ha aggiunto.
pub fn add_debian_install(dir: &Path, root: &Path) -> usize {
    add_install_lists(&dir.join("debian"), dir, root)
}

/// Lo script con cui la distro avvia il programma (dati iniziali nella cartella personale).
fn distro_starter(dir: &Path, root: &Path, ctx: &Ctx) -> bool {
    let (Some(src), Some(deb)) = (crate::builddep::current(), crate::builddep::current_debian(dir)) else { return false };
    let added = crate::starter::add(&deb, &src.version, root);
    if !added.is_empty() {
        ctx.line(format!(
            "  Correzione: la distro avvia il programma con uno script che ne prepara i dati ({}); lo includo, adattato all'AppImage",
            added.join(", ")
        ));
    }
    !added.is_empty()
}

/// Il progetto non installa programmi, ma la distro ne fa un pacchetto copiando i file da sé.
fn distro_layout(dir: &Path, root: &Path, ctx: &Ctx) {
    if entry_candidates(root) > 0 {
        return;
    }
    let Some(deb) = crate::builddep::current_debian(dir) else { return };
    let n = run_distro_install(&deb, dir, root, ctx) + add_install_lists(&deb, dir, root) + add_links(&deb, root);
    if n > 0 {
        ctx.line(format!("✔ Il progetto non installa nessun programma: {n} file messi al loro posto come fa la distro"));
    }
}

/// I comandi di installazione scritti a mano in debian/rules, in una cartella provvisoria da cui
/// i file passano nello staging («usr/…» sotto il prefisso usato). Ritorna quanti file.
fn run_distro_install(deb: &Path, dir: &Path, root: &Path, ctx: &Ctx) -> usize {
    let tmp = dir.join(BUILD_DIR).join("installazione-distro");
    let _ = std::fs::remove_dir_all(&tmp);
    let rules = std::fs::read_to_string(deb.join("rules")).unwrap_or_default();
    let cmds = crate::recipe::install_commands(&rules, &tmp.display().to_string());
    if cmds.is_empty() || std::fs::create_dir_all(tmp.join("usr/bin")).is_err() {
        return 0;
    }
    let script = cmds.join("\n");
    // Un comando che non riesce (file con un altro nome) non ferma gli altri.
    let step = Step::user("Installazione con i comandi della distro", "sh", vec!["-xc".into(), script], Some(dir.to_path_buf()));
    let _ = run_steps(&[step], ctx);
    let mut n = 0;
    for f in list_files(&tmp) {
        let to = match f.strip_prefix("usr") {
            Ok(r) => root.join(&PREFIX[1..]).join(r),
            Err(_) => root.join(&f),
        };
        if to.symlink_metadata().is_err()
            && std::fs::create_dir_all(to.parent().unwrap_or(root)).is_ok()
            && std::fs::rename(tmp.join(&f), &to).is_ok()
        {
            n += 1;
        }
    }
    let _ = std::fs::remove_dir_all(&tmp);
    n
}

/// Programmi avviabili nello staging.
fn entry_candidates(root: &Path) -> usize {
    let dirs = [root.join(&PREFIX[1..]), root.join("usr")];
    dirs.iter().flat_map(|u| ["bin", "sbin", "games", "libexec"].map(|d| list_files(&u.join(d)).len())).sum()
}

/// Collegamenti di debian/<pacchetto>.links («usr/share/prog/prog.py usr/bin/prog»).
fn add_links(deb: &Path, root: &Path) -> usize {
    let Ok(rd) = std::fs::read_dir(deb) else { return 0 };
    let mut added = 0;
    for p in rd.flatten().map(|e| e.path()).filter(|p| p.file_name().is_some_and(|n| n == "links" || n.to_string_lossy().ends_with(".links"))) {
        for line in std::fs::read_to_string(&p).unwrap_or_default().lines() {
            let w: Vec<&str> = line.split('#').next().unwrap_or("").split_whitespace().map(|w| w.trim_start_matches('/')).collect();
            let [from, to] = w[..] else { continue };
            let (Some(from), Some(to)) = (from.strip_prefix("usr/"), to.strip_prefix("usr/")) else { continue };
            if line.contains(['$', '*']) || line.contains("..") {
                continue;
            }
            let usr = root.join(&PREFIX[1..]);
            let link = usr.join(to);
            if !usr.join(from).exists() || link.symlink_metadata().is_ok() {
                continue;
            }
            let _ = std::fs::create_dir_all(link.parent().unwrap_or(&usr));
            let up = "../".repeat(to.matches('/').count());
            if std::os::unix::fs::symlink(format!("{up}{from}"), &link).is_ok() {
                added += 1;
            }
        }
    }
    added
}

fn add_install_lists(deb: &Path, dir: &Path, root: &Path) -> usize {
    let Ok(rd) = std::fs::read_dir(deb) else { return 0 };
    let lists: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.file_name().is_some_and(|n| n == "install" || n.to_string_lossy().ends_with(".install")))
        .collect();
    let mut added = 0;
    for list in lists {
        let Ok(text) = std::fs::read_to_string(&list) else { continue };
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or("").trim();
            let words: Vec<&str> = line.split_whitespace().collect();
            // Una sola parola = file già installato in debian/tmp; variabili e righe
            // eseguibili (dh-exec) si saltano.
            if let [tree] = words[..]
                && !line.contains('$')
            {
                added += copy_ready_tree(dir, tree, root);
            }
            if words.len() < 2 || line.contains('$') || line.contains("=>") {
                continue;
            }
            let dest_rel = words[words.len() - 1].trim_matches('/');
            if dest_rel.contains("..") {
                continue;
            }
            let dest_rel = match dest_rel.strip_prefix("usr/") {
                Some(rest) => format!("{}/{rest}", &PREFIX[1..]),
                None if dest_rel == "usr" => PREFIX[1..].to_string(),
                None => dest_rel.to_string(),
            };
            let dest_dir = root.join(&dest_rel);
            for pat in &words[..words.len() - 1] {
                if pat.contains("..") {
                    continue;
                }
                // «obj-*/helper»: obj-<architettura> è la cartella di compilazione di debhelper,
                // qui è la nostra.
                let in_build = pat
                    .split_once('/')
                    .filter(|(first, _)| first.starts_with("obj-") || *first == "build" || *first == "_build")
                    .map(|(_, rest)| expand_glob(&dir.join(BUILD_DIR), rest))
                    .unwrap_or_default();
                for src in expand_glob(dir, pat)
                    .into_iter()
                    .chain(expand_glob(&dir.join(BUILD_DIR), pat))
                    .chain(in_build)
                    // «debian/avvio usr/bin»: file scritti dalla distro stessa.
                    .chain(deb.parent().filter(|p| *p != dir && pat.starts_with("debian/")).map(|p| expand_glob(p, pat)).unwrap_or_default())
                {
                    let Some(name) = src.file_name() else { continue };
                    let dest = dest_dir.join(name);
                    if dest.exists() {
                        continue;
                    }
                    let _ = std::fs::create_dir_all(&dest_dir);
                    if std::process::Command::new("cp").arg("-a").arg(&src).arg(&dest).status().is_ok_and(|st| st.success()) {
                        added += if dest.is_dir() { list_files(&dest).len() } else { 1 };
                    }
                }
            }
        }
    }
    added
}

/// Riga di debian/install con una parola sola («usr», «etc»): il progetto tiene già i file
/// disposti come nel sistema e non ha altra installazione (molti programmi in Python). Si copiano
/// allo stesso percorso, non sotto il prefisso: tra loro si cercano in /usr/lib/<nome>.
fn copy_ready_tree(dir: &Path, tree: &str, root: &Path) -> usize {
    let tree = tree.trim_start_matches("./").trim_matches('/');
    let first = tree.split('/').next().unwrap_or("");
    if tree.contains("..") || !["usr", "etc", "opt", "lib", "bin", "sbin", "var"].contains(&first) {
        return 0;
    }
    let mut n = 0;
    for src in expand_glob(dir, tree) {
        let Ok(rel) = src.strip_prefix(dir) else { continue };
        // Un file o collegamento solo, oppure tutti quelli della cartella.
        let files: Vec<PathBuf> = if src.is_dir() && !src.is_symlink() {
            list_files(&src).into_iter().map(|f| rel.join(f)).collect()
        } else {
            vec![rel.to_path_buf()]
        };
        for f in files {
            let to = root.join(&f);
            if to.symlink_metadata().is_err()
                && to.parent().is_some_and(|d| std::fs::create_dir_all(d).is_ok())
                && std::process::Command::new("cp").arg("-a").arg(dir.join(&f)).arg(&to).status().is_ok_and(|s| s.success())
            {
                n += 1;
            }
        }
    }
    n
}

/// Lo script di avvio lancia il programma in sottofondo («/usr/lib/prog/prog.py &») e finisce
/// subito: l'AppImage si smonterebbe con il programma ancora aperto. Si aspetta che finisca.
fn wait_for_background(script: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(script) else { return false };
    let background = text.lines().map(str::trim).any(|l| !l.starts_with('#') && l.ends_with('&') && !l.ends_with("&&"));
    let ends = text.lines().map(str::trim).rfind(|l| !l.is_empty() && !l.starts_with('#')).unwrap_or("");
    background
        && !ends.starts_with("wait")
        && !ends.starts_with("exec ")
        && std::fs::write(script, format!("{}\n# crogiolo: l'AppImage resta aperta finché c'è il programma\nwait \"$!\"\n", text.trim_end())).is_ok()
}

/// Lo stesso per un avvio scritto in Python la cui ultima riga lancia il programma vero
/// («subprocess.Popen("/usr/lib/prog/prog")»).
fn wait_for_popen(script: &Path) -> bool {
    if !is_python_script(script) {
        return false;
    }
    let Ok(text) = std::fs::read_to_string(script) else { return false };
    let last = text.lines().rfind(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#')).unwrap_or("");
    if !(last.starts_with("subprocess.Popen(") || last.starts_with("Popen(")) || !last.trim_end().ends_with(')') {
        return false;
    }
    // Il risultato si tiene in una variabile: senza, Python lo butta via e con lui l'esito.
    let Some((before, _)) = text.rsplit_once(last) else { return false };
    let tail = "# crogiolo: l'AppImage resta aperta finché c'è il programma\n\
                import sys as _ci_sys\n_ci_sys.exit(1 if _ci_p.wait() else 0)\n";
    std::fs::write(script, format!("{before}_ci_p = {}\n{tail}", last.trim_end())).is_ok()
}

/// Percorso relativo con «*» e «?» solo nell'ultima parte (come nei file debian/install).
fn expand_glob(base: &Path, pat: &str) -> Vec<PathBuf> {
    let (parent, last) = match pat.rsplit_once('/') {
        Some((p, l)) => (base.join(p), l),
        None => (base.to_path_buf(), pat),
    };
    if !last.contains(['*', '?']) {
        let p = parent.join(last);
        return if p.exists() { vec![p] } else { vec![] };
    }
    let Ok(rd) = std::fs::read_dir(&parent) else { return vec![] };
    let mut v: Vec<PathBuf> = rd
        .flatten()
        .filter(|e| wildcard(last, &e.file_name().to_string_lossy()))
        .map(|e| e.path())
        .collect();
    v.sort();
    v
}

fn wildcard(pat: &str, name: &str) -> bool {
    fn m(p: &[char], n: &[char]) -> bool {
        match (p.first(), n.first()) {
            (None, None) => true,
            (Some('*'), _) => m(&p[1..], n) || (!n.is_empty() && m(p, &n[1..])),
            (Some('?'), Some(_)) => m(&p[1..], &n[1..]),
            (Some(a), Some(b)) if a == b => m(&p[1..], &n[1..]),
            _ => false,
        }
    }
    let p: Vec<char> = pat.chars().collect();
    let n: Vec<char> = name.chars().collect();
    m(&p, &n)
}

/// setup.cfg con «install-data=$base/share» (MyPaint): i dati dichiarati («icons», «applications»)
/// sono relativi a share, ma pip con --target li lascia in cima, tra i moduli. Si spostano le
/// cartelle del progetto che non sono moduli.
fn data_to_share(dir: &Path, build: &Path, info: &Path) {
    let cfg = std::fs::read_to_string(dir.join("setup.cfg")).unwrap_or_default();
    let in_share = cfg.lines().filter_map(|l| l.split_once('=')).any(|(k, v)| {
        k.trim().replace('_', "-") == "install-data" && v.trim().trim_end_matches('/').ends_with("/share")
    });
    if !in_share {
        return;
    }
    let read = |f: &str| std::fs::read_to_string(info.join(f)).unwrap_or_default();
    let modules = read("top_level.txt");
    let mut tops: Vec<String> = read("RECORD").lines().filter_map(|l| l.trim_start_matches("../").split_once('/').map(|(t, _)| t.to_string())).collect();
    tops.sort();
    tops.dedup();
    for t in tops {
        if t.ends_with(".dist-info") || modules.lines().any(|m| m.trim() == t) || ["bin", "games", "sbin", "share", "etc", "usr", ".."].contains(&t.as_str()) {
            continue;
        }
        let from = build.join(&t);
        if from.is_dir() && !from.join("__init__.py").exists() && copy_tree_skip(&from, &build.join("share").join(&t), &[]).is_ok() {
            let _ = std::fs::remove_dir_all(&from);
        }
    }
}

/// Progetto Python: la cartella preparata da pip (programma e dipendenze Python) va in
/// /usr/local/lib/<nome>/python; per ogni comando dichiarato (console_scripts, gui_scripts)
/// si scrive in /usr/local/bin un piccolo avvio che usa quella cartella. Gli avvii trovano la
/// cartella a partire dalla propria posizione, quindi funzionano anche dentro l'AppImage.
fn stage_python(dir: &Path, root: &Path, ctx: &Ctx) -> bool {
    ctx.line("▶ Preparazione del programma Python");
    let build = dir.join(crate::detect::PYTHON_BUILD);
    if !build.is_dir() {
        ctx.line("✘ Manca la compilazione (pip): premi prima «Compila».");
        return false;
    }
    unmark_requirements(&build);
    // Il progetto è il pacchetto chiesto a pip (file REQUESTED nella sua .dist-info).
    let infos: Vec<PathBuf> = std::fs::read_dir(&build)
        .map(|r| {
            r.flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == "dist-info"))
                .collect()
        })
        .unwrap_or_default();
    let Some(info) = infos
        .iter()
        .find(|p| p.join("REQUESTED").exists())
        .or(infos.first())
    else {
        ctx.line("✘ pip non ha preparato nessun pacchetto Python.");
        return false;
    };
    let dist = info
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let lib_name = python_lib_name(&dist);
    data_to_share(dir, &build, info);
    // Programmi messi dal progetto in «games» o «sbin»: sono comandi come quelli in «bin».
    for sub in ["games", "sbin"] {
        for e in std::fs::read_dir(build.join(sub)).into_iter().flatten().flatten() {
            let to = build.join("bin").join(e.file_name());
            if e.path().is_file() && !to.exists() && std::fs::create_dir_all(build.join("bin")).is_ok() {
                let _ = std::fs::rename(e.path(), to);
            }
        }
        let _ = std::fs::remove_dir(build.join(sub));
    }
    let mut main_script = None;
    if !info.join("entry_points.txt").exists() && !requested_files(&build).iter().any(|f| ["bin/", "games/"].iter().any(|d| f.contains(d))) {
        main_script = add_main_script(dir, &build, &lib_name);
    }
    let prefix = root.join(&PREFIX[1..]);
    let lib = prefix.join("lib").join(&lib_name).join("python");
    if let Err(e) = copy_tree_skip(&build, &lib, &["bin", "share", "etc", "__pycache__"]) {
        ctx.line(format!("✘ Copia non riuscita: {e}"));
        return false;
    }
    // Configurazione dichiarata con il percorso intero («/etc/programma»): pip la mette tra i moduli.
    if build.join("etc").is_dir()
        && let Err(e) = copy_tree_skip(&build.join("etc"), &root.join("etc"), &[])
    {
        ctx.line(format!("✘ Copia non riuscita: {e}"));
        return false;
    }
    // File di dati (icone, .desktop, manuali) dichiarati dal progetto.
    if build.join("share").is_dir()
        && let Err(e) = copy_tree_skip(&build.join("share"), &prefix.join("share"), &[])
    {
        ctx.line(format!("✘ Copia non riuscita: {e}"));
        return false;
    }
    let mut scripts = python_entry_points(
        &std::fs::read_to_string(info.join("entry_points.txt")).unwrap_or_default(),
    );
    // In «bin» possono esserci solo i comandi delle librerie (f2py di numpy): non contano.
    if scripts.is_empty() && !requested_files(&build).iter().any(|f| f.contains("bin/") || f.contains("games/")) {
        scripts = python_runnable(&build, &std::fs::read_to_string(info.join("RECORD")).unwrap_or_default());
        if scripts.is_empty() {
            scripts.extend(main_script);
        }
    }
    let bin = prefix.join("bin");
    if std::fs::create_dir_all(&bin).is_err() {
        ctx.line("✘ Non posso creare la cartella dei comandi");
        return false;
    }
    for (name, module, attr) in &scripts {
        let text = python_launcher(&lib_name, module, attr);
        let path = bin.join(name);
        use std::os::unix::fs::PermissionsExt;
        if std::fs::write(&path, text).is_err()
            || std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).is_err()
        {
            ctx.line(format!("✘ Non posso scrivere il comando {name}"));
            return false;
        }
    }
    let plain = match stage_python_scripts(&build, &prefix, &lib_name, &scripts) {
        Ok(v) => v,
        Err(e) => {
            ctx.line(format!("✘ Non posso scrivere i comandi: {e}"));
            return false;
        }
    };
    for name in modules_in_share(&prefix, &lib, &plain) {
        ctx.line(format!("  I comandi cercano i moduli in /usr/share/{name}: li metto anche lì, come fa la distro"));
    }
    if !plain.is_empty() {
        ctx.line(format!("✔ Comandi (script del progetto): {}", plain.join(", ")));
    } else if scripts.is_empty() {
        ctx.line(
            "⚠ Il progetto non dichiara comandi: il pacchetto conterrà solo la libreria Python.",
        );
    } else {
        ctx.line(format!(
            "✔ Comandi: {}",
            scripts
                .iter()
                .map(|(n, _, _)| n.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    true
}

/// Versione del progetto Python preparato da pip («yt_dlp-2026.12.12.dist-info» → 2026.12.12).
pub fn python_version(dir: &Path) -> Option<String> {
    let build = dir.join(crate::detect::PYTHON_BUILD);
    unmark_requirements(&build);
    std::fs::read_dir(&build)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|x| x == "dist-info") && p.join("REQUESTED").exists())
        .and_then(|p| {
            let n = p.file_name()?.to_string_lossy().to_string();
            let base = n.trim_end_matches(".dist-info").to_string();
            base.split_once('-').map(|(_, v)| v.to_string())
        })
}

/// «yt_dlp-2026.12.12.dist-info» → «yt-dlp».
fn python_lib_name(dist_info: &str) -> String {
    let base = dist_info.trim_end_matches(".dist-info");
    let name = base.split('-').next().unwrap_or(base);
    name.to_lowercase().replace(['_', '.'], "-")
}

/// Comandi dichiarati con «scripts=[…]» in setup.py (non come entry point): pip li mette in
/// bin/. Quelli Python si avviano con un comando che trova la libreria privata del programma;
/// gli altri si copiano come sono. Ritorna i nomi.
fn stage_python_scripts(build: &Path, prefix: &Path, lib_name: &str, entry: &[(String, String, String)]) -> std::io::Result<Vec<String>> {
    use std::os::unix::fs::PermissionsExt;
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(build.join("bin")) else { return Ok(out) };
    // I comandi delle librerie usate dal programma non si offrono: solo quelli del progetto.
    let own = requested_files(build);
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let src = e.path();
        if !src.is_file() || entry.iter().any(|(n, _, _)| *n == name) || !own.iter().any(|f| f.ends_with(&format!("bin/{name}")) || f.ends_with(&format!("games/{name}"))) {
            continue;
        }
        let dest = prefix.join("bin").join(&name);
        if is_python_script(&src) {
            let inner = prefix.join("lib").join(lib_name).join("comandi").join(&name);
            std::fs::create_dir_all(inner.parent().unwrap_or(prefix))?;
            std::fs::copy(&src, &inner)?;
            std::fs::write(&dest, python_script_launcher(lib_name, &name))?;
        } else {
            std::fs::copy(&src, &dest)?;
        }
        std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o755))?;
        out.push(name);
    }
    out.sort();
    Ok(out)
}

/// Script che avviano un file Python di /usr/share («python3 /usr/share/gufw/gufw/gufw.py»): la
/// distro installa lì i moduli (--install-lib), pip in una cartella sua. Il pacchetto Python va
/// messo anche dove lo script lo cerca. Ritorna i nomi delle cartelle riempite.
fn modules_in_share(prefix: &Path, lib: &Path, scripts: &[String]) -> Vec<String> {
    let mut done = Vec::new();
    for s in scripts {
        let Ok(text) = std::fs::read_to_string(prefix.join("bin").join(s)) else { continue };
        let words = text.split(|c: char| c.is_whitespace() || "\"'`;()".contains(c));
        for (name, rest) in words.filter_map(|w| w.strip_prefix("/usr/share/")).filter_map(|w| w.split_once('/')) {
            let Some((package, _)) = rest.split_once('/') else { continue };
            let to = prefix.join("share").join(name);
            if rest.ends_with(".py") && !rest.contains("..") && lib.join(rest).is_file() && !to.join(rest).exists()
                && copy_tree_skip(&lib.join(package), &to.join(package), &["__pycache__"]).is_ok()
            {
                done.push(name.to_string());
            }
        }
    }
    done
}

/// Anche le librerie prese da requirements.txt risultano «chieste» a pip: il segno resta solo al
/// progetto (la ruota preparata per prima), così i comandi delle librerie non sembrano i suoi.
fn unmark_requirements(build: &Path) {
    let wheel = std::fs::read_dir(build.with_file_name("ruota"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .find(|n| n.ends_with(".whl"));
    let Some(wheel) = wheel else { return };
    let own = format!("{}.dist-info", wheel.splitn(3, '-').take(2).collect::<Vec<_>>().join("-"));
    if !build.join(&own).is_dir() {
        return;
    }
    for e in std::fs::read_dir(build).into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().to_string();
        if n.ends_with(".dist-info") && n != own {
            let _ = std::fs::remove_file(e.path().join("REQUESTED"));
        }
    }
}

/// File installati dal progetto (non dalle sue dipendenze), dal RECORD del pacchetto chiesto a pip.
fn requested_files(build: &Path) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(build) else { return vec![] };
    rd.flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "dist-info") && p.join("REQUESTED").exists())
        .filter_map(|p| std::fs::read_to_string(p.join("RECORD")).ok())
        .flat_map(|t| t.lines().filter_map(|l| l.split(',').next().map(str::to_string)).collect::<Vec<_>>())
        .collect()
}

/// Lo script gira dentro quello di avvio: `sys.argv[0]` e `__file__` restano in usr/bin, da dove
/// molti programmi cercano ../share (MyPaint).
fn python_script_launcher(lib_name: &str, name: &str) -> String {
    format!(
        "#!/usr/bin/python3\n\
         # crogiolo: avvio del programma Python (cartella privata in ../lib/{lib_name})\n\
         import os, sys\n\
         _d = os.path.join(os.path.dirname(os.path.realpath(__file__)), \"..\", \"lib\", \"{lib_name}\")\n\
         sys.path.insert(0, os.path.join(_d, \"python\"))\n\
         _f = os.path.join(_d, \"comandi\", \"{name}\")\n\
         with open(_f, \"rb\") as _s:\n\
         \x20   _c = compile(_s.read(), _f, \"exec\")\n\
         exec(_c)\n"
    )
}

/// Comandi da entry_points.txt: (nome, modulo, attributo).
fn python_entry_points(text: &str) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    let mut section = "";
    for l in text.lines() {
        let l = l.trim();
        if let Some(sec) = l.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
            section = sec;
            continue;
        }
        if !matches!(section, "console_scripts" | "gui_scripts") {
            continue;
        }
        let Some((name, target)) = l.split_once('=') else {
            continue;
        };
        let target = target.split('[').next().unwrap_or("").trim();
        let (module, attr) = target.split_once(':').unwrap_or((target, ""));
        let name = name.trim();
        if !name.is_empty() && !name.contains('/') && !module.trim().is_empty() {
            out.push((
                name.to_string(),
                module.trim().to_string(),
                attr.trim().to_string(),
            ));
        }
    }
    out
}

/// Al posto della funzione da chiamare: il modulo si esegue intero, come «python -m nome».
const RUN_MODULE: &str = "«python -m»";

/// Progetto Python che non dichiara comandi ma si avvia con «python -m nome» (pacchetto con
/// `__main__.py`, o modulo da solo con «if __name__ == "__main__"»).
fn python_runnable(build: &Path, record: &str) -> Vec<(String, String, String)> {
    record
        .lines()
        .filter_map(|l| l.split(',').next())
        .filter_map(|f| {
            let module = f.strip_suffix("/__main__.py").or_else(|| {
                f.strip_suffix(".py").filter(|_| {
                    std::fs::read_to_string(build.join(f)).is_ok_and(|t| t.lines().any(|l| l.starts_with("if __name__") && l.contains("__main__")))
                })
            })?;
            let ok = !module.is_empty() && !module.contains(['/', '.']) && !["setup", "conftest", "tests", "test", "examples", "docs"].contains(&module);
            ok.then(|| (module.replace('_', "-"), module.to_string(), RUN_MODULE.to_string()))
        })
        .collect()
}

/// Il progetto si avvia dalla sua cartella («python3 main.py») e setup.py installa solo le
/// librerie: si aggiungono i file Python della cartella principale e le cartelle di dati, e il
/// comando prende il nome del progetto.
fn add_main_script(dir: &Path, build: &Path, name: &str) -> Option<(String, String, String)> {
    const NOT_MAIN: [&str; 7] = ["setup", "conftest", "test", "tests", "version", "noxfile", "tasks"];
    const DATA: [&str; 12] = ["resources", "resource", "res", "data", "icons", "images", "img", "assets", "ui", "qml", "locale", "translations"];
    let files: Vec<(String, PathBuf)> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "py"))
        .filter_map(|p| Some((p.file_stem()?.to_string_lossy().to_string(), p.clone())))
        .filter(|(n, _)| !NOT_MAIN.contains(&n.as_str()) && !n.contains(['.', '-']))
        .collect();
    let lower = name.to_lowercase().replace('-', "_");
    let guarded = |p: &Path| std::fs::read_to_string(p).is_ok_and(|t| t.lines().any(|l| l.starts_with("if __name__") && l.contains("__main__")));
    let main = files
        .iter()
        .find(|(n, _)| n.to_lowercase() == lower)
        .or_else(|| files.iter().find(|(n, _)| n == "main" || n == "__main__"))
        .or_else(|| files.iter().find(|(n, p)| (n == "run" || n == "app" || n == "start") && guarded(p)))?;
    for (_, p) in &files {
        let to = build.join(p.file_name()?);
        if !to.exists() {
            let _ = std::fs::copy(p, to);
        }
    }
    for d in DATA {
        if dir.join(d).is_dir() && !build.join(d).exists() {
            let _ = copy_tree_skip(&dir.join(d), &build.join(d), &[]);
        }
    }
    Some((lower.replace('_', "-"), main.0.clone(), RUN_MODULE.to_string()))
}

fn python_launcher(lib_name: &str, module: &str, attr: &str) -> String {
    if attr == RUN_MODULE {
        return format!(
            "#!/usr/bin/python3\n\
             # crogiolo: avvio del programma Python (cartella privata in ../lib/{lib_name}/python)\n\
             import os, runpy, sys\n\
             sys.path.insert(0, os.path.join(os.path.dirname(os.path.realpath(__file__)), \"..\", \"lib\", \"{lib_name}\", \"python\"))\n\
             runpy.run_module(\"{module}\", run_name=\"__main__\", alter_sys=True)\n"
        );
    }
    format!(
        "#!/usr/bin/python3\n\
         # crogiolo: avvio del programma Python (cartella privata in ../lib/{lib_name}/python)\n\
         import os, sys\n\
         sys.path.insert(0, os.path.join(os.path.dirname(os.path.realpath(__file__)), \"..\", \"lib\", \"{lib_name}\", \"python\"))\n\
         from importlib import import_module\n\
         _f = import_module(\"{module}\")\n\
         for _a in \"{attr}\".split(\".\"):\n\
         \x20   if _a:\n\
         \x20       _f = getattr(_f, _a)\n\
         sys.exit(_f())\n"
    )
}

/// Copia ricorsiva (link simbolici compresi), saltando i nomi indicati al primo livello
/// e le cartelle __pycache__.
fn copy_tree_skip(from: &Path, to: &Path, skip_top: &[&str]) -> std::io::Result<()> {
    fn walk(from: &Path, to: &Path, skip: &[&str], top: bool) -> std::io::Result<()> {
        std::fs::create_dir_all(to)?;
        for e in std::fs::read_dir(from)?.flatten() {
            let name = e.file_name();
            let n = name.to_string_lossy();
            if n == "__pycache__" || (top && skip.contains(&n.as_ref())) {
                continue;
            }
            let src = e.path();
            let dst = to.join(&name);
            let ft = e.file_type()?;
            if ft.is_symlink() {
                let t = std::fs::read_link(&src)?;
                let _ = std::fs::remove_file(&dst);
                std::os::unix::fs::symlink(t, &dst)?;
            } else if ft.is_dir() {
                walk(&src, &dst, skip, false)?;
            } else {
                std::fs::copy(&src, &dst)?;
            }
        }
        Ok(())
    }
    walk(from, to, skip_top, true)
}

/// In Go il programma ha il nome della sua cartella, che spesso è generico («cmd», «main»): se è
/// l'unico prende il nome del progetto. Ritorna il nome nuovo.
fn rename_generic(bin: &Path, project: &str) -> Option<String> {
    for old in ["cmd", "main", "src", "app", "cli"] {
        let p = bin.join(old);
        if p.is_file() && !project.is_empty() && !project.contains('/') && std::fs::rename(&p, bin.join(project)).is_ok() {
            return Some(project.to_string());
        }
    }
    None
}

/// C'è almeno un programma compilato in questa cartella?
pub fn has_programs(d: &Path) -> bool {
    std::fs::read_dir(d).is_ok_and(|rd| {
        rd.flatten().map(|e| e.path()).any(|p| p.is_file() && p.extension().is_none() && is_elf(&p))
    })
}

fn copy_cargo_binaries(release: &Path, bin: &Path) -> std::io::Result<usize> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(bin)?;
    let mut n = 0;
    for e in std::fs::read_dir(release)?.flatten() {
        let p = e.path();
        let meta = e.metadata()?;
        let name = e.file_name().to_string_lossy().to_string();
        let skip = [".so", ".d", ".rlib", ".a"]
            .iter()
            .any(|x| name.ends_with(x));
        if meta.is_file() && meta.permissions().mode() & 0o111 != 0 && !skip {
            std::fs::copy(&p, bin.join(&name))?;
            n += 1;
        }
    }
    Ok(n)
}

/// File e link nella cartella (percorsi relativi, ordinati), senza le cartelle.
pub fn list_files(root: &Path) -> Vec<PathBuf> {
    fn walk(base: &Path, cur: &Path, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(cur) else {
            return;
        };
        for e in rd.flatten() {
            let p = e.path();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                walk(base, &p, out);
            } else if let Ok(rel) = p.strip_prefix(base) {
                out.push(rel.to_path_buf());
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

pub fn is_elf(p: &Path) -> bool {
    use std::io::Read;
    let Ok(meta) = std::fs::symlink_metadata(p) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    let mut magic = [0u8; 4];
    std::fs::File::open(p)
        .and_then(|mut f| f.read_exact(&mut magic))
        .is_ok()
        && magic == *b"\x7fELF"
}

fn capture(prog: &str, args: &[&str]) -> Option<String> {
    crate::runner::capture(prog, args).map(|s| s.trim().to_string())
}

fn dpkg_arch() -> String {
    capture("dpkg", &["--print-architecture"]).unwrap_or_else(|| "amd64".into())
}

fn machine_arch() -> String {
    capture("uname", &["-m"]).unwrap_or_else(|| "x86_64".into())
}

/// Nome del file di uscita, es. «htop_3.5.3-1_amd64.deb».
/// Creato nel contenitore per una distro scelta: la distro entra nel nome del file
/// («htop_3.5.3-1+debian13_amd64.deb»), così i pacchetti per distro diverse non si confondono.
pub fn output_name(fmt: Format, meta: &Meta) -> String {
    let tag = std::env::var(crate::container::DISTRO_ENV).unwrap_or_default();
    let tag = if crate::container::inside() { tag } else { String::new() };
    output_name_tagged(fmt, meta, &tag)
}

/// Come [`output_name`], con la distro indicata (vuota = nessuna).
pub fn output_name_tagged(fmt: Format, meta: &Meta, tag: &str) -> String {
    let plus = |sep: &str| if tag.is_empty() { String::new() } else { format!("{sep}{tag}") };
    match fmt {
        Format::Deb => format!("{}_{}-1{}_{}.deb", meta.name, meta.version, plus("+"), dpkg_arch()),
        Format::Rpm => format!(
            "{}-{}-1{}.{}.rpm",
            meta.name,
            rpm_version(&meta.version),
            plus("."),
            machine_arch()
        ),
        Format::AppImage => format!("{}-{}-{}.AppImage", meta.name, meta.version, machine_arch()),
        Format::Direct => String::new(),
    }
}

/// Un EULA tra i sorgenti: il codice si può leggere e compilare, ma non è software libero.
fn restricted_license(dir: &Path) -> Option<String> {
    std::fs::read_dir(dir).ok()?.flatten().map(|e| e.file_name().to_string_lossy().to_string()).find(|n| {
        n.split('.').next().is_some_and(|s| s.eq_ignore_ascii_case("eula"))
    })
}

/// Crea il pacchetto nel formato scelto e lo salva in `out_dir`. Ritorna il percorso del file.
pub fn build(
    fmt: Format,
    dir: &Path,
    root: &Path,
    meta: &Meta,
    out_dir: &Path,
    ctx: &Ctx,
) -> Option<PathBuf> {
    if let Err(e) = std::fs::create_dir_all(out_dir) {
        ctx.line(format!("✘ Non posso creare {}: {e}", out_dir.display()));
        return None;
    }
    if let Some(l) = restricted_license(dir) {
        ctx.line(format!("ℹ Il progetto ha una licenza d'uso particolare ({l}): di solito permette di compilarlo per sé ma non di darne copie ad altri. Leggila prima di condividere il pacchetto."));
    }
    let out = out_dir.join(output_name(fmt, meta));
    if matches!(fmt, Format::Deb | Format::Rpm) {
        warn_no_menu_entry(root, ctx);
        let moved = crate::services::relocate(root);
        if !moved.is_empty() {
            ctx.line(format!("  Servizio di sistema: il bus e polkit leggono le regole solo in /usr/share, le metto lì ({}).", moved.join(", ")));
        }
    }
    let ok = match fmt {
        Format::Deb => build_deb(dir, root, meta, &out, ctx),
        Format::Rpm => build_rpm(dir, root, meta, &out, ctx),
        Format::AppImage => {
            let ok = build_appimage(dir, root, meta, &out, ctx);
            if !ok && let Ok(mut l) = LAST_LIBRARIES.lock() {
                let lib = work_dir(dir).join("AppDir/usr/lib");
                *l = list_files(&lib).iter().filter_map(|f| f.file_name()).map(|n| n.to_string_lossy().to_string()).filter(|n| n.contains(".so")).collect();
            }
            // Si ricrea da capo ogni volta e pesa anche mezzo giga: non resta accanto ai sorgenti.
            let _ = std::fs::remove_dir_all(work_dir(dir).join("AppDir"));
            ok
        }
        Format::Direct => false,
    };
    (ok && out.exists()).then_some(out)
}

/// Senza file .desktop il programma non compare nel menù delle applicazioni: lo si dice
/// subito, con il comando per avviarlo dal terminale.
fn warn_no_menu_entry(root: &Path, ctx: &Ctx) {
    let local = root.join(&PREFIX[1..]);
    let has_desktop = std::fs::read_dir(local.join("share/applications"))
        .map(|r| {
            r.flatten()
                .any(|e| e.path().extension().is_some_and(|x| x == "desktop"))
        })
        .unwrap_or(false);
    if has_desktop {
        return;
    }
    let mut bins: Vec<String> = std::fs::read_dir(local.join("bin"))
        .map(|r| {
            r.flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .collect()
        })
        .unwrap_or_default();
    bins.sort_by_key(|b| (b.len(), b.clone()));
    if let Some(first) = bins.first() {
        ctx.line(format!(
            "⚠ Il progetto non installa un file .desktop: non comparirà nel menù delle applicazioni. Avvialo dal terminale con: {first}"
        ));
    }
}

// ---------------------------------------------------------------- .deb

/// Dipendenze calcolate con dpkg-shlibdeps dalle librerie usate dagli eseguibili.
fn deb_depends(dir: &Path, root: &Path, ctx: &Ctx) -> Option<String> {
    let elfs: Vec<PathBuf> = list_files(root)
        .into_iter()
        .map(|f| root.join(f))
        .filter(|p| is_elf(p))
        .collect();
    if elfs.is_empty() {
        return None;
    }
    let work = work_dir(dir).join("shlibdeps");
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(work.join("debian")).ok()?;
    std::fs::write(
        work.join("debian/control"),
        "Source: x\n\nPackage: x\nArchitecture: any\n",
    )
    .ok()?;
    let mut args: Vec<String> = vec![
        "-O".into(),
        "--ignore-missing-info".into(),
        // Le librerie del pacchetto stesso non sono dipendenze esterne.
        format!("-l{}", root.join(&PREFIX[1..]).join("lib").display()),
    ];
    // Anche quelle private in sottocartelle (es. lib/ardour9), come per l'AppImage.
    for d in lib_dirs(&root.join(&PREFIX[1..])) {
        args.push(format!("-l{d}"));
    }
    for e in &elfs {
        args.push(format!("-e{}", e.display()));
    }
    let out = std::process::Command::new("dpkg-shlibdeps")
        .args(&args)
        .current_dir(&work)
        .env("LC_ALL", "C")
        .output()
        .ok()?;
    if !out.status.success() {
        ctx.line(
            "⚠ dpkg-shlibdeps non è riuscito a calcolare le dipendenze: il .deb non le dichiarerà.",
        );
        for l in String::from_utf8_lossy(&out.stderr).lines().take(5) {
            ctx.line(format!("  {l}"));
        }
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|l| l.strip_prefix("shlibs:Depends=").map(String::from))
        .filter(|d| !d.is_empty())
}

fn md5sums(root: &Path) -> std::io::Result<String> {
    let files: Vec<PathBuf> = list_files(root)
        .into_iter()
        .filter(|f| std::fs::symlink_metadata(root.join(f)).is_ok_and(|m| m.is_file()))
        .collect();
    if files.is_empty() {
        return Ok(String::new());
    }
    // A gruppi: i percorsi di un programma con decine di migliaia di file non stanno in un
    // comando solo («Argument list too long»), e il pacchetto non si creerebbe.
    let mut sums = String::new();
    for group in files.chunks(500) {
        let out = std::process::Command::new("md5sum").arg("--").args(group).current_dir(root).output()?;
        sums.push_str(&String::from_utf8_lossy(&out.stdout));
    }
    Ok(sums)
}

fn dir_size_kib(root: &Path) -> u64 {
    list_files(root)
        .iter()
        .filter_map(|f| std::fs::symlink_metadata(root.join(f)).ok())
        .map(|m| m.len().div_ceil(1024))
        .sum()
}

/// Pacchetti della distro che hanno gli stessi file (moduli Python, moduli di GTK: vanno in cartelle
/// fisse, non sotto /usr/local). Senza «Replaces» dpkg si ferma: «trying to overwrite … which is
/// also in package …».
fn distro_owners(root: &Path, name: &str) -> Vec<String> {
    let files: Vec<PathBuf> = list_files(root)
        .into_iter()
        .filter(|f| !f.starts_with("usr/local") && !f.starts_with("DEBIAN"))
        .map(|f| Path::new("/").join(f))
        .filter(|f| f.exists())
        .collect();
    let mut v = dpkg_owners(&files);
    v.retain(|p| p != name);
    v.sort();
    v
}

pub fn deb_control(meta: &Meta, arch: &str, size_kib: u64, depends: Option<&str>, replaces: &[String]) -> String {
    let mut c = format!(
        "Package: {}\nVersion: {}-1\nSection: misc\nPriority: optional\nArchitecture: {arch}\nInstalled-Size: {size_kib}\n",
        meta.name, meta.version
    );
    if let Some(d) = depends {
        c.push_str(&format!("Depends: {d}\n"));
    }
    if !replaces.is_empty() {
        c.push_str(&format!("Replaces: {}\n", replaces.join(", ")));
    }
    c.push_str(&format!(
        "Maintainer: {}\nDescription: {}\n {DESCRIPTION}.\n",
        crate::installed::MAINTAINER,
        meta.name
    ));
    c
}

fn build_deb(dir: &Path, root: &Path, meta: &Meta, out: &Path, ctx: &Ctx) -> bool {
    if crate::detect::which("dpkg-deb").is_none() {
        ctx.line("✘ Manca dpkg-deb: premi «Installa strumenti».");
        return false;
    }
    ctx.line("▶ Creazione del pacchetto .deb");
    let depends = if crate::detect::which("dpkg-shlibdeps").is_some() {
        deb_depends(dir, root, ctx)
    } else {
        ctx.line(
            "⚠ Manca dpkg-shlibdeps (pacchetto dpkg-dev): il .deb non dichiarerà le dipendenze.",
        );
        None
    };
    let depends = merge_depends(depends, &meta.runtime);
    if let Some(d) = &depends {
        ctx.line(format!("  Dipendenze: {d}"));
    }
    let shared = distro_owners(root, &meta.name);
    if !shared.is_empty() {
        ctx.line(format!("  File che ha anche la distro ({}): nel pacchetto è scritto che questi li sostituiscono (Replaces).", shared.join(", ")));
    }
    // Permessi normali qualunque sia la umask di chi compila: niente file scrivibili da
    // tutti nel sistema, e dpkg-deb rifiuta una cartella DEBIAN con permessi 777.
    normalize_permissions(root);
    let size = dir_size_kib(root);
    let debian = root.join("DEBIAN");
    let res = (|| -> std::io::Result<()> {
        let sums = md5sums(root)?;
        std::fs::create_dir_all(&debian)?;
        std::fs::write(
            debian.join("control"),
            deb_control(meta, &dpkg_arch(), size, depends.as_deref(), &shared),
        )?;
        std::fs::write(debian.join("md5sums"), sums)?;
        normalize_permissions(&debian);
        let script = package_script(root);
        if !script.is_empty() {
            use std::os::unix::fs::PermissionsExt;
            for (name, when) in [("postinst", "configure"), ("postrm", "remove")] {
                let p = debian.join(name);
                let body = format!("#!/bin/sh\nset -e\nif [ \"$1\" = {when} ]; then\n{script}\nfi\n");
                std::fs::write(&p, body)?;
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755))?;
            }
            if has_local_schemas(root) {
                ctx.line("  Impostazioni del programma (GSettings): il pacchetto le registra quando si installa.");
            }
        }
        Ok(())
    })();
    if let Err(e) = res {
        ctx.line(format!("✘ Non posso preparare il pacchetto: {e}"));
        return false;
    }
    let ok = run_steps(
        &[Step::user(
            "Creazione del .deb (dpkg-deb)",
            "dpkg-deb",
            vec![
                "--root-owner-group".into(),
                deb_compression().into(),
                "--build".into(),
                root.display().to_string(),
                out.display().to_string(),
            ],
            None,
        )],
        ctx,
    );
    // Lo staging serve anche agli altri formati: togliamo la cartella DEBIAN.
    let _ = std::fs::remove_dir_all(&debian);
    ok
}

/// Le distro compilano da sole gli schemi GSettings in /usr/share, non quelli in /usr/local: senza
/// questo passo il programma installato si chiude con «Settings schema … is not installed».
const SCHEMAS_SCRIPT: &str = r#"d=/usr/local/share/glib-2.0/schemas
if [ -d "$d" ]; then
    if ls "$d"/*.gschema.xml >/dev/null 2>&1; then
        for c in glib-compile-schemas /usr/lib/*/glib-2.0/glib-compile-schemas /usr/libexec/glib-2.0/glib-compile-schemas; do
            if command -v "$c" >/dev/null 2>&1; then
                "$c" "$d" || true
                break
            fi
        done
    else
        rm -f "$d/gschemas.compiled"
    fi
fi"#;

/// Cosa fanno .deb e .rpm dopo l'installazione e la rimozione (vuoto: niente).
fn package_script(root: &Path) -> String {
    let mut v = Vec::new();
    if !public_lib_dirs(root).is_empty() {
        v.push("ldconfig || true");
    }
    if has_local_schemas(root) {
        v.push(SCHEMAS_SCRIPT);
    }
    if crate::services::has_local_units(root) {
        v.push(crate::services::RELOAD_SCRIPT);
    }
    v.join("\n")
}

/// Cartelle di /usr/local dove il pacchetto mette librerie condivise per tutti (lib, lib64,
/// lib/x86_64-linux-gnu). Quelle private, in altre sottocartelle, le trova il programma da sé.
fn public_lib_dirs(root: &Path) -> Vec<String> {
    let local = root.join(&PREFIX[1..]);
    so_dirs(&[local.join("lib"), local.join("lib64")])
        .iter()
        .filter_map(|d| d.strip_prefix(&local).ok()?.to_str())
        .filter(|d| matches!(*d, "lib" | "lib64") || d.strip_prefix("lib/").is_some_and(|t| t.ends_with("-linux-gnu") && !t.contains('/')))
        .map(|d| format!("{PREFIX}/{d}"))
        .collect()
}

/// Fedora non cerca librerie in /usr/local: il programma installato non troverebbe le sue
/// («cannot open shared object file»). Il pacchetto aggiunge le cartelle che la distro non ha già
/// (`known`: i suoi elenchi). Ritorna il file scritto nella cartella del pacchetto.
fn add_lib_conf(root: &Path, name: &str, known: &str) -> std::io::Result<Option<PathBuf>> {
    let dirs: Vec<String> = public_lib_dirs(root).into_iter().filter(|d| !known.lines().any(|l| l.trim().trim_end_matches('/') == d)).collect();
    if dirs.is_empty() {
        return Ok(None);
    }
    let conf = root.join("etc/ld.so.conf.d");
    std::fs::create_dir_all(&conf)?;
    let file = conf.join(format!("compila-installa-{name}.conf"));
    std::fs::write(&file, dirs.join("\n") + "\n")?;
    normalize_permissions(&root.join("etc"));
    Ok(Some(file))
}

/// Cartelle in cui la distro cerca le librerie, oltre a quelle di sistema.
fn system_lib_conf() -> String {
    let mut t = std::fs::read_to_string("/etc/ld.so.conf").unwrap_or_default();
    for e in std::fs::read_dir("/etc/ld.so.conf.d").into_iter().flatten().flatten() {
        // I file aggiunti da altri pacchetti dell'app spariscono con loro.
        if !e.file_name().to_string_lossy().starts_with("compila-installa-") {
            t.push('\n');
            t.push_str(&std::fs::read_to_string(e.path()).unwrap_or_default());
        }
    }
    t
}

/// Il pacchetto porta schemi GSettings in /usr/local?
fn has_local_schemas(root: &Path) -> bool {
    std::fs::read_dir(root.join("usr/local/share/glib-2.0/schemas"))
        .is_ok_and(|r| r.flatten().any(|e| e.file_name().to_string_lossy().ends_with(".gschema.xml")))
}

/// Cartelle 755, eseguibili 755, altri file 644 (i collegamenti restano come sono).
pub fn normalize_permissions(root: &Path) {
    use std::os::unix::fs::PermissionsExt;
    fn walk(p: &Path) {
        let Ok(md) = std::fs::symlink_metadata(p) else { return };
        let ft = md.file_type();
        if ft.is_symlink() {
            return;
        }
        let mode = md.permissions().mode();
        let want = if ft.is_dir() || mode & 0o111 != 0 { 0o755 } else { 0o644 };
        if mode & 0o7777 != want {
            let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(want));
        }
        if ft.is_dir()
            && let Ok(rd) = std::fs::read_dir(p)
        {
            for e in rd.flatten() {
                walk(&e.path());
            }
        }
    }
    walk(root);
}

/// Aggiunge alle dipendenze di dpkg-shlibdeps quelle che servono all'avvio.
fn merge_depends(base: Option<String>, runtime: &[String]) -> Option<String> {
    let mut parts: Vec<String> = base
        .map(|b| b.split(", ").map(str::to_string).collect())
        .unwrap_or_default();
    for r in runtime {
        if !parts
            .iter()
            .any(|p| p.split_whitespace().next() == Some(r.as_str()))
        {
            parts.push(r.clone());
        }
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// Compressione del .deb: zstd è molto più veloce di xz (minuti risparmiati sui pacchetti
/// grandi) e dpkg lo legge da Debian 12 e Ubuntu 22.04. Con un dpkg-deb più vecchio, xz.
fn deb_compression() -> &'static str {
    let zstd = crate::runner::capture("dpkg-deb", &["--help"]).is_some_and(|h| {
        h.lines()
            .any(|l| l.contains("Allowed types") && l.contains("zstd"))
    });
    if zstd { "-Zzstd" } else { "-Zxz" }
}

// ---------------------------------------------------------------- .rpm

/// rpm non accetta «-» nella versione.
pub fn rpm_version(v: &str) -> String {
    v.replace('-', ".")
}

/// Percorso per la sezione %files: tra virgolette, con «%» raddoppiato.
fn rpm_file_entry(rel: &Path) -> String {
    let p = format!("/{}", rel.display())
        .replace('%', "%%")
        .replace('"', "\\\"");
    format!("\"{p}\"")
}

pub fn rpm_spec(meta: &Meta, root: &Path, files: &[PathBuf]) -> String {
    let mut spec = format!(
        "Name: {name}\nVersion: {ver}\nRelease: 1\nSummary: {name} ({DESCRIPTION})\nLicense: Unknown\n\
         Packager: {packager}\n\
         AutoReqProv: yes\n{requires}\n\
         %define debug_package %{{nil}}\n\
         %define __os_install_post %{{nil}}\n\
         %define _build_id_links none\n\n\
         %description\n{name}: {DESCRIPTION}.\n\n\
         %install\nmkdir -p %{{buildroot}}\ncp -a \"{root}\"/. %{{buildroot}}/\n\n\
         {scripts}%files\n%defattr(-,root,root,-)\n",
        scripts = if !package_script(root).is_empty() {
            let body = package_script(root).replace('%', "%%");
            format!("%post\n{body}\n\n%postun\n{body}\n\n")
        } else {
            String::new()
        },
        name = meta.name,
        ver = rpm_version(&meta.version),
        root = root.display(),
        packager = crate::installed::MAINTAINER,
        requires = meta
            .runtime
            .iter()
            .map(|r| format!("Requires: {r}\n"))
            .collect::<String>(),
    );
    for f in files {
        spec.push_str(&rpm_file_entry(f));
        spec.push('\n');
    }
    spec
}

fn build_rpm(dir: &Path, root: &Path, meta: &Meta, out: &Path, ctx: &Ctx) -> bool {
    if crate::detect::which("rpmbuild").is_none() {
        ctx.line("✘ Manca rpmbuild (pacchetto rpm): premi «Installa strumenti».");
        return false;
    }
    ctx.line("▶ Creazione del pacchetto .rpm");
    let top = work_dir(dir).join("rpm");
    let _ = std::fs::remove_dir_all(&top);
    let conf = match add_lib_conf(root, &meta.name, &system_lib_conf()) {
        Ok(c) => c,
        Err(e) => {
            ctx.line(format!("✘ Non posso preparare il pacchetto: {e}"));
            return false;
        }
    };
    if conf.is_some() {
        ctx.line("  Librerie del programma: il pacchetto le fa trovare al sistema quando si installa.");
    }
    let files = list_files(root);
    let spec = top.join("pacchetto.spec");
    if let Err(e) = std::fs::create_dir_all(top.join("RPMS"))
        .and_then(|_| std::fs::write(&spec, rpm_spec(meta, root, &files)))
    {
        ctx.line(format!("✘ Non posso preparare il pacchetto: {e}"));
        return false;
    }
    let def = |k: &str, v: &Path| vec!["--define".to_string(), format!("{k} {}", v.display())];
    let mut args = vec!["-bb".to_string()];
    args.extend(def("_topdir", &top));
    args.extend(def("_rpmdir", &top.join("RPMS")));
    args.extend(["--define".into(), "_rpmfilename %%{NAME}.rpm".into()]);
    args.push(spec.display().to_string());
    if !run_steps(
        &[Step::user(
            "Creazione del .rpm (rpmbuild)",
            "rpmbuild",
            args,
            None,
        )],
        ctx,
    ) {
        return false;
    }
    let built = top.join("RPMS").join(format!("{}.rpm", meta.name));
    match std::fs::copy(&built, out) {
        Ok(_) => true,
        Err(e) => {
            ctx.line(format!(
                "✘ Non trovo il .rpm creato ({}): {e}",
                built.display()
            ));
            false
        }
    }
}

// ---------------------------------------------------------------- AppImage

pub fn tools_dir() -> PathBuf {
    crate::source::cache_dir().join("strumenti")
}

/// Impronta SHA-256 di un file (con sha256sum).
fn sha256(p: &Path) -> Option<String> {
    let o = std::process::Command::new("sha256sum")
        .arg(p)
        .output()
        .ok()?;
    o.status.success().then(|| {
        String::from_utf8_lossy(&o.stdout)
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_string()
    })
}

/// Parti ricavate da linuxdeploy (estratto, runtime delle AppImage). Nel contenitore stanno nella
/// cartella temporanea del lavoro: se fossero condivise, un progetto ostile potrebbe cambiarle e
/// finirebbero in tutte le AppImage fatte dopo.
fn derived_dir() -> PathBuf {
    if crate::container::inside() {
        std::env::temp_dir().join("compila-installa-strumenti")
    } else {
        tools_dir().join("ricavati")
    }
}

fn cached_linuxdeploy() -> PathBuf {
    tools_dir().join("linuxdeploy-x86_64.AppImage")
}

fn cached_qt_plugin() -> PathBuf {
    tools_dir().join("linuxdeploy-plugin-qt-x86_64.AppImage")
}

/// Il file c'è e ha l'impronta giusta? Una copia diversa si cancella.
fn verified(p: &Path, sha: &str) -> bool {
    if !p.is_file() {
        return false;
    }
    if sha256(p).as_deref() == Some(sha) {
        return true;
    }
    let _ = std::fs::remove_file(p);
    false
}

/// linuxdeploy e il suo plugin per Qt già scaricati nella cache dell'app e con l'impronta
/// giusta. Una copia diversa (per esempio la «continuous» delle versioni precedenti) si cancella.
pub fn linuxdeploy_cached() -> bool {
    let a = verified(&cached_linuxdeploy(), LINUXDEPLOY_SHA256);
    let b = verified(&cached_qt_plugin(), LINUXDEPLOY_QT_SHA256);
    a && b
}

/// linuxdeploy dal PATH (installato dall'utente) o già scaricato e verificato; altrimenti None.
pub fn linuxdeploy_path() -> Option<PathBuf> {
    crate::detect::which("linuxdeploy")
        .or_else(|| crate::detect::which("linuxdeploy-x86_64.AppImage"))
        .or_else(|| linuxdeploy_cached().then(cached_linuxdeploy))
}

/// Passi che scaricano linuxdeploy e il plugin Qt (solo HTTPS) nella cache dell'app, ne
/// verificano l'impronta e solo allora li rendono eseguibili.
pub fn linuxdeploy_download_steps() -> Vec<Step> {
    let _ = std::fs::create_dir_all(tools_dir());
    let mut steps = Vec::new();
    for (title, url, sha, dest) in [
        (
            "linuxdeploy",
            LINUXDEPLOY_URL,
            LINUXDEPLOY_SHA256,
            cached_linuxdeploy(),
        ),
        (
            "linuxdeploy-plugin-qt",
            LINUXDEPLOY_QT_URL,
            LINUXDEPLOY_QT_SHA256,
            cached_qt_plugin(),
        ),
    ] {
        if verified(&dest, sha) {
            continue;
        }
        let part = dest.with_extension("AppImage.part");
        steps.push(Step::user(
            &format!("Download di {title} (solo la prima volta)"),
            "curl",
            vec![
                "--proto".into(),
                "=https".into(),
                "--tlsv1.2".into(),
                "-fL".into(),
                "--progress-bar".into(),
                "-o".into(),
                part.display().to_string(),
                url.into(),
            ],
            None,
        ));
        steps.push(Step::user(
            &format!("Verifica dell'impronta SHA-256 di {title}"),
            "sh",
            vec![
                "-c".into(),
                "if echo \"$1  $2\" | sha256sum -c -; then chmod 755 \"$2\" && mv \"$2\" \"$3\"; \
                 else rm -f \"$2\"; echo 'Impronta diversa da quella attesa: file scartato.' >&2; exit 1; fi"
                    .into(),
                "verifica".into(),
                sha.into(),
                part.display().to_string(),
                dest.display().to_string(),
            ],
            None,
        ));
    }
    steps
}

/// Runtime dell'AppImage (il piccolo programma in testa al file). appimagetool altrimenti
/// lo scarica da GitHub a ogni AppImage, senza verificarlo: lo prendiamo una volta sola da
/// linuxdeploy stesso, che è un'AppImage con impronta verificata e ha lo stesso runtime.
fn appimage_runtime(linuxdeploy: &Path) -> Option<String> {
    let dest = derived_dir().join("runtime-x86_64");
    if !dest.is_file() {
        std::fs::create_dir_all(derived_dir()).ok()?;
        let o = std::process::Command::new(linuxdeploy)
            .arg("--appimage-offset")
            .output()
            .ok()?;
        let offset: usize = String::from_utf8_lossy(&o.stdout).trim().parse().ok()?;
        let data = std::fs::read(linuxdeploy).ok()?;
        if offset == 0 || offset > data.len() || !data.starts_with(b"\x7fELF") {
            return None;
        }
        let part = dest.with_extension("part");
        std::fs::write(&part, &data[..offset]).ok()?;
        std::fs::rename(&part, &dest).ok()?;
    }
    Some(dest.display().to_string())
}

/// La parte di linuxdeploy che comprime l'AppDir nel file .AppImage, estratta una volta sola.
fn appimage_plugin(linuxdeploy: &Path) -> Option<PathBuf> {
    let dest = derived_dir().join("linuxdeploy-estratto");
    let bin = dest.join("plugins/linuxdeploy-plugin-appimage/usr/bin/linuxdeploy-plugin-appimage");
    // Un linuxdeploy scaricato dopo l'estrazione vuole un'estrazione nuova.
    let time = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    if bin.is_file() && time(&dest) >= time(linuxdeploy) {
        return Some(bin);
    }
    let tmp = derived_dir().join(format!(
        "estrazione-{}-{:?}",
        std::process::id(),
        // Contenitori diversi possono avere lo stesso numero di processo.
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).ok()?;
    let ok = std::process::Command::new(linuxdeploy)
        .arg("--appimage-extract")
        .current_dir(&tmp)
        .stdin(std::process::Stdio::null())
        .output()
        .is_ok_and(|o| o.status.success());
    if ok {
        let _ = std::fs::remove_dir_all(&dest);
        // Un altro contenitore può averla appena messa: va bene la sua.
        let _ = std::fs::rename(tmp.join("squashfs-root"), &dest);
        let _ = std::process::Command::new("touch").arg(&dest).status();
    }
    let _ = std::fs::remove_dir_all(&tmp);
    bin.is_file().then_some(bin)
}

/// Cosa mancava all'avvio nell'ultima prova dell'AppImage (per correggere e rifarla).
static LAST_LAUNCH_MISSING: std::sync::Mutex<Vec<crate::runtime::LaunchMissing>> =
    std::sync::Mutex::new(Vec::new());

pub fn take_launch_missing() -> Vec<crate::runtime::LaunchMissing> {
    std::mem::take(&mut LAST_LAUNCH_MISSING.lock().unwrap())
}

const GENERIC_ICON: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="256" height="256" viewBox="0 0 64 64"><rect x="6" y="10" width="52" height="44" rx="6" fill="#263238"/><rect x="6" y="10" width="52" height="9" rx="4" fill="#1a73e8"/><path d="M15 30l7 5-7 5" stroke="#81c995" stroke-width="3.5" fill="none" stroke-linecap="round" stroke-linejoin="round"/><path d="M26 42h14" stroke="#fff" stroke-width="3.5" stroke-linecap="round"/></svg>"##;

/// «libfoo.so.2» → «foo» (per cercare il pacchetto).
fn lib_stem(soname: &str) -> Option<String> {
    let base = soname.split(".so").next()?;
    let stem = base.strip_prefix("lib").unwrap_or(base);
    (!stem.is_empty()).then(|| stem.to_string())
}

/// Toglie dalla cartella Python privata le librerie (plugin, moduli facoltativi) che chiedono
/// parti che non ci sono: non si caricherebbero comunque. `qt`: solo se manca una parte di Qt.
fn drop_python_plugins(appdir: &Path, ld_path: &str, qt: bool, ctx: &Ctx) -> bool {
    let mut dropped: Vec<String> = Vec::new();
    let files: Vec<PathBuf> = crate::slim::elf_files(appdir)
        .into_iter()
        .filter(|p| p.strip_prefix(appdir).is_ok_and(|rel| rel.starts_with("usr/lib") && rel.components().any(|c| c.as_os_str() == "python")))
        .collect();
    for (p, text) in files.iter().zip(crate::slim::ldd(&files, ld_path)) {
        let mut lost = text.lines().filter_map(|l| l.trim().strip_suffix("=> not found"));
        let unusable = if qt { lost.any(|n| n.starts_with("libQt")) } else { lost.next().is_some() };
        if unusable && std::fs::remove_file(p).is_ok() {
            dropped.push(p.file_name().unwrap_or_default().to_string_lossy().to_string());
        }
    }
    if !dropped.is_empty() {
        ctx.line(format!("  Componenti facoltativi dei moduli Python senza le loro librerie, li tolgo: {}", dropped.join(", ")));
    }
    !dropped.is_empty()
}

/// Librerie che gli eseguibili e le librerie dell'AppDir chiedono ma che non si trovano
/// né nell'AppDir (con `ld_path`) né nel sistema. Usa ldd, come farebbe linuxdeploy.
pub fn missing_libraries(appdir: &Path, ld_path: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for text in crate::slim::ldd(&crate::slim::elf_files(appdir), ld_path) {
        for line in text.lines() {
            if let Some(name) = line.trim().strip_suffix("=> not found") {
                let name = name.trim().to_string();
                if !out.contains(&name) {
                    out.push(name);
                }
            }
        }
    }
    out.sort();
    out
}

/// Testo dello script con il percorso fisso sostituito, se è uno script di shell che lo usa.
/// Dentro l'AppImage (APPDIR impostata dal runtime) punta a $APPDIR/usr, fuori resta
/// /usr/local. La variabile si calcola una volta in cima, dopo la riga «#!».
fn relocate_script_text(text: &str) -> Option<String> {
    let (first, rest) = text.split_once('\n')?;
    if !first.starts_with("#!") || !first.contains("sh") || !rest.contains(PREFIX) {
        return None;
    }
    Some(format!(
        "{first}\n# crogiolo: percorso dentro l'AppImage\n\
         CI_PREFIX=\"${{APPDIR:+$APPDIR/usr}}\"; CI_PREFIX=\"${{CI_PREFIX:-{PREFIX}}}\"\n{}",
        rest.replace(PREFIX, "${CI_PREFIX}")
    ))
}

/// Tra apici singoli la shell non sostituisce le variabili («pkexec '/usr/local/bin/gparted'»):
/// lì l'apice si chiude, la variabile va tra virgolette e l'apice si riapre. Solo se gli apici si
/// aprono e si chiudono sulla stessa riga.
fn expand_in_quotes(text: &str) -> String {
    const VARS: [&str; 2] = ["${CI_PREFIX}", "${APPDIR:+$APPDIR/usr/lib/compila-installa-sistema}"];
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        if !line.contains('\'') || !VARS.iter().any(|v| line.contains(v)) {
            out.push_str(line);
            continue;
        }
        let (mut single, mut double) = (false, false);
        let mut i = 0;
        while i < line.len() {
            let rest = &line[i..];
            if single && let Some(v) = VARS.iter().find(|v| rest.starts_with(**v)) {
                if rest[v.len()..].contains('\'') {
                    out.push_str(&format!("'\"{v}\"'"));
                } else {
                    out.push_str(v);
                }
                i += v.len();
                continue;
            }
            let c = rest.chars().next().unwrap_or_default();
            match c {
                '\\' if !single => {
                    // Il carattere dopo la barra non apre e non chiude nulla.
                    let n = 1 + rest[1..].chars().next().map_or(0, char::len_utf8);
                    out.push_str(&rest[..n]);
                    i += n;
                    continue;
                }
                // Il resto della riga è un commento.
                '#' if !single && !double && line[..i].chars().next_back().is_none_or(char::is_whitespace) => {
                    out.push_str(rest);
                    break;
                }
                '\'' if !double => single = !single,
                '"' if !single => double = !double,
                _ => {}
            }
            out.push(c);
            i += c.len_utf8();
        }
    }
    out
}

/// Uno script che riscrive PATH («export PATH="/usr/bin:$PATH"») e poi chiama pkexec userebbe
/// quello del sistema, che non può entrare nell'AppImage montata dall'utente: dopo ogni
/// cambio di PATH quello dell'AppImage torna primo.
fn keep_pkexec_first(text: &str) -> Option<String> {
    if !text.contains("pkexec") {
        return None;
    }
    let mut out = String::with_capacity(text.len());
    let mut changed = false;
    for line in text.split_inclusive('\n') {
        out.push_str(line);
        let l = line.trim();
        let Some(value) = l.strip_prefix("export ").unwrap_or(l).trim_start().strip_prefix("PATH=") else { continue };
        let whole = line.ends_with('\n') && !l.ends_with('\\') && value.matches('"').count() % 2 == 0 && value.matches('\'').count() % 2 == 0;
        // «PATH=… comando» vale solo per quel comando.
        let value = value.trim_end_matches(';').trim_end();
        let alone = !value.contains(char::is_whitespace) || (value.starts_with('"') && value.ends_with('"') && value.matches('"').count() == 2);
        if whole && alone {
            out.push_str("[ -z \"${APPDIR:-}\" ] || PATH=\"$APPDIR/usr/lib/compila-installa-pkexec:$PATH\"\n");
            changed = true;
        }
    }
    changed.then_some(out)
}

/// Lo stesso per i file che il progetto installa fuori dal prefisso (/usr/lib/<nome>/…), che
/// nell'AppImage stanno in SYSTEM_MIRROR.
fn relocate_outside(text: &str, dirs: &[String]) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut changed = false;
    let (first, mut rest) = text.split_at(text.find('\n')?);
    out.push_str(first);
    if !first.contains("sh") {
        return None;
    }
    while !rest.is_empty() {
        let hit = dirs.iter().filter_map(|d| rest.find(d.as_str()).map(|i| (i, d))).min();
        let Some((i, d)) = hit else { break };
        let after = &rest[i + d.len()..];
        let before = rest[..i].chars().next_back();
        // Solo percorsi interi: né «/usr/lib/foobar» né «$X/usr/lib/foo».
        let whole = !after.starts_with(|c: char| c.is_ascii_alphanumeric() || "-_.+".contains(c))
            && !before.is_some_and(|c| c.is_ascii_alphanumeric() || "}-_./".contains(c));
        out.push_str(&rest[..i]);
        if whole {
            out.push_str("${APPDIR:+$APPDIR/usr/lib/compila-installa-sistema}");
            changed = true;
        }
        out.push_str(d);
        rest = after;
    }
    out.push_str(rest);
    changed.then_some(out)
}

/// Script di shell dell'AppDir (come quello di Ardour in usr/bin) che contengono il percorso fisso
/// d'installazione: dentro l'AppImage quei file stanno in $APPDIR/usr. Ritorna quanti ne cambia.
fn relocate_scripts(appdir: &Path) -> usize {
    let mut n = 0;
    // Cartelle del progetto fuori dal prefisso (/usr/lib/<nome>, /usr/share/<nome>).
    let mirror = appdir.join(SYSTEM_MIRROR);
    let mut outside: Vec<String> = list_files(&mirror)
        .iter()
        .filter_map(|r| {
            let c: Vec<String> = r.components().map(|c| c.as_os_str().to_string_lossy().to_string()).collect();
            (c.len() > 3 && !COMMON_SHARE.contains(&c[2].as_str()) && !c[2].contains("-linux-gnu"))
                .then(|| format!("/{}", c[..3].join("/")))
        })
        .collect();
    outside.sort();
    outside.dedup();
    for rel in list_files(appdir) {
        let p = appdir.join(&rel);
        if file_kind(&p) != FileKind::ShellScript {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&p) else {
            continue;
        };
        let mut new = relocate_script_text(&text);
        if let Some(t) = relocate_outside(new.as_deref().unwrap_or(&text), &outside) {
            new = Some(t);
        }
        if let Some(t) = keep_pkexec_first(new.as_deref().unwrap_or(&text)) {
            new = Some(t);
        }
        if let Some(new) = new
            && std::fs::write(&p, expand_in_quotes(&new)).is_ok()
        {
            n += 1;
        }
    }
    n
}

/// Cartelle con librerie sotto `local/lib` (per provare il programma non installato). Fedora e
/// openSUSE usano `lib64`.
pub fn lib_dirs(local: &Path) -> Vec<String> {
    so_dirs(&[local.join("lib"), local.join("lib64")])
        .iter()
        .map(|p| p.display().to_string())
        .collect()
}

/// Cartelle (anche annidate, es. lib/ardour9) sotto `bases` che contengono librerie .so.
fn so_dirs(bases: &[PathBuf]) -> Vec<PathBuf> {
    fn walk(d: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        if depth > 6 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(d) else { return };
        let mut has_so = false;
        for e in rd.flatten() {
            let p = e.path();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                walk(&p, depth + 1, out);
            } else {
                let n = e.file_name().to_string_lossy().to_string();
                if n.ends_with(".so") || n.contains(".so.") {
                    has_so = true;
                }
            }
        }
        if has_so {
            out.push(d.to_path_buf());
        }
    }
    let mut out = Vec::new();
    for d in bases {
        if d.is_dir() && !out.contains(d) {
            walk(d, 0, &mut out);
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Librerie che linuxdeploy non mette mai nell'AppImage (le dà per scontate sul PC) ma che
/// non tutti i PC hanno. Si aggiungono «di riserva»: l'AppImage le usa solo se il PC non le ha
/// (es. libjack su un PC senza JACK, libpipewire su un PC con solo PulseAudio).
const FALLBACK_LIBS: &[&str] = &[
    "libjack.so.0",
    "libpipewire-0.3.so.0",
    // libasound no: senza la sua configurazione (/usr/share/alsa) fa chiudere i programmi;
    // c'è su ogni PC con l'audio.
    "libusb-1.0.so.0",
    "libfribidi.so.0",
    "libgmp.so.10",
    "libuuid.so.1",
    "libexpat.so.1",
    "libz.so.1",
    "libharfbuzz.so.0",
    "libfreetype.so.6",
    "libfontconfig.so.1",
    "libcom_err.so.2",
    "libgpg-error.so.0",
    "libICE.so.6",
    "libSM.so.6",
    "libstdc++.so.6",
    "libgcc_s.so.1",
    "libwayland-client.so.0",
    // Smistatori OpenGL (glvnd): non tutti i PC li hanno (libOpenGL arriva con Qt/KDE), ma
    // i driver veri restano sempre quelli del PC.
    "libOpenGL.so.0",
    "libGLX.so.0",
    "libGLdispatch.so.0",
    "libGL.so.1",
    "libEGL.so.1",
    "libGLESv2.so.2",
];

/// Smistatori OpenGL di glvnd (i driver veri restano quelli del PC).
const GL_DISPATCHERS: &[&str] = &[
    "libOpenGL.so.0",
    "libGLX.so.0",
    "libGLdispatch.so.0",
    "libGL.so.1",
    "libEGL.so.1",
    "libGLESv2.so.2",
];

/// Librerie che usano anche i comandi di base del PC (coreutils, mount, sudo…) e che ogni release
/// arricchisce di funzioni nuove. L'AppImage le ha da una distro più vecchia: con LD_LIBRARY_PATH
/// i comandi avviati dal programma troverebbero quelle e non partirebbero (Ubuntu 26.04:
/// «LIBSYSTEMD_254 not found (required by basename)»). Vanno di riserva, come le altre: la glibc
/// del PC è uguale o più nuova di quella del contenitore, quindi lo sono anche loro.
const PC_TOOL_LIBS: &[&str] = &[
    "libsystemd.so.0",
    "libudev.so.1",
    "libselinux.so.1",
    "libpcre2-8.so.0",
    "libmount.so.1",
    "libblkid.so.1",
    "libsmartcols.so.1",
];

/// Sposta le [`PC_TOOL_LIBS`] che linuxdeploy ha messo in usr/lib tra le librerie di riserva.
/// Ritorna quelle spostate.
fn reserve_pc_tool_libs(appdir: &Path) -> Vec<String> {
    let (lib, dir) = (appdir.join("usr/lib"), appdir.join(FALLBACK_DIR));
    let mut out = Vec::new();
    for name in PC_TOOL_LIBS {
        let from = lib.join(name);
        if from.is_file() && std::fs::create_dir_all(&dir).is_ok() && std::fs::rename(&from, dir.join(name)).is_ok() {
            out.push(name.to_string());
        }
    }
    if !out.is_empty() {
        let _ = write_hook(&appdir.join("apprun-hooks/compila-installa-riserva.sh"), &FALLBACK_HOOK.replace("@PULIZIA@", RESERVE_CLEANUP));
    }
    out
}

pub(crate) const FALLBACK_DIR: &str = "usr/lib/compila-installa-riserva";

/// Toglie le cartelle con i collegamenti alle librerie di riserva lasciate dagli avvii già finiti:
/// quei collegamenti non portano più a niente. Vale per tutti e due i modi di avvio.
pub(crate) const RESERVE_CLEANUP: &str = r#"# Cartelle lasciate dagli avvii già finiti: i loro collegamenti non portano più a niente.
for _ci_o in "${TMPDIR:-/tmp}"/compila-installa-riserva.*; do
    { [ -d "$_ci_o" ] && [ -O "$_ci_o" ]; } || continue
    for _ci_f in "$_ci_o"/*; do
        if [ -L "$_ci_f" ] && [ ! -e "$_ci_f" ]; then rm -rf "$_ci_o" || true; fi
        break
    done
done"#;

/// Script che l'AppRun di linuxdeploy esegue prima del programma: rende visibili solo le
/// librerie di riserva che il PC non ha.
const FALLBACK_HOOK: &str = r#"# crogiolo: librerie di riserva, usate solo se il PC non le ha.
_ci_riserva="$APPDIR/usr/lib/compila-installa-riserva"
_ci_ldconfig=""
for _ci_l in /sbin/ldconfig /usr/sbin/ldconfig /bin/ldconfig /usr/bin/ldconfig; do
    if [ -x "$_ci_l" ]; then _ci_ldconfig="$_ci_l"; break; fi
done
# Deve funzionare anche con «set -e» (l'AppRun di linuxdeploy) e una volta sola.
# Con la glibc inclusa («Massima compatibilità») non serve: c'è già tutto.
if [ -d "$_ci_riserva" ] && [ -z "${COMPILA_INSTALLA_RISERVA:-}" ] && [ -z "${CI_GLIBC_INCLUSA:-}" ]; then
    export COMPILA_INSTALLA_RISERVA=1
    @PULIZIA@
    _ci_cache="$(${_ci_ldconfig:-false} -p 2>/dev/null || true)"
    _ci_dir=""
    for _ci_f in "$_ci_riserva"/*; do
        [ -e "$_ci_f" ] || continue
        # Niente comandi del PC qui: con LD_LIBRARY_PATH prenderebbero le librerie dell'AppImage.
        _ci_n="${_ci_f##*/}"
        if ! printf '%s\n' "$_ci_cache" | grep -q "^[[:space:]]*$_ci_n "; then
            if [ -z "$_ci_dir" ]; then
                _ci_dir="$(mktemp -d "${TMPDIR:-/tmp}/compila-installa-riserva.XXXXXX" || true)"
                [ -n "$_ci_dir" ] || break
            fi
            ln -sf "$_ci_f" "$_ci_dir/$_ci_n" || true
        fi
    done
    if [ -n "$_ci_dir" ]; then
        # Anche usr/lib: lì linuxdeploy ha messo le dipendenze delle librerie di riserva.
        export LD_LIBRARY_PATH="$_ci_dir:$APPDIR/usr/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
    fi
fi
unset _ci_riserva _ci_ldconfig _ci_l _ci_cache _ci_dir _ci_f _ci_n _ci_o
true
"#;

/// Librerie (nome → percorso nel sistema) che i programmi dell'AppDir usano dal sistema.
fn system_libraries(appdir: &Path, extra: &[PathBuf], ld_path: &str) -> Vec<(String, PathBuf)> {
    let mut files = crate::slim::elf_files(appdir);
    files.extend(extra.iter().filter_map(|p| std::fs::canonicalize(p).ok()).filter(|p| is_elf(p)));
    crate::slim::outside(&files, appdir, ld_path)
}

/// Sottocartelle di usr/lib (relative all'AppDir) con librerie del programma, tranne le
/// librerie di riserva (quelle si attivano solo se mancano nel PC).
fn nested_lib_dirs(appdir: &Path) -> Vec<PathBuf> {
    let lib = appdir.join("usr/lib");
    so_dirs(&[appdir.join("usr")])
        .into_iter()
        .filter(|d| *d != lib && !d.starts_with(appdir.join(FALLBACK_DIR)) && !d.starts_with(appdir.join(crate::jack::DIR)))
        .filter_map(|d| d.strip_prefix(appdir).ok().map(Path::to_path_buf))
        .collect()
}

/// Ci sono programmi (non librerie) nelle sottocartelle di usr/lib? linuxdeploy li tratta come
/// librerie e fa cercare le dipendenze solo accanto a loro: da soli non trovano usr/lib.
fn programs_under_lib(dir: &Path, depth: usize) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::read_dir(dir).is_ok_and(|rd| {
        rd.flatten().any(|e| {
            let p = e.path();
            let Ok(t) = e.file_type() else { return false };
            if t.is_dir() {
                return depth > 0 && !p.ends_with("compila-installa-sistema") && programs_under_lib(&p, depth - 1);
            }
            t.is_file()
                && !e.file_name().to_string_lossy().contains(".so")
                && e.metadata().is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
                && is_elf(&p)
        })
    })
}

/// Librerie che linuxdeploy lascia apposta al sistema (glibc, grafica, audio di base…).
const HOST_LIBS: &[&str] = &[
    "libBrokenLocale.so.1",
    "libEGL.so.1",
    "libGL.so.1",
    "libGLX.so.0",
    "libGLdispatch.so.0",
    "libICE.so.6",
    "libOpenGL.so.0",
    "libSM.so.6",
    "libX11-xcb.so.1",
    "libX11.so.6",
    "libanl.so.1",
    "libasound.so.2",
    "libc.so.6",
    "libcidn.so.1",
    "libcom_err.so.2",
    "libdl.so.2",
    "libdrm.so.2",
    "libexpat.so.1",
    "libfontconfig.so.1",
    "libfreetype.so.6",
    "libfribidi.so.0",
    "libgbm.so.1",
    "libgcc_s.so.1",
    "libglapi.so.0",
    "libgmp.so.10",
    "libgpg-error.so.0",
    "libharfbuzz.so.0",
    "libjack.so.0",
    "libm.so.6",
    "libmvec.so.1",
    "libnss_compat.so.2",
    "libnss_dns.so.2",
    "libnss_files.so.2",
    "libnss_hesiod.so.2",
    "libnss_nis.so.2",
    "libnss_nisplus.so.2",
    "libpipewire-0.3.so.0",
    "libpthread.so.0",
    "libresolv.so.2",
    "librt.so.1",
    "libstdc++.so.6",
    "libthread_db.so.1",
    "libusb-1.0.so.0",
    "libutil.so.1",
    "libuuid.so.1",
    "libwayland-client.so.0",
    "libxcb-dri2.so.0",
    "libxcb-dri3.so.0",
    "libxcb.so.1",
    "libz.so.1",
    "ld-linux-x86-64.so.2",
    "linux-vdso.so.1",
];

/// Librerie che i programmi dell'AppImage estratta prendono dal sistema anche se non
/// dovrebbero (non incluse, o non raggiungibili dal loro percorso di ricerca): su un altro
/// PC mancherebbero. `ld` = cartelle che l'avvio dell'AppImage rende visibili.
fn not_bundled(root: &Path, ld: &str) -> Vec<String> {
    let mut out: Vec<String> = system_libraries(root, &[], ld)
        .into_iter()
        .map(|(n, _)| n)
        .filter(|n| !HOST_LIBS.contains(&n.as_str()))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Libreria che porta dentro l'AppImage i percorsi fissi del prefisso (traduzioni, dati,
/// plugin, programmi ausiliari): vedi `percorsi.c`.
const PATH_SHIM_SRC: &str = include_str!("percorsi.c");
const PATH_SHIM: &str = "compila-installa-percorsi.so";
const PATH_SHIM_HOOK: &str = r#"# crogiolo: i percorsi fissi (/usr/local/...) usano i file dentro l'AppImage.
# Con la glibc inclusa («Massima compatibilità») la carica lo script 00-compat.
if [ -z "${CI_GLIBC_INCLUSA:-}" ]; then
    case ":${LD_PRELOAD:-}:" in
        *compila-installa-percorsi.so*) ;;
        *) export LD_PRELOAD="$APPDIR/usr/lib/compila-installa-percorsi.so${LD_PRELOAD:+:$LD_PRELOAD}" ;;
    esac
fi
# Da amministratore il programma può scrivere la sua configurazione in /etc/<nome>: la cartella che il
# suo pacchetto installerebbe si crea al primo avvio, se manca. Quelle comuni del sistema no.
if [ -d "$APPDIR/usr/etc" ] && [ "$(id -u)" = 0 ]; then
    for ci_d in "$APPDIR"/usr/etc/*/; do
        ci_n="${ci_d%/}"; ci_n="${ci_n##*/}"
        case "$ci_n" in
            '*'|*.d|xdg|dbus-1|polkit-1|default|systemd|udev|X11|security|skel|init|rc*|cron*|alternatives|opt|conf.*) ;;
            # Con la libreria dei percorsi «/etc/$ci_n» sembrerebbe esserci già (è quella dell'AppImage).
            *) (
                unset LD_PRELOAD LD_LIBRARY_PATH
                mkdir -p "/etc/$ci_n"
                for ci_f in "$ci_d"*; do
                    # Quello che c'è già resta com'è.
                    if [ -e "$ci_f" ] && [ ! -e "/etc/$ci_n/${ci_f##*/}" ]; then cp -r "$ci_f" "/etc/$ci_n/"; fi
                done
            ) 2>/dev/null || true ;;
        esac
    done
fi
true
"#;

/// Nome dell'interprete Python dentro l'AppImage.
const BUNDLED_PYTHON: &str = "python3";
const PYTHON_HOOK: &str = r#"# crogiolo: Python incluso nell'AppImage, isolato da quello del sistema.
export PYTHONHOME="$APPDIR/usr"
case ":$PATH:" in *":$APPDIR/usr/bin:"*) ;; *) export PATH="$APPDIR/usr/bin:$PATH" ;; esac
export PYTHONNOUSERSITE=1
export PYTHONDONTWRITEBYTECODE=1
unset PYTHONPATH
true
"#;

/// Script con «#!…python…» in prima riga?
pub fn is_python_script(p: &Path) -> bool {
    use std::io::Read;
    // Basta l'inizio: si chiede anche dei programmi compilati, che possono pesare centinaia di MB.
    let mut head = Vec::new();
    let read = std::fs::File::open(p).and_then(|f| f.take(512).read_to_end(&mut head));
    let first = head.split(|&b| b == b'\n').next().unwrap_or(&[]);
    read.is_ok() && first.starts_with(b"#!") && String::from_utf8_lossy(first).contains("python")
}

/// Script della shell che avvia un programma Python («exec python3 -m programma "$@"»)?
fn runs_python(p: &Path) -> bool {
    std::fs::read_to_string(p).is_ok_and(|t| {
        t.lines().map(str::trim).filter(|l| !l.starts_with('#')).any(|l| {
            let mut w = l.split_whitespace().skip_while(|w| *w == "exec" || *w == "env" || w.contains('='));
            w.next().is_some_and(|c| {
                let c = c.trim_matches('"').rsplit('/').next().unwrap_or("");
                c.strip_prefix("python").is_some_and(|v| v.chars().all(|c| c.is_ascii_digit() || c == '.'))
            })
        })
    })
}

/// Lo script avvia un file Python del programma («exec ${prefix}/share/prog/prog.py "$@"»)?
/// Se sì lo fa partire con il Python dell'AppImage: con la prima riga del file («#!/usr/bin/python3»)
/// userebbe quello del PC, che può mancare o non vedere i moduli inclusi.
fn starts_python_file(script: &Path, appdir: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(script) else { return false };
    let files = list_files(appdir);
    let is_program = |tail: &str| files.iter().any(|f| f.ends_with(tail) && is_python_script(&appdir.join(f)));
    let mut found = false;
    let lines: Vec<String> = text
        .lines()
        .map(|l| match python_file_at(l).filter(|(_, tail)| is_program(tail)) {
            Some((at, _)) => {
                found = true;
                format!("{}\"${{APPDIR:+$APPDIR/usr/bin/}}{BUNDLED_PYTHON}\" {}", &l[..at], &l[at..])
            }
            None => l.to_string(),
        })
        .collect();
    found && std::fs::write(script, lines.join("\n") + "\n").is_ok()
}

/// Lo script ne avvia un altro del progetto, che è quello che chiama Python (gufw lancia
/// gufw-pkexec dopo la password)?
fn calls_python_script(script: &Path, appdir: &Path) -> bool {
    let bin = appdir.join("usr/bin");
    std::fs::read_to_string(script).is_ok_and(|t| {
        t.lines().filter(|l| !l.trim_start().starts_with('#')).any(|l| {
            l.split(|c: char| c.is_whitespace() || "\"'=;&|()`$".contains(c)).any(|w| {
                let other = bin.join(w.rsplit('/').next().unwrap_or(w));
                !w.is_empty() && Some(other.as_path()) != Some(script) && other.is_file() && !is_elf(&other) && runs_python(&other)
            })
        })
    })
}

/// Lo script nomina un comando Python del programma, anche dietro pkexec o in una variabile
/// («APP=/usr/bin/prog» e poi «pkexec "$APP"»)?
fn names_python_program(script: &Path, appdir: &Path) -> bool {
    std::fs::read_to_string(script).is_ok_and(|t| {
        t.lines().filter(|l| !l.trim_start().starts_with('#')).any(|l| {
            l.split(|c: char| c.is_whitespace() || "\"'=;&|()`".contains(c)).any(|w| {
                let name = w.rsplit('/').next().unwrap_or(w);
                !name.is_empty() && is_python_script(&appdir.join("usr/bin").join(name))
            })
        })
    })
}

/// Con Python incluso, i comandi Python dell'AppImage che partono da un altro programma o dopo la
/// password devono usare quello, non «/usr/bin/python3» del PC: è il primo nel PATH.
fn python_scripts_from_path(appdir: &Path) {
    let Ok(rd) = std::fs::read_dir(appdir.join("usr/bin")) else { return };
    for p in rd.flatten().map(|e| e.path()).filter(|p| is_python_script(p)) {
        let Ok(text) = std::fs::read(&p) else { continue };
        let end = text.iter().position(|&b| b == b'\n').unwrap_or(text.len());
        let mut new = format!("#!/usr/bin/env {BUNDLED_PYTHON}").into_bytes();
        new.extend_from_slice(&text[end..]);
        if new != text {
            let _ = std::fs::write(&p, new);
        }
    }
}

/// In una riga di shell che avvia qualcosa: dove comincia il comando e il suo percorso dopo
/// l'ultima variabile («exec ${prefix}/share/prog/prog.py» → 5, «share/prog/prog.py»).
fn python_file_at(line: &str) -> Option<(usize, String)> {
    if line.trim_start().starts_with('#') {
        return None;
    }
    let mut at = line.len() - line.trim_start().len();
    loop {
        let rest = &line[at..];
        let word = rest.split_whitespace().next()?;
        if word == "exec" || word == "env" || (word.contains('=') && !word.starts_with(['"', '/', '$'])) {
            at += word.len();
            at += line[at..].len() - line[at..].trim_start().len();
            continue;
        }
        let c = word.trim_matches(['"', '\'']);
        let tail = c.rsplit(['}', '$']).next().unwrap_or(c);
        let tail = &tail[tail.find('/')? + 1..];
        return (!tail.is_empty()).then(|| (at, tail.to_string()));
    }
}

/// Copia nell'AppDir l'interprete Python del sistema (o del contenitore) e la sua libreria
/// standard, senza test e cache. Ritorna la versione («3.12»).
pub fn bundle_python(appdir: &Path) -> Result<String, String> {
    let out = std::process::Command::new("python3")
        .args([
            "-c",
            "import sys, sysconfig; print(sys.executable); print(sysconfig.get_paths()['stdlib']); print('%d.%d' % sys.version_info[:2])",
        ])
        .output()
        .map_err(|e| format!("python3 non parte: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let mut it = text.lines();
    let (Some(exe), Some(stdlib), Some(ver)) = (it.next(), it.next(), it.next()) else {
        return Err("python3 non risponde".into());
    };
    let exe = std::fs::canonicalize(exe).map_err(|e| e.to_string())?;
    let bin = appdir.join("usr/bin");
    std::fs::create_dir_all(&bin).map_err(|e| e.to_string())?;
    std::fs::copy(&exe, bin.join(BUNDLED_PYTHON)).map_err(|e| e.to_string())?;
    let stdlib = Path::new(stdlib);
    let name = stdlib
        .file_name()
        .ok_or("libreria standard non trovata")?
        .to_owned();
    let dest = appdir.join("usr/lib").join(name);
    // Test, IDLE, tkinter (serve Tk) e i pacchetti del sistema non servono al programma.
    copy_tree_skip(
        stdlib,
        &dest,
        &[
            "test",
            "idlelib",
            "tkinter",
            "turtledemo",
            "ensurepip",
            "site-packages",
            "dist-packages",
            "lib2to3",
        ],
    )
    .map_err(|e| e.to_string())?;
    Ok(ver.trim().to_string())
}

/// Cartelle di /usr/share comuni a tutti i programmi.
const COMMON_SHARE: &[&str] = &[
    "applications", "icons", "pixmaps", "man", "doc", "locale", "metainfo", "appdata", "glib-2.0", "mime", "info",
    "bash-completion", "zsh", "fish", "help", "gnome", "dbus-1", "fonts", "themes", "licenses", "X11", "polkit-1",
];

/// Dati che ogni PC ha di suo, o che devono essere quelli del PC.
const PC_SHARE: &[&str] = &[
    "zoneinfo", "zoneinfo-icu", "cursors", "terminfo", "systemd", "factory", "keymaps", "kbd", "glvnd", "vulkan", "egl", "drirc.d", "fontconfig", "cups",
    "p11-kit", "ssl", "ca-certificates", "pki", "applnk", "lib", "alsa", "pulseaudio", "pipewire", "wireplumber", "xsessions", "wayland-sessions",
    "defaults", "misc", "dict", "perl", "perl5", "python3", "tcltk", "gir-1.0", "vala", "pkgconfig", "cmake", "aclocal", "qt5", "qt6", "sounds",
];

/// «/usr/share/tesseract-ocr/5/tessdata», «/usr/share/poppler»: le librerie della distro hanno
/// scritte dentro le cartelle dei loro dati, che su un altro PC possono mancare. Si copiano
/// nell'AppDir (percorsi.c le usa solo se il PC non le ha).
fn library_data_dirs(bytes: &[u8]) -> Vec<String> {
    const KEY: &[u8] = b"/usr/share/";
    let mut out: Vec<String> = Vec::new();
    let mut at = 0;
    while let Some(i) = bytes[at..].windows(KEY.len()).position(|w| w == KEY) {
        let start = at + i;
        let before = start.checked_sub(1).map(|b| bytes[b]);
        let rest = &bytes[start + KEY.len()..];
        let end = rest.iter().position(|b| !(b.is_ascii_alphanumeric() || b"_-+./".contains(b))).unwrap_or(rest.len());
        at = start + KEY.len() + end;
        // Dentro un percorso più lungo («$HOME/usr/share/…») o con una parte da riempire («%s»).
        if before.is_some_and(|b| b.is_ascii_alphanumeric() || b"/}".contains(&b)) || rest.get(end) == Some(&b'%') {
            continue;
        }
        let rel = String::from_utf8_lossy(&rest[..end]).trim_matches('/').to_string();
        let first = rel.split('/').next().unwrap_or("");
        if !first.is_empty() && !rel.contains("..") && !COMMON_SHARE.contains(&first) && !PC_SHARE.contains(&first) && !out.contains(&rel) {
            out.push(rel);
        }
    }
    out
}

/// Per ogni libreria della distro, le cartelle di /usr/share dei pacchetti di dati da cui dipende il
/// suo («libgtksourceview-4-0» → «libgtksourceview-4-common» → «gtksourceview-4»).
fn data_beside_libraries(linked: &[PathBuf]) -> Vec<(PathBuf, Vec<String>)> {
    if crate::detect::which("dpkg-query").is_none() {
        return vec![];
    }
    let ask = |args: &[&str]| crate::runner::capture("dpkg-query", args).unwrap_or_default();
    // Pacchetto → pacchetti di dati nominati tra le dipendenze.
    let table = ask(&["-W", "-f", "${Package}\t${Depends}\n"]);
    let data: std::collections::HashMap<&str, Vec<&str>> = table
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(p, d)| {
            let d = d.split([',', '|']).filter_map(|x| x.split_whitespace().next()).map(|x| x.split(':').next().unwrap_or(x));
            (p, d.filter(|x| x.ends_with("-common") || x.ends_with("-data")).collect::<Vec<_>>())
        })
        .filter(|(p, d)| p.starts_with("lib") && !d.is_empty())
        .collect();
    // Una domanda sola a dpkg per tutte le librerie: nome del file → pacchetti.
    let libs: Vec<PathBuf> = linked.iter().filter(|l| l.starts_with("/usr") || l.starts_with("/lib")).cloned().collect();
    let mut dirs: std::collections::HashMap<String, Vec<String>> = Default::default();
    let mut out = Vec::new();
    for (path, owner) in dpkg_owned(&libs) {
        let Some(lib) = libs.iter().find(|l| l.file_name() == path.file_name()) else { continue };
        let mut mine: Vec<String> = Vec::new();
        for pkg in data.get(owner.as_str()).into_iter().flatten() {
            let v = dirs.entry(pkg.to_string()).or_insert_with(|| share_dirs(&ask(&["-L", pkg])));
            mine.extend(v.iter().cloned());
        }
        if !mine.is_empty() {
            out.push((lib.clone(), mine));
        }
    }
    out
}

/// Le cartelle proprie («gtksourceview-4») tra i file di un pacchetto, non quelle comuni a tutti.
fn share_dirs(files: &str) -> Vec<String> {
    let mut v: Vec<String> = files
        .lines()
        .filter_map(|l| l.strip_prefix("/usr/share/")?.split_once('/'))
        .map(|(d, _)| d.to_string())
        .filter(|d| d.len() > 3 && !is_common_share(d) && !["lintian", "bug", "doc-base", "gettext", "menu", "thumbnailers"].contains(&d.as_str()))
        .collect();
    v.sort();
    v.dedup();
    v
}

/// Copia in `to` i file di `from` che non ci sono già. Ritorna quanti.
fn merge_missing(from: &Path, to: &Path) -> usize {
    let mut n = 0;
    for f in list_files(from) {
        let dest = to.join(&f);
        if !dest.exists() && dest.parent().is_some_and(|d| std::fs::create_dir_all(d).is_ok()) && std::fs::copy(from.join(&f), &dest).is_ok() {
            n += 1;
        }
    }
    n
}

/// Cartella di /usr/share comune a tutti i programmi, o che riguarda il PC?
pub fn is_common_share(name: &str) -> bool {
    COMMON_SHARE.contains(&name) || PC_SHARE.contains(&name)
}

fn add_library_data(appdir: &Path, linked: &[PathBuf]) -> Vec<String> {
    const MAX: u64 = 60_000_000;
    let mut done: Vec<String> = Vec::new();
    // Anche i moduli Python della distro (matplotlib) leggono i loro dati da /usr/share.
    let modules = appdir.join("usr/lib/python3/dist-packages");
    let modules: Vec<PathBuf> =
        list_files(&modules).into_iter().filter(|f| f.extension().is_some_and(|e| e == "py")).map(|f| modules.join(f)).collect();
    let beside = data_beside_libraries(linked);
    for lib in linked.iter().filter(|l| l.starts_with("/usr") || l.starts_with("/lib")).chain(&modules) {
        let Ok(b) = std::fs::read(lib) else { continue };
        // Il percorso intero («/usr/share/poppler») o solo il nome («gtksourceview-4», che la
        // libreria cerca in tutte le cartelle dei dati).
        let by_name = beside.iter().filter(|(l, _)| l == lib).flat_map(|(_, d)| d.iter());
        let by_name = by_name.filter(|d| crate::glibdata::contains(&b, d.as_bytes())).cloned();
        for rel in library_data_dirs(&b).into_iter().chain(by_name) {
            let (from, to) = (Path::new("/usr/share").join(&rel), appdir.join("usr/share").join(&rel));
            // La cartella può esserci già perché il progetto vi aggiunge file suoi (uno stile in
            // gtksourceview-4): quelli della libreria servono lo stesso.
            let merge = from.is_dir() && to.is_dir();
            if !from.exists() || (to.exists() && !merge) || done.contains(&rel) {
                continue;
            }
            let size: u64 = if from.is_dir() {
                list_files(&from).iter().filter_map(|f| std::fs::metadata(from.join(f)).ok()).map(|m| m.len()).sum()
            } else {
                std::fs::metadata(&from).map(|m| m.len()).unwrap_or(0)
            };
            if size == 0 || size > MAX || std::fs::create_dir_all(to.parent().unwrap_or(appdir)).is_err() {
                continue;
            }
            // -L: nella distro diversi dati sono collegamenti ad altri pacchetti.
            let copied = if merge {
                merge_missing(&from, &to) > 0
            } else {
                std::process::Command::new("cp").arg("-rL").arg(&from).arg(&to).status().is_ok() && to.exists()
            };
            if copied {
                done.push(rel);
            }
        }
    }
    done
}

/// Qualche programma o libreria dell'AppDir ha scritto dentro il prefisso di compilazione?
fn mentions_prefix(appdir: &Path) -> bool {
    let mut needles = vec![format!("{PREFIX}/")];
    // Cartelle di dati proprie del programma, cercate in /usr/share anche se il prefisso è un
    // altro. Quelle comuni a tutti i programmi non contano.
    if let Ok(rd) = std::fs::read_dir(appdir.join("usr/share")) {
        needles.extend(
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .filter(|n| !COMMON_SHARE.contains(&n.as_str()))
                .map(|n| format!("/usr/share/{n}")),
        );
    }
    list_files(appdir).iter().any(|rel| {
        let p = appdir.join(rel);
        is_elf(&p)
            && std::fs::read(&p)
                .is_ok_and(|d| needles.iter().any(|n| crate::glibdata::contains(&d, n.as_bytes())))
    })
}

/// Inizio di ogni script di avvio: l'AppRun di linuxdeploy li esegue prima di impostare
/// APPDIR (che c'è solo se si parte dal file .AppImage, non dalla cartella estratta).
pub(crate) const APPDIR_PRELUDE: &str = "[ -n \"${APPDIR:-}\" ] || APPDIR=\"$(dirname \"$(readlink -f \"$0\")\")\"\nexport APPDIR\n";

/// Scrive uno script di avvio in apprun-hooks con l'inizio comune.
pub(crate) fn write_hook(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(path, format!("{APPDIR_PRELUDE}{text}"))
}

/// Il programma ha una cartella di dati sua in usr/share? Può cercarla senza nominare il prefisso,
/// nelle cartelle dei dati del sistema (QStandardPaths, g_get_system_data_dirs): Nomacs non
/// trovava temi e traduzioni.
fn has_own_data(appdir: &Path) -> bool {
    std::fs::read_dir(appdir.join("usr/share")).is_ok_and(|r| {
        r.flatten().any(|e| e.path().is_dir() && !is_common_share(&e.file_name().to_string_lossy()))
    })
}

/// Se i programmi cercano file in percorsi fissi del prefisso, compila la libreria che li
/// porta dentro l'AppImage e il suo script di avvio. Ritorna true se è stata aggiunta.
fn add_path_shim(appdir: &Path, always: bool, ctx: &Ctx) -> bool {
    let hook = appdir.join("apprun-hooks/compila-installa-percorsi.sh");
    let lib = appdir.join("usr/lib").join(PATH_SHIM);
    let _ = std::fs::remove_file(&hook);
    let _ = std::fs::remove_file(&lib);
    if !always && !mentions_prefix(appdir) && !has_own_data(appdir) && !appdir.join(SYSTEM_MIRROR).is_dir() && !appdir.join("usr/etc").is_dir() {
        return false;
    }
    let Some(cc) = ["cc", "gcc", "clang"]
        .into_iter()
        .find(|c| crate::detect::which(c).is_some())
    else {
        ctx.line("  ⚠ Manca il compilatore C: i percorsi fissi (traduzioni, dati) potrebbero non trovarsi nell'AppImage.");
        return false;
    };
    let tmp =
        std::env::temp_dir().join(format!("compila-installa-percorsi-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp);
    let src = tmp.join("percorsi.c");
    let built = std::fs::create_dir_all(appdir.join("usr/lib")).is_ok()
        && std::fs::write(&src, PATH_SHIM_SRC).is_ok()
        && std::process::Command::new(cc)
            .args(["-shared", "-fPIC", "-O2", "-o"])
            .arg(&lib)
            .arg(&src)
            .arg("-ldl")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
    let _ = std::fs::remove_dir_all(&tmp);
    if !built
        || std::fs::create_dir_all(appdir.join("apprun-hooks")).is_err()
        || write_hook(&hook, PATH_SHIM_HOOK).is_err()
    {
        let _ = std::fs::remove_file(&lib);
        ctx.line("  ⚠ Non riesco a preparare i percorsi fissi: traduzioni e dati potrebbero non trovarsi nell'AppImage.");
        return false;
    }
    ctx.line(format!(
        "  Percorsi fissi ({PREFIX}/…): traduzioni, dati e plugin si useranno da dentro l'AppImage"
    ));
    true
}

/// Script che aggiunge a QT_PLUGIN_PATH le cartelle «plugins» del progetto (con librerie)
/// diverse da usr/plugins, che Qt trova da sé con qt.conf.
fn add_qt_plugin_hook(appdir: &Path) {
    let hook = appdir.join("apprun-hooks/compila-installa-qtplugin.sh");
    let _ = std::fs::remove_file(&hook);
    let usr_plugins = appdir.join("usr/plugins");
    let mut dirs: Vec<String> = Vec::new();
    for rel in list_files(&appdir.join("usr")) {
        let p = appdir.join("usr").join(&rel);
        if !p.to_string_lossy().contains(".so") {
            continue;
        }
        // La cartella «plugins» più vicina sopra il file.
        let mut cur = p.parent();
        while let Some(c) = cur {
            if c == appdir {
                break;
            }
            if c.file_name().is_some_and(|n| n == "plugins") {
                if c != usr_plugins
                    && let Ok(r) = c.strip_prefix(appdir)
                {
                    let s = format!("$APPDIR/{}", r.display());
                    if !dirs.contains(&s) {
                        dirs.push(s);
                    }
                }
                break;
            }
            cur = c.parent();
        }
    }
    if dirs.is_empty() {
        return;
    }
    for d in &dirs {
        link_qt_plugins(&appdir.join(d.trim_start_matches("$APPDIR/")), &usr_plugins);
    }
    let text = format!(
        "# crogiolo: plugin del progetto fuori da usr/plugins\n\
         export QT_PLUGIN_PATH=\"{}${{QT_PLUGIN_PATH:+:$QT_PLUGIN_PATH}}\"\ntrue\n",
        dirs.join(":")
    );
    let _ = std::fs::create_dir_all(appdir.join("apprun-hooks"));
    let _ = write_hook(&hook, &text);
}

/// I programmi KDE avviano gli altri attraverso systemd: il programma avviato non è più loro figlio e
/// l'AppImage si smonta appena il primo si chiude. Con Calligra, dove la finestra iniziale si chiude
/// dopo aver aperto Words, quello resterebbe senza i suoi file. Avviato in modo diretto la tiene montata.
fn add_kio_hook(appdir: &Path, libraries: &[(String, PathBuf)]) {
    let hook = appdir.join("apprun-hooks/compila-installa-kio.sh");
    let _ = std::fs::remove_file(&hook);
    if libraries.iter().any(|(n, _)| n.starts_with("libKF6KIOGui.so") || n.starts_with("libKF5KIOGui.so")) {
        let _ = write_hook(&hook, "# crogiolo: i programmi avviati da questo restano legati all'AppImage\nexport _KDE_APPLICATIONS_AS_FORKING=1\ntrue\n");
    }
}

/// Molti programmi (digiKam) aprono da sé i loro plugin e li cercano solo nella cartella di Qt
/// (`QLibraryInfo::PluginsPath`), non in QT_PLUGIN_PATH: lì si mettono dei collegamenti alle cartelle
/// del progetto che non ci sono già.
fn link_qt_plugins(from: &Path, qt: &Path) {
    let (Some(usr), Some(own)) = (qt.parent(), qt.parent().and_then(|u| from.strip_prefix(u).ok())) else { return };
    // Solo le cartelle che Qt stessa userebbe con un altro prefisso: lib/plugins, lib/qt6/plugins,
    // lib/<architettura>/qt6/plugins. Una «plugins» in lib/<programma> è un'altra cosa.
    let mut parts: Vec<&str> = own.iter().filter_map(|c| c.to_str()).collect();
    parts.retain(|c| !matches!(*c, "lib" | "lib64" | "plugins" | "qt" | "qt5" | "qt6") && !c.ends_with("-linux-gnu"));
    if !parts.is_empty() || !usr.is_dir() {
        return;
    }
    let _ = std::fs::create_dir_all(qt);
    for e in std::fs::read_dir(from).into_iter().flatten().flatten() {
        let to = qt.join(e.file_name());
        if e.path().is_dir() && to.symlink_metadata().is_err() {
            let _ = std::os::unix::fs::symlink(Path::new("..").join(own).join(e.file_name()), to);
        }
    }
}

/// Copia nell'AppDir le librerie di riserva e lo script che le attiva. Ritorna i nomi.
fn add_fallback_libs(appdir: &Path, extra: &[PathBuf], ld_path: &str, ctx: &Ctx) -> Vec<String> {
    let mut all = system_libraries(appdir, extra, ld_path);
    add_kio_hook(appdir, &all);
    for p in extra {
        if let Some(n) = p.file_name().map(|n| n.to_string_lossy().to_string()).filter(|n| !all.iter().any(|(x, _)| x == n)) {
            all.push((n, p.clone()));
        }
    }
    let mut wanted: Vec<(String, PathBuf)> = all
        .iter()
        .filter(|(n, _)| FALLBACK_LIBS.contains(&n.as_str()))
        .cloned()
        .collect();
    // OpenGL: libepoxy (GTK 4, …) e glvnd aprono gli smistatori durante l'uso (dlopen), quindi
    // non risultano tra le librerie collegate. Se il programma usa OpenGL, ci vanno tutti.
    let uses_gl = all.iter().any(|(n, _)| {
        n.starts_with("libepoxy") || n.starts_with("libEGL") || n.starts_with("libGL") || n.starts_with("libOpenGL")
    });
    if uses_gl {
        // OpenGL ES è in un pacchetto a parte: chi la apre durante l'uso (WebKit, GTK 4) non la
        // dichiara e nel contenitore può mancare.
        let gles = "libGLESv2.so.2";
        if !["/usr/lib/x86_64-linux-gnu", "/usr/lib64", "/usr/lib"].iter().any(|d| Path::new(d).join(gles).exists()) {
            install_libraries(&[gles.to_string()], ctx);
        }
        for name in GL_DISPATCHERS {
            if wanted.iter().any(|(n, _)| n == name) {
                continue;
            }
            if let Some(p) = ["/usr/lib/x86_64-linux-gnu", "/usr/lib64", "/usr/lib"]
                .iter()
                .map(|d| Path::new(d).join(name))
                .find(|p| p.exists())
            {
                wanted.push((name.to_string(), p));
            }
        }
    }
    if wanted.is_empty() {
        return vec![];
    }
    let dir = appdir.join(FALLBACK_DIR);
    let hooks = appdir.join("apprun-hooks");
    if std::fs::create_dir_all(&dir).is_err() || std::fs::create_dir_all(&hooks).is_err() {
        return vec![];
    }
    let mut names = Vec::new();
    for (name, path) in wanted {
        let real = std::fs::canonicalize(&path).unwrap_or(path);
        if std::fs::copy(&real, dir.join(&name)).is_ok() {
            names.push(name);
        }
    }
    if !names.is_empty() {
        let _ = write_hook(&hooks.join("compila-installa-riserva.sh"), &FALLBACK_HOOK.replace("@PULIZIA@", RESERVE_CLEANUP));
    }
    names
}

/// Correzioni che la creazione dell'AppImage applica da sola, un tentativo dopo l'altro.
/// Ognuna nasce da un errore riconosciuto (di linuxdeploy o della prova di avvio).
#[derive(Default)]
struct Fixes {
    /// Il programma d'avvio non va passato a linuxdeploy come eseguibile.
    no_executable: bool,
    /// File .desktop rifatto pulito (Exec, Icon, Categories validi).
    clean_desktop: bool,
    /// Icona generica al posto di quella che manca o non va.
    generic_icon: bool,
    /// Senza il plugin Qt di linuxdeploy (se è lui a fallire).
    no_qt_plugin: bool,
    /// Librerie da includere a mano (caricate a runtime, che linuxdeploy non vede).
    extra_libs: Vec<PathBuf>,
    /// Cartelle in più dove cercare le librerie.
    extra_dirs: Vec<PathBuf>,
    /// Moduli QML da copiare a mano nell'AppDir (cartella di sistema, percorso relativo).
    extra_qml: Vec<(PathBuf, PathBuf)>,
    /// Cartelle di plugin della distro (caricati durante l'uso) da copiare nell'AppImage.
    system_plugin_dirs: Vec<PathBuf>,
    /// I plugin consigliati dalle librerie del programma sono già stati installati.
    library_plugins_asked: bool,
    /// Il programma usa Qt Designer (vedi [`uses_designer`]); None finché non si è guardato.
    designer: Option<bool>,
    /// Librerie aperte con il nome senza versione (libX.so, che c'è solo con i pacchetti di
    /// sviluppo): se ne mette una copia con quel nome nell'AppImage.
    dev_name_libs: Vec<PathBuf>,
    /// Strumenti Qt (qmake, qmlimportscanner) già installati una volta.
    qt_tools_tried: bool,
    /// La prova prima del pacchetto (plugin della distro usati) è già stata fatta.
    previewed: bool,
    /// Cartelle di dati del programma prese dai pacchetti della distro, se già cercate.
    distro_data: Option<Vec<PathBuf>>,
    /// Cartelle dei moduli nominati dal pacchetto della distro (cercate dopo un avvio fallito).
    distro_modules: Vec<PathBuf>,
    /// Il programma ha detto che manca il server JACK: collegamento a PipeWire.
    jack: bool,
    /// Lo script di avvio della distro è già stato cercato.
    starter_tried: bool,
    /// Plugin SVG di Qt da includere (l'avvio ha detto «Unsupported image format»).
    qt_svg: bool,
}

enum Attempt {
    Done,
    Retry,
    Fatal,
}

const APPIMAGE_TRIES: usize = 8;

/// Cartelle di plugin che linuxdeploy apre in base alle librerie Qt usate, anche se la distro non
/// ha plugin di quel tipo: allora si ferma. Vuote vanno bene.
fn prepare_qt_plugin_dirs() {
    const DIRS: [&str; 17] = [
        "geoservices", "mediaservice", "audio", "position", "sensors", "sensorgestures", "texttospeech", "printsupport", "sqldrivers",
        "multimedia", "geometryloaders", "sceneparsers", "renderplugins", "renderers", "gamepads", "canbus", "webview",
    ];
    for base in ["/usr/lib/x86_64-linux-gnu", "/usr/lib64", "/usr/lib"] {
        for v in ["qt5/plugins", "qt6/plugins"] {
            let p = Path::new(base).join(v);
            if p.is_dir() {
                for d in DIRS {
                    let _ = std::fs::create_dir_all(p.join(d));
                }
            }
        }
    }
}

fn build_appimage(dir: &Path, root: &Path, meta: &Meta, out: &Path, ctx: &Ctx) -> bool {
    let done = build_appimage_attempts(dir, root, meta, out, ctx);
    crate::translations::clean();
    done
}

fn build_appimage_attempts(dir: &Path, root: &Path, meta: &Meta, out: &Path, ctx: &Ctx) -> bool {
    let Some(tool) = linuxdeploy_path() else {
        ctx.line("✘ linuxdeploy non disponibile.");
        return false;
    };
    ctx.line("▶ Creazione dell'AppImage");
    let mut fixes = Fixes::default();
    for attempt in 1..=APPIMAGE_TRIES {
        if attempt > 1 {
            ctx.line(format!(
                "▶ Rifaccio l'AppImage con la correzione (tentativo {attempt} di {APPIMAGE_TRIES})"
            ));
        }
        match appimage_attempt(dir, root, meta, out, ctx, &tool, &mut fixes) {
            Attempt::Done => return true,
            Attempt::Fatal => {
                discard_appimage(dir, out, ctx);
                return false;
            }
            Attempt::Retry => {}
        }
    }
    ctx.line(format!(
        "✘ Dopo {APPIMAGE_TRIES} tentativi con correzioni l'AppImage non è ancora a posto."
    ));
    discard_appimage(dir, out, ctx);
    false
}

/// Interprete dei programmi JavaScript di GNOME, incluso nell'AppImage.
const BUNDLED_GJS: &str = "gjs";

/// «#!/usr/bin/gjs -m» → opzioni per l'interprete («-m »); None se non è un programma GJS.
fn gjs_options(script: &Path) -> Option<String> {
    use std::io::Read;
    let mut b = [0u8; 256];
    let n = std::fs::File::open(script).ok()?.read(&mut b).ok()?;
    let text = String::from_utf8_lossy(&b[..n]).to_string();
    let first = text.strip_prefix("#!")?.lines().next()?.to_string();
    let mut w = first.split_whitespace().skip_while(|w| !matches!(w.rsplit('/').next(), Some("gjs" | "gjs-console")));
    w.next()?;
    Some(w.filter(|o| o.starts_with('-')).map(|o| format!("{o} ")).collect())
}

/// Un'AppImage che non ha passato la prova non resta tra i file pronti: si sposta nella
/// cartella di lavoro del progetto, così nessuno la usa o la distribuisce per sbaglio.
fn discard_appimage(dir: &Path, out: &Path, ctx: &Ctx) {
    if !out.is_file() {
        return;
    }
    let dest = work_dir(dir).join(format!(
        "NON-FUNZIONANTE-{}",
        out.file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default()
    ));
    if std::fs::rename(out, &dest).is_ok()
        || (std::fs::copy(out, &dest).is_ok() && std::fs::remove_file(out).is_ok())
    {
        ctx.line(format!(
            "  L'AppImage non riuscita non resta in uscita: per esaminarla è in {}",
            dest.display()
        ));
    }
}

/// Tipo di file secondo il contenuto (non il nome).
#[derive(Debug, PartialEq)]
enum FileKind {
    Elf,
    ShellScript,
    OtherScript,
    Other,
}

fn file_kind(p: &Path) -> FileKind {
    use std::io::Read;
    if is_elf(p) {
        return FileKind::Elf;
    }
    let mut head = [0u8; 128];
    let n = std::fs::File::open(p)
        .and_then(|mut f| f.read(&mut head))
        .unwrap_or(0);
    let head = &head[..n];
    if head.starts_with(b"#!") {
        let first = head.split(|b| *b == b'\n').next().unwrap_or(head);
        let first = String::from_utf8_lossy(first);
        if first.contains("sh") && !first.contains("python") && !first.contains("perl") {
            return FileKind::ShellScript;
        }
        return FileKind::OtherScript;
    }
    FileKind::Other
}

/// File .desktop dell'AppDir (usr/share/applications), in ordine.
fn desktop_files(appdir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(appdir.join("usr/share/applications"))
        .map(|r| {
            r.flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == "desktop"))
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

pub fn desktop_value(text: &str, key: &str) -> Option<String> {
    let mut in_main = false;
    for l in text.lines() {
        let l = l.trim();
        if l.starts_with('[') {
            in_main = l == "[Desktop Entry]";
            continue;
        }
        if in_main && let Some(v) = l.strip_prefix(key).and_then(|r| r.strip_prefix('=')) {
            return Some(v.trim().to_string());
        }
    }
    None
}

/// Prima parola di Exec= senza percorso (Exec=/usr/local/bin/foo %f → foo).
fn exec_program(exec: &str) -> Option<String> {
    // Lanciatori che chiedono i permessi o aprono un terminale: il programma è dopo.
    const WRAPPERS: &[&str] = &["pkexec", "sudo", "gksu", "gksudo", "kdesu", "su-to-root", "env", "-X", "-c", "--", "sh", "bash"];
    let base = exec
        .split_whitespace()
        .filter(|w| !w.contains('='))
        .map(|w| w.rsplit('/').next().unwrap_or(w).trim_matches(['"', '\'']))
        .find(|b| !b.is_empty() && !WRAPPERS.contains(b) && !b.starts_with('%') && !b.starts_with('-'))?;
    Some(base.to_string())
}

/// Punteggio di un eseguibile come programma principale: grafico (usa Qt, GTK, SDL, wx),
/// nome simile a quello del progetto, niente «cli», «helper», «test».
fn main_score(p: &Path, name: &str) -> i32 {
    let n = p.file_name().map(|f| f.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let name = name.to_ascii_lowercase();
    let mut score = 0;
    if is_elf(p) {
        score += 10;
        let bytes = std::fs::read(p).unwrap_or_default();
        let has = |needle: &[u8]| crate::glibdata::contains(&bytes, needle);
        if has(b"libQt6Widgets") || has(b"libQt5Widgets") || has(b"libQt6Quick") || has(b"libQt5Quick")
            || has(b"libgtk-") || has(b"libSDL") || has(b"libwx_")
        {
            score += 20;
        }
    }
    if !n.is_empty() && (name.starts_with(&n) || n.starts_with(&name)) {
        score += 15;
    }
    for bad in ["cli", "helper", "test", "daemon", "-cmd", "server"] {
        if n.contains(bad) {
            score -= 25;
        }
    }
    score
}

/// Quanto un file .desktop sembra quello principale del programma.
fn desktop_score(text: &str, file: &Path, program: &str, name: &str) -> i32 {
    let simple = |s: &str| s.to_lowercase().replace(|c: char| !c.is_ascii_alphanumeric(), "");
    let name = simple(name);
    let file = file.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    // «org.gnome.Foo» → «Foo»
    let last = simple(file.rsplit('.').next().unwrap_or(&file));
    let mut score = 0;
    if simple(program) == name {
        score += 20;
    }
    if last == name {
        score += 10;
    }
    if ["NoDisplay", "Hidden"].iter().any(|k| desktop_value(text, k).is_some_and(|v| v == "true")) {
        score -= 40;
    }
    if desktop_value(text, "Categories").is_none_or(|c| c.is_empty()) {
        score -= 15;
    }
    score
}

/// Programma d'avvio: quello del .desktop (se esiste in usr/bin), poi quello col nome del
/// pacchetto, poi il primo vero programma (ELF), poi il primo file. Con il suo .desktop.
fn entry_program(appdir: &Path, name: &str) -> Option<(String, Option<PathBuf>)> {
    let bin = appdir.join("usr/bin");
    // Un progetto può averne diversi (avvio automatico, gestori di indirizzi, impostazioni):
    // vince quello che si vede nel menu e che ha il nome del progetto.
    let mut best: Option<(i32, String, PathBuf)> = None;
    for d in desktop_files(appdir) {
        if let Ok(t) = std::fs::read_to_string(&d)
            && let Some(p) = desktop_value(&t, "Exec").and_then(|e| exec_program(&e))
            && bin.join(&p).is_file()
        {
            let score = desktop_score(&t, &d, &p, name);
            if best.as_ref().is_none_or(|(s, _, _)| score > *s) {
                best = Some((score, p, d));
            }
        }
    }
    if let Some((_, p, d)) = best {
        return Some((p, Some(d)));
    }
    if bin.join(name).is_file() {
        return Some((name.into(), None));
    }
    let mut v: Vec<PathBuf> = std::fs::read_dir(&bin)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    v.sort();
    // Il migliore per punteggio; a parità il primo in ordine alfabetico.
    let pick = v
        .iter()
        .max_by_key(|p| (main_score(p, name), std::cmp::Reverse((*p).clone())))?
        .file_name()?
        .to_string_lossy()
        .to_string();
    Some((pick, None))
}

/// File che il progetto installa fuori dal prefisso (Makefile con /usr/bin o /etc scritti a
/// mano): in AppDir/usr quelli di /usr, /bin e /sbin; una copia dei dati va anche nella
/// cartella che `percorsi.c` usa per i percorsi assoluti della distro. Ritorna quanti sono.
fn add_outside_prefix(root: &Path, appdir: &Path) -> usize {
    let mut n = 0;
    for rel in list_files(root) {
        let rel = rel.to_string_lossy().trim_start_matches('/').to_string();
        if rel.starts_with(&format!("{}/", &PREFIX[1..])) {
            continue;
        }
        let dest = if rel.starts_with("usr/") {
            rel.clone()
        } else if ["bin/", "sbin/", "lib/", "etc/"].iter().any(|d| rel.starts_with(d)) {
            format!("usr/{rel}")
        } else if let Some((name, tail)) = rel.strip_prefix("opt/").and_then(|r| r.split_once('/')) {
            // «/opt/programma/bin/programma»: è dove installa il progetto di esempio di Qt Creator.
            // Con una sua cartella bin è un prefisso come gli altri; senza, resta tutto insieme.
            if root.join("opt").join(name).join("bin").is_dir() {
                format!("usr/{tail}")
            } else {
                let src = root.join(&rel);
                if !tail.contains('/') && is_elf(&src) {
                    let link = appdir.join("usr/bin").join(tail);
                    let _ = std::fs::create_dir_all(appdir.join("usr/bin"));
                    let _ = std::os::unix::fs::symlink(Path::new("../lib").join(name).join(tail), link);
                }
                format!("usr/lib/{name}/{tail}")
            }
        } else {
            continue;
        };
        let src = root.join(&rel);
        let data = rel.starts_with("usr/share/") || rel.starts_with("usr/lib");
        let mut targets = vec![appdir.join(&dest)];
        if data {
            targets.push(appdir.join(SYSTEM_MIRROR).join(&rel));
        }
        let mut done = false;
        for t in targets {
            if std::fs::symlink_metadata(&t).is_ok() {
                continue;
            }
            if let Some(d) = t.parent() {
                let _ = std::fs::create_dir_all(d);
            }
            done |= std::process::Command::new("cp").arg("-a").arg(&src).arg(&t).status().is_ok_and(|s| s.success());
        }
        n += usize::from(done);
    }
    n
}

/// Programmi in usr/sbin e usr/games: si spostano in usr/bin (dove linuxdeploy, il PATH e la
/// scelta del programma principale li cercano) lasciando un collegamento al loro posto.
fn gather_programs(appdir: &Path) -> Vec<String> {
    let bin = appdir.join("usr/bin");
    let mut out = Vec::new();
    for sub in ["sbin", "games"] {
        let Ok(rd) = std::fs::read_dir(appdir.join("usr").join(sub)) else { continue };
        for e in rd.flatten() {
            let (from, name) = (e.path(), e.file_name());
            let to = bin.join(&name);
            if !e.file_type().is_ok_and(|t| t.is_file()) || std::fs::symlink_metadata(&to).is_ok() {
                continue;
            }
            if std::fs::create_dir_all(&bin).is_ok() && std::fs::rename(&from, &to).is_ok() {
                let _ = std::os::unix::fs::symlink(Path::new("../bin").join(&name), &from);
                out.push(name.to_string_lossy().to_string());
            }
        }
    }
    out.sort();
    out
}

/// Cosa ha installato un progetto senza programmi, e cosa conviene fare.
fn explain_no_program(root: &Path) -> Vec<String> {
    let files: Vec<String> = list_files(root).iter().map(|p| p.to_string_lossy().to_string()).collect();
    let any = |s: &str| files.iter().any(|f| f.contains(s));
    let what = if any("gnome-shell/extensions/") {
        "un'estensione di GNOME Shell"
    } else if any("/plasma/") || any("/plasmoids/") {
        "un componente del desktop KDE Plasma"
    } else if any("nautilus-python") || any("nautilus/extensions") || any("/caja") || any("/nemo") {
        "un'estensione del gestore dei file"
    } else if any("site-lisp/") || any("/emacs/") {
        "un'estensione di Emacs"
    } else if any("/include/") || any("/pkgconfig/") {
        "una libreria per altri programmi"
    } else if files.iter().any(|f| f.ends_with(".so") || f.contains("/lib/") || f.contains("/libexec/")) {
        "un componente (plugin) per altri programmi"
    } else if !files.is_empty() && files.iter().all(|f| f.contains("/share/")) {
        "un insieme di dati (temi, caratteri, icone…)"
    } else {
        return vec!["  Controlla che la compilazione abbia prodotto qualcosa.".into()];
    };
    vec![
        format!("  Questo progetto è {what}: si aggiunge a programmi già installati, non si avvia da solo."),
        "  Un'AppImage non può contenerlo. In «Risultato» scegli .deb o .rpm: si installa nel sistema e funziona.".into(),
    ]
}

/// Categorie principali valide per appimagetool (desktop-file-validate).
const MAIN_CATEGORIES: &[&str] = &[
    "AudioVideo",
    "Audio",
    "Video",
    "Development",
    "Education",
    "Game",
    "Graphics",
    "Network",
    "Office",
    "Science",
    "Settings",
    "System",
    "Utility",
];

/// Un programma senza .desktop ha una finestra? Da qui dipende se nel menù si apre un terminale e se
/// la prova di avvio lo apre davvero o si accontenta di «--version». Contano solo le librerie che
/// usa di persona: ffmpeg arriva a SDL per vie traverse ma resta da terminale.
fn is_graphical(exe: &Path, appdir: &Path) -> bool {
    const LIBS: &[&str] = &["libgtk-3.", "libgtk-4.", "libgtk-x11-2", "libQt5Widgets", "libQt6Widgets", "libQt5Quick.", "libQt6Quick.", "libSDL-", "libSDL2-", "libSDL3.", "libwx_gtk", "libfltk"];
    const MODULES: &[&str] = &["PyQt5", "PyQt6", "PySide2", "PySide6", "tkinter", "wx", "pygame", "customtkinter"];
    if is_elf(exe) {
        let out = crate::runner::capture("readelf", &["-d", &exe.display().to_string()]).unwrap_or_default();
        return out.lines().filter(|l| l.contains("(NEEDED)")).any(|l| LIBS.iter().any(|k| l.contains(&format!("[{k}"))));
    }
    let Ok(text) = std::fs::read_to_string(exe) else { return false };
    if !text.lines().next().is_some_and(|l| l.starts_with("#!") && l.contains("python")) {
        // Uno script di shell: conta il programma dell'AppDir che avvia («exec "$d/programma"»).
        let started = started_by(&text);
        return list_files(appdir)
            .into_iter()
            .filter(|f| f.file_name().is_some_and(|n| started.contains(n.to_string_lossy().as_ref())))
            .map(|f| appdir.join(f))
            .any(|f| is_elf(&f) && is_graphical(&f, appdir));
    }
    // Lo script di avvio e i moduli del programma che importa, per qualche passaggio (avvio → main → app).
    let all = list_files(appdir);
    // L'avvio scritto da noi lancia un comando del progetto tenuto a parte.
    let command = text.split_once("\"comandi\", \"").and_then(|(_, r)| r.split('"').next()).map(|n| format!("comandi/{n}"));
    let command = command.and_then(|c| all.iter().find(|f| f.ends_with(&c))).and_then(|f| std::fs::read_to_string(appdir.join(f)).ok());
    let files: Vec<PathBuf> = all.into_iter().filter(|f| f.extension().is_some_and(|e| e == "py")).collect();
    let mut todo = vec![text];
    todo.extend(command);
    let mut seen: std::collections::HashSet<PathBuf> = Default::default();
    for _ in 0..4 {
        let mut next = Vec::new();
        for t in &todo {
            let names = python_names(t);
            if names.iter().any(|n| MODULES.contains(&n.split('.').next().unwrap_or(n))) || t.contains("gi.repository import") && t.contains("Gtk") {
                return true;
            }
            for n in names {
                let path = n.replace('.', "/");
                for f in &files {
                    if (f.ends_with(format!("{path}.py")) || f.ends_with(format!("{path}/__init__.py"))) && seen.insert(f.clone()) {
                        next.extend(std::fs::read_to_string(appdir.join(f)));
                    }
                }
            }
        }
        todo = next;
    }
    false
}

/// Nomi dei programmi che uno script di shell indica con il percorso («exec "$d/programma"»).
fn started_by(script: &str) -> std::collections::HashSet<&str> {
    script
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .flat_map(|l| l.split(|c: char| c.is_whitespace() || "\"';&|()".contains(c)))
        .filter_map(|w| w.rsplit_once('/').map(|(_, n)| n))
        .filter(|n| !n.is_empty())
        .collect()
}

/// Un file .desktop nei sorgenti, non installato, apre `exe` senza terminale: il programma ha una
/// finestra, e la prova di avvio non si può accontentare di «--version».
fn window_in_sources(dir: &Path, exe: &str) -> bool {
    let mut todo = vec![(dir.to_path_buf(), 0)];
    while let Some((d, depth)) = todo.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let (p, name) = (e.path(), e.file_name().to_string_lossy().into_owned());
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                if depth < 4 && !name.starts_with(['.', '_']) && name != "node_modules" {
                    todo.push((p, depth + 1));
                }
            } else if name.ends_with(".desktop") || name.ends_with(".desktop.in") {
                let t = std::fs::read_to_string(&p).unwrap_or_default();
                let program = desktop_value(&t, "Exec").and_then(|x| x.split_whitespace().next().and_then(|w| w.rsplit('/').next()).map(str::to_string));
                if program.as_deref() == Some(exe) && desktop_value(&t, "Terminal").is_none_or(|v| v != "true") {
                    return true;
                }
            }
        }
    }
    false
}

/// Nomi interi importati all'inizio di riga («from a.b import c» → «a.b», «a.b.c»).
fn python_names(text: &str) -> Vec<String> {
    let mut v = Vec::new();
    for l in text.lines().filter(|l| !l.starts_with([' ', '\t'])) {
        if let Some((m, what)) = l.strip_prefix("from ").and_then(|r| r.split_once(" import ")) {
            let m = m.trim().trim_start_matches('.');
            v.push(m.to_string());
            v.extend(what.split(',').filter_map(|w| w.trim_matches(['(', ' ']).split_whitespace().next()).map(|w| format!("{m}.{w}")));
        } else if let Some(r) = l.strip_prefix("import ") {
            v.extend(r.split(',').filter_map(|w| w.split_whitespace().next()).map(str::to_string));
        } else if let Some((_, r)) = l.split_once("run_module(\"") {
            v.extend(r.split('"').next().map(str::to_string));
        }
    }
    v.retain(|n| !n.is_empty() && n != "." );
    v
}

/// .desktop essenziale e valido, tenendo nome, icona, categorie e terminale dell'originale.
/// Senza originale vale `graphical` (vedi [`is_graphical`]).
fn clean_desktop_text(orig: Option<&str>, exe: &str, name: &str, icon: &str, graphical: bool) -> String {
    let get = |k: &str| orig.and_then(|t| desktop_value(t, k));
    let app_name = get("Name").unwrap_or_else(|| name.to_string());
    let terminal = get("Terminal").is_some_and(|v| v == "true") || orig.is_none() && !graphical;
    let args: Vec<String> = get("Exec")
        .map(|e| {
            e.split_whitespace()
                .skip_while(|w| w.contains('='))
                .skip(1)
                .filter(|w| w.starts_with('%'))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let mut cats: Vec<String> = get("Categories")
        .unwrap_or_default()
        .split(';')
        .filter(|c| MAIN_CATEGORIES.contains(c) || c.starts_with("X-"))
        .map(str::to_string)
        .collect();
    cats.dedup();
    if !cats.iter().any(|c| MAIN_CATEGORIES.contains(&c.as_str())) {
        cats.push("Utility".into());
    }
    let exec = std::iter::once(exe.to_string())
        .chain(args)
        .collect::<Vec<_>>()
        .join(" ");
    let mut t = format!(
        "[Desktop Entry]\nType=Application\nName={app_name}\nExec={exec}\nIcon={icon}\nTerminal={terminal}\nCategories={};\n",
        cats.join(";")
    );
    if let Some(c) = get("Comment") {
        t.push_str(&format!("Comment={c}\n"));
    }
    // Lega la finestra al .desktop: senza, nell'elenco delle finestre manca l'icona.
    if let Some(c) = get("StartupWMClass").filter(|c| !c.is_empty()) {
        t.push_str(&format!("StartupWMClass={c}\n"));
    }
    t
}

/// Exec= con percorso assoluto (/usr/local/bin/foo) → solo il nome: dentro l'AppImage il
/// percorso non esiste e linuxdeploy non trova il programma.
fn fix_desktop_exec_paths(appdir: &Path) {
    for d in desktop_files(appdir) {
        let Ok(text) = std::fs::read_to_string(&d) else {
            continue;
        };
        let mut changed = false;
        let new: Vec<String> = text
            .lines()
            .map(|l| {
                for key in ["Exec=", "TryExec="] {
                    if let Some(v) = l.strip_prefix(key)
                        && v.trim_start().starts_with('/')
                        && let Some(p) = exec_program(v)
                    {
                        let rest: Vec<&str> = v.split_whitespace().skip(1).collect();
                        changed = true;
                        return format!(
                            "{key}{}",
                            std::iter::once(p.as_str())
                                .chain(rest)
                                .collect::<Vec<_>>()
                                .join(" ")
                        );
                    }
                }
                l.to_string()
            })
            .collect();
        if changed {
            let _ = std::fs::write(&d, new.join("\n") + "\n");
        }
    }
}

/// Cerca una libreria per nome: nell'AppDir, nelle cartelle già note, poi nel sistema
/// (ldconfig, /usr/local, /opt). Ritorna il percorso del file.
pub fn find_library(soname: &str, appdir: &Path, extra: &[PathBuf]) -> Option<PathBuf> {
    fn walk(d: &Path, name: &str, depth: usize) -> Option<PathBuf> {
        if depth > 6 {
            return None;
        }
        let rd = std::fs::read_dir(d).ok()?;
        let mut dirs = Vec::new();
        for e in rd.flatten() {
            let p = e.path();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                dirs.push(p);
            } else if e.file_name().to_string_lossy() == name {
                return Some(p);
            }
        }
        dirs.into_iter().find_map(|d| walk(&d, name, depth + 1))
    }
    if let Some(p) = walk(&appdir.join("usr"), soname, 0) {
        return Some(p);
    }
    for d in extra {
        let p = d.join(soname);
        if p.exists() {
            return Some(p);
        }
    }
    if let Ok(o) = std::process::Command::new("ldconfig").arg("-p").output() {
        for l in String::from_utf8_lossy(&o.stdout).lines() {
            let l = l.trim();
            if l.starts_with(&format!("{soname} "))
                && l.contains("x86-64")
                && let Some(p) = l.rsplit("=> ").next()
            {
                return Some(PathBuf::from(p.trim()));
            }
        }
    }
    [
        "/usr/local/lib",
        "/usr/local/lib64",
        "/opt",
        "/usr/lib",
        "/usr/lib64",
    ]
    .iter()
    .find_map(|d| walk(Path::new(d), soname, 2))
}

/// Nomi di librerie (libqualcosa.so…) citati in una riga di errore.
fn sonames_in(line: &str) -> Vec<String> {
    line.split(|c: char| c.is_whitespace() || matches!(c, ':' | '"' | '\'' | ',' | '(' | ')' | '/'))
        .filter(|w| w.starts_with("lib") && (w.ends_with(".so") || w.contains(".so.")))
        .map(str::to_string)
        .collect()
}

/// Installa (con il gestore dei pacchetti) i pacchetti che forniscono queste librerie.
/// Ritorna true se ha installato qualcosa.
fn install_libraries(libs: &[String], ctx: &Ctx) -> bool {
    let wanted: Vec<crate::deps::Missing> = libs
        .iter()
        .filter_map(|l| lib_stem(l))
        .map(crate::deps::Missing::Lib)
        .collect();
    install_for(&wanted, ctx)
}

fn install_for(wanted: &[crate::deps::Missing], ctx: &Ctx) -> bool {
    let pkgs: Vec<String> = crate::deps::resolve(wanted)
        .into_iter()
        .filter(|s| s.selected)
        .filter_map(|s| s.packages.into_iter().next())
        .collect();
    let pm = crate::pkgmgr::current();
    let mut pkgs = pm.missing(&pkgs);
    pkgs.sort();
    pkgs.dedup();
    // L'indice dei file può nominare un pacchetto che gli elenchi non hanno: uno solo sconosciuto
    // farebbe fallire tutta l'installazione.
    if matches!(pm, crate::pkgmgr::Pm::Apt | crate::pkgmgr::Pm::Pacman) {
        pkgs = pm.available(&pkgs);
    }
    if pkgs.is_empty() {
        return false;
    }
    ctx.line(format!("  Le installo: {}", pkgs.join(" ")));
    run_steps(
        &[Step::root(
            "Installazione delle librerie per l'AppImage",
            pm.install_only_cmd(&pkgs),
            None,
        )],
        ctx,
    )
}

/// Righe di linuxdeploy/appimagetool che servono a capire un errore.
pub fn is_tool_message(line: &str) -> bool {
    let l = line.trim_start_matches(['│', ' ']);
    l.starts_with("Deploying executable")
        || l.starts_with("Deploying shared library")
        || l.starts_with("Deploying dependencies for ELF file")
        || l.contains("ERROR")
        || l.contains("rror:")
        || l.contains("Could not")
        || l.contains("Invalid magic")
        || l.contains("ElfFileParseError")
        || l.contains("terminate called")
        || l.contains("what():")
        || l.contains("Failed to")
        || l.contains("cannot open shared object")
}

/// Le cartelle «designer» dei moduli QML (icone e schede per l'editor di Qt, 200 file solo in Qt
/// Quick Controls): il plugin Qt di linuxdeploy copia ogni modulo intero. Come in
/// [`hide_nested_plugins`] si spostano mentre lavora.
fn hide_qml_designer(qml: &Path) -> Vec<(PathBuf, PathBuf)> {
    let park = qml.with_file_name("qml-spostati-ci");
    let mut moved = Vec::new();
    let mut stack = vec![qml.to_path_buf()];
    while let Some(d) = stack.pop() {
        for p in std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir() && !p.is_symlink()) {
            // Un modulo che si chiama così ha il suo qmldir, e resta.
            if p.file_name().is_some_and(|n| n == "designer") && !p.join("qmldir").exists() {
                let to = park.join(moved.len().to_string());
                if std::fs::create_dir_all(&park).is_ok() && std::fs::rename(&p, &to).is_ok() {
                    moved.push((p, to));
                }
            } else {
                stack.push(p);
            }
        }
    }
    moved
}

/// Il plugin Qt di linuxdeploy prende per librerie anche le cartelle dentro quelle dei plugin
/// (DTK: imageformats/based-dtk) e si ferma. Nel contenitore si spostano mentre lavora; se il
/// programma le usa, le aggiunge poi la prova di avvio. Ritorna (posto vero, posto provvisorio).
fn hide_nested_plugins(plugins: &Path) -> Vec<(PathBuf, PathBuf)> {
    if !crate::container::inside() {
        return vec![];
    }
    let dirs = |d: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(d).map(|r| r.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect()).unwrap_or_default()
    };
    let park = plugins.with_file_name("plugin-spostati-ci");
    let mut moved = Vec::new();
    for from in dirs(plugins).iter().flat_map(|c| dirs(c)) {
        let _ = std::fs::create_dir_all(&park);
        let to = park.join(moved.len().to_string());
        if std::fs::rename(&from, &to).is_ok() {
            moved.push((from, to));
        }
    }
    moved
}

fn absent_qt_path(lines: &[String]) -> Option<(String, bool)> {
    lines.iter().rev().find_map(|l| {
        if let Some((_, p)) = l.split_once("Cannot deploy non-existing library file: ") {
            return Some((p.trim().to_string(), false));
        }
        let (_, p) = l.split_once("cannot open directory: No such file or directory [")?;
        p.trim_end().strip_suffix(']').filter(|p| p.contains("/plugins/")).map(|p| (p.to_string(), true))
    })
}

/// Legge l'errore di linuxdeploy e sceglie la correzione. Ritorna una descrizione della
/// correzione applicata, oppure None se non c'è niente di nuovo da provare.
fn diagnose_linuxdeploy(
    lines: &[String],
    fixes: &mut Fixes,
    appdir: &Path,
    ctx: &Ctx,
) -> Option<String> {
    let clean = |l: &String| l.trim_start_matches(['│', ' ']).to_string();
    let lines: Vec<String> = lines.iter().map(clean).collect();
    // Solo le righe d'errore vere: gli avvisi (es. «Could not find copyright files») non
    // fanno fallire linuxdeploy e porterebbero a correzioni sbagliate.
    let errors: Vec<&String> = lines
        .iter()
        .filter(|l| {
            !l.starts_with("Deploying ")
                && !l.contains("WARNING")
                && !l.contains("copyright")
                && !l.contains("skipping deployment")
        })
        .collect();
    let has = |pat: &str| errors.iter().any(|l| l.to_lowercase().contains(pat));
    // 0. Il plugin Qt si aspetta file o cartelle che la distro mette in pacchetti a parte
    // («Cannot deploy non-existing library file», «directory iterator cannot open directory»).
    if let Some((path, is_dir)) = absent_qt_path(&lines) {
        let p = Path::new(&path);
        if is_dir {
            if crate::container::inside() && !p.exists() && std::fs::create_dir_all(p).is_ok() {
                return Some(format!("la distro non ha plugin in {path}: preparo la cartella vuota che linuxdeploy cerca"));
            }
        } else if !p.exists() && install_for(&[crate::deps::Missing::File(path.clone())], ctx) && p.exists() {
            return Some(format!("installo il pacchetto con {path}"));
        }
    }
    // 1. File che non è un programma (script, dati) passato come eseguibile.
    if has("invalid magic") || has("elffileparseerror") || has("not an elf") {
        if !fixes.no_executable {
            fixes.no_executable = true;
            return Some(
                "il file d'avvio non è un programma ELF: lo uso solo come punto di partenza".into(),
            );
        }
        let culprit = lines.iter().rev().find_map(|l| {
            l.strip_prefix("Deploying ")
                .and_then(|r| r.split_once(' '))
                .map(|(_, p)| p.to_string())
        });
        ctx.line(format!(
            "  File non valido per linuxdeploy: {}",
            culprit.as_deref().unwrap_or("sconosciuto")
        ));
        return None;
    }
    // 2. File .desktop rifiutato da appimagetool (categorie non registrate, chiavi errate).
    if (has("desktop file contains errors") || has("for key") || has("desktop-file-validate"))
        && !fixes.clean_desktop
    {
        fixes.clean_desktop = true;
        return Some(
            "il file .desktop del progetto non è valido per le AppImage: ne preparo uno pulito"
                .into(),
        );
    }
    // 3. Librerie non trovate.
    let mut libs: Vec<String> = errors
        .iter()
        .filter(|l| {
            let l = l.to_lowercase();
            l.contains("could not find")
                || l.contains("not found")
                || l.contains("cannot open shared object")
                || l.contains("failed to")
        })
        .flat_map(|l| sonames_in(l))
        .collect();
    libs.sort();
    libs.dedup();
    if !libs.is_empty() {
        return fix_libraries(&libs, fixes, appdir, ctx);
    }
    // 3. Icona.
    if has("icon") && !fixes.generic_icon {
        fixes.generic_icon = true;
        return Some("problema con l'icona: uso un'icona generica".into());
    }
    // 4. File .desktop o AppRun (Exec sbagliato, categorie non valide, validazione).
    if (has("desktop") || has("apprun") || has("exec") || has("categor") || has("validat"))
        && !fixes.clean_desktop
    {
        fixes.clean_desktop = true;
        return Some("file .desktop non valido: ne preparo uno pulito".into());
    }
    // 5. Plugin Qt.
    if has("plugin") && has("qt") && !fixes.no_qt_plugin {
        fixes.no_qt_plugin = true;
        return Some("il plugin Qt di linuxdeploy non funziona qui: procedo senza".into());
    }
    // 6. Errore non riconosciuto: si prova una volta con .desktop pulito e icona generica.
    if !fixes.clean_desktop || !fixes.generic_icon {
        fixes.clean_desktop = true;
        fixes.generic_icon = true;
        return Some(
            "errore non riconosciuto: riprovo con .desktop e icona preparati dall'app".into(),
        );
    }
    None
}

/// Rende disponibili le librerie: le cerca (AppDir, sistema), altrimenti installa il
/// pacchetto che le fornisce. Le aggiunge all'AppImage. None se non c'è niente di nuovo.
fn fix_libraries(libs: &[String], fixes: &mut Fixes, appdir: &Path, ctx: &Ctx) -> Option<String> {
    ctx.line(format!("  Librerie da sistemare: {}", libs.join(", ")));
    let mut added = Vec::new();
    let mut not_found = Vec::new();
    for lib in libs {
        match find_library(lib, appdir, &fixes.extra_dirs) {
            Some(p) => {
                // Il nome resta quello chiesto («libcurl.so.4», non «libcurl.so.4.8.0»): nell'AppImage
                // il caricatore lo cerca così.
                let real = std::fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
                if let Some(d) = real.parent()
                    && !fixes.extra_dirs.iter().any(|x| x == d)
                {
                    fixes.extra_dirs.push(d.to_path_buf());
                }
                if !fixes.extra_libs.contains(&p) {
                    fixes.extra_libs.push(p);
                    added.push(lib.clone());
                }
            }
            None => not_found.push(lib.clone()),
        }
    }
    if !not_found.is_empty() && install_libraries(&not_found, ctx) {
        for lib in &not_found {
            if let Some(p) = find_library(lib, appdir, &fixes.extra_dirs) {
                if let Some(d) = p.parent()
                    && !fixes.extra_dirs.iter().any(|x| x == d)
                {
                    fixes.extra_dirs.push(d.to_path_buf());
                }
                if !fixes.extra_libs.contains(&p) {
                    fixes.extra_libs.push(p);
                    added.push(lib.clone());
                }
            }
        }
    }
    if added.is_empty() {
        ctx.line(format!(
            "  Non trovo queste librerie né un pacchetto che le fornisca: {}",
            libs.join(", ")
        ));
        return None;
    }
    Some(format!("aggiungo all'AppImage: {}", added.join(", ")))
}

#[allow(clippy::too_many_arguments)]
fn appimage_attempt(
    dir: &Path,
    root: &Path,
    meta: &Meta,
    out: &Path,
    ctx: &Ctx,
    tool: &Path,
    fixes: &mut Fixes,
) -> Attempt {
    let appdir = work_dir(dir).join("AppDir");
    let extra_dir = work_dir(dir).join("appimage-extra");
    let _ = std::fs::remove_dir_all(&appdir);
    let _ = std::fs::remove_dir_all(&extra_dir);
    if std::fs::create_dir_all(appdir.join("usr")).is_err()
        || std::fs::create_dir_all(&extra_dir).is_err()
    {
        ctx.line("✘ Non posso creare la cartella AppDir");
        return Attempt::Fatal;
    }
    // L'AppImage vuole tutto sotto usr/: copiamo il contenuto di /usr/local.
    let local = root.join(&PREFIX[1..]);
    let _ = std::fs::create_dir_all(&local);
    if !run_steps(
        &[Step::user(
            "Preparazione della cartella AppDir",
            "cp",
            vec![
                "-a".into(),
                format!("{}/.", local.display()),
                appdir.join("usr").display().to_string(),
            ],
            None,
        )],
        ctx,
    ) {
        return Attempt::Fatal;
    }
    let outside = add_outside_prefix(root, &appdir);
    if outside > 0 {
        ctx.line(format!(
            "  {outside} file installati fuori da {PREFIX} (il progetto usa percorsi suoi): li metto nell'AppImage"
        ));
    }
    let moved = gather_programs(&appdir);
    if !moved.is_empty() {
        ctx.line(format!("  Programmi fuori da bin (sbin, games): li rendo avviabili dall'AppImage: {}", moved.join(", ")));
    }
    let fixed = relocate_scripts(&appdir);
    if fixed > 0 {
        ctx.line(format!(
            "  {fixed} script con percorsi fissi ({PREFIX}): li faccio puntare dentro l'AppImage"
        ));
    }
    fix_desktop_exec_paths(&appdir);
    // I simboli si tolgono qui una volta sola, prima che qualcuno modifichi i file: linuxdeploy
    // lancerebbe strip per ogni libreria, anche per quelle della distro che non ne hanno.
    let stripped = crate::slim::strip_early(&appdir);
    for (src, rel) in &fixes.extra_qml {
        let dest = appdir.join("usr/qml").join(rel);
        if let Some(parent) = dest.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::process::Command::new("cp")
            .arg("-a")
            .arg(src)
            .arg(&dest)
            .status();
    }
    let Some((exe, desktop)) = entry_program(&appdir, &meta.name) else {
        ctx.line("✘ Il progetto non installa nessun programma da avviare: non posso creare un'AppImage.");
        for l in explain_no_program(root) {
            ctx.line(l);
        }
        return Attempt::Fatal;
    };
    let exe_path = appdir.join("usr/bin").join(&exe);
    let kind = file_kind(&exe_path);
    if kind != FileKind::Elf && !fixes.no_executable {
        fixes.no_executable = true;
        ctx.line(format!(
            "  «{exe}» è uno script di avvio, non un programma: l'AppImage parte da lì e le librerie si prendono dai programmi che avvia"
        ));
    }
    if (kind == FileKind::ShellScript && wait_for_background(&exe_path)) || (kind != FileKind::Elf && wait_for_popen(&exe_path)) {
        ctx.line("  Lo script lancia il programma in sottofondo: l'AppImage aspetterà che finisca");
    }
    // Programma Python: l'interprete e la sua libreria standard vanno dentro l'AppImage,
    // così parte anche dove Python manca o ha un'altra versione.
    let python_script = kind != FileKind::Elf && is_python_script(&exe_path);
    let python = if python_script || (kind == FileKind::ShellScript && (runs_python(&exe_path) || starts_python_file(&exe_path, &appdir) || names_python_program(&exe_path, &appdir) || calls_python_script(&exe_path, &appdir))) {
        match bundle_python(&appdir) {
            Ok(v) => {
                ctx.line(format!(
                    "  Programma Python: includo Python {v} nell'AppImage"
                ));
                true
            }
            Err(e) => {
                ctx.line(format!(
                    "✘ Non riesco a includere Python nell'AppImage: {e}"
                ));
                return Attempt::Fatal;
            }
        }
    } else {
        false
    };
    // Programma compilato con plugin in Python (o che ne usa la libreria): stessa cosa, ma si
    // avvia da sé.
    let linked_early = if kind == FileKind::Elf {
        let ld = so_dirs(&[appdir.join("usr")]).iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(":");
        crate::glibdata::linked_libraries(&appdir, &[], &ld)
    } else {
        vec![]
    };
    let python = python || (kind == FileKind::Elf && crate::embedded::runs_python(&appdir, &linked_early) && match bundle_python(&appdir) {
        Ok(v) => {
            ctx.line(format!("  Il programma esegue anche codice Python (plugin): includo Python {v} nell'AppImage"));
            for d in crate::embedded::peas_loaders(&appdir, &linked_early, ctx) {
                if !fixes.system_plugin_dirs.contains(&d) {
                    fixes.system_plugin_dirs.push(d);
                }
            }
            true
        }
        Err(e) => {
            ctx.line(format!("  ⚠ Non riesco a includere Python per i plugin del programma: {e}"));
            false
        }
    });
    let introspection = kind != FileKind::Elf || python || crate::glibdata::links(&linked_early, "libgirepository") || crate::glibdata::links(&linked_early, "libpeas-");
    // Lo stesso per i programmi Perl, con i moduli che usano.
    let mut perl_dirs: Option<Vec<PathBuf>> = None;
    let perl = crate::perl::is_script(&exe_path);
    if kind != FileKind::Elf && !python && (perl || crate::perl::has_scripts(&appdir)) {
        match crate::perl::bundle(&appdir, ctx) {
            Ok(v) => perl_dirs = Some(v),
            Err(e) => {
                ctx.line(format!("✘ Non riesco a includere Perl nell'AppImage: {e}"));
                return Attempt::Fatal;
            }
        }
    }
    // E per quelli in JavaScript (GJS): fuori da GNOME l'interprete spesso non c'è.
    let gjs = if kind != FileKind::Elf && !python { gjs_options(&exe_path) } else { None };
    if gjs.is_some() {
        let from = crate::detect::which("gjs").and_then(|p| std::fs::canonicalize(p).ok());
        let to = appdir.join("usr/bin").join(BUNDLED_GJS);
        if !from.is_some_and(|f| std::fs::copy(f, &to).is_ok()) {
            ctx.line("✘ Non riesco a includere l'interprete JavaScript (gjs) nell'AppImage.");
            return Attempt::Fatal;
        }
        ctx.line("  Programma JavaScript (GJS): includo l'interprete nell'AppImage");
    }
    // Script di avvio non eseguibile (capita con alcuni install): l'AppImage non partirebbe.
    if kind != FileKind::Elf {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(m) = std::fs::metadata(&exe_path)
            && m.permissions().mode() & 0o111 == 0
        {
            let _ = std::fs::set_permissions(&exe_path, std::fs::Permissions::from_mode(0o755));
        }
    }
    // «Massima compatibilità»: linuxdeploy prima mette le librerie nell'AppDir, poi si
    // aggiungono glibc e librerie di base (compat.rs) e solo allora si crea l'AppImage.
    let compat_on = crate::compat::enabled();
    let mut args: Vec<String> = vec!["--appdir".into(), appdir.display().to_string()];
    // L'AppImage la crea la parte di linuxdeploy già estratta, con la compressione che
    // AppImageLauncher sa leggere; solo se l'estrazione non riesce lo fa linuxdeploy intero.
    let packer = appimage_plugin(tool);
    if !compat_on && packer.is_none() {
        args.extend(["--output".into(), "appimage".into()]);
    }
    // File .desktop: quello del progetto, oppure uno preparato da noi (nessuno, o pulito
    // dopo un errore). Con più .desktop si passa esplicitamente quello del programma scelto.
    let desktops = desktop_files(&appdir);
    for d in &desktops {
        relative_icon(d, dir, &appdir);
    }
    // Il .desktop scelto è quello dell'AppImage: se il progetto lo nasconde dal menù,
    // AppImageLauncher non la integrerebbe (e non direbbe perché).
    if let Some(d) = desktop.as_ref().or(desktops.first())
        && let Ok(t) = std::fs::read_to_string(d)
        && let Some((new, found)) = crate::launcher::unhide(&t)
        && std::fs::write(d, new).is_ok()
    {
        ctx.line(format!(
            "  {} era nascosto dal menù ({}): lo rendo visibile, altrimenti AppImageLauncher non integrerebbe l'AppImage",
            d.file_name().unwrap_or_default().to_string_lossy(),
            found.join(", ")
        ));
    }
    let orig_text = desktop
        .as_ref()
        .or(desktops.first())
        .and_then(|d| std::fs::read_to_string(d).ok());
    let mut icon = orig_text
        .as_deref()
        .and_then(|t| desktop_value(t, "Icon"))
        .filter(|v| !v.is_empty() && !v.contains('/'))
        .unwrap_or_else(|| meta.name.clone());
    // Nessuno la installa, ma nei sorgenti c'è.
    if !fixes.generic_icon
        && !has_icon(&appdir, &icon)
        && let Some(f) = put_icon(&menu_files(dir), &icon, &appdir.join("usr"))
    {
        ctx.line(format!("  Icona presa dai sorgenti del progetto: {f}"));
    }
    if !has_icon(&appdir, &icon) || fixes.generic_icon {
        if fixes.generic_icon {
            icon = meta.name.clone();
        }
        let path = extra_dir.join(format!("{icon}.svg"));
        if std::fs::write(&path, GENERIC_ICON).is_ok() {
            ctx.line(format!(
                "  Icona «{icon}» mancante o non valida: uso un'icona generica."
            ));
            args.extend(["--icon-file".into(), path.display().to_string()]);
        }
    }
    // Senza categorie appimagetool si ferma.
    if orig_text.as_deref().is_some_and(|t| desktop_value(t, "Categories").is_none_or(|c| c.is_empty())) {
        fixes.clean_desktop = true;
    }
    // Controllo preventivo: appimagetool rifiuta i .desktop con errori (es. Ardour,
    // «AudioEditing» tra le categorie). Se desktop-file-validate li trova, se ne fa uno pulito.
    if !fixes.clean_desktop
        && let Some(d) = desktop.as_ref().or(desktops.first())
        && let Ok(o) = std::process::Command::new("desktop-file-validate")
            .arg(d)
            .output()
        && String::from_utf8_lossy(&o.stdout).contains("error:")
    {
        ctx.line(
            "  Il file .desktop del progetto ha errori per le AppImage: ne preparo uno pulito",
        );
        fixes.clean_desktop = true;
    }
    let own_desktop = desktops.is_empty() || fixes.clean_desktop || fixes.generic_icon;
    let mut main_desktop = desktop.as_ref().or(desktops.first()).cloned();
    if own_desktop {
        let graphical = desktops.is_empty() && (is_graphical(&exe_path, &appdir) || window_in_sources(dir, &exe));
        let text = clean_desktop_text(orig_text.as_deref(), &exe, &meta.name, &icon, graphical);
        let path = extra_dir.join(format!("{}.desktop", meta.name));
        if std::fs::write(&path, text).is_err() {
            ctx.line("✘ Non posso creare il file .desktop");
            return Attempt::Fatal;
        }
        // Gli altri .desktop del progetto non servono nell'AppImage e potrebbero non essere validi.
        for d in &desktops {
            let _ = std::fs::remove_file(d);
        }
        if desktops.is_empty() {
            ctx.line(if graphical { "  Nessun file .desktop: ne creo uno (programma con finestra)." } else { "  Nessun file .desktop: ne creo uno (programma da terminale)." });
        }
        args.extend(["--desktop-file".into(), path.display().to_string()]);
        main_desktop = Some(path);
    } else if desktops.len() > 1
        && let Some(d) = desktop.as_ref().or(desktops.first())
    {
        args.extend(["--desktop-file".into(), d.display().to_string()]);
    }
    match ensure_png_icon(&appdir, &icon, &extra_dir) {
        Some(p) => ctx.line(format!("  Icona PNG per l'AppImage: {}", p.display())),
        None => ctx.line(
            "  ⚠ Nessuna icona PNG (e manca rsvg-convert per crearla dall'SVG): l'AppImage avrà un'icona generica.",
        ),
    }
    if !fixes.no_executable {
        args.extend(["--executable".into(), exe_path.display().to_string()]);
    }
    if python {
        let py = appdir.join("usr/bin").join(BUNDLED_PYTHON);
        args.extend(["--executable".into(), py.display().to_string()]);
    }
    if gjs.is_some() {
        args.extend(["--executable".into(), appdir.join("usr/bin").join(BUNDLED_GJS).display().to_string()]);
    }
    if let Some(dirs) = &perl_dirs {
        let pl = appdir.join("usr/bin").join(crate::perl::BUNDLED);
        args.extend(["--executable".into(), pl.display().to_string()]);
        for d in dirs {
            args.extend(["--deploy-deps-only".into(), d.display().to_string()]);
        }
    }
    // Programmi che un altro programma avvia (GParted: usr/libexec/gpartedbin): linuxdeploy guarda
    // solo usr/bin e usr/lib, e questi non troverebbero le librerie incluse.
    let libexec = appdir.join("usr/libexec");
    if list_files(&libexec).iter().any(|f| is_elf(&libexec.join(f))) {
        args.extend(["--deploy-deps-only".into(), libexec.display().to_string()]);
    }
    for lib in &fixes.extra_libs {
        // Di solito è un collegamento («libcurl.so.4» → «libcurl.so.4.8.0»): si guarda il file vero.
        if !std::fs::canonicalize(lib).is_ok_and(|p| is_elf(&p)) {
            continue;
        }
        // Con «--library» linuxdeploy segue i collegamenti e copia «libcurl.so.4.8.0», un nome che
        // nessuno cerca: la si mette già al suo posto con il nome giusto.
        let to = appdir.join("usr/lib").join(lib.file_name().unwrap_or_default());
        if lib.starts_with(&appdir) {
            args.extend(["--library".into(), lib.display().to_string()]);
        } else if std::fs::create_dir_all(appdir.join("usr/lib")).is_ok() && std::fs::copy(lib, &to).is_ok() {
            args.extend(["--deploy-deps-only".into(), to.display().to_string()]);
        }
    }
    // Plugin della distro trovati dalla prova di avvio: copiati allo stesso percorso (la
    // libreria percorsi li fa trovare lì), con le loro dipendenze.
    if crate::distro_data::wanted() && fixes.distro_data.is_none() {
        fixes.distro_data = Some(crate::distro_data::install(&meta.name, &meta.version, ctx));
    }
    crate::distro_data::copy_into(&appdir, SYSTEM_MIRROR, fixes.distro_data.as_deref().unwrap_or_default());
    for d in add_imagemagick(&appdir, &exe_path) {
        args.extend(["--deploy-deps-only".into(), d.display().to_string()]);
    }
    for d in copy_system_plugins(&appdir, &fixes.system_plugin_dirs) {
        args.extend(["--deploy-deps-only".into(), d.display().to_string()]);
    }
    crate::distro_data::link_modules(&appdir, SYSTEM_MIRROR, &fixes.distro_modules);
    // Prima di guardare quali plugin ci sono: i pacchetti per compilare si installano senza quelli
    // solo consigliati, e i plugin delle librerie sono spesso lì.
    if !std::mem::replace(&mut fixes.library_plugins_asked, true) && install_library_plugins(&appdir, ctx) == Some(false) {
        ctx.line("  ⚠ Non sono riuscito a installare i plugin delle librerie: qualche funzione potrebbe mancare.");
    }
    // Plugin delle stesse librerie (es. i moduli di KIO per aprire file e cartelle) e icone
    // dei programmi KDE: senza, il programma parte ma manca qualcosa.
    let designer = *fixes.designer.get_or_insert_with(|| uses_designer(&appdir, &exe_path));
    for d in copy_companion_plugins(&appdir, &exe_path, designer, ctx) {
        args.extend(["--deploy-deps-only".into(), d.display().to_string()]);
    }
    copy_kde_icons(&appdir, &exe_path, ctx);
    // Programmi Python e GJS: moduli e librerie GObject che usano mentre girano.
    let mut runtime_libs: Vec<PathBuf> = Vec::new();
    if introspection {
        if python {
            for d in crate::scripts::add_python_modules(dir, &appdir, &meta.name, ctx) {
                args.extend(["--deploy-deps-only".into(), d.display().to_string()]);
            }
        }
        runtime_libs = crate::scripts::add_typelibs(&appdir, &linked_early, ctx);
        if python {
            runtime_libs.extend(crate::scripts::add_opened_libraries(dir, &appdir, ctx));
        }
        for l in &runtime_libs {
            args.extend(["--library".into(), l.display().to_string()]);
        }
    }
    if crate::glibdata::links(&linked_early, "libgstreamer-1.0") || crate::glibdata::links(&runtime_libs, "libgstreamer-1.0") {
        crate::distro_data::gstreamer_plugins(ctx);
        for d in add_gstreamer(&appdir, &exe) {
            args.extend(["--deploy-deps-only".into(), d.display().to_string()]);
        }
    }
    for l in sdl_behind(&crate::glibdata::linked_libraries(&appdir, &[], &std::env::var("LD_LIBRARY_PATH").unwrap_or_default())) {
        ctx.line(format!("  SDL ne apre un'altra mentre gira: la includo ({})", l.display()));
        args.extend(["--library".into(), l.display().to_string()]);
        runtime_libs.push(l);
    }
    for f in copy_dev_name_libs(&appdir, &fixes.dev_name_libs) {
        args.extend(["--deploy-deps-only".into(), f.display().to_string()]);
    }
    // Wayland nativo di Qt: oltre al plugin di piattaforma servono i suoi sotto-plugin
    // (integrazione con la shell e con la grafica). Il plugin Qt di linuxdeploy li mette
    // solo se il programma è collegato a QtWaylandClient: senza, sotto Wayland il programma
    // non si apre («No shell integration named "xdg-shell" found»).
    if let Some(v) = crate::runtime::qt_major(&appdir) {
        for d in copy_qt_wayland_plugins(&appdir, v) {
            args.extend(["--deploy-deps-only".into(), d.display().to_string()]);
        }
        // HTTPS con Qt Network (Qt 6): i backend TLS sono plugin, che linuxdeploy non mette.
        // Senza, le connessioni sicure falliscono sui PC che non hanno Qt installata.
        if v >= 6
            && ldd_paths(&exe_path).iter().any(|p| {
                p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("libQt6Network"))
            })
            && let Some(tls) = qt_plugin_dirs(v).into_iter().map(|d| d.join("tls")).find(|d| d.is_dir())
            && let Ok(rd) = std::fs::read_dir(&tls)
        {
            let dest = appdir.join("usr/plugins/tls");
            if std::fs::create_dir_all(&dest).is_ok() {
                for e in rd.flatten() {
                    let _ = std::fs::copy(e.path(), dest.join(e.file_name()));
                }
                args.extend(["--deploy-deps-only".into(), dest.display().to_string()]);
            }
        }
    }
    // Plugin del progetto in cartelle «plugins» fuori da usr/plugins (es. Okular in
    // usr/lib/x86_64-linux-gnu/plugins): Qt li cerca solo in QT_PLUGIN_PATH.
    add_qt_plugin_hook(&appdir);
    // Tutte le cartelle dell'AppDir con librerie (anche annidate, es. usr/lib/ardour9 o
    // usr/share/foo/lib): linuxdeploy deve trovarle lì, non cercarle nel sistema.
    let private = so_dirs(&[appdir.join("usr")]);
    if !private.is_empty() {
        ctx.line(format!(
            "  Librerie del programma in {} cartelle dell'AppDir: le rendo visibili a linuxdeploy",
            private.len()
        ));
    }
    let mut ld_path: Vec<String> = private
        .iter()
        .chain(fixes.extra_dirs.iter())
        .map(|p| p.display().to_string())
        .collect();
    if let Ok(old) = std::env::var("LD_LIBRARY_PATH")
        && !old.is_empty()
    {
        ld_path.push(old);
    }
    let ld_joined = ld_path.join(":");
    let fallback = add_fallback_libs(&appdir, &runtime_libs, &ld_joined, ctx);
    if !fallback.is_empty() {
        ctx.line(format!(
            "  Librerie di riserva (usate solo sui PC che non le hanno): {}",
            fallback.join(", ")
        ));
    }
    crate::jack::add_bridge(&appdir, fixes.jack, ctx);
    // Librerie in sottocartelle (es. usr/lib/ardour9): linuxdeploy dà loro un percorso di
    // ricerca ($ORIGIN) che non arriva a usr/lib, dove mette le dipendenze. All'avvio le
    // cartelle si rendono visibili con LD_LIBRARY_PATH.
    if write_hook(&appdir.join("apprun-hooks/compila-installa-01-programmi.sh"), PATH_HOOK).is_err() {
        ctx.line("✘ Non posso preparare l'avvio dell'AppImage");
        return Attempt::Fatal;
    }
    add_pkexec_shim(root, &appdir, &exe_name_of(&exe_path), ctx);
    let linked = crate::glibdata::linked_libraries(&appdir, &runtime_libs, &ld_joined);
    crate::services::add(root, &appdir, &linked, ctx);
    for d in crate::glibdata::add_glycin(&appdir, &linked, ctx) {
        args.extend(["--deploy-deps-only".into(), d.display().to_string()]);
    }
    let loaders: Vec<PathBuf> =
        crate::glibdata::svg_loaders(&linked, ctx).into_iter().filter(|d| !fixes.system_plugin_dirs.contains(d)).collect();
    if !loaders.is_empty() {
        ctx.line("  Lettore di icone SVG incluso, per i PC che non lo hanno");
        for d in copy_system_plugins(&appdir, &loaders) {
            args.extend(["--deploy-deps-only".into(), d.display().to_string()]);
        }
    }
    let input: Vec<PathBuf> =
        crate::glibdata::input_modules(&linked, ctx).into_iter().filter(|d| !fixes.system_plugin_dirs.contains(d)).collect();
    if !input.is_empty() {
        ctx.line("  Moduli per scrivere con IBus e Fcitx inclusi: quelli del PC possono non andare d'accordo con le librerie dell'AppImage");
        for d in copy_system_plugins(&appdir, &input) {
            args.extend(["--deploy-deps-only".into(), d.display().to_string()]);
        }
    }
    let nss = nss_modules(&linked);
    if !nss.is_empty() {
        ctx.line("  Moduli che la libreria NSS (certificati e cifratura) apre mentre gira: li includo");
        for l in &nss {
            args.extend(["--library".into(), l.display().to_string()]);
        }
    }
    crate::glibdata::add_schemas(&appdir, &linked, ctx);
    crate::glibdata::filter_gtk_modules(&appdir, &linked);
    if let Some(d) = &main_desktop
        && let Ok(t) = std::fs::read_to_string(d)
        && let Some(class) = desktop_value(&t, "Exec").and_then(|e| exec_program(&e))
        && let Some(new) = crate::launcher::window_class(&t, &class)
        && std::fs::write(d, new).is_ok()
    {
        ctx.line(format!(
            "  Il .desktop non dice di quale finestra è: aggiungo StartupWMClass={class}, così l'elenco delle finestre mostra l'icona giusta"
        ));
    }
    let data = add_library_data(&appdir, &linked);
    if !data.is_empty() {
        ctx.line(format!("  Dati che le librerie incluse cercano nel sistema, inclusi per i PC che non li hanno: {}", data.join(", ")));
    }
    let helpers = crate::glibdata::program_dirs(&linked);
    if !helpers.is_empty() {
        ctx.line(format!(
            "  Programmi che le librerie avviano da sé: li includo ({})",
            helpers.iter().map(|d| d.display().to_string()).collect::<Vec<_>>().join(", ")
        ));
        for d in copy_system_plugins(&appdir, &helpers) {
            args.extend(["--deploy-deps-only".into(), d.display().to_string()]);
        }
    }
    // WebKit per GTK 4 chiude le pagine in un recinto (bubblewrap) che vede solo le cartelle
    // del sistema: i suoi processi, che stanno nell'AppImage, non partirebbero.
    if crate::glibdata::links(&linked, "libwebkitgtk-6") {
        let _ = write_hook(
            &appdir.join("apprun-hooks/compila-installa-webkit.sh"),
            "# crogiolo: il recinto di WebKit non vede i file dell'AppImage\n\
             export WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=\"${WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS:-1}\"\ntrue\n",
        );
        ctx.line("  ⚠ Le pagine web del programma useranno WebKit senza il suo isolamento, che non funziona dentro un'AppImage.");
    }
    if crate::glibdata::links(&linked, "libgtk-") {
        crate::glibdata::add_icons(root, &appdir, ctx);
    }
    // Dopo linked e gli altri dati: qui si sa che cosa nominano il programma e le sue librerie.
    let (tools, data) = crate::companions::add(dir, &appdir, &meta.name, &linked, ctx);
    for t in &tools {
        args.extend(["--executable".into(), t.display().to_string()]);
    }
    crate::distro_data::copy_into(&appdir, SYSTEM_MIRROR, &data);
    // Se la prova di avvio qui sotto trova un plugin si ricomincia: le traduzioni, che sono la parte
    // più lunga e non cambiano ciò che il programma carica, si mettono dopo.
    let preview = !fixes.previewed
        && crate::container::inside()
        // Senza un .desktop del progetto vale quello preparato qui sopra, che sa se c'è una finestra.
        && main_desktop
            .as_ref()
            .and_then(|d| std::fs::read_to_string(d).ok())
            .or_else(|| orig_text.clone())
            .is_some_and(|t| !t.lines().any(|l| l.trim() == "Terminal=true"));
    let translated = !preview && crate::translations::add(&appdir, &linked, ctx);
    let needs_shim = python || perl_dirs.is_some() || gjs.is_some();
    add_path_shim(&appdir, preview || translated || needs_shim, ctx);
    let nested = nested_lib_dirs(&appdir);
    if !nested.is_empty() || programs_under_lib(&appdir.join("usr/lib"), 5) {
        if !nested.is_empty() {
            ctx.line(format!(
                "  Librerie in {} sottocartelle: all'avvio l'AppImage le rende visibili",
                nested.len()
            ));
        }
        let mut dirs = vec!["$APPDIR/usr/lib".to_string()];
        dirs.extend(nested.iter().map(|d| format!("$APPDIR/{}", d.display())));
        let hook = format!(
            "# crogiolo: cartelle delle librerie del programma\n\
             # (con la glibc inclusa le passa lo script 00-compat al caricatore)\n\
             if [ -z \"${{CI_GLIBC_INCLUSA:-}}\" ]; then\n\
             \x20   export LD_LIBRARY_PATH=\"{}${{LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}}\"\nfi\ntrue\n",
            dirs.join(":")
        );
        let hooks = appdir.join("apprun-hooks");
        if std::fs::create_dir_all(&hooks).is_err()
            || write_hook(&hooks.join("compila-installa-librerie.sh"), &hook).is_err()
        {
            ctx.line("✘ Non posso preparare l'avvio dell'AppImage");
            return Attempt::Fatal;
        }
    }
    if python {
        python_scripts_from_path(&appdir);
        let hooks = appdir.join("apprun-hooks");
        if std::fs::create_dir_all(&hooks).is_err()
            || write_hook(&hooks.join("compila-installa-python.sh"), PYTHON_HOOK).is_err()
        {
            ctx.line("✘ Non posso preparare l'avvio dell'AppImage");
            return Attempt::Fatal;
        }
    }
    {
        // linuxdeploy esegue solo gli script dei suoi plugin: l'AppRun lo scriviamo noi, e
        // linuxdeploy lo tiene (con i plugin lo rinomina AppRun.wrapped e lo chiama dopo i loro).
        let apprun = appdir.join("AppRun");
        let services = appdir.join(crate::services::DIR).join("root.sh").is_file();
        let interp = if python_script {
            format!("\"$this_dir/usr/bin/{BUNDLED_PYTHON}\" ")
        } else if perl && perl_dirs.is_some() {
            format!("\"$this_dir/usr/bin/{}\" ", crate::perl::BUNDLED)
        } else if let Some(opt) = &gjs {
            format!("\"$this_dir/usr/bin/{BUNDLED_GJS}\" {opt}")
        } else {
            String::new()
        };
        let text = format!(
            "#!/bin/sh\n# crogiolo: avvio dell'AppImage\n\
             this_dir=\"$(dirname \"$(readlink -f \"$0\")\")\"\n\
             export APPDIR=\"${{APPDIR:-$this_dir}}\"\n\
             for _ci_h in \"$this_dir\"/apprun-hooks/compila-installa-*.sh; do\n    [ -f \"$_ci_h\" ] && . \"$_ci_h\"\ndone\n\
             {as_root}\
             # Rilancio come amministratore (vedi lo pkexec dell'AppImage): un altro programma\n\
             # dell'AppImage, solo per nome.\n\
             case \"${{CI_ESEGUI:-}}\" in\n\
             \x20   ''|*/*|.*) ;;\n\
             \x20   *) if [ -x \"$this_dir/usr/bin/$CI_ESEGUI\" ]; then _ci_p=\"$CI_ESEGUI\"; unset CI_ESEGUI; exec \"$this_dir/usr/bin/$_ci_p\" \"$@\"; fi ;;\n\
             esac\n\
             {start}\
             exec {interp}\"$this_dir/usr/bin/{exe}\" \"$@\"\n",
            as_root = if services { crate::services::APPRUN_ROOT } else { "" },
            start = if services { crate::services::apprun_start(&format!("{interp}\"$this_dir/usr/bin/{exe}\"")) } else { String::new() },
        );
        use std::os::unix::fs::PermissionsExt;
        if std::fs::write(&apprun, text).is_err()
            || std::fs::set_permissions(&apprun, std::fs::Permissions::from_mode(0o755)).is_err()
        {
            ctx.line("✘ Non posso scrivere l'AppRun");
            return Attempt::Fatal;
        }
    }
    // Controllo prima di linuxdeploy: ogni libreria richiesta deve esserci (nell'AppDir o
    // nel sistema). Quelle che mancano si cercano e si installano; si riprova da capo.
    let mut missing = missing_libraries(&appdir, &ld_joined);
    // I moduli presi da pip hanno plugin facoltativi che chiedono parti non incluse (PyQt5 e
    // Qt 3D). Quelle di Qt della distro sarebbero di un'altra versione: il plugin si toglie.
    if missing.iter().any(|m| m.starts_with("libQt")) && drop_python_plugins(&appdir, &ld_joined, true, ctx) {
        missing = missing_libraries(&appdir, &ld_joined);
    }
    let mut fixed = None;
    if !missing.is_empty() {
        ctx.line(format!(
            "  Librerie richieste e non trovate: {}",
            missing.join(", ")
        ));
        fixed = fix_libraries(&missing, fixes, &appdir, ctx);
        if fixed.is_none() && drop_python_plugins(&appdir, &ld_joined, false, ctx) {
            missing = missing_libraries(&appdir, &ld_joined);
        }
    }
    if !missing.is_empty() {
        return match fixed {
            Some(what) => {
                ctx.line(format!("  Correzione: {what}"));
                Attempt::Retry
            }
            None => {
                ctx.line(
                    "✘ Mancano librerie che non so dove prendere, quindi non avvio linuxdeploy.",
                );
                ctx.line("  La compilazione è salva: risolto il problema, «Crea pacchetto» rifà solo il pacchetto.");
                Attempt::Fatal
            }
        };
    }
    let step = pack_env(
        Step::user("Creazione dell'AppImage (linuxdeploy)", &tool.display().to_string(), args.clone(), Some(work_dir(dir))),
        &ld_joined,
        out,
        tool,
    );
    let step = if stripped.is_some() { step.env("NO_STRIP", "1") } else { step };
    // Le licenze delle librerie le copiamo noi tutte insieme (slim.rs), prima di creare il file.
    let licenses = crate::container::inside() && packer.is_some() && Path::new("/var/lib/dpkg/info").is_dir();
    let step = if licenses { step.env("DISABLE_COPYRIGHT_FILES_DEPLOYMENT", "1") } else { step };
    // Programmi Qt: il plugin mette nell'AppImage i plugin di Qt (piattaforma, Wayland, SVG)
    // e i moduli QML importati dai file .qml del progetto.
    let qt = crate::runtime::qt_major(&appdir);
    // Gli stili QML scelti nel codice subito: scoprirli dopo vuol dire rifare l'AppImage.
    if let Some(v) = qt {
        let system = system_qml_dirs(v);
        for m in crate::runtime::named_qml(dir) {
            let found = system.iter().find_map(|s| qml_module_dir(s, &m, None).map(|r| (s.join(&r), r)));
            if let Some((src, rel)) = found
                && !fixes.extra_qml.iter().any(|(_, r)| *r == rel)
            {
                let dest = appdir.join("usr/qml").join(&rel);
                let _ = std::fs::create_dir_all(dest.parent().unwrap_or(&dest));
                let _ = std::process::Command::new("cp").arg("-a").arg(&src).arg(&dest).status();
                fixes.extra_qml.push((src, rel));
            }
        }
    }
    let mut qt_env = if fixes.no_qt_plugin {
        None
    } else {
        qt_plugin_env(dir, &appdir, fixes.qt_svg)
    };
    // Programma Qt senza plugin: l'AppImage userebbe i moduli QML e i plugin di Qt del PC
    // dove si crea, e altrove non partirebbe. Si installano gli strumenti che mancano.
    if let Some(v) = qt
        && qt_env.is_none()
        && !fixes.no_qt_plugin
    {
        if !fixes.qt_tools_tried {
            fixes.qt_tools_tried = true;
            ctx.line(format!(
                "  Programma Qt {v}: servono qmake e qmlimportscanner per includere moduli e plugin"
            ));
            let pm = crate::pkgmgr::current();
            let pkgs = pm.missing(&pm.available(&qt_tool_packages(pm, v)));
            if !pkgs.is_empty()
                && !run_steps(
                    &[Step::root(
                        "Installazione degli strumenti Qt",
                        pm.install_only_cmd(&pkgs),
                        None,
                    )],
                    ctx,
                )
            {
                return Attempt::Fatal;
            }
            qt_env = qt_plugin_env(dir, &appdir, fixes.qt_svg);
        }
        if qt_env.is_none() {
            ctx.line("✘ Non trovo qmake o il plugin Qt di linuxdeploy: l'AppImage non conterrebbe i moduli di Qt e su altri PC non partirebbe.");
            return Attempt::Fatal;
        }
    }
    let step = match qt_env {
        Some(env) => {
            ctx.line(
                "  Programma Qt: uso il plugin Qt di linuxdeploy (plugin e moduli QML inclusi)",
            );
            let mut step = step;
            step.args.extend(["--plugin".into(), "qt".into()]);
            if crate::container::inside() {
                prepare_qt_plugin_dirs();
            }
            for (k, v) in env {
                step = step.env(&k, &v);
            }
            step
        }
        None => step,
    };
    // I plugin della distro che il programma carica mentre gira si scoprono avviandolo: meglio
    // farlo adesso, con le librerie del contenitore, che dopo aver creato l'AppImage e doverla
    // rifare. La prova vera sull'AppImage finita resta.
    if preview {
        fixes.previewed = true;
        let (dirs, devs) = preview_plugins(dir, &appdir, qt.is_some());
        if !dirs.is_empty() || !devs.is_empty() {
            ctx.line(format!(
                "  Il programma usa plugin della distro che su un altro PC mancherebbero, li includo: {}",
                dirs.iter().chain(&devs).map(|d| d.display().to_string()).collect::<Vec<_>>().join(", ")
            ));
            fixes.system_plugin_dirs.extend(dirs);
            fixes.dev_name_libs.extend(devs);
            return Attempt::Retry;
        }
        if !crate::translations::add(&appdir, &linked, ctx) && !needs_shim {
            add_path_shim(&appdir, false, ctx);
        }
    }
    let _ = std::fs::remove_file(out);
    let _ = ctx.take_output();
    let mut hidden: Vec<_> = qt.map(qt_plugin_dirs).unwrap_or_default().iter().flat_map(|d| hide_nested_plugins(d)).collect();
    if let Some(v) = qt
        && crate::container::inside()
        && fixes.designer != Some(true)
    {
        hidden.extend(system_qml_dirs(v).iter().flat_map(|d| hide_qml_designer(d)));
    }
    let mut packed = run_steps(&[step], ctx);
    if packed && licenses {
        crate::slim::copyrights(&appdir);
    }
    if packed && !compat_on && let Some(p) = &packer {
        packed = run_steps(&[pack_step("Creazione dell'AppImage (file finale)", p, dir, &appdir, &ld_joined, out, tool, ctx)], ctx);
    }
    for (from, to) in &hidden {
        let _ = std::fs::rename(to, from);
    }
    if !packed {
        if ctx.cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Attempt::Fatal;
        }
        let lines = ctx.take_output();
        return match diagnose_linuxdeploy(&lines, fixes, &appdir, ctx) {
            Some(what) => {
                ctx.line(format!("  Correzione: {what}"));
                Attempt::Retry
            }
            None => {
                ctx.line("✘ Non so correggere questo errore di linuxdeploy: guarda le ultime righe del log.");
                ctx.line("  La compilazione è salva: «Crea pacchetto» rifà solo il pacchetto.");
                Attempt::Fatal
            }
        };
    }
    // Ogni modulo QML importato (anche dai .qml generati durante la compilazione) deve
    // stare nell'AppImage: se manca nel PC si installa, se c'è ma non è stato incluso si copia.
    let tool_lines = ctx.take_output();
    if let Some(v) = qt {
        match check_qml_modules(dir, &appdir, v, &missing_qml_in(&tool_lines), fixes, ctx) {
            QmlCheck::Ok => {}
            QmlCheck::Retry => return Attempt::Retry,
            QmlCheck::Fatal => return Attempt::Fatal,
        }
    }
    if compat_on {
        match add_compat(dir, &appdir, &args, &ld_joined, out, tool, ctx) {
            Ok(()) => {}
            Err(()) => return Attempt::Fatal,
        }
    }
    let known: Vec<PathBuf> = fixes
        .system_plugin_dirs
        .iter()
        .chain(fixes.dev_name_libs.iter())
        .cloned()
        .collect();
    match verify_appimage(dir, out, &known, ctx) {
        Verify::Ok => {
            if fixes.distro_data.is_none() {
                for (name, mb) in crate::distro_data::elsewhere() {
                    ctx.line(format!(
                        "  ℹ Altri file di questo programma (grafica, suoni…) non sono nei suoi sorgenti: la distro li tiene in «{name}», {mb} MB. Se l'aspetto è più povero del solito è per questo; molti programmi li scaricano dal loro menù."
                    ));
                }
            }
            Attempt::Done
        }
        Verify::NeedPlugins(dirs, devs) => {
            if !dirs.is_empty() {
                ctx.line(format!(
                    "  Correzione: il programma usa plugin della distro che su un altro PC mancherebbero; li includo ({})",
                    dirs.iter().map(|d| d.display().to_string()).collect::<Vec<_>>().join(", ")
                ));
            }
            if !devs.is_empty() {
                ctx.line(format!(
                    "  Correzione: il programma apre librerie con il nome dei pacchetti di sviluppo, che su un altro PC non c'è; ne includo una copia con quel nome ({})",
                    devs.iter().map(|d| d.display().to_string()).collect::<Vec<_>>().join(", ")
                ));
            }
            fixes.system_plugin_dirs.extend(dirs);
            fixes.dev_name_libs.extend(devs);
            Attempt::Retry
        }
        Verify::NeedJack => {
            fixes.jack = true;
            ctx.line("  Correzione: il programma vuole un server JACK; aggiungo il collegamento a PipeWire, che ne fa le veci");
            Attempt::Retry
        }
        // Rifarla qui non cambia niente: serve una base più recente.
        Verify::Fail if OLD_LIBRARIES.load(std::sync::atomic::Ordering::SeqCst) => Attempt::Fatal,
        // La stessa libreria due volte: si risolve ricompilando, non aggiungendo dati (vedi
        // [`crate::bundled::system_copies`]).
        Verify::Fail if LIBRARY_TWICE.load(std::sync::atomic::Ordering::SeqCst) => Attempt::Fatal,
        Verify::Fail if !std::mem::replace(&mut fixes.starter_tried, true) && distro_starter(dir, root, ctx) => Attempt::Retry,
        // Rust e Go: i percorsi che il programma nomina nei sorgenti, contati dalla cartella corrente.
        Verify::Fail if dir.join("Cargo.toml").is_file() || dir.join("go.mod").is_file() => {
            let added = crate::beside::place(dir, &root.join(&PREFIX[1..]), &meta.name, true);
            if added.is_empty() {
                // I dati di questi programmi stanno nei loro sorgenti, non in un pacchetto a parte
                // della distro: cercarlo scaricherebbe elenchi per niente.
                return Attempt::Fatal;
            }
            ctx.line(format!("  Correzione: il programma cerca file dei suoi sorgenti che nessuno installa; li includo e lo avvio da lì ({})", added.join(", ")));
            Attempt::Retry
        }
        Verify::Fail => match portable_layout(dir, root) {
            0 if fixes.distro_data.is_none() || crate::distro_data::asked() => {
                let mut dirs = crate::distro_data::install(&meta.name, &meta.version, ctx);
                let found = !dirs.is_empty();
                if found {
                    let names: Vec<String> = dirs.iter().map(|d| d.display().to_string()).collect();
                    ctx.line(format!("  Correzione: aggiungo i dati che la distro tiene in un pacchetto a parte ({})", names.join(", ")));
                }
                dirs.extend(fixes.distro_data.take().unwrap_or_default());
                fixes.distro_data = Some(dirs);
                let mut modules = crate::distro_data::modules(&meta.version, ctx);
                modules.retain(|d| !fixes.system_plugin_dirs.contains(d));
                if !modules.is_empty() {
                    let names: Vec<String> = modules.iter().map(|d| d.display().to_string()).collect();
                    ctx.line(format!("  Correzione: aggiungo i moduli che la distro installa insieme al programma ({})", names.join(", ")));
                }
                let found = found || !modules.is_empty();
                fixes.system_plugin_dirs.extend(modules.iter().cloned());
                fixes.distro_modules = modules;
                if found { Attempt::Retry } else { Attempt::Fatal }
            }
            0 => Attempt::Fatal,
            n => {
                ctx.line(format!(
                    "  Correzione: il progetto non ha l'installazione e il programma cerca i suoi dati nella propria cartella; la includo ({n} file)"
                ));
                Attempt::Retry
            }
        },
        Verify::NeedSvg if !fixes.qt_svg => {
            fixes.qt_svg = true;
            ctx.line("  Correzione: le immagini SVG non si vedono, aggiungo il plugin SVG di Qt");
            let pm = crate::pkgmgr::current();
            let cands: Vec<String> = [
                "qt6-svg-plugins",
                "libqt6svg6",
                "libqt5svg5",
                "qt6-qtsvg",
                "qt6-svg",
            ]
            .iter()
            .map(|x| x.to_string())
            .collect();
            let pkgs = pm.missing(&pm.available(&cands));
            if !pkgs.is_empty()
                && !run_steps(
                    &[Step::root(
                        "Installazione del plugin SVG di Qt",
                        pm.install_only_cmd(&pkgs),
                        None,
                    )],
                    ctx,
                )
            {
                return Attempt::Fatal;
            }
            Attempt::Retry
        }
        Verify::NeedSvg => {
            ctx.line(
                "✘ Le immagini SVG del programma non si vedono anche con il plugin SVG di Qt.",
            );
            Attempt::Fatal
        }
        Verify::MissingLibs(libs) => match fix_libraries(&libs, fixes, &appdir, ctx) {
            Some(what) => {
                ctx.line(format!("  Correzione: {what}"));
                Attempt::Retry
            }
            None => Attempt::Fatal,
        },
    }
}

/// Alla fine della prova il programma stava ancora aprendo librerie: il diario è di adesso e non
/// finisce con la chiusura del programma («calling fini»).
fn still_loading(trace: &Path) -> bool {
    std::fs::read_dir(trace).into_iter().flatten().flatten().any(|e| {
        let recent = e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|d| d.as_millis() < 2_500));
        recent && std::fs::read(e.path()).is_ok_and(|b| !String::from_utf8_lossy(&b[b.len().saturating_sub(4_000)..]).contains("calling fini"))
    })
}

/// Avvia per qualche secondo il programma dall'AppDir ancora senza librerie (usa quelle del
/// contenitore) e guarda quali plugin della distro carica. Quelli di Qt li mette già il suo
/// plugin di linuxdeploy. Se non parte non importa: decide la prova finale.
fn preview_plugins(dir: &Path, appdir: &Path, qt: bool) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let base = work_dir(dir).join("anteprima");
    let _ = std::fs::remove_dir_all(&base);
    let root = base.join("squashfs-root");
    let trace = base.join("registro");
    let copied = std::fs::create_dir_all(&trace).is_ok()
        && std::process::Command::new("cp").arg("-a").arg(appdir).arg(&root).status().is_ok_and(|s| s.success());
    if !copied {
        let _ = std::fs::remove_dir_all(&base);
        return Default::default();
    }
    let (x_before, ipc_before) = (x_displays(), ipc_ids());
    // I messaggi di questa prova confonderebbero: quelli che contano sono della prova finale.
    let (tx, _rx) = std::sync::mpsc::channel();
    let quiet = Ctx::new(tx, Default::default());
    let trace_out = trace.join("ld").display().to_string();
    let env = [("LD_DEBUG", "files"), ("LD_DEBUG_OUTPUT", trace_out.as_str())];
    launch_gui(&root.join("AppRun"), 6, &env, &quiet);
    // I programmi pesanti (GIMP) dopo 6 secondi stanno ancora caricando: si guarda meglio adesso,
    // perché un plugin scoperto alla fine costa un'altra AppImage intera.
    if still_loading(&trace) {
        launch_gui(&root.join("AppRun"), 15, &env, &quiet);
    }
    remove_new_displays(&x_before);
    remove_new_ipc(&ipc_before);
    let keep = |p: &PathBuf| {
        let s = p.to_string_lossy();
        // I plugin di Qt li copia linuxdeploy, ma solo quelli di primo livello («plugins/imageformats»):
        // gli altri («plugins/kiconthemes6/iconengines») si scoprono qui o dopo aver finito l'AppImage.
        let nested = s.split_once("/plugins/").is_some_and(|(_, r)| r.trim_end_matches('/').contains('/'));
        !(qt && !nested && ["/qt5/", "/qt6/", "/qt/", "/plugins/"].iter().any(|q| s.contains(q)))
    };
    let dirs = system_plugins_loaded(&trace).into_iter().filter(keep).collect();
    let devs = dev_names_loaded(&trace).into_iter().filter(keep).collect();
    let _ = std::fs::remove_dir_all(&base);
    (dirs, devs)
}

/// Pacchetti con qmake e qmlimportscanner (servono al plugin Qt di linuxdeploy).
fn qt_tool_packages(pm: crate::pkgmgr::Pm, qt: u8) -> Vec<String> {
    use crate::pkgmgr::Pm;
    let v: &[&str] = match (pm, qt) {
        (Pm::Apt, 6) => &["qmake6", "qt6-base-dev-tools", "qt6-declarative-dev-tools"],
        (Pm::Apt, _) => &["qt5-qmake", "qtbase5-dev-tools", "qtdeclarative5-dev-tools"],
        (Pm::Dnf, 6) => &["qt6-qtbase-devel", "qt6-qtdeclarative-devel"],
        (Pm::Dnf, _) => &["qt5-qtbase-devel", "qt5-qtdeclarative-devel"],
        (Pm::Zypper, 6) => &["qt6-base-devel", "qt6-declarative-devel"],
        (Pm::Zypper, _) => &["libqt5-qtbase-devel", "libqt5-qtdeclarative-devel"],
        (Pm::Pacman, 6) => &["qt6-base", "qt6-declarative"],
        (Pm::Pacman, _) => &["qt5-base", "qt5-declarative"],
    };
    v.iter().map(|x| x.to_string()).collect()
}

/// Cartelle dei moduli QML del sistema per Qt `qt`.
fn system_qml_dirs(qt: u8) -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(q) = crate::detect::which(if qt == 6 { "qmake6" } else { "qmake" }).and_then(|q| {
        std::process::Command::new(q)
            .args(["-query", "QT_INSTALL_QML"])
            .output()
            .ok()
    }) {
        let p = String::from_utf8_lossy(&q.stdout).trim().to_string();
        if !p.is_empty() {
            v.push(PathBuf::from(p));
        }
    }
    let defaults: &[&str] = if qt == 6 {
        &[
            "/usr/lib/x86_64-linux-gnu/qt6/qml",
            "/usr/lib/qt6/qml",
            "/usr/lib64/qt6/qml",
        ]
    } else {
        &[
            "/usr/lib/x86_64-linux-gnu/qt5/qml",
            "/usr/lib/qt/qml",
            "/usr/lib64/qt5/qml",
        ]
    };
    v.extend(defaults.iter().map(PathBuf::from));
    v.retain(|p| p.is_dir());
    v.dedup();
    v
}

/// Cartella relativa di un modulo QML: «Qt.labs.settings» → Qt/labs/settings (anche
/// con la versione, «QtQuick.2», come in Qt 5).
fn qml_module_dir(base: &Path, module: &str, ver: Option<u32>) -> Option<PathBuf> {
    let rel = module.replace('.', "/");
    let mut cands = vec![PathBuf::from(&rel)];
    if let Some(v) = ver {
        cands.push(PathBuf::from(format!("{rel}.{v}")));
    }
    cands
        .into_iter()
        .find(|c| base.join(c).join("qmldir").is_file())
}

/// Installa in anticipo tutti i moduli QML che servono: quelli del progetto e quelli che i moduli
/// stessi importano, a catena. Altrimenti si scoprono uno strato alla volta, e ogni volta
/// l'AppImage va rifatta da capo.
pub fn complete_qml(dir: &Path, qt: u8, ctx: &Ctx) {
    let mut queue: Vec<(String, Option<u32>)> = crate::runtime::qml_imports(dir);
    if queue.is_empty() {
        return;
    }
    let pm = crate::pkgmgr::current();
    let mut seen: std::collections::BTreeSet<String> = queue.iter().map(|(m, _)| m.clone()).collect();
    let mut absent: Vec<(String, Option<u32>)> = Vec::new();
    for _ in 0..8 {
        let system = system_qml_dirs(qt);
        while let Some((m, ver)) = queue.pop() {
            let Some(d) = system.iter().find_map(|s| qml_module_dir(s, &m, ver).map(|r| s.join(r))) else {
                absent.push((m, ver));
                continue;
            };
            let Ok(rd) = std::fs::read_dir(&d) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                let name = e.file_name().to_string_lossy().to_string();
                let text = if name.ends_with(".qml") || name == "qmldir" { std::fs::read_to_string(&p).unwrap_or_default() } else { continue };
                let mut found = if name == "qmldir" { vec![] } else { crate::runtime::parse_imports(&text) };
                // qmldir: «depends QtQuick.Templates 2.15», «import QtQuick.Shapes auto».
                if name == "qmldir" {
                    found.extend(text.lines().filter_map(|l| {
                        let mut w = l.split_whitespace();
                        matches!(w.next(), Some("depends" | "import")).then(|| w.next().map(|m| (m.to_string(), None)))?
                    }));
                }
                for (x, v) in found {
                    if seen.insert(x.clone()) {
                        queue.push((x, v));
                    }
                }
            }
        }
        let missing: Vec<crate::runtime::LaunchMissing> =
            absent.iter().map(|(m, _)| crate::runtime::LaunchMissing::Qml(m.clone())).collect();
        let pkgs = pm.missing(&pm.available(&crate::runtime::launch_packages(pm, &missing, Some(qt))));
        if pkgs.is_empty() {
            return;
        }
        ctx.line(format!("  Moduli QML usati dagli altri moduli: {}", pkgs.join(" ")));
        if !run_steps(&[Step::root("Installazione dei moduli QML", pm.install_only_cmd(&pkgs), None)], ctx) {
            return;
        }
        queue = std::mem::take(&mut absent);
    }
}

enum QmlCheck {
    Ok,
    Retry,
    Fatal,
}

/// Moduli QML che il plugin Qt di linuxdeploy non ha trovato («Missing qml module: X»): sono
/// importati dai moduli inclusi (es. uno stile di QtQuick.Controls che usa QtQuick.Shapes).
/// Gli stili per altri sistemi operativi non servono su Linux.
fn missing_qml_in(lines: &[String]) -> Vec<String> {
    const OTHER_OS: &[&str] = &["Windows", "macOS", "iOS", "Android", "WinRT", "Wasm", "FluentWinUI3"];
    let mut out: Vec<String> = Vec::new();
    for l in lines {
        let Some(m) = l.split("Missing qml module:").nth(1).map(str::trim) else {
            continue;
        };
        if m.is_empty()
            || !m
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
            || OTHER_OS.contains(&m.rsplit('.').next().unwrap_or(""))
            || out.iter().any(|o| o == m)
        {
            continue;
        }
        out.push(m.to_string());
    }
    out
}

fn check_qml_modules(
    dir: &Path,
    appdir: &Path,
    qt: u8,
    from_tool: &[String],
    fixes: &mut Fixes,
    ctx: &Ctx,
) -> QmlCheck {
    let mut imports = crate::runtime::qml_imports(dir);
    // linuxdeploy legge tutti i file .qml, anche quelli di una parte che non si compila (la versione
    // per telefoni di Okular): i moduli del progetto non si prendono dal pacchetto della distro.
    let own = crate::runtime::own_qml_modules(dir);
    for m in from_tool {
        if !own.iter().any(|o| m == o || m.starts_with(&format!("{o}."))) && !imports.iter().any(|(i, _)| i == m) {
            imports.push((m.clone(), None));
        }
    }
    if imports.is_empty() {
        return QmlCheck::Ok;
    }
    let bundled = appdir.join("usr/qml");
    let system = system_qml_dirs(qt);
    let mut to_copy = Vec::new();
    let mut to_install = Vec::new();
    for (m, ver) in &imports {
        if qml_module_dir(&bundled, m, *ver).is_some() {
            continue;
        }
        match system
            .iter()
            .find_map(|s| qml_module_dir(s, m, *ver).map(|r| (s.join(&r), r)))
        {
            Some((src, rel)) => {
                if !fixes.extra_qml.iter().any(|(_, r)| *r == rel) {
                    to_copy.push((src, rel));
                }
            }
            None => to_install.push((m.clone(), *ver)),
        }
    }
    if to_copy.is_empty() && to_install.is_empty() {
        ctx.line(format!("  ✔ Moduli QML nell'AppImage: {}", imports.len()));
        return QmlCheck::Ok;
    }
    let mut changed = false;
    if !to_install.is_empty() {
        let names: Vec<String> = to_install.iter().map(|(m, _)| m.clone()).collect();
        ctx.line(format!(
            "  Moduli QML non installati in questo PC: {}",
            names.join(", ")
        ));
        let pm = crate::pkgmgr::current();
        let missing: Vec<crate::runtime::LaunchMissing> = names
            .iter()
            .map(|m| crate::runtime::LaunchMissing::Qml(m.clone()))
            .collect();
        let pkgs =
            pm.missing(&pm.available(&crate::runtime::launch_packages(pm, &missing, Some(qt))));
        if !pkgs.is_empty() {
            ctx.line(format!("  Li installo: {}", pkgs.join(" ")));
            if !run_steps(
                &[Step::root(
                    "Installazione dei moduli QML",
                    pm.install_only_cmd(&pkgs),
                    None,
                )],
                ctx,
            ) {
                return QmlCheck::Fatal;
            }
            changed = true;
        } else {
            // Nessun pacchetto (es. «import QtCore» con Qt 6.4, riscritto dalla compilazione):
            // decide la prova di avvio.
            ctx.line("  Nessun pacchetto li fornisce: controllo con la prova di avvio.");
        }
    }
    for (src, rel) in to_copy {
        ctx.line(format!(
            "  Modulo QML non incluso, lo aggiungo: {}",
            rel.display()
        ));
        fixes.extra_qml.push((src, rel));
        changed = true;
    }
    if changed {
        QmlCheck::Retry
    } else {
        QmlCheck::Ok
    }
}

enum Verify {
    Ok,
    /// Librerie che mancano nell'AppImage (da ldd o dall'avvio): si aggiungono e si riprova.
    MissingLibs(Vec<String>),
    /// Qt non sa leggere le immagini SVG: manca il plugin delle immagini.
    NeedSvg,
    /// Manca il server JACK e l'AppImage non ha ancora il collegamento a PipeWire.
    NeedJack,
    /// Il programma ha caricato plugin dalle cartelle della distro (moduli di babl/gegl,
    /// caricatori di immagini, plugin Qt/KDE, GStreamer…): su un altro PC mancherebbero.
    /// Con le librerie aperte con il nome dei pacchetti di sviluppo (libX.so).
    NeedPlugins(Vec<PathBuf>, Vec<PathBuf>),
    Fail,
}

/// Passo che comprime l'AppDir già completa nel file .AppImage: basta la parte di linuxdeploy
/// che crea il file, il programma intero ricontrollerebbe da capo le dipendenze di ogni libreria.
#[allow(clippy::too_many_arguments)]
fn pack_step(label: &str, plugin: &Path, dir: &Path, appdir: &Path, ld: &str, out: &Path, tool: &Path, ctx: &Ctx) -> Step {
    // Il mksquashfs di linuxdeploy sa fare solo zstd, che AppImageLauncher 2.2.0 non legge.
    if !crate::launcher::system_mksquashfs() {
        let pm = crate::pkgmgr::current();
        let pkgs = pm.missing(&pm.available(&[pm.squashfs_tools().to_string()]));
        if !pkgs.is_empty() {
            run_steps(&[Step::root("Installazione di mksquashfs", pm.install_only_cmd(&pkgs), None)], ctx);
        }
    }
    let gzip = crate::launcher::enable_gzip(plugin);
    if !gzip {
        ctx.line("  ⚠ Manca mksquashfs (squashfs-tools): uso la compressione zstd, che AppImageLauncher 2.2.0 non legge.");
    }
    let step = pack_env(
        Step::user(label, &plugin.display().to_string(), vec!["--appdir".into(), appdir.display().to_string()], Some(work_dir(dir))),
        ld,
        out,
        tool,
    );
    if gzip { step.env("LDAI_COMP", "gzip") } else { step }
}

/// Variabili per creare il file .AppImage.
fn pack_env(step: Step, ld: &str, out: &Path, tool: &Path) -> Step {
    let step = step
        .env("LD_LIBRARY_PATH", ld)
        .env("APPIMAGE_EXTRACT_AND_RUN", "1")
        .env("ARCH", &machine_arch())
        .env("LDAI_OUTPUT", &out.display().to_string())
        // Niente controllo dei metadati AppStream: scarica i link della pagina del programma e,
        // senza rete o con un sito irraggiungibile, fermerebbe il pacchetto per niente.
        .env("LDAI_NO_APPSTREAM", "1")
        .env("NO_APPSTREAM", "1")
        .env("OUTPUT", &out.display().to_string());
    // Runtime locale: niente download da GitHub a ogni AppImage.
    match appimage_runtime(tool) {
        Some(r) => step.env("LDAI_RUNTIME_FILE", &r),
        None => step,
    }
}

/// «Massima compatibilità»: dopo il primo giro di linuxdeploy (solo librerie) aggiunge
/// glibc, caricatore e librerie di base, poi crea l'AppImage con un secondo giro.
fn add_compat(
    dir: &Path,
    appdir: &Path,
    first_args: &[String],
    ld_joined: &str,
    out: &Path,
    tool: &Path,
    ctx: &Ctx,
) -> Result<(), ()> {
    let reserved = reserve_pc_tool_libs(appdir);
    if !reserved.is_empty() {
        ctx.line(format!(
            "  Librerie che servono anche ai comandi del PC: si usano le sue, queste restano di riserva ({})",
            reserved.join(", ")
        ));
    }
    let mut ld: Vec<String> = so_dirs(&[appdir.join("usr")])
        .iter()
        .map(|p| p.display().to_string())
        .collect();
    if !ld_joined.is_empty() {
        ld.push(ld_joined.to_string());
    }
    let nested = nested_lib_dirs(appdir);
    match crate::compat::prepare(appdir, &ld.join(":"), &nested) {
        Ok(p) => {
            ctx.line(format!(
                "  Massima compatibilità: incluse la glibc {} e {} librerie di base ({} di riserva per i PC che non le hanno). Sui PC con una glibc più vecchia {} con quella inclusa.",
                p.glibc,
                p.libs,
                p.fallback,
                if p.programs == 1 { "il programma parte".to_string() } else { format!("i {} programmi partono", p.programs) }
            ));
            if !p.shim {
                ctx.line("  ⚠ Manca il compilatore C: i programmi che cercano i file accanto a sé potrebbero non trovarli sulle distro vecchie.");
            }
        }
        // Solo script (sh) o programmi statici: non c'è una glibc da includere.
        Err(e) if e == crate::compat::NO_PROGRAMS => {
            let _ = std::fs::remove_dir_all(appdir.join(crate::compat::DIR));
            ctx.line("  Massima compatibilità: il programma non usa la glibc (script o programma statico), non serve includerla.");
        }
        Err(e) => {
            ctx.line(format!("✘ Massima compatibilità: non riesco a preparare l'AppImage ({e})."));
            ctx.line("  Puoi disattivarla nelle Impostazioni: l'AppImage partirà solo su distro uguali o più recenti di quella del contenitore.");
            return Err(());
        }
    }
    // Secondo giro: solo il pacchetto (il .desktop scelto resta lo stesso).
    let mut args: Vec<String> = Vec::new();
    let mut it = first_args.iter();
    while let Some(a) = it.next() {
        if a == "--appdir" || a == "--desktop-file" {
            args.push(a.clone());
            if let Some(v) = it.next() {
                args.push(v.clone());
            }
        }
    }
    args.extend(["--output".into(), "appimage".into()]);
    let label = "Creazione dell'AppImage (glibc inclusa)";
    let step = match appimage_plugin(tool) {
        Some(p) => pack_step(label, &p, dir, appdir, &ld.join(":"), out, tool, ctx),
        None => pack_env(
            Step::user(label, &tool.display().to_string(), args, Some(work_dir(dir))),
            &ld.join(":"),
            out,
            tool,
        ),
    };
    let _ = std::fs::remove_file(out);
    if !run_steps(&[step], ctx) {
        ctx.line("✘ Creazione dell'AppImage con la glibc inclusa non riuscita: guarda le ultime righe del log.");
        ctx.line("  Puoi disattivare «Massima compatibilità» nelle Impostazioni e rifare solo il pacchetto.");
        return Err(());
    }
    Ok(())
}

/// Prova l'AppImage appena creata, come farebbe l'utente: la estrae, controlla con ldd
/// che ogni libreria si trovi, poi la avvia una volta con `--version`. Così un errore
/// si vede subito e non al primo avvio. Il file resta comunque in uscita.
fn verify_appimage(dir: &Path, out: &Path, known_plugins: &[PathBuf], ctx: &Ctx) -> Verify {
    ctx.line("▶ Prova dell'AppImage creata");
    let v = check_appimage(dir, out, known_plugins, ctx);
    // Chiude la fase, così nel log ha la sua durata; se non va, una riga «✘» l'ha già chiusa.
    if !matches!(v, Verify::Fail) {
        ctx.line("✔ Prova dell'AppImage creata");
    }
    v
}

fn check_appimage(dir: &Path, out: &Path, known_plugins: &[PathBuf], ctx: &Ctx) -> Verify {
    let work = work_dir(dir).join("prova-appimage");
    let _ = std::fs::remove_dir_all(&work);
    if std::fs::create_dir_all(&work).is_err() {
        ctx.line("  ⚠ Non posso creare la cartella di prova: salto il controllo.");
        return Verify::Ok;
    }
    let extracted = std::process::Command::new(out)
        .arg("--appimage-extract")
        .current_dir(&work)
        .stdin(std::process::Stdio::null())
        .output()
        .is_ok_and(|o| o.status.success());
    let root = work.join("squashfs-root");
    if !extracted || !root.is_dir() {
        let _ = std::fs::remove_dir_all(&work);
        ctx.line("✘ L'AppImage non si apre (estrazione fallita): il file è danneggiato.");
        return Verify::Fail;
    }
    for l in crate::launcher::report(out, &root) {
        ctx.line(l);
    }
    // Come all'avvio: usr/lib, le sottocartelle (hook) e le librerie di riserva.
    let ld: Vec<String> = so_dirs(&[root.join("usr")])
        .iter()
        .map(|p| p.display().to_string())
        .collect();
    let has_hook = root
        .join("apprun-hooks/compila-installa-librerie.sh")
        .is_file();
    let ld_run: Vec<String> = if has_hook {
        ld.clone()
    } else {
        // Senza hook valgono solo i percorsi scritti nei programmi (RUNPATH) e la riserva.
        vec![
            root.join(FALLBACK_DIR).display().to_string(),
            root.join("usr/lib").display().to_string(),
        ]
    };
    let missing = missing_libraries(&root, &ld.join(":"));
    let outside = not_bundled(&root, &ld_run.join(":"));
    // Programma grafico (.desktop senza Terminal=true): si avvia davvero.
    let gui = std::fs::read_dir(&root)
        .map(|r| {
            r.flatten().any(|e| {
                e.path().extension().is_some_and(|x| x == "desktop")
                    && std::fs::read_to_string(e.path())
                        .is_ok_and(|t| !t.lines().any(|l| l.trim() == "Terminal=true"))
            })
        })
        .unwrap_or(false);
    let has_compat = root.join(crate::compat::DIR).is_dir();
    let wayland_broken = qt_wayland_incomplete(&root);
    // Programma Qt senza plugin Wayland, mentre la distro del contenitore lo ha: sotto Wayland
    // ripiegherebbe su X11 (o non si aprirebbe, se X11 non c'è).
    let wayland_missing = crate::runtime::qt_major(&root).is_some_and(|qt| {
        root.join("usr/plugins/platforms").is_dir()
            && qt_wayland_platforms(&root.join("usr/plugins")).is_empty()
            && system_qt_plugins(qt).is_some()
    });
    let elevates = root.join("usr/lib/compila-installa-pkexec/pkexec").is_file();
    let services = root.join(crate::services::DIR).join("root.sh").is_file();
    HAS_SERVICE.store(services, std::sync::atomic::Ordering::SeqCst);
    let _ = std::fs::remove_dir_all(&work);
    if wayland_missing {
        ctx.line("  ⚠ L'AppImage non ha il plugin Wayland di Qt: sotto Wayland userà X11 (XWayland).");
    }
    if wayland_broken {
        ctx.line("✘ L'AppImage ha il plugin Wayland di Qt ma non la sua integrazione con la shell: sotto Wayland il programma non si aprirebbe.");
        return Verify::Fail;
    }
    if !missing.is_empty() {
        ctx.line(format!(
            "  Nell'AppImage mancano queste librerie: {}",
            missing.join(", ")
        ));
        return Verify::MissingLibs(missing);
    }
    if !outside.is_empty() {
        ctx.line(format!(
            "  Librerie prese dal sistema invece che dall'AppImage (su un altro PC mancherebbero): {}",
            outside.join(", ")
        ));
        return Verify::MissingLibs(outside);
    }
    ctx.line("  ✔ Tutte le librerie ci sono, dentro l'AppImage");
    // Prima prova con il registro del caricatore (LD_DEBUG): dice quali plugin il programma
    // carica dalle cartelle della distro mentre lavora.
    // Non nella cartella di lavoro: chi si prova da utente normale non potrebbe scriverci.
    let trace = std::env::temp_dir().join(format!("compila-installa-diario-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&trace);
    let _ = std::fs::create_dir_all(&trace);
    let trace_out = trace.join("ld").display().to_string();
    // Nel contenitore le due prove (librerie del PC e glibc inclusa) vanno insieme, ognuna sul
    // suo schermo virtuale: durano 15 secondi l'una e quasi non usano la CPU.
    let bundled: &[(&str, &str)] = &[("COMPILA_INSTALLA_GLIBC", "inclusa")];
    let together = gui && has_compat && crate::container::inside();
    let x_before = x_displays();
    let ipc_before = ipc_ids();
    let (mut v, mut second) = std::thread::scope(|s| {
        let other = together.then(|| {
            let (tx, rx) = std::sync::mpsc::channel();
            let c = Ctx::new(tx, ctx.cancel.clone());
            (s.spawn(move || verify_launch(out, gui, bundled, &c)), rx)
        });
        let v = verify_launch(out, gui, &[("LD_DEBUG", "files"), ("LD_DEBUG_OUTPUT", &trace_out)], ctx);
        (v, other.map(|(h, rx)| (h.join().unwrap_or(Verify::Fail), rx)))
    });
    remove_new_displays(&x_before);
    remove_new_ipc(&ipc_before);
    // Un programma che ammette una sola copia di sé (memoria condivisa, socket con un nome
    // fisso) si chiude se vede l'altra prova: chi non è partito si riprova da solo.
    if together && !OLD_LIBRARIES.load(std::sync::atomic::Ordering::SeqCst) && (matches!(v, Verify::Fail) || second.as_ref().is_some_and(|(v, _)| matches!(v, Verify::Fail))) {
        ctx.line("  Riprovo da solo: due copie aperte insieme possono disturbarsi.");
        second = None;
        if matches!(v, Verify::Fail) {
            let _ = std::fs::remove_dir_all(&trace);
            let _ = std::fs::create_dir_all(&trace);
            v = verify_launch(out, gui, &[("LD_DEBUG", "files"), ("LD_DEBUG_OUTPUT", &trace_out)], ctx);
            remove_new_displays(&x_before);
            remove_new_ipc(&ipc_before);
        }
    }
    let plugins: Vec<PathBuf> = system_plugins_loaded(&trace)
        .into_iter()
        .filter(|d| !known_plugins.contains(d))
        .collect();
    let devs: Vec<PathBuf> = dev_names_loaded(&trace)
        .into_iter()
        .filter(|d| !known_plugins.contains(d))
        .collect();
    let modules = modules_loaded(&trace);
    let _ = std::fs::remove_dir_all(&trace);
    if matches!(v, Verify::Ok) && (!plugins.is_empty() || !devs.is_empty()) {
        return Verify::NeedPlugins(plugins, devs);
    }
    // Moduli caricati qui: la prova su un PC pulito (fuori dal contenitore) li confronta.
    if matches!(v, Verify::Ok) && crate::container::inside() {
        save_clean_reference(out, gui, &modules);
    }
    if matches!(v, Verify::Ok) && services {
        crate::services::verify(out, ctx);
    }
    if matches!(v, Verify::Ok) && gui && elevates && crate::container::inside() {
        verify_elevation(out, ctx);
    }
    if !matches!(v, Verify::Ok) || !has_compat {
        return v;
    }
    // Come su un PC con una distro più vecchia: con la glibc inclusa.
    ctx.line("  Prova con la glibc inclusa (come su un PC con una distro più vecchia):");
    if let Some((v, rx)) = second {
        for m in rx.try_iter() {
            ctx.send(m);
        }
        return v;
    }
    verify_launch(out, gui, bundled, ctx)
}

/// Le altre prove girano da root, e un programma che chiede i permessi di amministratore non li
/// chiede a chi li ha già: quella strada resterebbe non provata. Qui lo si avvia da utente
/// normale con un pkexec finto che annota il comando; poi quel comando si esegue da root, come
/// succede sul PC dopo la password. Avvisa soltanto: il pacchetto è già stato provato.
fn verify_elevation(out: &Path, ctx: &Ctx) {
    use std::os::unix::fs::PermissionsExt;
    if crate::detect::which("xvfb-run").is_none() || crate::detect::which("setpriv").is_none() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("compila-installa-permessi-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (fake, record) = (dir.join("pkexec"), dir.join("comando"));
    let script = format!("#!/bin/sh\n[ -e '{0}' ] || printf '%s\\n' \"$@\" > '{0}'\n", record.display());
    let ready = std::fs::create_dir_all(&dir).is_ok()
        && std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).is_ok()
        && std::fs::write(&fake, script).is_ok()
        && std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).is_ok();
    if !ready {
        return;
    }
    ctx.line("  Prova da utente normale (il programma può chiedere la password di amministratore):");
    let as_root_refused = REFUSES_ROOT.load(std::sync::atomic::Ordering::SeqCst);
    // Anche al posto di quello del sistema, che nel contenitore di solito manca: un programma può
    // chiamarlo per percorso o rimettere /usr/bin davanti nel PATH.
    let system = Path::new("/usr/bin/pkexec");
    let placed = crate::container::inside() && !system.exists() && std::fs::copy(&fake, system).is_ok();
    let first = launch_gui_as(out, &[], 8, &[("CI_PKEXEC_VERO", &fake.display().to_string())], true, ctx);
    if placed {
        let _ = std::fs::remove_file(system);
    }
    let command: Vec<String> = std::fs::read_to_string(&record).unwrap_or_default().lines().map(String::from).collect();
    let _ = std::fs::remove_dir_all(&dir);
    if command.is_empty() {
        if first.running {
            ctx.line("  ✔ Si apre senza chiedere la password");
        } else if !first.ok {
            ctx.line(format!("  ⚠ Da utente normale si chiude: {}", first.error.as_deref().unwrap_or("nessun messaggio")));
        }
        return;
    }
    let Some((name, args)) = elevated_command(&command) else {
        if command.iter().any(|w| w.contains("/appimage_extracted_") || w.contains("/.mount_")) {
            ctx.line(format!(
                "  ⚠ Dopo la password non si aprirebbe: l'amministratore non può entrare nell'AppImage dell'utente ({})",
                command.join(" ")
            ));
            return;
        }
        ctx.line(format!("  Dopo la password avvia un programma del PC, non dell'AppImage: {}", command.join(" ")));
        return;
    };
    ctx.line(format!("  Dopo la password avvia: {name} {}", args.join(" ")));
    if as_root_refused {
        return;
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let second = launch_gui_as(out, &args, 8, &[("CI_ESEGUI", name)], false, ctx);
    if second.ok {
        ctx.line("  ✔ Si apre anche dopo la password");
    } else {
        ctx.line(format!(
            "  ⚠ Dopo la password il programma si chiude: {}",
            second.error.as_deref().unwrap_or("nessun messaggio")
        ));
    }
}

/// Dal comando annotato («env A=B … CI_ESEGUI=nome /x/prog.AppImage argomenti») il programma
/// dell'AppImage e i suoi argomenti. None se il comando avvia un programma del PC.
fn elevated_command(words: &[String]) -> Option<(&str, &[String])> {
    let i = words.iter().position(|w| w.starts_with("CI_ESEGUI="))?;
    Some((&words[i]["CI_ESEGUI=".len()..], words.get(i + 2..).unwrap_or(&[])))
}

/// Schermi virtuali aperti (nome del socket).
fn x_displays() -> Vec<String> {
    std::fs::read_dir("/tmp/.X11-unix")
        .map(|r| r.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default()
}

/// Nel contenitore toglie socket e lock degli schermi virtuali aperti dalle prove. Sul PC non si
/// tocca nulla in /tmp.
fn remove_new_displays(before: &[String]) {
    if !crate::container::inside() {
        return;
    }
    for x in x_displays().into_iter().filter(|x| !before.contains(x)) {
        if let Some(n) = x.strip_prefix('X').filter(|n| n.chars().all(|c| c.is_ascii_digit())) {
            let _ = std::fs::remove_file(Path::new("/tmp/.X11-unix").join(&x));
            let _ = std::fs::remove_file(format!("/tmp/.X{n}-lock"));
        }
    }
}

/// Memorie condivise e semafori (System V) aperti: (tipo, numero).
fn ipc_ids() -> Vec<(&'static str, String)> {
    [("shm", "-m"), ("sem", "-s")]
        .iter()
        .flat_map(|(k, opt)| {
            std::fs::read_to_string(format!("/proc/sysvipc/{k}"))
                .unwrap_or_default()
                .lines()
                .skip(1)
                .filter_map(|l| l.split_whitespace().nth(1).map(|id| (*opt, id.to_string())))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Nel contenitore toglie ciò che un programma fermato a fine prova lascia in memoria e che
/// alla prova seguente gli farebbe credere di essere già aperto.
fn remove_new_ipc(before: &[(&'static str, String)]) {
    if !crate::container::inside() {
        return;
    }
    for (opt, id) in ipc_ids().into_iter().filter(|x| !before.contains(x)) {
        let _ = std::process::Command::new("ipcrm").args([opt, &id]).stderr(std::process::Stdio::null()).status();
    }
}

/// Il file sta dentro l'AppImage (scompattata o montata)?
fn in_appimage(path: &str) -> bool {
    ["/appimage_extracted_", "/.mount_", "/squashfs-root/"].iter().any(|k| path.contains(k))
}

/// I file che un processo ha caricato, dal suo diario LD_DEBUG=files.
fn initialized(trace: &str) -> impl Iterator<Item = &str> {
    trace.lines().filter_map(|l| l.split("calling init: ").nth(1)).map(str::trim)
}

/// I diari dei processi del programma, cioè di quelli che hanno caricato file dell'AppImage: gli
/// altri sono dei comandi che la avviano.
fn program_traces(trace: &Path) -> Vec<String> {
    std::fs::read_dir(trace)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| std::fs::read(e.path()).ok())
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .filter(|t| initialized(t).any(in_appimage))
        .collect()
}

/// Cartelle (sotto le cartelle di librerie della distro) dei plugin che il programma ha
/// caricato, dal registro LD_DEBUG=files. Si guardano solo i processi del programma (quelli
/// che hanno caricato file dell'AppImage estratta). Driver grafici e parti della glibc
/// restano del PC.
fn system_plugins_loaded(trace: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    for text in program_traces(trace) {
        for p in initialized(&text).filter(|p| !in_appimage(p)) {
            if let Some(d) = plugin_dir_of(p)
                && !dirs.contains(&d)
            {
                dirs.push(d);
            }
        }
    }
    dirs.sort();
    dirs
}

/// Librerie e moduli (nome del file) che i processi del programma caricano dal sistema, dal
/// registro LD_DEBUG=files; senza driver grafici e parti della glibc, che sono sempre del PC.
/// Quelli dentro l'AppImage non contano: ci sono su ogni PC, e se una volta non si caricano è
/// perché il programma li apre solo quando servono (plugin di immagini, audio, stampa…).
fn modules_loaded(trace: &Path) -> Vec<String> {
    const HOST_ONLY: &[&str] = &[
        "/dri/", "/vdpau/", "/gbm/", "nvidia", "libvulkan_", "libGLX_", "libEGL_", "/gconv/",
        "/security/", "libnss_", "/alsa-lib/", "/pipewire-0.3/", "/spa-0.2/",
    ];
    let mut out: Vec<String> = Vec::new();
    for text in program_traces(trace) {
        // Solo ciò che il programma apre da sé mentre gira: una libreria collegata («needed by»)
        // che manca impedirebbe l'avvio, e un PC che ne ha un'altra versione ne carica altre.
        let opened: std::collections::HashSet<String> = text
            .lines()
            .filter(|l| l.contains("dynamically loaded by"))
            .filter_map(|l| l.split("file=").nth(1)?.split([' ', ';']).next()?.rsplit('/').next().map(module_name))
            .collect();
        for p in initialized(&text) {
            if !p.rsplit('/').next().is_some_and(|n| opened.contains(&module_name(n))) {
                continue;
            }
            if in_appimage(p) || HOST_ONLY.iter().any(|h| p.contains(h)) {
                continue;
            }
            // Nome senza il numero di versione: «libXi.so» (collegamento dei file -dev) e
            // «libXi.so.6» sono la stessa libreria.
            if let Some(n) = p.rsplit('/').next().map(module_name)
                && !n.is_empty()
                && !out.contains(&n)
            {
                out.push(n);
            }
        }
    }
    out.sort();
    out
}

/// «libfoo.so.1.2» → «libfoo.so»; gli altri nomi restano.
fn module_name(file: &str) -> String {
    match file.find(".so.") {
        Some(i) => file[..i + 3].to_string(),
        None => file.to_string(),
    }
}

/// Cartella dei riferimenti per la prova su un PC pulito (nella cache dell'app, condivisa
/// tra contenitore e sistema).
pub fn clean_reference_dir() -> PathBuf {
    crate::source::cache_dir().join("prova-pulita")
}

/// Salva cosa ha caricato il programma nel contenitore: file, tipo di avvio e moduli.
fn save_clean_reference(out: &Path, gui: bool, modules: &[String]) {
    let Some(name) = out.file_name() else { return };
    let dir = clean_reference_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let mut text = format!("file={}\ngui={}\n", out.display(), if gui { 1 } else { 0 });
    for m in modules {
        text.push_str(m);
        text.push('\n');
    }
    let _ = std::fs::write(dir.join(format!("{}.moduli", name.to_string_lossy())), text);
}

/// Riferimento letto: (AppImage, grafica?, moduli).
pub fn read_clean_reference(p: &Path) -> Option<(PathBuf, bool, Vec<String>)> {
    let text = std::fs::read_to_string(p).ok()?;
    let mut file = None;
    let mut gui = false;
    let mut mods = Vec::new();
    for l in text.lines() {
        if let Some(f) = l.strip_prefix("file=") {
            file = Some(PathBuf::from(f));
        } else if let Some(g) = l.strip_prefix("gui=") {
            gui = g == "1";
        } else if !l.trim().is_empty() {
            mods.push(l.trim().to_string());
        }
    }
    Some((file?, gui, mods))
}

/// Esito della prova su un PC pulito.
#[derive(Debug, PartialEq)]
pub enum Clean {
    Ok,
    /// Si avvia, ma non carica questi moduli che nel contenitore carica.
    Missing(Vec<String>),
    /// Non si avvia.
    Fail,
}

/// Moduli del riferimento che sul PC pulito non si sono caricati.
pub fn clean_missing(reference: &[String], loaded: &[String]) -> Vec<String> {
    reference
        .iter()
        // Il driver video è del PC: il contenitore può averlo tra i pacchetti di sviluppo.
        .filter(|m| !loaded.contains(m) && !crate::compat::video_driver(m))
        .cloned()
        .collect()
}

/// Prova eseguita dentro il contenitore «PC pulito»: avvia l'AppImage come la prova normale,
/// con il registro del caricatore, e confronta i moduli caricati con il riferimento.
pub fn clean_check(appimage: &Path, gui: bool, reference: &[String], ctx: &Ctx) -> Clean {
    GRAPHICAL.store(gui, std::sync::atomic::Ordering::SeqCst);
    let trace = std::env::temp_dir().join(format!("compila-installa-pulito-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&trace);
    let _ = std::fs::create_dir_all(&trace);
    let trace_out = trace.join("ld").display().to_string();
    // Il programma è già rimasto aperto 15 secondi nel contenitore: qui basta che carichi tutto e
    // resti in piedi, poi si chiude senza aspettare il resto del tempo.
    let done = std::sync::atomic::AtomicBool::new(false);
    let mut v = std::thread::scope(|sc| {
        sc.spawn(|| end_when_loaded(&trace, reference, &done));
        let v = verify_launch(appimage, gui, &[("LD_DEBUG", "files"), ("LD_DEBUG_OUTPUT", &trace_out)], ctx);
        done.store(true, std::sync::atomic::Ordering::SeqCst);
        v
    });
    if matches!(v, Verify::Fail) {
        // Nel contenitore è partita: un errore che non si ripete (parti del programma che si
        // disturbano, come in gnuradio) non vuol dire che manchi qualcosa.
        ctx.line("  Riprovo una volta: può essere un errore che non si ripete.");
        v = verify_launch(appimage, gui, &[("LD_DEBUG", "files"), ("LD_DEBUG_OUTPUT", &trace_out)], ctx);
        if matches!(v, Verify::Ok) {
            ctx.line("  ⚠ Al primo avvio si è chiusa, al secondo no: può capitare anche a te, basta riaprirla.");
        }
    }
    let loaded = modules_loaded(&trace);
    let _ = std::fs::remove_dir_all(&trace);
    if !matches!(v, Verify::Ok) {
        return Clean::Fail;
    }
    let missing = clean_missing(reference, &loaded);
    if missing.is_empty() { Clean::Ok } else { Clean::Missing(missing) }
}

/// Chiude la prova sul PC pulito quando il programma ha caricato tutti i moduli attesi e da 5
/// secondi non carica più niente: fa scadere subito il «timeout» che lo tiene (SIGALRM), così
/// l'esito è lo stesso della prova finita da sola. Se qualcosa manca si aspetta il tempo intero.
fn end_when_loaded(trace: &Path, reference: &[String], done: &std::sync::atomic::AtomicBool) {
    if !crate::container::inside() {
        return;
    }
    let mut last = (0u64, std::time::Instant::now());
    while !done.load(std::sync::atomic::Ordering::SeqCst) {
        std::thread::sleep(std::time::Duration::from_millis(500));
        let size = crate::cleanup::length_of(trace);
        if size != last.0 {
            last = (size, std::time::Instant::now());
            continue;
        }
        if size == 0 || last.1.elapsed().as_secs() < 5 || !program_loaded(trace) || !clean_missing(reference, &modules_loaded(trace)).is_empty() {
            continue;
        }
        for pid in std::fs::read_dir("/proc").into_iter().flatten().flatten().filter_map(|e| e.file_name().to_string_lossy().parse::<i32>().ok()) {
            if std::fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|c| c.starts_with(b"timeout\0-k\0")) {
                // SAFETY: segnale a un processo della prova, avviato da noi in questo contenitore.
                unsafe { libc::kill(pid, libc::SIGALRM) };
            }
        }
        return;
    }
}

/// Il diario delle librerie mostra già quelle dentro l'AppImage: il programma è partito (e non è
/// ancora al lavoro solo chi la scompatta).
fn program_loaded(trace: &Path) -> bool {
    !program_traces(trace).is_empty()
}

/// Librerie della distro che il programma ha aperto con il nome senza versione (libX.so):
/// quel nome è un collegamento che c'è solo con il pacchetto di sviluppo.
fn dev_names_loaded(trace: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for text in program_traces(trace) {
        for p in initialized(&text).filter(|p| !in_appimage(p)) {
            let path = Path::new(p);
            if p.ends_with(".so")
                && (p.starts_with("/usr/lib") || p.starts_with("/lib"))
                && plugin_dir_of(p).is_none()
                && std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
                && !out.iter().any(|x| x == path)
            {
                out.push(path.to_path_buf());
            }
        }
    }
    out.sort();
    out
}

/// Nelle distro recenti la SDL vecchia è solo un adattatore che apre quella nuova mentre gira
/// (sdl12-compat → SDL 2, sdl2-compat → SDL 3): ldd non la vede e su un altro PC mancherebbe.
fn sdl_behind(linked: &[PathBuf]) -> Vec<PathBuf> {
    const NEXT: [(&str, &str); 2] = [("libSDL-1.2.so", "libSDL2-2.0.so.0"), ("libSDL2-2.0.so", "libSDL3.so.0")];
    let mut out: Vec<PathBuf> = Vec::new();
    let mut queue: Vec<PathBuf> = linked.to_vec();
    while let Some(l) = queue.pop() {
        let name = l.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let Some((_, next)) = NEXT.iter().find(|(old, _)| name.starts_with(old)) else { continue };
        let adapter = std::fs::read(&l).is_ok_and(|b| crate::glibdata::contains(&b, next.as_bytes()));
        if adapter
            && let Some(p) = find_library(next, Path::new("/nessuna"), &[])
            && !out.contains(&p)
        {
            queue.push(p.clone());
            out.push(p);
        }
    }
    out
}

/// Copia nell'AppDir (usr/lib) le librerie aperte con il nome senza versione, con quel nome.
fn copy_dev_name_libs(appdir: &Path, libs: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let dest_dir = appdir.join("usr/lib");
    if std::fs::create_dir_all(&dest_dir).is_err() {
        return out;
    }
    for l in libs {
        let (Ok(real), Some(name)) = (std::fs::canonicalize(l), l.file_name()) else { continue };
        let dest = dest_dir.join(name);
        let _ = std::fs::remove_file(&dest);
        if std::fs::copy(&real, &dest).is_ok() {
            out.push(dest);
        }
    }
    out
}

/// La cartella di un plugin della distro, se lo è: un file dentro una sottocartella di una
/// cartella di librerie (/usr/lib/<arch>/babl-0.1/…, /usr/lib/<arch>/qt5/plugins/…).
fn plugin_dir_of(path: &str) -> Option<PathBuf> {
    const LIB_DIRS: &[&str] = &["/usr/lib/", "/lib/", "/usr/lib64/", "/lib64/"];
    const HOST_ONLY: &[&str] = &[
        "/dri/", "/vdpau/", "/gbm/", "nvidia", "libvulkan_", "libGLX_", "libEGL_", "/gconv/", "/security/",
        // I moduli di Python si mettono interi con l'interprete: solo i loro .so coprirebbero il resto.
        "/dist-packages/", "/site-packages/", "/lib-dynload/",
        // L'audio è del PC: i suoi moduli devono combaciare con il servizio acceso.
        "/alsa-lib/", "/pipewire-0.3/", "/spa-0.2/",
    ];
    if HOST_ONLY.iter().any(|h| path.contains(h)) {
        return None;
    }
    let lib = LIB_DIRS.iter().find(|l| path.starts_with(*l))?;
    let rest = &path[lib.len()..];
    // Salta la cartella dell'architettura (x86_64-linux-gnu).
    let rest = match rest.split_once('/') {
        Some((first, r)) if first.contains("-linux-") => r,
        _ => rest,
    };
    // Deve restare almeno una sottocartella prima del nome del file.
    if !rest.contains('/') {
        return None;
    }
    Path::new(path).parent().map(Path::to_path_buf)
}

/// Cartella dell'AppDir con la copia dei plugin della distro (vedi percorsi.c).
const SYSTEM_MIRROR: &str = "usr/lib/compila-installa-sistema";

/// Copia nell'AppDir le cartelle dei plugin della distro, allo stesso percorso sotto
/// SYSTEM_MIRROR (con i file di cache della cartella sopra, es. loaders.cache). Ritorna le
/// cartelle copiate (per linuxdeploy: ne include le dipendenze).
fn copy_system_plugins(appdir: &Path, dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for d in dirs {
        let dest = appdir.join(SYSTEM_MIRROR).join(d.strip_prefix("/").unwrap_or(d));
        if std::fs::create_dir_all(&dest).is_err() {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_file() {
                let _ = std::fs::copy(&p, dest.join(e.file_name()));
            }
        }
        let _ = std::fs::write(dest.join(".ci-copia"), "");
        if let (Some(parent), Some(dparent)) = (d.parent(), dest.parent())
            && let Ok(rd) = std::fs::read_dir(parent)
        {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_file() && p.extension().is_some_and(|x| x == "cache") {
                    let _ = std::fs::copy(&p, dparent.join(e.file_name()));
                }
            }
        }
        out.push(dest);
    }
    out
}

/// NSS apre da sé i suoi moduli di cifratura, senza dichiararli: con la sola libnss3 inclusa si
/// userebbero quelli del PC, che possono mancare o essere di un'altra versione.
fn nss_modules(linked: &[PathBuf]) -> Vec<PathBuf> {
    const MODULES: &[&str] = &["libsoftokn3.so", "libfreebl3.so", "libfreeblpriv3.so", "libnssckbi.so"];
    let Some(nss) = linked.iter().find(|l| l.file_name().is_some_and(|n| n == "libnss3.so")) else { return vec![] };
    let Some(dir) = nss.parent() else { return vec![] };
    // Debian e Ubuntu fino alla 22.04 li tengono nella sottocartella «nss».
    MODULES.iter().filter_map(|m| [dir.join(m), dir.join("nss").join(m)].into_iter().find(|p| p.is_file())).collect()
}

/// I plugin di GStreamer: la libreria li cerca nella cartella gstreamer-1.0 accanto a sé, quindi
/// nell'AppImage, e se non ci sono il programma si apre senza formati né codec e non lo dice.
/// L'elenco che GStreamer si salva sta in un file a parte: quello del PC resterebbe con i percorsi
/// dell'AppImage.
fn add_gstreamer(appdir: &Path, exe: &str) -> Vec<PathBuf> {
    let found = ["/usr/lib/x86_64-linux-gnu", "/usr/lib/aarch64-linux-gnu", "/usr/lib64", "/usr/lib"]
        .iter()
        .map(|d| Path::new(d).join("gstreamer-1.0"))
        .find(|d| d.is_dir());
    let Some(dir) = found else { return vec![] };
    let mut copied = copy_system_plugins(appdir, std::slice::from_ref(&dir));
    let link = appdir.join("usr/lib/gstreamer-1.0");
    if !link.exists() && std::fs::create_dir_all(appdir.join("usr/lib")).is_ok() {
        let own = Path::new(SYSTEM_MIRROR).join(dir.strip_prefix("/").unwrap_or(&dir));
        let _ = std::os::unix::fs::symlink(Path::new("../..").join(own), &link);
    }
    // Il programma con cui GStreamer controlla i plugin: senza, li apre dentro il programma stesso,
    // è più lento e uno solo difettoso può chiuderlo.
    let scanner = [dir.with_file_name("gstreamer1.0/gstreamer-1.0/gst-plugin-scanner"), dir.join("gst-plugin-scanner"), PathBuf::from("/usr/libexec/gstreamer-1.0/gst-plugin-scanner")]
        .into_iter()
        .find(|p| p.is_file());
    if let Some(s) = scanner {
        let to = appdir.join("usr/lib/compila-installa-gstreamer");
        if std::fs::create_dir_all(&to).is_ok() && std::fs::copy(&s, to.join("gst-plugin-scanner")).is_ok() {
            copied.push(to);
        }
    }
    let _ = write_hook(
        &appdir.join("apprun-hooks/compila-installa-gstreamer.sh"),
        &format!(
            "# crogiolo: elenco dei plugin di GStreamer di questa AppImage\n\
             export GST_REGISTRY_1_0=\"${{XDG_CACHE_HOME:-$HOME/.cache}}/compila-installa-gstreamer/{exe}.bin\"\n\
             if [ -x \"$APPDIR/usr/lib/compila-installa-gstreamer/gst-plugin-scanner\" ]; then\n\
             \x20   export GST_PLUGIN_SCANNER_1_0=\"$APPDIR/usr/lib/compila-installa-gstreamer/gst-plugin-scanner\"\nfi\ntrue\n"
        ),
    );
    copied
}

/// ImageMagick legge da /etc e dalla sua cartella l'elenco dei formati, e apre un modulo per ogni
/// formato: su un PC senza ImageMagick (o con un'altra versione) il programma si chiude.
fn add_imagemagick(appdir: &Path, exe: &Path) -> Vec<PathBuf> {
    let Some(lib) = crate::runner::capture("ldd", &[&exe.display().to_string()])
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split("=> ").nth(1)?.split(" (").next().map(PathBuf::from))
        .find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("libMagickCore-")))
    else {
        return vec![];
    };
    let name = lib.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    // «libMagickCore-6.Q16.so.6» → 6: su Debian possono esserci insieme la 6 e la 7.
    let major: String = name.trim_start_matches("libMagickCore-").chars().take_while(char::is_ascii_digit).collect();
    let folders = |d: &Path| -> Vec<PathBuf> {
        let start = format!("ImageMagick-{major}");
        let v = std::fs::read_dir(d).into_iter().flatten().flatten();
        v.filter(|e| e.file_name().to_string_lossy().starts_with(&start)).map(|e| e.path()).collect()
    };
    let to = appdir.join("usr/lib/compila-installa-magick");
    if std::fs::create_dir_all(&to).is_err() {
        return vec![];
    }
    let mut coders = Vec::new();
    let own = lib.parent().map(folders).unwrap_or_default();
    let parts = own.iter().flat_map(|d| std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()));
    let mut confs = folders(Path::new("/etc"));
    for p in parts {
        let n = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        if n.starts_with("config-") {
            confs.push(p);
        } else if n.starts_with("modules-") && p.join("coders").is_dir() {
            coders.push(p.join("coders"));
        }
    }
    confs.extend(folders(Path::new("/usr/share")));
    for f in confs.iter().flat_map(|d| std::fs::read_dir(d).into_iter().flatten().flatten()).map(|e| e.path()) {
        let dest = to.join(f.file_name().unwrap_or_default());
        if f.extension().is_some_and(|x| x == "xml") && !dest.exists() {
            let _ = std::fs::copy(&f, dest);
        }
    }
    let _ = write_hook(
        &appdir.join("apprun-hooks/compila-installa-magick.sh"),
        "# crogiolo: formati di ImageMagick di questa AppImage\n\
         export MAGICK_CONFIGURE_PATH=\"$APPDIR/usr/lib/compila-installa-magick${MAGICK_CONFIGURE_PATH:+:$MAGICK_CONFIGURE_PATH}\"\ntrue\n",
    );
    copy_system_plugins(appdir, &coders)
}

/// Quali di queste librerie si possono avere dalla distro. Ognuna si cerca una volta sola: se
/// dopo averla aggiunta il programma non la trova ancora, non si insiste.
fn obtainable(libs: &[String], ctx: &Ctx) -> Vec<String> {
    static TRIED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    let Ok(mut tried) = TRIED.lock() else { return vec![] };
    let mut out = Vec::new();
    for l in libs {
        if tried.contains(l) {
            continue;
        }
        tried.push(l.clone());
        let have = || find_library(l, Path::new("/nessuna"), &[]).is_some();
        if have() || crate::container::inside() && install_libraries(std::slice::from_ref(l), ctx) && have() {
            out.push(l.clone());
        }
    }
    out
}

fn verify_launch(out: &Path, gui: bool, env: &[(&str, &str)], ctx: &Ctx) -> Verify {
    if gui {
        let l = launch_gui(out, 15, env, ctx);
        for m in &l.mismatched {
            ctx.line(format!("  ⚠ Una libreria del PC non va d'accordo con quelle dell'AppImage: {m}"));
        }
        if l.svg_missing {
            ctx.line("  Le immagini SVG del programma non si caricano (Unsupported image format)");
            return Verify::NeedSvg;
        }
        if let Some(p) = &l.asks {
            if crate::distro_data::ask(p) {
                ctx.line(format!("  Il programma chiede il pacchetto di dati «{p}»: lo aggiungo."));
                return Verify::Fail;
            }
            ctx.line(format!("  ⚠ Il programma chiede il pacchetto di dati «{p}»: su un PC che non lo ha potrebbe non funzionare tutto."));
        }
        // Il programma è aperto e funziona, ma ha cercato librerie che non ci sono (Audacity prova
        // più versioni di FFmpeg): se la distro le ha si aggiungono, altrimenti sono facoltative.
        let wanted: Vec<String> = l
            .missing
            .iter()
            .filter_map(|m| if let crate::runtime::LaunchMissing::Lib(x) = m { Some(x.clone()) } else { None })
            .collect();
        let optional = l.running && !wanted.is_empty() && wanted.len() == l.missing.len();
        if optional {
            // I driver della scheda video restano quelli del PC: niente pacchetti NVIDIA da scaricare.
            let (drivers, wanted): (Vec<String>, Vec<String>) = wanted.iter().cloned().partition(|l| crate::compat::video_driver(l));
            if !drivers.is_empty() {
                ctx.line(format!("  Cerca anche {}: fa parte del driver video, si usa quello del PC se c'è.", drivers.join(", ")));
            }
            let there = obtainable(&wanted, ctx);
            if !there.is_empty() {
                ctx.line(format!("  Si avvia, ma cerca {}: la distro ce l'ha, la aggiungo.", there.join(", ")));
                return Verify::MissingLibs(there);
            }
            if !wanted.is_empty() {
                ctx.line(format!("  ⚠ Si avvia, ma cerca anche {}, che la distro non ha: di solito è per una funzione facoltativa.", wanted.join(", ")));
            }
        }
        if !l.ok && !optional {
            ctx.line(format!(
                "  L'AppImage non parte: {}",
                l.error.as_deref().unwrap_or("errore all'avvio")
            ));
            let libs: Vec<String> = l
                .missing
                .iter()
                .filter_map(|m| match m {
                    crate::runtime::LaunchMissing::Lib(x) => Some(x.clone()),
                    _ => None,
                })
                .collect();
            if !libs.is_empty() {
                return Verify::MissingLibs(libs);
            }
            crate::scripts::force_modules(&l.missing);
            *LAST_LAUNCH_MISSING.lock().unwrap() = l.missing;
            LAUNCH_FAILED.store(true, std::sync::atomic::Ordering::SeqCst);
            return Verify::Fail;
        }
        // Aperto, ma con un errore che può avergli impedito di mostrare la finestra: qui può
        // dipendere da ciò che un contenitore non ha (sensori, batteria), quindi non si scarta.
        // La base ha librerie troppo vecchie: con «Automatico» ne serve una più recente.
        if let Some(e) = &l.python_error
            && wants_newer_base(e)
        {
            OLD_LIBRARIES.store(true, std::sync::atomic::Ordering::SeqCst);
            ctx.line(format!("  L'AppImage si apre a metà: le librerie di questa distro sono troppo vecchie per il programma ({e})."));
            LAUNCH_FAILED.store(true, std::sync::atomic::Ordering::SeqCst);
            return Verify::Fail;
        }
        if let Some(e) = &l.python_error {
            ctx.line(match l.no_services {
                Some(what) => format!(
                    "  ℹ Il programma vuole {what}: qui nel contenitore non c'è, su un PC normale sì. L'errore che ha dato viene da lì, non dall'AppImage; la finestra però qui non si è potuta controllare: {e}"
                ),
                None => format!("  ⚠ Il programma resta aperto ma ha dato un errore, controlla che la finestra si veda: {e}"),
            });
        }
        if l.no_jack && crate::jack::CAN_ADD.swap(false, std::sync::atomic::Ordering::SeqCst) {
            return Verify::NeedJack;
        }
        if let Some(what) = l.absent {
            UNSEEN.store(true, std::sync::atomic::Ordering::SeqCst);
            ctx.line(format!("  ⚠ Il programma parte ma vuole {what}, che qui nel contenitore non c'è: l'AppImage è pronta, provala sul PC."));
            return Verify::Ok;
        }
        if l.silent && GRAPHICAL.load(std::sync::atomic::Ordering::SeqCst) {
            UNSEEN.store(true, std::sync::atomic::Ordering::SeqCst);
            ctx.line("  ⚠ Il programma si è chiuso da solo, senza errori ma senza aprire una finestra: controlla sul PC che si apra davvero.");
            return Verify::Ok;
        }
        ctx.line(if l.with_display {
            "  ✔ Si avvia (provata su uno schermo virtuale)"
        } else {
            "  ✔ Si avvia (provata senza finestre)"
        });
        return Verify::Ok;
    }
    match run_version(out, env, ctx) {
        Launch::Ok(first) => {
            ctx.line(format!("  ✔ Si avvia: {first}"));
            Verify::Ok
        }
        Launch::StillRunning => {
            ctx.line("  ✔ Si avvia (è rimasta aperta: chiusa dopo 20 secondi)");
            Verify::Ok
        }
        Launch::MissingLib(l) => {
            ctx.line(format!("  L'AppImage non parte: {l}"));
            let libs = sonames_in(&l);
            if libs.is_empty() {
                Verify::Fail
            } else {
                Verify::MissingLibs(libs)
            }
        }
        Launch::WantsDisplay => verify_launch(out, true, env, ctx),
        // Senza schermo molti programmi grafici danno errori loro (matplotlib, librerie proprie):
        // decide la prova con lo schermo virtuale.
        Launch::Crashed(_) if crate::detect::which("xvfb-run").is_some() => {
            ctx.line("  Con --version si è chiusa per un errore: la provo su uno schermo virtuale.");
            verify_launch(out, true, env, ctx)
        }
        Launch::Crashed(missing) => {
            explain_old_modules(&LAST_PARTIAL.lock().map(|mut p| std::mem::take(&mut *p)).unwrap_or_default(), ctx);
            crate::scripts::force_modules(&missing);
            *LAST_LAUNCH_MISSING.lock().unwrap() = missing;
            ctx.line("  L'AppImage non parte: si è chiusa per un errore interno (vedi sopra)");
            LAUNCH_FAILED.store(true, std::sync::atomic::Ordering::SeqCst);
            Verify::Fail
        }
        Launch::Other(code) => {
            // Il programma non conosce «--version»: se senza argomenti resta aperto, parte davvero.
            if crate::detect::which("xvfb-run").is_some() {
                let l = launch_gui(out, 8, env, ctx);
                if l.no_jack && crate::jack::CAN_ADD.swap(false, std::sync::atomic::Ordering::SeqCst) {
                    return Verify::NeedJack;
                }
                if l.running {
                    ctx.line("  ✔ Si avvia (provata su uno schermo virtuale)");
                    return Verify::Ok;
                }
            }
            ctx.line(format!(
                "  ⚠ Avviata con --version ha risposto con il codice {code}: forse il programma non conosce quell'opzione. Provala a mano."
            ));
            Verify::Ok
        }
    }
}

/// Righe di messaggi del programma provato scritte nel log: le prime e le ultime.
const LAUNCH_HEAD: usize = 15;
const LAUNCH_TAIL: usize = 25;

/// La prova di avvio dice che il programma usa funzioni che le librerie di questa base non hanno
/// ancora: con una base più recente può partire.
pub static NEEDS_NEWER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Moduli troppo vecchi trovati dalla prova con «--version» (vedi [`explain_old_modules`]).
static LAST_PARTIAL: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Un modulo della distro c'è ma è troppo vecchio per il programma: lo dice, e con «Automatico»
/// si passa alla base successiva.
fn explain_old_modules(partial: &[String], ctx: &Ctx) {
    if partial.is_empty() {
        return;
    }
    NEEDS_NEWER.store(true, std::sync::atomic::Ordering::SeqCst);
    for l in partial {
        ctx.line(format!("✘ {l}."));
    }
    if !crate::container::may_switch() {
        ctx.line("  ➜ Soluzione più semplice: scegli un contenitore più recente (oppure «Automatico») nelle Impostazioni: una versione più nuova di quel modulo può avere ciò che manca.");
    }
}

/// Il programma ha un errore di sintassi nei suoi sorgenti: o lo corregge la distro (anche una
/// più recente, che ha proprio questa versione) o niente.
pub static SOURCE_BUG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// L'ultima AppImage è stata creata ma il programma si è chiuso subito.
pub static LAUNCH_FAILED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Errori che dà solo il codice per Python 2: moduli che nella 3 hanno cambiato nome.
fn python_2(text: &str) -> bool {
    const OLD: &[&str] = &[
        "ConfigParser", "urllib2", "urlparse", "Tkinter", "tkMessageBox", "Queue", "StringIO", "cStringIO", "cPickle", "httplib",
        "commands", "gtk", "gobject", "HTMLParser", "Cookie", "SocketServer", "__builtin__",
    ];
    text.contains("Missing parentheses in call to 'print'")
        || OLD.iter().any(|m| text.contains(&format!("ModuleNotFoundError: No module named '{m}'")))
}

/// Errore di sintassi in ogni versione di Python: è uno sbaglio nei sorgenti (o codice Python 2).
fn is_source_bug(l: &str) -> bool {
    ["Missing parentheses in call", "does not match opening", "unmatched '", "was never closed", "EOL while", "EOF while", "unterminated"]
        .iter()
        .any(|k| l.contains(k))
}

/// «'CssProvider' object has no attribute 'load_from_string'»: una classe delle librerie GObject
/// installate che qui non ha ancora quella funzione (GTK 4.12).
fn old_binding(l: &str) -> bool {
    let Some((class, attr)) = l
        .strip_prefix("AttributeError: '")
        .and_then(|r| r.split_once("' object has no attribute '"))
        .and_then(|(c, a)| Some((c, a.split('\'').next()?)))
    else {
        return false;
    };
    let dirs = ["/usr/lib/girepository-1.0".to_string(), format!("/usr/lib/{}-linux-gnu/girepository-1.0", std::env::consts::ARCH)];
    typelibs_lack(dirs.iter().map(Path::new), class, attr)
}

/// Le typelib conoscono la classe ma nessuna la funzione?
fn typelibs_lack<'a>(dirs: impl Iterator<Item = &'a Path>, class: &str, attr: &str) -> bool {
    let has = |b: &[u8], w: &str| {
        crate::glibdata::contains(b, &[&[0], w.as_bytes(), &[0]].concat())
    };
    let mut known = false;
    for f in dirs.filter_map(|d| std::fs::read_dir(d).ok()).flatten().flatten().map(|e| e.path()) {
        if f.extension().is_some_and(|e| e == "typelib")
            && let Ok(b) = std::fs::read(&f)
        {
            if has(&b, attr) {
                return false;
            }
            known |= has(&b, class);
        }
    }
    known
}

/// Programmi interpretati (Python, JavaScript): la compilazione non si accorge che le librerie
/// o il linguaggio sono troppo vecchi, lo si scopre solo all'avvio.
fn wants_newer_base(text: &str) -> bool {
    text.lines().any(|l| {
        (l.contains("'gi.repository.") && l.contains("has no attribute"))
            || old_binding(l)
            || (l.contains("ImportError: cannot import name"))
            || (l.contains("SyntaxError:") && !is_source_bug(l))
            || l.contains(" is not a constructor")
            || l.contains("Invalid object type 'Adw")
            || l.contains("Invalid object type 'Gtk")
            // Lo schema GSettings di un altro pacchetto della distro è di una versione più vecchia.
            || (l.contains("Settings schema '") && l.contains("does not contain a key named"))
    })
}

/// Il programma si apre a metà perché a una libreria di questa base manca una funzione.
static OLD_LIBRARIES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// L'ultima prova non ha potuto vedere la finestra del programma.
pub static UNSEEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Il .desktop dice che il programma ha una finestra (non «Terminal=true»).
static GRAPHICAL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Opzioni «X=Y» che il programma stesso dice di usare per compilarlo.
static SUGGESTED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Il programma dice di essere stato compilato senza la parte grafica?
fn built_without_gui(text: &str) -> Option<String> {
    const SAYS: [&str; 9] = [
        "cli-only", "cli only version", "without gui support", "without gui", "no gui support", "gui support is not", "gui support not",
        "compiled without graphical", "built without graphical",
    ];
    text.lines().map(str::trim).find(|l| SAYS.iter().any(|s| l.to_lowercase().contains(s))).map(|l| l.chars().take(200).collect())
}

/// «To enable GUI support build with LAF_BACKEND=skia»: l'opzione, se è scritta così.
fn suggestion(line: &str) -> Vec<String> {
    let low = line.to_lowercase();
    let Some(at) = ["build with ", "compile with ", "configure with ", "built with ", "compiled with "].iter().filter_map(|k| low.find(k).map(|i| i + k.len())).min() else {
        return vec![];
    };
    line.get(at..)
        .unwrap_or("")
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| "\"'`.,;()".contains(c)))
        .map(|w| w.strip_prefix("-D").unwrap_or(w))
        .filter(|w| {
            w.split_once('=').is_some_and(|(k, v)| {
                let plain = |s: &str, more: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || more.contains(c));
                plain(k, "_") && plain(v, "_-.+")
            })
        })
        .map(String::from)
        .collect()
}

fn remember_suggestion(text: &str) {
    if let Ok(mut s) = SUGGESTED.lock() {
        *s = text.lines().flat_map(suggestion).collect();
        s.dedup();
    }
}

/// Opzioni consigliate dal programma, scritte per il suo sistema di compilazione. Una volta sola.
pub fn suggested_options(sys: crate::detect::BuildSystem) -> Vec<String> {
    use crate::detect::BuildSystem as B;
    if !matches!(sys, B::CMake | B::Meson) {
        return vec![];
    }
    SUGGESTED.lock().map(|mut s| std::mem::take(&mut *s)).unwrap_or_default().into_iter().map(|o| format!("-D{o}")).collect()
}

static LAST_LIBRARIES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Nomi delle librerie che erano nell'ultima AppImage non riuscita.
pub fn last_libraries() -> Vec<String> {
    LAST_LIBRARIES.lock().map(|l| l.clone()).unwrap_or_default()
}

static LIBRARY_TWICE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Messaggi di gflags e protobuf quando nel programma ci sono due copie della stessa libreria.
fn library_twice(text: &str) -> bool {
    text.lines().any(|l| l.contains("was defined more than once (in files") || l.contains("File already exists in database"))
}

/// Scrive nel log ciò che il programma ha scritto durante la prova, anche quando va bene:
/// se poi su un altro PC non parte, la causa spesso è già qui. Le righe uguali di seguito si
/// contano una volta sola, e di un'uscita lunga restano l'inizio e la fine.
fn log_launch_output(text: &str, ctx: &Ctx) {
    if python_2(text) {
        ctx.line("  ℹ Il programma è scritto per Python 2, che le distro attuali non hanno più: serve una versione aggiornata a Python 3.");
    } else if text.lines().any(|l| l.contains("SyntaxError:") && is_source_bug(l)) {
        ctx.line("  ⚠ C'è un errore nei sorgenti di questa versione del programma (vedi sopra): prova un'altra versione.");
        SOURCE_BUG.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    LIBRARY_TWICE.store(library_twice(text), std::sync::atomic::Ordering::SeqCst);
    if wants_newer_base(text) {
        NEEDS_NEWER.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    for l in launch_excerpt(text) {
        ctx.line(format!("    ┊ {l}"));
    }
}

/// Messaggi dei servizi della sessione di prova (D-Bus, portali), non del programma.
fn session_noise(l: &str) -> bool {
    l.starts_with("dbus-daemon[")
        || l.contains("xdg-desktop-portal")
        || l.starts_with("fuse: ")
        || l.starts_with("error: fuse init failed")
}

/// Si è chiuso senza scrivere niente (i messaggi vanno in un file, o è andato in crash).
fn said_nothing(text: &str) -> bool {
    text.lines().all(|l| l.trim().is_empty() || session_noise(l) || l.starts_with("WARNING: could not create symlink"))
}

fn launch_excerpt(text: &str) -> Vec<String> {
    let mut lines: Vec<(String, usize)> = Vec::new();
    for l in text.lines().map(str::trim_end).filter(|l| !l.trim().is_empty() && !session_noise(l)) {
        let l: String = l.chars().take(400).collect();
        match lines.last_mut() {
            Some((prev, n)) if *prev == l => *n += 1,
            _ => lines.push((l, 1)),
        }
    }
    let show = |(l, n): &(String, usize)| if *n > 1 { format!("{l}  (×{n})") } else { l.clone() };
    if lines.is_empty() {
        return vec!["(il programma non ha scritto messaggi)".into()];
    }
    if lines.len() <= LAUNCH_HEAD + LAUNCH_TAIL {
        return lines.iter().map(show).collect();
    }
    let mut out: Vec<String> = lines[..LAUNCH_HEAD].iter().map(show).collect();
    out.push(format!("… {} righe tolte …", lines.len() - LAUNCH_HEAD - LAUNCH_TAIL));
    out.extend(lines[lines.len() - LAUNCH_TAIL..].iter().map(show));
    out
}

struct GuiLaunch {
    /// Pacchetto di dati che il programma dice di volere.
    asks: Option<String>,
    /// «/usr/lib/…/libibus-1.0.so.5: undefined symbol: …», senza ripetizioni.
    mismatched: Vec<String>,
    /// Ultimo errore di Python scritto dal programma («FileNotFoundError: …»).
    python_error: Option<String>,
    /// Quell'errore viene da qualcosa che il contenitore non ha (vedi [`services_error`]).
    no_services: Option<&'static str>,
    /// Era ancora aperta alla fine della prova.
    running: bool,
    /// Si è chiuso da solo, senza errori e senza aver mostrato una finestra.
    silent: bool,
    ok: bool,
    /// «Unsupported image format» su un file .svg: manca il plugin SVG di Qt.
    svg_missing: bool,
    with_display: bool,
    missing: Vec<crate::runtime::LaunchMissing>,
    error: Option<String>,
    /// Si è chiuso, o mostra solo un errore, perché non trova un server JACK.
    no_jack: bool,
    /// Si è chiuso perché qui non c'è qualcosa che sta sul PC (vedi absent_here).
    absent: Option<&'static str>,
}

/// Librerie e moduli aperti mentre il programma gira che chiedono funzioni a una libreria di
/// un'altra versione: il programma va avanti, ma senza quella parte.
fn mismatched_libraries(text: &str) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for l in text.lines().filter(|l| l.contains(": undefined symbol: ")) {
        let Some((before, symbol)) = l.split_once(": undefined symbol: ") else { continue };
        let lib = before.rsplit(' ').next().unwrap_or(before);
        let symbol = symbol.split([',', ' ']).next().unwrap_or(symbol);
        let m = format!("{lib} ({symbol})");
        if lib.contains(".so") && !v.contains(&m) && v.len() < 5 {
            v.push(m);
        }
    }
    v
}

/// Il programma si è chiuso perché l'ambiente di prova non ha una parte del PC: scheda MIDI,
/// servizi di sistema, un altro programma che comanda. L'AppImage non c'entra e non la si
/// scarta. Conta solo l'ultimo messaggio, che è il motivo della chiusura.
fn absent_here(text: &str) -> Option<&'static str> {
    let last: Vec<&str> = text.lines().map(str::trim).filter(|l| l.len() > 8 && !session_noise(l) && l.chars().any(char::is_alphabetic)).collect();
    let last = &last[last.len().saturating_sub(3)..];
    let any = |k: &[&str]| last.iter().any(|l| k.iter().any(|k| l.contains(k)));
    // RtAudio 6 usata come la 5: nessuna scheda funzionerebbe, nemmeno su un PC vero.
    if text.contains("deviceId argument not found") || last.iter().any(|l| l.contains("shared object") || l.contains("ModuleNotFoundError")) {
        None
    } else if any(&["Failed to create sequencer", "snd_seq_open", "creating ALSA sequencer", "ALSA lib seq", "ALSA lib seq_hw", "/dev/snd/"]) {
        Some("una scheda audio o MIDI")
    } else if last.iter().any(|l| crate::jack::server_missing(l)) {
        Some("il servizio audio JACK in funzione")
    } else if any(&["wineserver not found", "wine: not found", "wine: command not found", "wine not found"]) {
        Some("Wine installato")
    } else if any(&["Invalid crypto engine", "gpg: not found", "gpg: command not found"]) {
        Some("GnuPG (gpg) installato")
    } else if any(&["/run/dbus/system_bus_socket", "Failed to connect to system bus"])
        || last.iter().any(|l| {
            l.contains("was not provided by any .service")
                && ["login1", "UPower", "NetworkManager", "UDisks2", "PolicyKit1", "systemd1", "Avahi", "bluez"].iter().any(|s| l.contains(s))
        })
    {
        Some("i servizi di sistema in funzione")
    } else if last.iter().any(|l| {
        l.split("/dev/").nth(1).is_some_and(|r| !["null", "zero", "std", "shm", "urandom", "fd/", "pts"].iter().any(|k| r.starts_with(k)))
            && ["No such file", "Permission denied", "cannot open", "ould not open"].iter().any(|k| l.contains(k))
    }) {
        Some("un dispositivo collegato al PC")
    } else if last.iter().any(|l| {
        // Uno strumento di sistema che il programma comanda (gufw: ufw), non un file suo.
        l.starts_with("FileNotFoundError") && l.split('\'').nth(1).is_some_and(|p| (p.starts_with("/usr/sbin/") || p.starts_with("/sbin/")) && !Path::new(p).exists())
    }) {
        Some("uno strumento di sistema (vedi l'ultima riga)")
    } else {
        None
    }
}

/// L'errore `error` di un programma Python rimasto aperto nasce da servizi di sistema o sensori che
/// il contenitore non ha? Si guardano l'errore e le righe che lo precedono, dal penultimo Traceback:
/// «libupower-glib-WARNING: Couldn't connect to proxy: Could not connect: No such file or directory»
/// e poi «TypeError: constructor returned NULL». Moduli e nomi mancanti restano un difetto.
fn services_error(text: &str, error: &str) -> Option<&'static str> {
    const OURS: [&str; 6] = ["ModuleNotFoundError", "ImportError", "AttributeError", "NameError", "SyntaxError", "UnboundLocalError"];
    if OURS.iter().any(|k| error.starts_with(k)) {
        return None;
    }
    if error.contains("'/sys/") || error.contains("'/proc/") {
        return Some("dati dell'hardware (/sys)");
    }
    const SERVICES: [&str; 8] = ["login1", "UPower", "NetworkManager", "UDisks2", "PolicyKit1", "systemd1", "Avahi", "bluez"];
    let bus = |l: &str| {
        l.contains("/run/dbus/system_bus_socket")
            || l.contains("Failed to connect to system bus")
            || l.contains("was not provided by any .service") && SERVICES.iter().any(|s| l.contains(s))
    };
    if bus(error) {
        return Some("i servizi di sistema in funzione");
    }
    // Un oggetto non creato non dice perché: lo dice l'avviso della libreria, poco prima.
    let silent = error.contains("returned NULL") || error.contains("'NoneType'");
    let before = text.rsplit_once("Traceback (most recent call last)")?.0;
    let before = before.rsplit_once("Traceback (most recent call last)").map_or(before, |(_, r)| r);
    let near: Vec<&str> = before.lines().rev().filter(|l| !l.trim().is_empty()).take(6).collect();
    (silent && near.iter().any(|l| bus(l) || l.contains("-WARNING **") && l.contains("Could not connect: No such file or directory")))
        .then_some("i servizi di sistema in funzione")
}

/// Il programma ha detto che da root non parte (qui nel contenitore lo si è sempre): le prove
/// si fanno da utente normale.
static REFUSES_ROOT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn refuses_root(text: &str) -> bool {
    text.lines().map(str::to_lowercase).any(|l| {
        ["as root", "by root", "as the root", "as superuser", "with root privileges"].iter().any(|k| l.contains(k))
            && ["cannot", "can't", "can not", "not run", "don't run", "do not", "never", "refus", "should not", "must not", "shouldn't", "not supported"].iter().any(|k| l.contains(k))
    })
}

/// Copia dell'AppImage e cartelle leggibili da un utente senza privilegi, per provarla con quello.
fn for_plain_user(out: &Path, home: &Path, extra_env: &[(&str, &str)]) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    // La cartella preparata (AppRun) non è un file solo da copiare.
    if out.file_name().is_some_and(|n| n == "AppRun") {
        return None;
    }
    let copy = home.with_extension("AppImage");
    std::fs::copy(out, &copy).ok()?;
    std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(0o755)).ok()?;
    // Il diario delle librerie caricate lo scrive il programma provato.
    if let Some(d) = extra_env.iter().find(|(k, _)| *k == "LD_DEBUG_OUTPUT").and_then(|(_, v)| Path::new(v).parent()) {
        let _ = std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o1777));
    }
    let ok = std::process::Command::new("chown").args(["-R", "65534:65534"]).arg(home).status().is_ok_and(|s| s.success());
    ok.then_some(copy)
}

/// Avvia un programma grafico per qualche secondo. Con xvfb-run (c'è nel contenitore) su
/// uno schermo virtuale, così si vedono anche i plugin caricati dopo l'apertura della
/// finestra; altrimenti senza schermo, come la prova dei pacchetti.
/// L'AppImage in prova porta un servizio di sistema: nelle prove con la finestra il bus di sistema
/// non c'è e un dialogo d'errore è normale; il servizio ha la sua prova (services::verify).
static HAS_SERVICE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn launch_gui(out: &Path, secs: u32, extra_env: &[(&str, &str)], ctx: &Ctx) -> GuiLaunch {
    let as_user = REFUSES_ROOT.load(std::sync::atomic::Ordering::SeqCst);
    launch_gui_as(out, &[], secs, extra_env, as_user, ctx)
}

/// Come [`launch_gui`], con argomenti e scegliendo se provarlo da utente normale.
fn launch_gui_as(out: &Path, args: &[&str], secs: u32, extra_env: &[(&str, &str)], as_user: bool, ctx: &Ctx) -> GuiLaunch {
    let secs = crate::cpulimit::patience(secs);
    if crate::detect::which("xvfb-run").is_some() {
        // Ogni prova ha la sua cartella personale e il suo schermo: possono andare insieme.
        static TURN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let turn = TURN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let home = std::env::temp_dir().join(format!("compila-installa-xvfb-{}-{turn}", std::process::id()));
        let _ = std::fs::create_dir_all(&home);
        let pipewire = extra_env.iter().any(|(k, _)| *k == crate::jack::WITH_PIPEWIRE);
        // Queste cartelle su un desktop ci sono sempre: diversi programmi vi creano la loro senza
        // creare quelle sopra (openMotor) o avvisano se mancano (vokoscreenNG con Pictures).
        for d in [".local/share", ".config", ".cache", "Desktop", "Documents", "Downloads", "Music", "Pictures", "Videos"] {
            let _ = std::fs::create_dir_all(home.join(d));
        }
        // Come su un desktop: cartella personale privata e una scheda audio (finta). Senza audio
        // diversi giochi e programmi musicali si chiudono, e non è colpa dell'AppImage.
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700));
            if !pipewire {
                let _ = std::fs::write(home.join(".asoundrc"), "pcm.!default { type null }\n");
            } else {
                crate::jack::fake_speakers(&home.join(".config"));
            }
        }
        let display = (99 + 40 * (turn % 2)).to_string();
        // Con una sessione D-Bus, come sul desktop: molti programmi (KDE a istanza unica,
        // portali) senza si chiudono subito, e la prova li scarterebbe per niente.
        let dbus = crate::detect::which("dbus-run-session").is_some();
        let out = &std::path::absolute(out).unwrap_or_else(|_| out.to_path_buf());
        let plain = if as_user { for_plain_user(out, &home, extra_env) } else { None };
        // Da utente normale va tutta la sessione, non solo il programma: schermo, D-Bus e diario
        // delle librerie devono essere suoi.
        let mut words: Vec<&str> = Vec::new();
        if plain.is_some() {
            words.extend(["setpriv", "--reuid=65534", "--regid=65534", "--clear-groups"]);
        }
        if dbus {
            words.extend(["dbus-run-session", "--"]);
        }
        if pipewire {
            words.extend(["sh", "-c", crate::jack::SESSION, "sh"]);
        }
        words.push("xvfb-run");
        let mut cmd = std::process::Command::new(words[0]);
        cmd.args(&words[1..]);
        // Verso la fine della prova l'app guarda quali finestre ci sono (vedi windows.rs).
        let seen = home.join("finestre");
        let look = format!("( sleep {}; \"$0\" {} \"$1\" ) >/dev/null 2>&1 & shift; exec \"$@\"", secs.saturating_sub(3).max(1), crate::windows::FLAG);
        let me = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
        cmd.args(["-a", "-n", &display, "-s", "-screen 0 1280x800x24"]);
        if crate::container::inside() && !me.is_empty() {
            cmd.args(["sh", "-c", &look, &me, &seen.display().to_string()]);
        }
        cmd.args([
                "timeout",
                "-k",
                "3",
                &secs.to_string(),
                "env",
            ])
            // Solo al programma: xvfb-run e compagni non c'entrano.
            .args(extra_env.iter().map(|(k, v)| format!("{k}={v}")))
            .arg(plain.as_deref().unwrap_or(out))
            .args(args)
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_DATA_HOME", home.join(".local/share"))
            .env("XDG_CACHE_HOME", home.join(".cache"))
            .env("XDG_RUNTIME_DIR", &home)
            // Lo schermo virtuale non ha il servizio di accessibilità: chi tratta gli avvisi come
            // errori (java-gnome) si chiuderebbe solo qui.
            .env("NO_AT_BRIDGE", "1")
            // Messaggi in inglese, ma con le lettere accentate: con «C» i programmi che convertono
            // testi (gtkmm, Python) si chiudono, e su un PC vero non succede.
            .env("LC_ALL", "C.UTF-8")
            .env("APPIMAGE_EXTRACT_AND_RUN", "1")
            // Nel contenitore si è root, e Chromium (Qt WebEngine) da root non parte con il suo
            // recinto. Vale solo per la prova: l'AppImage lo usa.
            .envs(crate::container::inside().then_some(("QTWEBENGINE_DISABLE_SANDBOX", "1")))
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .stdin(std::process::Stdio::null());
        let res = crate::runtime::output_within(cmd, secs + 30);
        let windows = crate::windows::parse(&std::fs::read_to_string(&seen).unwrap_or_default());
        let _ = std::fs::remove_dir_all(&home);
        if let Some(p) = &plain {
            let _ = std::fs::remove_file(p);
        }
        if let Ok(o) = res {
            let text = format!(
                "{}\n{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            );
            if !as_user
                && !o.status.success()
                && crate::container::inside()
                && refuses_root(&text)
                && crate::detect::which("setpriv").is_some()
            {
                REFUSES_ROOT.store(true, std::sync::atomic::Ordering::SeqCst);
                ctx.line("  Il programma non si fa avviare da root: lo provo da utente normale.");
                return launch_gui_as(out, args, secs, extra_env, true, ctx);
            }
            let closed = !matches!(o.status.code(), Some(0 | 124 | 137));
            if !pipewire
                && (crate::jack::bridge_unused(&text) || closed && (crate::jack::wants_audio(&text) || said_nothing(&text)))
                && crate::jack::service_ready(ctx)
            {
                ctx.line("  Qui manca l'audio: lo riprovo con PipeWire acceso, come sul PC.");
                let env: Vec<(&str, &str)> = extra_env.iter().copied().chain([(crate::jack::WITH_PIPEWIRE, "1")]).collect();
                return launch_gui_as(out, args, secs, &env, as_user, ctx);
            }
            log_launch_output(&text, ctx);
            if !HAS_SERVICE.load(std::sync::atomic::Ordering::SeqCst)
                && let Some(l) = crate::windows::describe(&windows)
            {
                ctx.line(l);
                if crate::jack::midi_absent() {
                    ctx.line("  ℹ Il programma usa anche il MIDI, che nel contenitore non c'è: la finestra può dipendere da questo. Sul PC di solito c'è.");
                }
            }
            let mut missing = crate::runtime::parse_launch(&text);
            let partial = crate::scripts::incomplete_modules(&text, &mut missing);
            // Plugin o moduli caricati a runtime (dlopen) che non si trovano.
            for l in text
                .lines()
                // I moduli di ALSA sono scelte della configurazione audio, non del programma.
                .filter(|l| l.contains("cannot open shared object") && !l.starts_with("ALSA lib"))
            {
                for so in sonames_in(l) {
                    let m = crate::runtime::LaunchMissing::Lib(so);
                    if !missing.contains(&m) {
                        missing.push(m);
                    }
                }
            }
            let svg_missing = text
                .lines()
                .any(|l| l.contains("Unsupported image format") && l.contains(".svg"));
            let code = o.status.code().unwrap_or(-1);
            // 124/137: era ancora aperta dopo 15 secondi = partita.
            // Senza sessione D-Bus (qui manca, sul desktop c'è sempre) non è un difetto
            // dell'AppImage: non la si scarta.
            let no_bus = !dbus && is_dbus_session_error(&text);
            // Il programma resta aperto ma senza finestra: la sua interfaccia QML non si carica.
            let no_window = text.contains("QQmlApplicationEngine failed to load component");
            let crashed = no_window || !matches!(code, 0 | 124 | 137) && !no_bus;
            // La finestra che non si carica è la causa: gli avvisi scritti prima (plugin assenti) no.
            let error = no_window
                .then(|| {
                    let why = text.lines().skip_while(|l| !l.contains("QQmlApplicationEngine failed to load component")).nth(1)?.trim();
                    Some(format!("la finestra non si carica: {}", why.chars().take(200).collect::<String>()))
                })
                .flatten();
            let error = error.or_else(|| text
                .lines()
                .map(str::trim)
                .filter(|l| !is_dbus_session_error(l) && !l.starts_with("ALSA lib"))
                .find(|l| {
                    l.contains("not found")
                        || l.contains("error while loading")
                        || l.contains("cannot open shared object")
                        || l.contains("Segmentation fault")
                        || l.contains("Aborted")
                })
                .map(|l| l.chars().take(200).collect())
                .or_else(|| no_window.then(|| "la finestra non si carica (errore nei file QML)".to_string()))
                .or_else(|| {
                    crashed.then(|| match crate::runtime::panic_message(&text) {
                        Some(p) => format!("si è chiusa per un errore del programma: {p}"),
                        None => format!("si è chiusa con il codice {code}"),
                    })
                }));
            let ok_modules = partial.is_empty() || !crashed;
            if !ok_modules {
                explain_old_modules(&partial, ctx);
            }
            // «You have a CLI-only version»: esce senza errori, ma la parte grafica non c'è.
            let no_gui = (!matches!(code, 124 | 137) && windows.is_empty()).then(|| built_without_gui(&text)).flatten();
            if let Some(l) = &no_gui {
                remember_suggestion(&text);
                ctx.line(format!("  Il programma è stato compilato senza la sua finestra: {l}"));
            }
            let crashed = crashed || no_gui.is_some();
            let error = no_gui.map(|l| format!("manca la parte grafica ({l})")).or(error);
            let no_jack = crashed && crate::jack::server_missing(&text) || crate::jack::error_dialog(&windows);
            let silent = code == 0 && !crashed && windows.is_empty();
            let absent = if crashed && ok_modules && missing.is_empty() { absent_here(&text) } else { None };
            return GuiLaunch {
                no_jack,
                asks: crate::distro_data::named_in(&text),
                no_services: crate::joblog::last_python_error(&text).and_then(|e| services_error(&text, &e)),
                python_error: crate::joblog::last_python_error(&text),
                mismatched: mismatched_libraries(&text),
                running: matches!(code, 124 | 137) && !no_window,
                silent,
                ok: missing.is_empty() && (!crashed || absent.is_some()) && !svg_missing,
                absent,
                svg_missing,
                with_display: true,
                missing,
                error,
            };
        }
    }
    let l = crate::runtime::try_launch(out, args, &[]);
    GuiLaunch {
        no_jack: false,
        asks: None,
        no_services: None,
        python_error: None,
        mismatched: Vec::new(),
        running: false,
        silent: false,
        absent: None,
        ok: l.ok,
        svg_missing: false,
        with_display: false,
        missing: l.missing,
        error: l.error,
    }
}

/// Librerie usate da un programma (percorsi risolti da ldd).
fn ldd_paths(exe: &Path) -> Vec<PathBuf> {
    let out = std::process::Command::new("ldd").arg(exe).output();
    let Ok(o) = out else { return vec![] };
    String::from_utf8_lossy(&o.stdout)
        .lines()
        .filter_map(|l| l.split("=> ").nth(1))
        .filter_map(|r| r.split_whitespace().next())
        .filter(|p| p.starts_with('/'))
        .map(PathBuf::from)
        .collect()
}

/// Pacchetti (dpkg) che contengono questi file.
fn dpkg_owners(files: &[PathBuf]) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for (_, p) in dpkg_owned(files) {
        if !v.contains(&p) {
            v.push(p);
        }
    }
    v
}

/// (file, pacchetto della distro che lo contiene).
pub(crate) fn dpkg_owned(files: &[PathBuf]) -> Vec<(PathBuf, String)> {
    if files.is_empty() || crate::detect::which("dpkg-query").is_none() {
        return vec![];
    }
    // ldd scrive /lib/…, che oggi è un collegamento a /usr/lib: dpkg conosce il file con uno solo
    // dei due nomi, secondo la release.
    let both = |f: &PathBuf| {
        let other = match f.strip_prefix("/usr/lib") {
            Ok(r) => Some(Path::new("/lib").join(r)),
            Err(_) if f.starts_with("/lib") => Some(Path::new("/usr").join(f.strip_prefix("/").unwrap_or(f))),
            Err(_) => None,
        };
        std::iter::once(f.clone()).chain(other)
    };
    // A gruppi, come in [`md5sums`]; pochi, perché ogni volta dpkg rilegge il suo archivio.
    files
        .chunks(2000)
        .filter_map(|c| std::process::Command::new("dpkg-query").env("LC_ALL", "C").arg("-S").args(c.iter().flat_map(both)).output().ok())
        .flat_map(|o| parse_owned(&String::from_utf8_lossy(&o.stdout)))
        .collect()
}

/// Righe di «dpkg-query -S»: «pacchetto:amd64, altro: /percorso».
fn parse_owned(text: &str) -> Vec<(PathBuf, String)> {
    let mut v = Vec::new();
    for (pkgs, path) in text.lines().filter(|l| !l.starts_with("diversion by ")).filter_map(|l| l.split_once(": ")) {
        for p in pkgs.split(", ") {
            let p = p.split(':').next().unwrap_or(p).trim();
            if !p.is_empty() {
                v.push((PathBuf::from(path), p.to_string()));
            }
        }
    }
    v
}

/// Installa i pacchetti che le librerie del programma consigliano e che servono mentre gira: quelli
/// dello stesso sorgente (kio6 per libkf6kiocore6, il correttore ortografico per Sonnet) e quelli
/// di Qt e GTK (Wayland, SVG, sintesi vocale, scrittura con IBus), più i caratteri (Ghostscript per i
/// documenti cinesi e giapponesi). Solo il primo passo, senza i consigliati dei consigliati.
fn install_library_plugins(appdir: &Path, ctx: &Ctx) -> Option<bool> {
    let pm = crate::pkgmgr::current();
    if !crate::container::inside() || pm != crate::pkgmgr::Pm::Apt {
        return None;
    }
    // Anche le librerie dei plugin del programma, non solo quelle del suo eseguibile (Okular apre
    // la sintesi vocale da un plugin).
    let mut owners = dpkg_owners(&crate::glibdata::linked_libraries(appdir, &[], &std::env::var("LD_LIBRARY_PATH").unwrap_or_default()));
    if owners.is_empty() {
        return None;
    }
    // Con quelli che non esistono dpkg-query dà errore ma scrive comunque gli altri.
    let query = |format: &str, pkgs: &[String]| {
        let o = std::process::Command::new("dpkg-query").args(["-W", "-f", format]).args(pkgs).env("LC_ALL", "C").output();
        o.map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default()
    };
    // I dati di una libreria stanno spesso in un pacchetto a parte (libgs10-common).
    let depends = query("${Depends}, ", &owners);
    let data = depends.split(',').filter_map(|d| d.split_whitespace().next()).filter(|d| d.ends_with("-common") || d.ends_with("-data"));
    owners.extend(data.map(String::from));
    // Di Qt e GTK contano anche i pacchetti fratelli già installati: il plugin della sintesi vocale
    // lo consiglia il modulo QML, non la libreria. Degli altri no: systemd ne ha di ogni genere.
    let toolkit = |s: &str| s.starts_with("qt") || s.starts_with("gtk");
    let all = query("${Package}\t${source:Package}\t${Recommends}\n", &[]);
    let field = |l: &str, n: usize| l.split('\t').nth(n).unwrap_or("").to_string();
    let owner = |l: &str| owners.contains(&field(l, 0));
    let sources: std::collections::BTreeSet<String> =
        all.lines().filter(|l| owner(l)).map(|l| field(l, 1)).filter(|s| toolkit(s)).collect();
    let table: Vec<&str> = all
        .lines()
        .filter(|l| owner(l) || (sources.contains(&field(l, 1)) && !field(l, 0).contains("-dev")))
        .collect();
    let wanted: Vec<(String, String)> = recommended_by(&table.join("\n"));
    let names: Vec<String> = wanted.iter().map(|(_, p)| p.clone()).collect();
    let names = pm.missing(&pm.available(&names));
    if names.is_empty() {
        return None;
    }
    // Il sorgente si legge dall'elenco dei pacchetti: non sono ancora installati.
    let mut show = vec!["show", "--no-all-versions"];
    show.extend(names.iter().map(String::as_str));
    let sources = package_sources(&crate::runner::capture("apt-cache", &show).unwrap_or_default());
    let pkgs: Vec<String> = names
        .into_iter()
        .filter(|n| wanted.iter().any(|(s, p)| p == n && (toolkit(s) || n.starts_with("fonts-") || sources.get(n) == Some(s))))
        .collect();
    if pkgs.is_empty() {
        return None;
    }
    ctx.line(format!("  Plugin consigliati dalle librerie del programma: {}", pkgs.join(" ")));
    Some(run_steps(&[Step::root("Installazione dei plugin delle librerie", pm.install_only_cmd(&pkgs), None)], ctx))
}

/// (sorgente della libreria, pacchetto consigliato) da righe «pacchetto, sorgente, Recommends».
/// Di ogni alternativa si prende la prima. Restano fuori documentazione, traduzioni dei
/// messaggi delle librerie, file di sviluppo e driver grafici, che l'AppImage usa dal PC.
fn recommended_by(table: &str) -> Vec<(String, String)> {
    let useless = |p: &str| ["-doc", "-dev", "-dbg", "-dbgsym", "-driver-all", "-locales"].iter().any(|x| p.ends_with(x));
    let mut v: Vec<(String, String)> = Vec::new();
    for l in table.lines() {
        let f: Vec<&str> = l.split('\t').collect();
        let [_, source, recommends] = f[..] else { continue };
        for r in recommends.split(',') {
            let name = r.split(['|', '(', ':', ' ']).find(|x| !x.is_empty()).unwrap_or("");
            let item = (source.to_string(), name.to_string());
            if !name.is_empty() && !useless(name) && !v.contains(&item) {
                v.push(item);
            }
        }
    }
    v
}

/// Pacchetto → sorgente, dall'uscita di «apt-cache show».
fn package_sources(text: &str) -> std::collections::BTreeMap<String, String> {
    let mut v = std::collections::BTreeMap::new();
    let mut last = String::new();
    for l in text.lines() {
        if let Some(p) = l.strip_prefix("Package: ") {
            last = p.trim().to_string();
            v.insert(last.clone(), last.clone());
        } else if let Some(s) = l.strip_prefix("Source: ") {
            v.insert(last.clone(), s.split_whitespace().next().unwrap_or("").to_string());
        }
    }
    v
}

/// Plugin di Qt Designer: servono solo ai programmi che aprono i moduli .ui mentre girano
/// (QUiLoader, QFormBuilder) o che sono fatti con le librerie di Designer.
fn uses_designer(appdir: &Path, exe: &Path) -> bool {
    let named = |n: &str| n.contains("Designer") || n.contains("UiTools");
    if ldd_paths(exe).iter().any(|p| p.file_name().is_some_and(|n| named(&n.to_string_lossy()))) {
        return true;
    }
    let mut stack = vec![appdir.join("usr")];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let Ok(t) = e.file_type() else { continue };
            if t.is_dir() {
                if e.file_name() != "designer" {
                    stack.push(e.path());
                }
            } else if t.is_file()
                && (is_elf(&e.path()) || e.path().extension().is_some_and(|x| x == "py"))
                && std::fs::read(e.path()).is_ok_and(|b| {
                    [&b"QUiLoader"[..], b"QFormBuilder", b"QtDesigner", b"Qt6Designer.", b"Qt5Designer."]
                        .iter()
                        .any(|w| crate::glibdata::contains(&b, w))
                })
            {
                return true;
            }
        }
    }
    false
}

/// Plugin Qt installati dai pacchetti fratelli delle librerie del programma (stesso pacchetto
/// sorgente, per esempio kio6 accanto a libkf6kiocore6): le librerie li caricano a runtime
/// e linuxdeploy non li vede. Esclusa Qt stessa, di cui si occupa il plugin Qt di linuxdeploy,
/// i plugin che qui non troverebbero le loro librerie e quelli di Qt Designer, se il programma non
/// lo usa (`designer`). Ritorna le cartelle copiate.
fn copy_companion_plugins(appdir: &Path, exe: &Path, designer: bool, ctx: &Ctx) -> Vec<PathBuf> {
    let owners = dpkg_owners(&ldd_paths(exe));
    if owners.is_empty() {
        return vec![];
    }
    let table = std::process::Command::new("dpkg-query")
        .args(["-W", "-f", "${db:Status-Abbrev}\t${Package}\t${source:Package}\n"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    let rows: Vec<(String, String)> = table
        .lines()
        .filter(|l| l.starts_with("ii"))
        .filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            (f.len() == 3).then(|| (f[1].to_string(), f[2].to_string()))
        })
        .collect();
    let sources: Vec<&String> = rows
        .iter()
        .filter(|(p, s)| owners.contains(p) && !s.starts_with("qt"))
        .map(|(_, s)| s)
        .collect();
    let siblings: Vec<&String> =
        rows.iter().filter(|(_, s)| sources.contains(&s)).map(|(p, _)| p).collect();
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut copied = 0;
    for pkg in siblings {
        let files = std::process::Command::new("dpkg-query")
            .args(["-L", pkg])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
            .unwrap_or_default();
        for f in files.lines() {
            let src = Path::new(f);
            // Plugin di Qt (usr/plugins) e programmi ausiliari in libexec (es. «kioworker» di
            // KIO, che le librerie cercano anche in $APPDIR/usr/libexec).
            let dest = if let Some(rel) =
                f.split_once("/qt6/plugins/").or_else(|| f.split_once("/qt5/plugins/")).map(|(_, r)| r)
            {
                if !f.ends_with(".so") || !src.is_file() || (rel.starts_with("designer/") && !designer) {
                    continue;
                }
                appdir.join("usr/plugins").join(rel)
            } else if let Some((_, rel)) = f.split_once("/libexec/") {
                // I compilatori sono «fratelli» di libgfortran e libstdc++: centinaia di MB che
                // nessuna libreria avvia.
                if rel.starts_with("gcc/") {
                    continue;
                }
                use std::os::unix::fs::PermissionsExt;
                let exec = std::fs::metadata(src).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
                if !exec || !is_elf(src) {
                    continue;
                }
                appdir.join("usr/libexec").join(rel)
            } else {
                continue;
            };
            if dest.exists() {
                continue;
            }
            // Un plugin con librerie che qui mancano farebbe fallire linuxdeploy.
            let broken = std::process::Command::new("ldd")
                .arg(src)
                .output()
                .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("not found"));
            if broken {
                continue;
            }
            if let Some(parent) = dest.parent()
                && std::fs::create_dir_all(parent).is_ok()
                && std::fs::copy(src, &dest).is_ok()
            {
                copied += 1;
                if !dirs.contains(&parent.to_path_buf()) {
                    dirs.push(parent.to_path_buf());
                }
            }
        }
    }
    if copied > 0 {
        ctx.line(format!(
            "  Plugin delle librerie usate dal programma (caricati a runtime): {copied}"
        ));
    }
    dirs
}

/// Programmi KDE (KIconThemes): le icone Breeze in un solo file (.rcc), che KIconThemes cerca
/// in /usr/share/icons/breeze. Senza, fuori da Plasma molti pulsanti restano senza icona.
/// Se il file non c'è si installa il pacchetto che lo contiene (nel contenitore).
fn copy_kde_icons(appdir: &Path, exe: &Path, ctx: &Ctx) {
    let uses = ldd_paths(exe).iter().any(|p| {
        p.file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with("libKF6IconThemes") || n.to_string_lossy().starts_with("libKF5IconThemes"))
    });
    if !uses {
        return;
    }
    let rccs = [
        "/usr/share/icons/breeze/breeze-icons.rcc",
        "/usr/share/icons/breeze-dark/breeze-icons-dark.rcc",
    ];
    if !Path::new(rccs[0]).is_file() && crate::container::inside() {
        for pkg in ["kf6-breeze-icon-theme-rcc", "breeze-icon-theme-rcc"] {
            let ok = std::process::Command::new("apt-get")
                .args(["install", "-y", "-q", "--no-install-recommends", pkg])
                .env("DEBIAN_FRONTEND", "noninteractive")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            if ok {
                break;
            }
        }
    }
    let mut n = 0;
    for r in rccs {
        let src = Path::new(r);
        if !src.is_file() {
            continue;
        }
        let dest = appdir.join(SYSTEM_MIRROR).join(r.trim_start_matches('/'));
        if dest.parent().is_some_and(|p| std::fs::create_dir_all(p).is_ok())
            && std::fs::copy(src, &dest).is_ok()
        {
            n += 1;
        }
    }
    if n > 0 {
        ctx.line("  Icone Breeze incluse (programma KDE): i pulsanti hanno le icone anche fuori da Plasma.");
    } else {
        ctx.line("  ⚠ Programma KDE senza le icone Breeze (pacchetto breeze-icon-theme-rcc non trovato): alcuni pulsanti potrebbero restare senza icona.");
    }
}

fn exe_name_of(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// I programmi dell'AppImage si trovano per nome, come dopo un'installazione: molti sono
/// divisi in più comandi, o partono da uno script che chiama quello vero («programma-gtk»).
const PATH_HOOK: &str = "# crogiolo: programmi dell'AppImage nel PATH\n\
if ls \"$APPDIR\"/usr/lib/libasan.so.* >/dev/null 2>&1; then\n\
    # Compilato con il controllo della memoria degli sviluppatori: accetta le librerie caricate\n\
    # prima e non considera errore la memoria non liberata alla chiusura.\n\
    export ASAN_OPTIONS=\"verify_asan_link_order=0:detect_leaks=0${ASAN_OPTIONS:+:$ASAN_OPTIONS}\"\n\
fi\n\
export CI_PATH_SISTEMA=\"${CI_PATH_SISTEMA:-$PATH}\"\n\
case \":$PATH:\" in\n\
    *\":$APPDIR/usr/bin:\"*) ;;\n\
    *) export PATH=\"$APPDIR/usr/bin:$PATH\" ;;\n\
esac\n\
true\n";

/// pkexec «finto» dell'AppImage, primo nel PATH. Un programma che si rilancia come
/// amministratore («pkexec nome-programma») non si troverebbe: il nome non è installato nel
/// sistema e root non può entrare nell'AppImage montata dall'utente. Qui si rilancia l'AppImage
/// stessa con il vero pkexec (chiede la password, come sempre), che poi avvia quel programma.
/// Un programma del progetto vince anche se sul PC ne è installata un'altra versione: quella
/// può non conoscere le opzioni che questo le passa. Vale anche dietro «pkexec env A=B prog».
/// Per tutto il resto si passa al vero pkexec senza cambiare nulla.
const PKEXEC_SHIM: &str = r#"#!/bin/sh
# crogiolo: pkexec dentro l'AppImage
real="${CI_PKEXEC_VERO:-/usr/bin/pkexec}"
# Da qui in poi «/usr/bin/pkexec» è quello vero (vedi percorsi.c).
CI_PKEXEC_DIRETTO=1; export CI_PKEXEC_DIRETTO
# Le opzioni di pkexec stesso («--disable-internal-agent») restano davanti al comando.
opts=""
while :; do
    case "${1:-}" in
        --disable-internal-agent|--keep-cwd) opts="$opts $1"; shift ;;
        --user=root) shift ;;
        --user|-u) [ "${2:-}" = root ] || exec "$real" $opts "$@"; shift 2 ;;
        *) break ;;
    esac
done
prog="${1:-}"
case "$prog" in
    ''|-*) exec "$real" $opts "$@" ;;
esac
# «pkexec env NOME=valore … programma»: il programma è dopo le variabili.
if [ "${prog##*/}" = env ]; then
    first=1
    for a in "$@"; do
        [ "$first" = 1 ] && { first=0; continue; }
        case "$a" in
            -*) break ;;
            ?*=*) ;;
            *) prog="$a"; break ;;
        esac
    done
fi
name="${prog##*/}"
inside=0
if [ -x "$APPDIR/usr/bin/$name" ]; then
    case "$prog" in
        "$APPDIR"/*) inside=1 ;;
        # «pkexec /usr/sbin/programma»: sul PC quel file non c'è, è quello dell'AppImage.
        */*) [ ! -e "$prog" ] && inside=1 ;;
        *) PATH="$CI_PATH_SISTEMA" command -v "$name" >/dev/null 2>&1 || inside=1 ;;
    esac
    # Installato dal progetto: si usa questo anche se il PC ne ha un'altra versione.
    case "$prog" in
        /usr/*|/bin/*|/sbin/*|/opt/*|[!/]*)
            grep -qxF -e "$name" "$APPDIR/usr/lib/compila-installa-pkexec/programmi" 2>/dev/null && inside=1 ;;
    esac
fi
# Già amministratore, e senza pkexec sul sistema: non serve chiedere niente.
if [ ! -x "$real" ] && [ "$(id -u)" = 0 ]; then
    [ "$inside" = 1 ] && [ "$prog" = "$1" ] && { shift; exec "$APPDIR/usr/bin/$name" "$@"; }
    exec "$@"
fi
if [ "$inside" = 1 ] && [ -n "${APPIMAGE:-}" ]; then
    # Gli argomenti girano una volta: restano le variabili, l'AppImage al posto del programma e il resto.
    todo=vars
    [ "$prog" = "$1" ] || shift
    for a in "$@"; do
        shift
        case "$todo,$a" in
            vars,?*=*) set -- "$@" "$a" ;;
            vars,*) todo=args; set -- "$@" CI_ESEGUI="$name" "$APPIMAGE" ;;
            *) set -- "$@" "$a" ;;
        esac
    done
    # Root non usa la sessione Wayland dell'utente: le finestre passano da X11 (XWayland).
    # Dove manca FUSE anche il rilancio deve estrarre l'AppImage invece di montarla: in una cartella
    # solo di root, mai in quella già estratta dall'utente, che altri potrebbero aver modificato.
    if [ -n "${APPIMAGE_EXTRACT_AND_RUN:-}" ]; then
        exec "$real" $opts sh -c 'umask 077; TMPDIR="$(mktemp -d /var/tmp/compila-installa.XXXXXX)" || exit 1; export TMPDIR
            env APPIMAGE_EXTRACT_AND_RUN=1 "$@"; c=$?; rm -rf "$TMPDIR"; exit $c' sh \
            DISPLAY="${DISPLAY:-:0}" XAUTHORITY="${XAUTHORITY:-$HOME/.Xauthority}" QT_QPA_PLATFORM=xcb GDK_BACKEND=x11 "$@"
    fi
    exec "$real" $opts env DISPLAY="${DISPLAY:-:0}" XAUTHORITY="${XAUTHORITY:-$HOME/.Xauthority}" \
        QT_QPA_PLATFORM=xcb GDK_BACKEND=x11 "$@"
fi
exec "$real" $opts "$@"
"#;

/// Programmi installati dal progetto che si avviano per nome (bin, sbin, games).
fn project_programs(root: &Path) -> Vec<String> {
    let mut v: Vec<String> = list_files(root)
        .iter()
        .filter(|f| f.parent().and_then(Path::file_name).is_some_and(|d| d == "bin" || d == "sbin" || d == "games"))
        .filter_map(|f| f.file_name().map(|n| n.to_string_lossy().to_string()))
        .collect();
    v.sort();
    v.dedup();
    v
}

/// Il programma si rilancia come amministratore con pkexec? (Il nome nei programmi o una
/// regola polkit installata.) Se sì, mette il pkexec dell'AppImage e il suo script di avvio.
fn add_pkexec_shim(root: &Path, appdir: &Path, exe: &str, ctx: &Ctx) -> bool {
    let bin = appdir.join("usr/bin");
    let uses = std::fs::read_dir(&bin)
        .map(|r| {
            r.flatten().any(|e| {
                std::fs::read(e.path()).is_ok_and(|b| crate::glibdata::contains(&b, b"pkexec"))
            })
        })
        .unwrap_or(false)
        || std::fs::read_dir(appdir.join("usr/share/polkit-1/actions"))
            .is_ok_and(|mut r| r.next().is_some());
    if !uses {
        return false;
    }
    let dir = appdir.join("usr/lib/compila-installa-pkexec");
    let shim = dir.join("pkexec");
    use std::os::unix::fs::PermissionsExt;
    let ok = std::fs::create_dir_all(&dir).is_ok()
        && std::fs::write(&shim, PKEXEC_SHIM).is_ok()
        && std::fs::write(dir.join("programmi"), project_programs(root).join("\n") + "\n").is_ok()
        && std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).is_ok()
        && write_hook(
            &appdir.join("apprun-hooks/compila-installa-pkexec.sh"),
            "# crogiolo: pkexec dell'AppImage primo nel PATH\n\
             export CI_PATH_SISTEMA=\"${CI_PATH_SISTEMA:-$PATH}\"\n\
             export PATH=\"$APPDIR/usr/lib/compila-installa-pkexec:$PATH\"\ntrue\n",
        )
        .is_ok();
    if ok {
        ctx.line(format!(
            "  {exe} chiede i permessi di amministratore (pkexec): l'AppImage si rilancia da sola come amministratore, dopo la password."
        ));
    }
    ok
}

/// Messaggio di un programma che non trova la sessione D-Bus (ambiente di prova, non AppImage).
fn is_dbus_session_error(text: &str) -> bool {
    text.contains("DBus session bus not found")
        || text.contains("Could not connect to D-Bus")
        || text.contains("Cannot autolaunch D-Bus")
        || text.contains("Failed to connect to the session bus")
}

/// Plugin di piattaforma Wayland di Qt nella cartella dei plugin: «libqwayland.so» da Qt 6.10,
/// prima «libqwayland-generic.so» e «libqwayland-egl.so».
fn qt_wayland_platforms(plugins: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(plugins.join("platforms"))
        .map(|r| {
            r.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.starts_with("libqwayland") && n.ends_with(".so"))
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

/// Variabili per linuxdeploy-plugin-qt, se il programma usa Qt e il plugin c'è.
fn qt_plugin_env(dir: &Path, appdir: &Path, svg: bool) -> Option<Vec<(String, String)>> {
    let qt = crate::runtime::qt_major(appdir)?;
    let plugin = crate::detect::which("linuxdeploy-plugin-qt")
        .or_else(|| crate::detect::which("linuxdeploy-plugin-qt-x86_64.AppImage"))
        .or_else(|| {
            let p = cached_qt_plugin();
            p.is_file().then_some(p)
        })?;
    let candidates: [&str; 3] = if qt == 6 {
        ["qmake6", "/usr/lib/qt6/bin/qmake", "qmake"]
    } else {
        ["qmake", "/usr/lib/qt5/bin/qmake", "qmake-qt5"]
    };
    // «qmake» senza numero può essere dell'altra Qt: con quello il plugin copierebbe Qt sbagliata.
    let right = |q: &Path| {
        let o = std::process::Command::new(q).args(["-query", "QT_VERSION"]).output();
        o.is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim().starts_with(&format!("{qt}.")))
    };
    let qmake = candidates
        .iter()
        .filter_map(|q| {
            if q.starts_with('/') {
                Path::new(q).is_file().then(|| PathBuf::from(q))
            } else {
                crate::detect::which(q)
            }
        })
        .find(|q| right(q))?;
    let mut env = vec![
        ("QMAKE".to_string(), qmake.display().to_string()),
        ("QML_SOURCES_PATHS".to_string(), dir.display().to_string()),
        // linuxdeploy cerca il plugin nella sua cartella o nel PATH.
        (
            "PATH".to_string(),
            format!(
                "{}:{}",
                plugin.parent().unwrap_or(Path::new("/")).display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        ),
    ];
    // Immagini e icone SVG (QML Image, icone): il plugin Qt le include solo se il programma
    // è collegato a Qt Svg, ma QML le carica a runtime.
    if svg || crate::runtime::uses_svg(dir, appdir) {
        env.push(("EXTRA_QT_MODULES".into(), "svg".into()));
    }
    // Wayland nativo, se il plugin di Qt è installato.
    if let Some(sys) = system_qt_plugins(qt) {
        let wl = qt_wayland_platforms(&sys);
        if !wl.is_empty() {
            env.push(("EXTRA_PLATFORM_PLUGINS".into(), wl.join(";")));
        }
    }
    Some(env)
}

/// Sotto-plugin Wayland di Qt da mettere accanto al plugin di piattaforma.
const QT_WAYLAND_SUBDIRS: &[&str] = &[
    "wayland-shell-integration",
    "wayland-graphics-integration-client",
    "wayland-decoration-client",
    "wayland-inputdevice-integration",
];

/// Cartella dei plugin di Qt della distro (Debian/Ubuntu e altre).
fn system_qt_plugins(qt: u8) -> Option<PathBuf> {
    qt_plugin_dirs(qt).into_iter().find(|d| !qt_wayland_platforms(d).is_empty())
}

/// Cartelle possibili dei plugin di Qt nella distro.
fn qt_plugin_dirs(qt: u8) -> Vec<PathBuf> {
    [
        format!("/usr/lib/x86_64-linux-gnu/qt{qt}/plugins"),
        format!("/usr/lib64/qt{qt}/plugins"),
        format!("/usr/lib/qt{qt}/plugins"),
        if qt == 6 { "/usr/lib/qt6/plugins".into() } else { "/usr/lib/qt/plugins".into() },
    ]
    .into_iter()
    .map(PathBuf::from)
    .collect()
}

/// Copia in usr/plugins i sotto-plugin Wayland di Qt (se la distro ha il plugin Wayland).
/// Ritorna le cartelle copiate, per includerne le dipendenze.
fn copy_qt_wayland_plugins(appdir: &Path, qt: u8) -> Vec<PathBuf> {
    let Some(sys) = system_qt_plugins(qt) else { return vec![] };
    let mut out = Vec::new();
    for sub in QT_WAYLAND_SUBDIRS {
        let src = sys.join(sub);
        let Ok(rd) = std::fs::read_dir(&src) else { continue };
        let dest = appdir.join("usr/plugins").join(sub);
        if std::fs::create_dir_all(&dest).is_err() {
            continue;
        }
        for e in rd.flatten() {
            if e.path().is_file() {
                let _ = std::fs::copy(e.path(), dest.join(e.file_name()));
            }
        }
        out.push(dest);
    }
    out
}

/// L'AppImage ha il plugin Wayland di Qt ma non i sotto-plugin che gli servono?
fn qt_wayland_incomplete(root: &Path) -> bool {
    let platforms = root.join("usr/plugins/platforms");
    let has_wayland = std::fs::read_dir(&platforms)
        .map(|r| r.flatten().any(|e| e.file_name().to_string_lossy().starts_with("libqwayland")))
        .unwrap_or(false);
    has_wayland && !root.join("usr/plugins/wayland-shell-integration").is_dir()
}

/// «Icon=/usr/share/pixmaps/programma.svg»: nell'AppImage l'icona si dice con il solo nome. Se il
/// progetto non l'ha installata, si prende dai suoi sorgenti.
fn relative_icon(desktop: &Path, dir: &Path, appdir: &Path) {
    let Ok(text) = std::fs::read_to_string(desktop) else { return };
    let Some(value) = desktop_value(&text, "Icon").filter(|v| v.starts_with('/')) else { return };
    let file = Path::new(&value);
    let (Some(name), Some(stem)) = (file.file_name(), file.file_stem()) else { return };
    let icon = stem.to_string_lossy().to_string();
    if !has_icon(appdir, &icon)
        && let Some(f) = list_files(dir).into_iter().find(|f| f.file_name() == Some(name) && !f.starts_with("_pkg-ci"))
    {
        let to = appdir.join("usr/share/pixmaps");
        let _ = std::fs::create_dir_all(&to);
        let _ = std::fs::copy(dir.join(f), to.join(name));
    }
    let _ = std::fs::write(desktop, text.replace(&format!("Icon={value}"), &format!("Icon={icon}")));
}

/// L'AppDir contiene già l'icona `name` (tema hicolor o pixmaps, in qualsiasi formato)?
fn has_icon(appdir: &Path, name: &str) -> bool {
    let exts = ["png", "svg", "svgz", "xpm"];
    let in_dir = |d: &Path| exts.iter().any(|x| d.join(format!("{name}.{x}")).is_file());
    if in_dir(&appdir.join("usr/share/pixmaps")) {
        return true;
    }
    std::fs::read_dir(appdir.join("usr/share/icons/hicolor"))
        .map(|r| r.flatten().any(|e| in_dir(&e.path().join("apps"))))
        .unwrap_or(false)
}

/// Mette `<icon>.png` in cima all'AppDir: dalla PNG più grande del tema hicolor o da
/// pixmaps, altrimenti convertendo l'SVG con rsvg-convert (se c'è). Ritorna la sorgente.
fn ensure_png_icon(appdir: &Path, icon: &str, extra: &Path) -> Option<PathBuf> {
    let dest = appdir.join(format!("{icon}.png"));
    let mut best: Option<(u32, PathBuf)> = None;
    if let Ok(rd) = std::fs::read_dir(appdir.join("usr/share/icons/hicolor")) {
        for e in rd.flatten() {
            let size_dir = e.file_name().to_string_lossy().to_string();
            let size: u32 = size_dir
                .split('x')
                .next()
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            let p = e.path().join("apps").join(format!("{icon}.png"));
            if p.is_file() && best.as_ref().is_none_or(|(b, _)| size > *b) {
                best = Some((size, p));
            }
        }
    }
    let png = best.map(|(_, p)| p).or_else(|| {
        let p = appdir.join(format!("usr/share/pixmaps/{icon}.png"));
        p.is_file().then_some(p)
    });
    if let Some(src) = png {
        return std::fs::copy(&src, &dest).ok().map(|_| src);
    }
    let svg = [
        appdir.join(format!("usr/share/icons/hicolor/scalable/apps/{icon}.svg")),
        appdir.join(format!("usr/share/pixmaps/{icon}.svg")),
        extra.join(format!("{icon}.svg")),
    ]
    .into_iter()
    .find(|p| p.is_file())?;
    let ok = std::process::Command::new("rsvg-convert")
        .args(["-w", "256", "-h", "256", "-o"])
        .arg(&dest)
        .arg(&svg)
        .status()
        .is_ok_and(|s| s.success());
    ok.then_some(svg)
}

enum Launch {
    Ok(String),
    StillRunning,
    MissingLib(String),
    /// Vuole uno schermo: è un programma con finestre, anche se non lo dichiara.
    WantsDisplay,
    /// Errore interno all'avvio (non un'opzione sconosciuta), con quello che manca se si capisce.
    Crashed(Vec<crate::runtime::LaunchMissing>),
    Other(i32),
}

/// Avvia `program --version` per al massimo 20 secondi, senza FUSE.
fn run_version(program: &Path, extra_env: &[(&str, &str)], ctx: &Ctx) -> Launch {
    // Nel contenitore la cartella personale è vuota: quella di un PC ha almeno queste.
    if crate::container::inside()
        && let Some(home) = std::env::var_os("HOME")
    {
        for d in [".config", ".local/share", ".cache"] {
            let _ = std::fs::create_dir_all(Path::new(&home).join(d));
        }
    }
    let mut cmd = std::process::Command::new("timeout");
    let secs = crate::cpulimit::patience(20);
    cmd.args(["-k", "3", &secs.to_string()])
        .arg(std::path::absolute(program).unwrap_or_else(|_| program.to_path_buf()))
        .arg("--version")
        .envs(extra_env.iter().copied())
        .env("APPIMAGE_EXTRACT_AND_RUN", "1")
        .env("LC_ALL", "C")
        .stdin(std::process::Stdio::null());
    let Ok(o) = crate::runtime::output_within(cmd, secs + 10) else {
        return Launch::Other(-1);
    };
    let text = format!("{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    log_launch_output(&text, ctx);
    classify_launch(
        o.status.code().unwrap_or(-1),
        &String::from_utf8_lossy(&o.stdout),
        &String::from_utf8_lossy(&o.stderr),
    )
}

fn classify_launch(code: i32, stdout: &str, stderr: &str) -> Launch {
    let all = format!("{stdout}\n{stderr}");
    if let Some(l) = all.lines().find(|l| {
        l.contains("error while loading shared libraries")
            || l.contains("cannot open shared object")
    }) {
        return Launch::MissingLib(l.trim().to_string());
    }
    match code {
        0 => Launch::Ok(
            all.lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or("nessun messaggio")
                .chars()
                .take(120)
                .collect(),
        ),
        124 | 137 => Launch::StillRunning,
        _ if ["cannot open display", "could not connect to display", "Unable to open display", "unable to open display", "Can't open display", "Cannot open display", "'headless' is currently running", "no display name and no $DISPLAY"]
            .iter()
            .any(|m| all.contains(m)) =>
        {
            Launch::WantsDisplay
        }
        _ if all.contains("Uncaught exception") => Launch::Crashed(vec![]),
        // Un modulo Python o una libreria GObject che manca: non è un'opzione sconosciuta.
        _ if all.contains("Traceback (most recent call last)")
            && all.lines().any(|l| {
                let l = l.trim_start();
                l.starts_with("ModuleNotFoundError: ")
                    || l.starts_with("ImportError: ")
                    || (l.starts_with("ValueError: Namespace ") && l.contains("not available"))
            }) =>
        {
            let mut missing = crate::runtime::parse_launch(&all);
            let partial = crate::scripts::incomplete_modules(&all, &mut missing);
            if let Ok(mut p) = LAST_PARTIAL.lock() {
                *p = partial;
            }
            Launch::Crashed(missing)
        }
        // Un errore di Python non gestito («RuntimeError: could not determine paths»): decide la
        // prova sullo schermo virtuale, senza «--version».
        _ if stderr.rsplit_once("Traceback (most recent call last)")
            .is_some_and(|(_, r)| !["--version", "ption", "sage:", "rgument"].iter().any(|k| r.lines().filter(|l| !l.starts_with(' ')).any(|l| l.contains(k)))) =>
        {
            Launch::Crashed(vec![])
        }
        // «Unable to find data folder»: non è l'opzione che non conosce.
        _ if all.lines().map(str::to_lowercase).any(|l| {
            l.contains("data") && ["unable to", "cannot find", "can't find", "could not find", "couldn't find", "not found"].iter().any(|k| l.contains(k))
        }) && !["option", "usage", "argument", "--version"].iter().any(|k| all.to_lowercase().contains(k)) =>
        {
            Launch::Crashed(vec![])
        }
        // Un gioco SDL che senza schermo né audio si chiude: decide la prova con lo schermo virtuale.
        _ if (all.contains("SDL") || all.contains("video mode")) && !["ption", "sage:", "rgument"].iter().any(|k| all.contains(k)) => Launch::WantsDisplay,
        c => Launch::Other(c),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn librerie_del_pc_di_un_altra_versione() {
        let l = "(crogiolo:39201): Gtk-WARNING **: 20:05:38.174: /lib/x86_64-linux-gnu/libibus-1.0.so.5: undefined symbol: g_task_set_static_name\n\
                 (crogiolo:39201): Gtk-WARNING **: 20:05:38.174: Loading IM context type 'ibus' failed\n";
        assert_eq!(super::mismatched_libraries(&l.repeat(3)), ["/lib/x86_64-linux-gnu/libibus-1.0.so.5 (g_task_set_static_name)"]);
        assert!(super::mismatched_libraries("a: undefined symbol: x\n").is_empty());
    }

    #[test]
    fn programmi_kde_avviati_in_modo_diretto() {
        let t = std::env::temp_dir().join(format!("ci-kio-{}", std::process::id()));
        let hook = t.join("apprun-hooks/compila-installa-kio.sh");
        let lib = |n: &str| (n.to_string(), PathBuf::from("/usr/lib").join(n));
        add_kio_hook(&t, &[lib("libQt6Core.so.6")]);
        assert!(!hook.exists());
        add_kio_hook(&t, &[lib("libQt6Core.so.6"), lib("libKF6KIOGui.so.6")]);
        assert!(std::fs::read_to_string(&hook).unwrap().contains("_KDE_APPLICATIONS_AS_FORKING=1"));
        std::fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn plugin_del_progetto_nella_cartella_di_qt() {
        let t = std::env::temp_dir().join(format!("ci-qt-plugin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        let usr = t.join("usr");
        for d in ["plugins/platforms", "lib/plugins/digikam/editor", "lib/plugins/platforms", "lib/prova/plugins/suoi"] {
            std::fs::create_dir_all(usr.join(d)).unwrap();
        }
        std::fs::write(usr.join("lib/plugins/digikam/editor/a.so"), "x").unwrap();
        std::fs::write(usr.join("lib/prova/plugins/suoi/b.so"), "x").unwrap();
        add_qt_plugin_hook(&t);
        assert!(usr.join("plugins/digikam/editor/a.so").is_file());
        assert!(!usr.join("plugins/platforms").is_symlink());
        assert!(!usr.join("plugins/suoi").exists());
        let _ = std::fs::remove_dir_all(&t);
    }

    #[test]
    fn messaggio_di_libreria_doppia() {
        assert!(super::library_twice("ERROR: flag 'v' was defined more than once (in files './src/vlog_is_on.cc' and '../extern/glog/src/vlog_is_on.cc')."));
        assert!(!super::library_twice("ERROR: flag 'v' unknown"));
    }

    #[test]
    fn collegamenti_relativi() {
        let root = std::env::temp_dir().join(format!("ci-prova-collegamenti-{}", std::process::id()));
        std::fs::create_dir_all(root.join("usr/local/bin")).unwrap();
        std::fs::create_dir_all(root.join("usr/local/share/gioco")).unwrap();
        std::fs::write(root.join("usr/local/share/gioco/gioco.py"), "#!/usr/bin/env python3\n").unwrap();
        std::os::unix::fs::symlink("/usr/local/share/gioco/gioco.py", root.join("usr/local/bin/gioco")).unwrap();
        super::relative_links(&root);
        assert_eq!(std::fs::read_link(root.join("usr/local/bin/gioco")).unwrap().to_string_lossy(), "../share/gioco/gioco.py");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn script_che_avvia_un_file_python() {
        assert_eq!(python_file_at("exec ${prefix}/share/prog/prog.py \"$@\""), Some((5, "share/prog/prog.py".into())));
        assert_eq!(python_file_at("  A=1 exec \"$D/prog.py\""), Some((11, "prog.py".into())));
        assert_eq!(python_file_at("# exec /x/y"), None);
        assert_eq!(python_file_at("prefix=/usr/local"), None);
    }

    #[test]
    fn programmi_che_rifiutano_root() {
        assert!(super::refuses_root("LMMS cannot be run as root.\nUse \"--allowroot\" to override."));
        assert!(super::refuses_root("The Tor Browser Bundle should not be run as root.  Exiting."));
        assert!(!super::refuses_root("Started as root\nCannot open file"));
    }

    #[test]
    fn dati_delle_librerie() {
        let b = b"\0/usr/share/tesseract-ocr/5/tessdata/\0x/usr/share/no\0/usr/share/zoneinfo\0/usr/share/%s/a\0/usr/share/poppler\0/usr/share/icons/a\0";
        assert_eq!(super::library_data_dirs(b), ["tesseract-ocr/5/tessdata", "poppler"]);
    }

    #[test]
    fn opzioni_di_gjs() {
        let p = std::env::temp_dir().join(format!("ci-gjs-{}", std::process::id()));
        for (t, o) in [("#!/usr/bin/gjs\nimports", Some("")), ("#!/usr/bin/env -S gjs -m\n", Some("-m ")), ("#!/bin/sh\ngjs x", None)] {
            std::fs::write(&p, t).unwrap();
            assert_eq!(super::gjs_options(&p).as_deref(), o, "{t}");
        }
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn librerie_da_requirements_non_sono_il_progetto() {
        let t = std::env::temp_dir().join(format!("ci-req-{}", std::process::id()));
        let b = t.join("python");
        std::fs::create_dir_all(t.join("ruota")).unwrap();
        std::fs::write(t.join("ruota/openmotor-0.0.0-cp310-cp310-linux_x86_64.whl"), "").unwrap();
        for d in ["openmotor-0.0.0", "ezdxf-1.4.0"] {
            std::fs::create_dir_all(b.join(format!("{d}.dist-info"))).unwrap();
            std::fs::write(b.join(format!("{d}.dist-info/REQUESTED")), "").unwrap();
        }
        super::unmark_requirements(&b);
        assert!(b.join("openmotor-0.0.0.dist-info/REQUESTED").exists());
        assert!(!b.join("ezdxf-1.4.0.dist-info/REQUESTED").exists());
        let _ = std::fs::remove_dir_all(t);
    }

    /// Lo script vero, con la cartella spostata: compila se ci sono schemi, pulisce se non ci sono più.
    #[test]
    fn errore_per_servizi_che_qui_mancano() {
        let t = "(x:1): libupower-glib-WARNING **: 18:46:26.227: Couldn't connect to proxy: Could not connect: No such file or directory\nTraceback (most recent call last):\n  File \"a.py\", line 86, in __init__\n    self.client = UPowerGlib.Client.new()\nTypeError: constructor returned NULL\n";
        let err = |t: &str| crate::joblog::last_python_error(t).unwrap();
        assert!(services_error(t, &err(t)).is_some());
        // Lo stesso errore senza l'avviso, o un altro errore dopo l'avviso: resta da controllare.
        let alone = t.split_once('\n').unwrap().1;
        assert_eq!(services_error(alone, &err(alone)), None);
        let other = t.replace("TypeError: constructor returned NULL", "AttributeError: 'NoneType' object has no attribute 'x'");
        assert_eq!(services_error(&other, &err(&other)), None);
        let key = t.replace("TypeError: constructor returned NULL", "KeyError: 'x'");
        assert_eq!(services_error(&key, &err(&key)), None);
        assert!(services_error("", "FileNotFoundError: [Errno 2] No such file or directory: '/sys/class/hwmon'").is_some());
    }

    #[test]
    fn librerie_in_usr_local() {
        let d = std::env::temp_dir().join(format!("ci-lib64-{}", std::process::id()));
        for f in ["lib64/libx.so.1", "lib64/prog/libprivata.so", "lib/x86_64-linux-gnu/liby.so.2", "lib/python3.14/site-packages/z.so"] {
            let f = d.join("usr/local").join(f);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, "").unwrap();
        }
        // La prova di avvio trova anche quelle private in lib64.
        assert!(lib_dirs(&d.join("usr/local")).iter().any(|x| x.ends_with("lib64/prog")));
        assert_eq!(public_lib_dirs(&d), ["/usr/local/lib/x86_64-linux-gnu", "/usr/local/lib64"]);
        assert!(package_script(&d).contains("ldconfig"));
        let f = add_lib_conf(&d, "prog", "include x\n/usr/local/lib/x86_64-linux-gnu\n").unwrap().unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "/usr/local/lib64\n");
        assert!(f.ends_with("etc/ld.so.conf.d/compila-installa-prog.conf"));
        assert!(add_lib_conf(&d, "prog", "/usr/local/lib/x86_64-linux-gnu\n/usr/local/lib64/\n").unwrap().is_none());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn schemi_registrati_all_installazione() {
        let d = std::env::temp_dir().join(format!("ci-schemi-{}", std::process::id()));
        let schemas = d.join("usr/local/share/glib-2.0/schemas");
        std::fs::create_dir_all(&schemas).unwrap();
        assert!(!has_local_schemas(&d));
        std::fs::write(schemas.join("gschemas.compiled"), "").unwrap();
        let script = SCHEMAS_SCRIPT.replace("d=/usr/local/share/glib-2.0/schemas", &format!("d={}", schemas.display()));
        assert!(std::process::Command::new("sh").args(["-e", "-c", &script]).status().unwrap().success());
        assert!(!schemas.join("gschemas.compiled").exists());
        std::fs::write(schemas.join("a.gschema.xml"), "<schemalist/>").unwrap();
        assert!(has_local_schemas(&d));
        let spec = rpm_spec(&Meta { name: "x".into(), version: "1".into(), ..Default::default() }, &d, &[]);
        assert!(spec.contains("%post\n") && spec.contains("%postun\n"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn programma_python_senza_comandi() {
        let r = python_runnable(Path::new("/non-esiste"), "mio_prog/__init__.py,sha256=x,1\nmio_prog/__main__.py,sha256=x,1\nmio_prog/sub/__main__.py,,\nmio_prog-1.dist-info/RECORD,,\ntests/__main__.py,,\n");
        assert_eq!(r, [("mio-prog".to_string(), "mio_prog".to_string(), RUN_MODULE.to_string())]);
        assert!(python_launcher("x", "mio_prog", RUN_MODULE).contains("run_module(\"mio_prog\""));
    }

    #[test]
    fn file_di_qt_assenti() {
        let v = |s: &str| absent_qt_path(&[s.to_string()]);
        assert_eq!(
            v("[qt/stdout] ERROR: Cannot deploy non-existing library file: /usr/lib/qt6/plugins/iconengines/libqsvgicon.so"),
            Some(("/usr/lib/qt6/plugins/iconengines/libqsvgicon.so".into(), false))
        );
        assert_eq!(
            v("[qt/stderr]   what():  filesystem error: directory iterator cannot open directory: No such file or directory [/usr/lib/qt5/plugins/geoservices]"),
            Some(("/usr/lib/qt5/plugins/geoservices".into(), true))
        );
        assert_eq!(v("ERROR: Failed to run plugin: qt (exit code: 1)"), None);
    }

    #[test]
    fn programmi_dalle_pagine_di_manuale() {
        let f: Vec<PathBuf> = ["usr/local/share/man/man1/garmin_dump.1", "usr/local/share/man/man3/x.3", "usr/local/share/man/man8/a.b.8.gz"]
            .iter()
            .map(PathBuf::from)
            .collect();
        assert_eq!(manual_names(&f), ["garmin_dump", "a.b"]);
    }

    #[test]
    fn cose_del_pc_assenti_nella_prova() {
        assert_eq!(absent_here("Traceback\n  File x\nalsaseq.SequencerError: Failed to create sequencer: No such file or directory\n"), Some("una scheda audio o MIDI"));
        assert_eq!(absent_here("---------\nwarning: wineserver not found!\n---------\n"), Some("Wine installato"));
        assert_eq!(absent_here("cannot open /dev/video0: No such file or directory"), Some("un dispositivo collegato al PC"));
        assert_eq!(absent_here("/dev/video0: No such file or directory\na lungo 1\na lungo 2\nTypeError: qualcosa"), None);
        assert_eq!(absent_here("TypeError: niente di speciale"), None);
    }

    #[test]
    fn librerie_troppo_vecchie_all_avvio() {
        assert!(wants_newer_base("AttributeError: 'gi.repository.Adw' object has no attribute 'AlertDialog'"));
        assert!(wants_newer_base("x\nImportError: cannot import name 'override' from 'typing'"));
        assert!(!wants_newer_base("SyntaxError: Missing parentheses in call to 'print'"));
        assert!(!wants_newer_base("SyntaxError: closing parenthesis '}' does not match opening parenthesis '(' on line 180"));
        assert!(wants_newer_base("GLib-GIO-ERROR **: Settings schema 'x.dm' does not contain a key named 'align'"));
        assert!(!wants_newer_base("AttributeError: 'Finestra' object has no attribute 'x'"));
    }

    #[test]
    fn programmi_sotto_lib() {
        use std::os::unix::fs::PermissionsExt;
        let t = std::env::temp_dir().join(format!("ci-sottolib-{}", std::process::id()));
        std::fs::create_dir_all(t.join("app/bin")).unwrap();
        std::fs::write(t.join("app/script"), "#!/bin/sh\n").unwrap();
        assert!(!programs_under_lib(&t, 5));
        std::fs::copy("/bin/true", t.join("app/bin/prog")).unwrap();
        std::fs::set_permissions(t.join("app/bin/prog"), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(programs_under_lib(&t, 5));
        let _ = std::fs::remove_dir_all(&t);
    }

    #[test]
    fn messaggi_della_prova() {
        assert_eq!(super::launch_excerpt("\n  \n"), vec!["(il programma non ha scritto messaggi)"]);
        assert_eq!(super::launch_excerpt("a\na\nb\n"), vec!["a  (×2)", "b"]);
        let long: String = (0..100).map(|i| format!("riga {i}\n")).collect();
        let v = super::launch_excerpt(&long);
        assert_eq!(v.len(), super::LAUNCH_HEAD + super::LAUNCH_TAIL + 1);
        assert_eq!(v.last().unwrap(), "riga 99");
    }

    #[test]
    fn programma_con_finestra_senza_desktop() {
        let t = std::env::temp_dir().join(format!("ci-grafico-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(t.join("usr/lib/prog")).unwrap();
        std::fs::write(t.join("a"), "#!/usr/bin/python3\nimport sys\nfrom prog.main import main\n").unwrap();
        std::fs::write(t.join("usr/lib/prog/main.py"), "import re\nfrom prog import app\n").unwrap();
        std::fs::write(t.join("usr/lib/prog/app.py"), "def f():\n    import PyQt6\n").unwrap();
        assert!(!super::is_graphical(&t.join("a"), &t));
        std::fs::write(t.join("usr/lib/prog/app.py"), "from PyQt6.QtWidgets import QApplication\n").unwrap();
        assert!(super::is_graphical(&t.join("a"), &t));
        // I due avvii scritti dall'app: un modulo e un comando del progetto (openMotor).
        std::fs::write(t.join("b"), "#!/usr/bin/env python3\nimport runpy\nrunpy.run_module(\"main\", run_name=\"__main__\", alter_sys=True)\n").unwrap();
        assert!(super::is_graphical(&t.join("b"), &t));
        std::fs::create_dir_all(t.join("usr/lib/x/comandi")).unwrap();
        std::fs::write(t.join("usr/lib/x/comandi/c"), "#!/usr/bin/python3\nimport tkinter\n").unwrap();
        std::fs::write(t.join("c"), "#!/usr/bin/python3\nrunpy.run_path(os.path.join(_d, \"comandi\", \"c\"))\n").unwrap();
        assert!(super::is_graphical(&t.join("c"), &t));
        // Un .desktop nei sorgenti, mai installato.
        std::fs::create_dir_all(t.join("desktop")).unwrap();
        std::fs::write(t.join("desktop/x.desktop"), "[Desktop Entry]\nExec=disegno %f\nTerminal=false\n").unwrap();
        assert!(super::window_in_sources(&t, "disegno") && !super::window_in_sources(&t, "altro"));
        let _ = std::fs::remove_dir_all(&t);
    }

    #[test]
    fn funzione_che_la_libreria_non_ha_ancora() {
        let t = std::env::temp_dir().join(format!("ci-typelib-{}", std::process::id()));
        std::fs::create_dir_all(&t).unwrap();
        std::fs::write(t.join("Gtk-4.0.typelib"), b"x\0CssProvider\0load_from_data\0").unwrap();
        let lack = |c: &str, a: &str| super::typelibs_lack(std::iter::once(t.as_path()), c, a);
        assert!(lack("CssProvider", "load_from_string"));
        assert!(!lack("CssProvider", "load_from_data"));
        assert!(!lack("Finestra", "load_from_string"));
        let _ = std::fs::remove_dir_all(&t);
    }

    #[test]
    fn programma_compilato_senza_finestra() {
        let t = "You have a CLI-only Aseprite version\nTo enable GUI support build with LAF_BACKEND=skia\n";
        assert_eq!(super::built_without_gui(t).as_deref(), Some("You have a CLI-only Aseprite version"));
        assert_eq!(t.lines().flat_map(super::suggestion).collect::<Vec<_>>(), ["LAF_BACKEND=skia"]);
        assert!(super::suggestion("built with gcc 14").is_empty());
        assert!(super::suggestion("build with X=$(rm -r a)").is_empty());
        assert_eq!(super::built_without_gui("starting gui"), None);
    }

    #[test]
    fn pacchetti_dei_file() {
        let v = super::parse_owned("diversion by dash from: /bin/sh\ngir1.2-x:amd64, altro: /usr/lib/a.so\n");
        assert_eq!(v.iter().map(|x| x.1.as_str()).collect::<Vec<_>>(), ["gir1.2-x", "altro"]);
    }

    #[test]
    fn cartelle_dei_pacchetti_di_dati() {
        let f = "/.\n/usr/share/doc/x/copyright\n/usr/share/gtksourceview-4\n/usr/share/gtksourceview-4/styles/a.xml\n/usr/share/gtksourceview-4/language-specs/c.lang\n/usr/share/locale/it/x.mo\n";
        assert_eq!(super::share_dirs(f), ["gtksourceview-4"]);
    }

    #[test]
    fn dati_della_libreria_uniti_a_quelli_del_progetto() {
        let t = std::env::temp_dir().join(format!("ci-unisci-{}", std::process::id()));
        std::fs::create_dir_all(t.join("a/specs")).unwrap();
        std::fs::create_dir_all(t.join("b/styles")).unwrap();
        std::fs::write(t.join("a/specs/c.lang"), "1").unwrap();
        std::fs::create_dir_all(t.join("a/styles")).unwrap();
        std::fs::write(t.join("a/styles/x.xml"), "distro").unwrap();
        std::fs::write(t.join("b/styles/x.xml"), "progetto").unwrap();
        assert_eq!(super::merge_missing(&t.join("a"), &t.join("b")), 1);
        assert_eq!(std::fs::read_to_string(t.join("b/styles/x.xml")).unwrap(), "progetto");
        assert!(t.join("b/specs/c.lang").is_file());
        let _ = std::fs::remove_dir_all(&t);
    }

    #[test]
    fn progetto_gia_disposto_come_nel_sistema() {
        let t = std::env::temp_dir().join(format!("ci-disposto-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        for d in ["p/usr/bin", "p/usr/lib/prog", "p/debian", "p/docs", "r"] {
            std::fs::create_dir_all(t.join(d)).unwrap();
        }
        let (p, r) = (t.join("p"), t.join("r"));
        std::fs::write(p.join("usr/bin/prog"), "#!/bin/bash\n/usr/lib/prog/prog.py \"$@\" &\n").unwrap();
        std::fs::write(p.join("usr/lib/prog/prog.py"), "#!/usr/bin/python3\n").unwrap();
        std::fs::write(p.join("docs/x"), "").unwrap();
        std::fs::write(p.join("debian/install"), "usr\ndocs\netc\n").unwrap();
        assert_eq!(super::add_debian_install(&p, &r), 2);
        assert!(r.join("usr/lib/prog/prog.py").is_file() && !r.join("docs").exists());
        assert_eq!(super::add_debian_install(&p, &r), 0);
        let s = r.join("usr/bin/prog");
        assert!(super::wait_for_background(&s));
        assert!(std::fs::read_to_string(&s).unwrap().ends_with("&\n# crogiolo: l'AppImage resta aperta finché c'è il programma\nwait \"$!\"\n"));
        assert!(!super::wait_for_background(&s));
        std::fs::write(&s, "#!/bin/sh\nfalse &&\ntrue\n").unwrap();
        assert!(!super::wait_for_background(&s));
        std::fs::write(&s, "#!/usr/bin/python3\nimport subprocess\nsubprocess.Popen(\"/bin/false\")\n").unwrap();
        assert!(super::wait_for_popen(&s) && !super::wait_for_popen(&s));
        assert_eq!(std::process::Command::new("python3").arg(&s).status().unwrap().code(), Some(1));
        let _ = std::fs::remove_dir_all(&t);
    }

    #[test]
    fn file_di_debian_install() {
        let t = std::env::temp_dir().join(format!("ci-debinst-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(t.join("debian")).unwrap();
        std::fs::create_dir_all(t.join("icons")).unwrap();
        std::fs::create_dir_all(t.join("root/usr/local/bin")).unwrap();
        std::fs::write(t.join("prog.desktop"), "[Desktop Entry]\n").unwrap();
        std::fs::write(t.join("icons/a.svg"), "").unwrap();
        std::fs::write(t.join("icons/b.svg"), "").unwrap();
        std::fs::write(t.join("debian/install"), "prog.desktop usr/share/applications\nicons/*.svg usr/share/icons/hicolor/scalable/apps\nsolo-una-parola\n# commento\n").unwrap();
        assert_eq!(add_debian_install(&t, &t.join("root")), 3);
        assert!(t.join("root/usr/local/share/applications/prog.desktop").is_file());
        assert!(t.join("root/usr/local/share/icons/hicolor/scalable/apps/b.svg").is_file());
        // Già presenti: niente doppioni.
        assert_eq!(add_debian_install(&t, &t.join("root")), 0);
        // «obj-*/helper»: la cartella di compilazione di debhelper è la nostra.
        std::fs::create_dir_all(t.join(BUILD_DIR)).unwrap();
        std::fs::write(t.join(BUILD_DIR).join("helper"), "").unwrap();
        std::fs::write(t.join("debian/prog.install"), "obj-*/helper usr/lib/prog\n").unwrap();
        assert_eq!(add_debian_install(&t, &t.join("root")), 1);
        assert!(t.join("root/usr/local/lib/prog/helper").is_file());
        let _ = std::fs::remove_dir_all(&t);
        assert!(wildcard("*.qm", "mx-snapshot_it.qm"));
        assert!(!wildcard("*.qm", "x.ts"));
        assert_eq!(exec_program("pkexec /usr/bin/mx-snapshot %f").as_deref(), Some("mx-snapshot"));
        assert_eq!(exec_program("su-to-root -X -c mx-snapshot").as_deref(), Some("mx-snapshot"));
        assert_eq!(exec_program("env FOO=1 geany %F").as_deref(), Some("geany"));
    }

    #[test]
    fn wayland_di_qt_incompleto() {
        let t = std::env::temp_dir().join(format!("ci-wl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(t.join("usr/plugins/platforms")).unwrap();
        assert!(!qt_wayland_incomplete(&t));
        std::fs::write(t.join("usr/plugins/platforms/libqwayland-generic.so"), "").unwrap();
        assert!(qt_wayland_incomplete(&t));
        std::fs::create_dir_all(t.join("usr/plugins/wayland-shell-integration")).unwrap();
        assert!(!qt_wayland_incomplete(&t));
        let _ = std::fs::remove_dir_all(&t);
    }

    #[test]
    fn moduli_sul_pc_pulito() {
        let t = std::env::temp_dir().join(format!("ci-moduli-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(&t).unwrap();
        std::fs::write(t.join("ld.1"), "  1:\tcalling init: /tmp/appimage_extracted_ab/usr/lib/libokularcore.so.11\n  1:\tfile=/usr/lib/x86_64-linux-gnu/qt5/plugins/okularpart.so [0];  dynamically loaded by libKF5CoreAddons.so.5 [0]\n  1:\tfile=libz.so.1 [0];  needed by okularpart.so [0]\n  1:\tcalling init: /usr/lib/x86_64-linux-gnu/libz.so.1\n  1:\tcalling init: /usr/lib/x86_64-linux-gnu/qt5/plugins/okularpart.so\n  1:\tcalling init: /tmp/appimage_extracted_ab/usr/plugins/imageformats/libqjpeg.so\n  1:\tcalling init: /usr/lib/x86_64-linux-gnu/dri/swrast_dri.so\n").unwrap();
        std::fs::write(t.join("ld.2"), "  2:\tcalling init: /usr/lib/x86_64-linux-gnu/libX11.so.6\n").unwrap();
        let m = modules_loaded(&t);
        let _ = std::fs::remove_dir_all(&t);
        // libokularcore e libqjpeg sono dentro l'AppImage: non contano.
        assert_eq!(m, vec!["okularpart.so".to_string()]);
        assert_eq!(module_name("libXi.so.6"), "libXi.so");
        assert_eq!(module_name("libXi.so"), "libXi.so");
        assert_eq!(clean_missing(&m, &[]), vec!["okularpart.so".to_string()]);
        let p = std::env::temp_dir().join(format!("ci-rif-{}", std::process::id()));
        std::fs::write(&p, "file=/home/u/Scaricati/okular.AppImage\ngui=1\nokularpart.so\n").unwrap();
        let (f, gui, mods) = read_clean_reference(&p).unwrap();
        let _ = std::fs::remove_file(&p);
        assert_eq!(f, PathBuf::from("/home/u/Scaricati/okular.AppImage"));
        assert!(gui);
        assert_eq!(mods, vec!["okularpart.so".to_string()]);
    }

    #[test]
    fn cartelle_dei_plugin_della_distro() {
        assert_eq!(
            plugin_dir_of("/usr/lib/x86_64-linux-gnu/babl-0.1/x86-64-v2-cairo.so"),
            Some(PathBuf::from("/usr/lib/x86_64-linux-gnu/babl-0.1"))
        );
        assert_eq!(
            plugin_dir_of("/usr/lib/x86_64-linux-gnu/qt5/plugins/kf5/kio/file.so"),
            Some(PathBuf::from("/usr/lib/x86_64-linux-gnu/qt5/plugins/kf5/kio"))
        );
        assert_eq!(plugin_dir_of("/usr/lib/x86_64-linux-gnu/libbabl-0.1.so.0"), None);
        assert_eq!(plugin_dir_of("/usr/lib/x86_64-linux-gnu/dri/swrast_dri.so"), None);
        assert_eq!(plugin_dir_of("/usr/lib/x86_64-linux-gnu/alsa-lib/libasound_module_pcm_pipewire.so"), None);
        assert_eq!(plugin_dir_of("/usr/lib/x86_64-linux-gnu/gconv/UTF-16.so"), None);
        let t = std::env::temp_dir().join(format!("ci-ld-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&t);
        std::fs::write(t.join("ld.1"), "  1:\tcalling init: /tmp/appimage_extracted_ab/usr/lib/libbabl-0.1.so.0\n  1:\tcalling init: /usr/lib/x86_64-linux-gnu/babl-0.1/a.so\n").unwrap();
        std::fs::write(t.join("ld.2"), "  2:\tcalling init: /usr/lib/x86_64-linux-gnu/dri/x.so\n  2:\tcalling init: /usr/lib/x86_64-linux-gnu/xorg/m.so\n").unwrap();
        assert_eq!(system_plugins_loaded(&t), vec![PathBuf::from("/usr/lib/x86_64-linux-gnu/babl-0.1")]);
        let _ = std::fs::remove_dir_all(&t);
    }

    #[test]
    fn moduli_qml_mancanti_dal_plugin() {
        let l: Vec<String> = [
            "│ [qt/stdout] ERROR: Missing qml module:  QtQuick.Controls.Windows",
            "│ [qt/stdout] ERROR: Missing qml module:  QtQuick.Controls.macOS",
            "│ [qt/stdout] ERROR: Missing qml module:  QtQuick.Controls.iOS",
            "│ [qt/stdout] ERROR: Missing qml module:  QtQuick.Shapes",
            "│ [qt/stdout] ERROR: Missing qml module:  QtQuick.Shapes",
            "│ [qt/stdout] Deploying file x",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(missing_qml_in(&l), vec!["QtQuick.Shapes".to_string()]);
    }

    /// La libreria dei percorsi fissi: /usr/local/X diventa $APPDIR/usr/X se esiste,
    /// anche per stat, cartelle e traduzioni gettext; gli altri percorsi non cambiano.
    #[test]
    fn dati_di_setup_cfg_in_share() {
        let d = std::env::temp_dir().join(format!("ci-dati-share-{}", std::process::id()));
        let (build, info) = (d.join("b"), d.join("b/Disegno-1.dist-info"));
        for x in ["icons/hicolor", "gui", "Disegno-1.dist-info"] {
            std::fs::create_dir_all(build.join(x)).unwrap();
        }
        std::fs::write(build.join("icons/hicolor/a.png"), "x").unwrap();
        std::fs::write(info.join("top_level.txt"), "gui\n").unwrap();
        std::fs::write(info.join("RECORD"), "gui/main.py,,\nicons/hicolor/a.png,,\n../../bin/disegno,,\n").unwrap();
        super::data_to_share(&d, &build, &info);
        assert!(build.join("icons").exists());
        std::fs::write(d.join("setup.cfg"), "[install]\ninstall-data=$base/share\n").unwrap();
        super::data_to_share(&d, &build, &info);
        assert!(build.join("share/icons/hicolor/a.png").exists() && !build.join("icons").exists() && build.join("gui").exists());
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Il programma con la finestra può stare dietro uno script (Rust con i dati accanto).
    #[test]
    fn programmi_avviati_da_uno_script() {
        let s = "#!/bin/sh\n# exec x/no\nd=$(dirname \"$(readlink -f \"$0\")\")/../lib/app\nexec \"$d/prog\" \"$@\"\n";
        let v = super::started_by(s);
        assert!(v.contains("prog") && v.contains("app") && !v.contains("no"), "{v:?}");
    }

    /// Il .desktop copiato insieme ai dati del programma non è una voce di menù.
    #[test]
    fn menu_con_dati_accanto_al_programma() {
        let d = std::env::temp_dir().join(format!("ci-menu-dati-{}", std::process::id()));
        let r = d.join("_pkg-ci/r/usr/local");
        for x in [d.join("data"), r.join("bin"), r.join("lib/reg/data")] {
            std::fs::create_dir_all(x).unwrap();
        }
        std::fs::write(r.join("bin/reg"), "x").unwrap();
        for x in [d.join("data"), r.join("lib/reg/data")] {
            std::fs::write(x.join("reg.desktop"), "[Desktop Entry]\nType=Application\nName=Reg\nExec=reg\nIcon=reg\n").unwrap();
            std::fs::write(x.join("reg.svg"), "<svg/>").unwrap();
        }
        assert_eq!(super::add_project_menu(&d, &d.join("_pkg-ci/r")), ["reg.desktop", "reg.svg"]);
        assert!(super::has_icon(&d.join("_pkg-ci/r"), "reg") || r.join("share/icons/hicolor/scalable/apps/reg.svg").is_file());
        assert!(super::add_project_menu(&d, &d.join("_pkg-ci/r")).is_empty());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn script_di_avvio_del_desktop() {
        let d = std::env::temp_dir().join(format!("ci-asroot-{}", std::process::id()));
        let bin = d.join("r/usr/local/bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(d.join("disco.desktop"), "[Desktop Entry]\nType=Application\nName=Disco\nExec=/usr/bin/disco_asroot\nIcon=disco\n").unwrap();
        std::fs::write(d.join("disco_asroot"), "#!/bin/bash\n# disco\npkexec env A=1 disco\n").unwrap();
        // Senza il programma lo script non serve.
        assert!(super::add_project_menu(&d, &d.join("r")).is_empty());
        std::fs::write(bin.join("disco"), "x").unwrap();
        assert_eq!(super::add_project_menu(&d, &d.join("r")), ["disco_asroot", "disco.desktop"]);
        assert!(bin.join("disco_asroot").is_file());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn percorsi_fissi_dentro_l_appimage() {
        if crate::detect::which("cc").is_none() {
            return;
        }
        let base = std::env::temp_dir().join(format!("ci-percorsi-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let app = base.join("AppDir");
        std::fs::create_dir_all(app.join("usr/share/icons")).unwrap();
        std::fs::create_dir_all(app.join("usr/bin")).unwrap();
        // Senza dati suoi e senza riferimenti a /usr/local la libreria non serve.
        std::fs::write(app.join("usr/bin/prog"), b"\x7fELF niente").unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let ctx = crate::runner::Ctx::new(tx, std::sync::Arc::default());
        assert!(!add_path_shim(&app, false, &ctx));
        std::fs::write(app.join("usr/bin/prog"), b"\x7fELF /usr/local/share/prova").unwrap();
        assert!(add_path_shim(&app, false, &ctx));
        // Con una cartella di dati sua sì, anche se non nomina il prefisso (Qt la cerca da sé).
        std::fs::write(app.join("usr/bin/prog"), b"\x7fELF niente").unwrap();
        std::fs::create_dir_all(app.join("usr/share/prova")).unwrap();
        std::fs::write(app.join("usr/share/prova/dato.txt"), "ciao").unwrap();
        assert!(add_path_shim(&app, false, &ctx));
        let hook = app.join("apprun-hooks/compila-installa-percorsi.sh");
        assert!(hook.exists());
        let run = |cmd: &str| {
            let o = std::process::Command::new("sh")
                .args(["-c", &format!(". \"$CI_HOOK\"; {cmd}")])
                .env("APPDIR", &app)
                .env("CI_HOOK", &hook)
                .output()
                .unwrap();
            String::from_utf8_lossy(&o.stdout).trim().to_string()
        };
        assert_eq!(run("cat /usr/local/share/prova/dato.txt"), "ciao");
        assert_eq!(run("ls /usr/local/share/prova"), "dato.txt");
        assert_eq!(
            run("/usr/bin/test -f /usr/local/share/prova/dato.txt && echo si"),
            "si"
        );
        assert_eq!(
            run("/usr/bin/test -e /usr/local/share/non-esiste || echo no"),
            "no"
        );
        assert_eq!(run("cat /etc/hostname >/dev/null && echo altro"), "altro");
        // La cartella che contiene quella dei plugin, se il PC non ce l'ha; /usr/lib resta del PC.
        let plugins = app.join(SYSTEM_MIRROR).join("usr/lib/ci-prova-qca/crypto");
        std::fs::create_dir_all(&plugins).unwrap();
        std::fs::write(plugins.join(".ci-copia"), "").unwrap();
        assert_eq!(run("/usr/bin/test -d /usr/lib/ci-prova-qca && echo si"), "si");
        assert_eq!(run("/usr/bin/test -e /usr/lib/ci-altro || echo no; /usr/bin/ls /usr/lib | grep -c '^ci-prova-qca$'"), "no\n0");
        // Un programma del PC non vede le librerie dell'AppImage; uno dell'AppImage avviato da lì sì.
        std::fs::write(app.join("usr/bin/interno"), "#!/bin/sh\necho \"dentro=$LD_LIBRARY_PATH\"\n").unwrap();
        std::fs::set_permissions(app.join("usr/bin/interno"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let a = app.display().to_string();
        let set = format!("export LD_LIBRARY_PATH={a}/usr/lib:/opt/x; export PYTHONHOME={a}/usr");
        assert_eq!(run(&format!("{set}; /usr/bin/env sh -c 'echo $LD_LIBRARY_PATH,$PYTHONHOME.'")), "/opt/x,.");
        assert_eq!(run(&format!("{set}; /usr/bin/env sh -c '{a}/usr/bin/interno; true'")), format!("dentro={a}/usr/lib:/opt/x"));
        assert_eq!(run(&format!("{set}; PATH={a}/usr/bin:$PATH; /usr/bin/env interno")), format!("dentro={a}/usr/lib:/opt/x"));
        // Configurazione del progetto in /etc.
        std::fs::create_dir_all(app.join("usr/etc/ci-prova-prog")).unwrap();
        std::fs::write(app.join("usr/etc/ci-prova-prog/x.conf"), "conf").unwrap();
        assert_eq!(run("cat /etc/ci-prova-prog/x.conf"), "conf");
        // Il test gira anche da root, e lì la cartella viene creata davvero.
        if std::fs::remove_dir_all("/etc/ci-prova-prog").is_ok() {
            assert_eq!(run("set -e; . \"$CI_HOOK\"; echo arrivato"), "arrivato");
            assert!(std::fs::remove_dir_all("/etc/ci-prova-prog").is_ok());
        }
        std::fs::remove_dir_all(app.join("usr/etc")).unwrap();
        // Come QProcess di Qt 6: il figlio che avvia un altro programma ha una pila di pochi KB
        // dentro quella del padre, e non deve uscirne.
        let c = base.join("figlio.c");
        std::fs::write(
            &c,
            r#"#define _GNU_SOURCE
#include <sched.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>
static int figlio(void *x) { char *a[] = {"cat", "/usr/local/share/prova/dato.txt", 0}; (void)x; execv("/usr/bin/cat", a); return 1; }
int main(void) {
    struct { char prima[60000]; char pila[8192]; } m;
    memset(m.prima, 7, sizeof m.prima);
    int st, p = clone(figlio, m.pila + sizeof m.pila, CLONE_VFORK | CLONE_VM | SIGCHLD, 0);
    waitpid(p, &st, 0);
    for (size_t i = 0; i < sizeof m.prima; i++) if (m.prima[i] != 7) { puts(" pila sfondata"); return 1; }
    puts(" intatta");
    return 0;
}
"#,
        )
        .unwrap();
        let exe = base.join("figlio");
        assert!(std::process::Command::new("cc").arg(&c).arg("-o").arg(&exe).status().unwrap().success());
        assert_eq!(run(&exe.display().to_string()), "ciao intatta");
        // Traduzioni di una libreria chieste in /usr/share/locale, che sul PC c'è sempre: si usa la
        // cartella dell'AppImage solo per i cataloghi e le lingue che ha.
        let mo = app.join("usr/share/locale/it/LC_MESSAGES");
        std::fs::create_dir_all(&mo).unwrap();
        std::fs::write(mo.join("ci-prova.mo"), "").unwrap();
        let c = base.join("dominio.c");
        std::fs::write(
            &c,
            "#include <libintl.h>\n#include <stdio.h>\nint main(int n, char **a) { (void)n; puts(bindtextdomain(a[1], \"/usr/share/locale\")); return 0; }\n",
        )
        .unwrap();
        let exe = base.join("dominio");
        assert!(std::process::Command::new("cc").arg(&c).arg("-o").arg(&exe).status().unwrap().success());
        let ours = app.join("usr/share/locale").display().to_string();
        let dir = |lang: &str, dom: &str| run(&format!("env -u LC_ALL -u LC_MESSAGES {lang} {} {dom}", exe.display()));
        assert_eq!(dir("LANGUAGE=it:en LANG=it_IT.UTF-8", "ci-prova"), ours);
        assert_eq!(dir("LANGUAGE= LANG=it_IT.UTF-8", "ci-prova"), ours);
        assert_eq!(dir("LANGUAGE=de:it LANG=de_DE.UTF-8", "ci-prova"), ours);
        for lang in ["LANGUAGE=en:it LANG=it_IT.UTF-8", "LANGUAGE=it LANG=C", "LANGUAGE= LANG=de_DE.UTF-8"] {
            assert_eq!(dir(lang, "ci-prova"), "/usr/share/locale", "{lang}");
        }
        assert_eq!(dir("LANGUAGE=it LANG=it_IT.UTF-8", "ci-altro"), "/usr/share/locale");
        // Una seconda volta il hook non aggiunge di nuovo la libreria.
        assert_eq!(
            run(". \"$CI_HOOK\"; echo \"$LD_PRELOAD\" | tr ':' '\\n' | grep -c percorsi"),
            "1"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    fn meta() -> Meta {
        Meta {
            name: "htop".into(),
            version: "3.5.3".into(),
            ..Default::default()
        }
    }

    #[test]
    fn png_icon_for_appdir() {
        let d = std::env::temp_dir().join(format!("ci-icon-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let apps = d.join("usr/share/applications");
        std::fs::create_dir_all(&apps).unwrap();
        std::fs::write(apps.join("htop.desktop"), "[Desktop Entry]\nIcon=htop\n").unwrap();
        let t = std::fs::read_to_string(apps.join("htop.desktop")).unwrap();
        assert_eq!(desktop_value(&t, "Icon").as_deref(), Some("htop"));
        for (size, data) in [("48x48", "small"), ("256x256", "big")] {
            let p = d.join(format!("usr/share/icons/hicolor/{size}/apps"));
            std::fs::create_dir_all(&p).unwrap();
            std::fs::write(p.join("htop.png"), data).unwrap();
        }
        assert!(ensure_png_icon(&d, "htop", &d.join("x")).is_some());
        assert_eq!(std::fs::read_to_string(d.join("htop.png")).unwrap(), "big");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn launch_results() {
        assert!(
            matches!(classify_launch(0, "Ardour 9.0\n", ""), Launch::Ok(v) if v == "Ardour 9.0")
        );
        assert!(matches!(classify_launch(124, "", ""), Launch::StillRunning));
        assert!(matches!(classify_launch(1, "", "Gtk-WARNING **: cannot open display: "), Launch::WantsDisplay));
        assert!(matches!(classify_launch(2, "", "Success:\n\tSDL_HWSURFACE =false"), Launch::WantsDisplay));
        assert!(matches!(classify_launch(1, "", "unknown option --version (SDL 2.0)"), Launch::Other(1)));
        assert!(matches!(
            classify_launch(
                127,
                "",
                "ardour9: error while loading shared libraries: libytk.so.2: cannot open shared object file"
            ),
            Launch::MissingLib(_)
        ));
        assert!(matches!(
            classify_launch(1, "", "unknown option"),
            Launch::Other(1)
        ));
    }

    #[test]
    fn control_file() {
        let c = deb_control(&meta(), "amd64", 512, Some("libc6 (>= 2.34)"), &["gir1.2-x".to_string()]);
        assert!(c.contains("Replaces: gir1.2-x\n"));
        assert!(c.starts_with("Package: htop\nVersion: 3.5.3-1\n"));
        assert!(c.contains("Depends: libc6 (>= 2.34)\n"));
        assert!(c.contains(&format!("Maintainer: {}\n", crate::installed::MAINTAINER)));
        assert!(c.ends_with(".\n"));
        assert!(!deb_control(&meta(), "amd64", 1, None, &[]).contains("Depends"));
    }

    #[test]
    fn spec_file() {
        let files = vec![
            PathBuf::from("usr/local/bin/htop"),
            PathBuf::from("usr/local/share/doc/100%.txt"),
        ];
        let spec = rpm_spec(
            &Meta {
                name: "foo".into(),
                version: "1.2-rc1".into(),
                ..Default::default()
            },
            Path::new("/tmp/root"),
            &files,
        );
        assert!(spec.contains("Version: 1.2.rc1\n"));
        assert!(spec.contains("\"/usr/local/bin/htop\"\n"));
        assert!(spec.contains("\"/usr/local/share/doc/100%%.txt\"\n"));
        assert!(spec.contains("cp -a \"/tmp/root\"/. %{buildroot}/"));
    }

    #[test]
    fn staging_and_files() {
        let d = std::env::temp_dir().join(format!("ci-pkg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let release = d.join("target/release");
        std::fs::create_dir_all(release.join("deps")).unwrap();
        std::fs::write(release.join("prog"), b"\x7fELFxxxx").unwrap();
        std::fs::write(release.join("prog.d"), b"x").unwrap();
        use std::os::unix::fs::PermissionsExt;
        for f in ["prog", "prog.d"] {
            std::fs::set_permissions(release.join(f), std::fs::Permissions::from_mode(0o755))
                .unwrap();
        }
        let (tx, _rx) = std::sync::mpsc::channel();
        let ctx = Ctx::new(
            tx,
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        );
        let root = stage(BuildSystem::Cargo, &d, &ctx).unwrap();
        assert_eq!(list_files(&root), vec![PathBuf::from("usr/local/bin/prog")]);
        assert!(is_elf(&root.join("usr/local/bin/prog")));
        assert_eq!(
            output_name(Format::Deb, &meta()).split('_').next(),
            Some("htop")
        );
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod tests_tanti_file {
    /// Oltre 2 MB di percorsi: in un comando solo non ci starebbero.
    #[test]
    fn impronte_di_un_programma_enorme() {
        let d = std::env::temp_dir().join(format!("ci-tanti-{}", std::process::id()));
        let sub = d.join("usr/local/share").join("cartella-dal-nome-lungo".repeat(8));
        std::fs::create_dir_all(&sub).unwrap();
        for i in 0..11_000 {
            std::fs::write(sub.join(format!("{i:05}.dat")), "").unwrap();
        }
        let sums = super::md5sums(&d).unwrap();
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(sums.lines().count(), 11_000);
        assert!(sums.len() > 2 << 20);
    }
}

#[cfg(test)]
mod appdir_tests {
    #[test]
    fn finds_private_libs() {
        let d = std::env::temp_dir().join(format!("ci-appdir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("usr/lib/ardour9/engines")).unwrap();
        std::fs::create_dir_all(d.join("usr/lib/ardour9/data")).unwrap();
        std::fs::write(d.join("usr/lib/ardour9/libytk.so.2"), "").unwrap();
        std::fs::write(d.join("usr/lib/ardour9/engines/libclearlooks.so"), "").unwrap();
        std::fs::write(d.join("usr/lib/ardour9/data/x.txt"), "").unwrap();
        let v = super::so_dirs(&[d.join("usr")]);
        assert_eq!(super::lib_stem("libytk.so.2").as_deref(), Some("ytk"));
        assert_eq!(super::lib_stem("libgtk-3.so.0").as_deref(), Some("gtk-3"));
        assert_eq!(
            v,
            vec![d.join("usr/lib/ardour9"), d.join("usr/lib/ardour9/engines")]
        );
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod precheck_tests {
    /// AppDir con una libreria privata in sottocartella (come Ardour): trovata con il
    /// percorso giusto, segnalata come mancante senza.
    #[test]
    fn private_lib_resolved() {
        if crate::detect::which("cc").is_none() {
            return;
        }
        let d = std::env::temp_dir().join(format!("ci-precheck-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let lib = d.join("usr/lib/prova9");
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::create_dir_all(d.join("usr/bin")).unwrap();
        std::fs::write(d.join("p.c"), "int priv(void){return 1;}").unwrap();
        std::fs::write(
            d.join("m.c"),
            "int priv(void); int main(void){return priv()-1;}",
        )
        .unwrap();
        let ok = |args: &[&str]| {
            std::process::Command::new("cc")
                .args(args)
                .current_dir(&d)
                .status()
                .unwrap()
                .success()
        };
        assert!(ok(&[
            "-shared",
            "-fPIC",
            "-Wl,-soname,libpriv.so.2",
            "-o",
            "usr/lib/prova9/libpriv.so.2",
            "p.c"
        ]));
        std::os::unix::fs::symlink("libpriv.so.2", lib.join("libpriv.so")).unwrap();
        assert!(ok(&[
            "-o",
            "usr/bin/prova",
            "m.c",
            "-Lusr/lib/prova9",
            "-lpriv"
        ]));
        let appdir = d.clone();
        assert_eq!(
            super::missing_libraries(&appdir, ""),
            vec!["libpriv.so.2".to_string()]
        );
        let dirs = super::so_dirs(&[appdir.join("usr")]);
        let path: Vec<String> = dirs.iter().map(|p| p.display().to_string()).collect();
        assert!(super::missing_libraries(&appdir, &path.join(":")).is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn script_di_avvio_dentro_l_appimage() {
        let t = "#!/bin/sh\nexport LD_LIBRARY_PATH=/usr/local/lib/ardour9\nexec /usr/local/lib/ardour9/ardour-9 \"$@\"\n";
        let new = super::relocate_script_text(t).unwrap();
        let p = std::env::temp_dir().join(format!("ci-script-avvio-{}", std::process::id()));
        std::fs::write(
            &p,
            format!("{new}echo_end\n")
                .replace("exec ", "echo ")
                .replace("echo_end\n", ""),
        )
        .unwrap();
        let run = |appdir: Option<&str>| {
            let mut c = std::process::Command::new("sh");
            c.arg(&p).env_remove("APPDIR");
            if let Some(a) = appdir {
                c.env("APPDIR", a);
            }
            String::from_utf8(c.output().unwrap().stdout).unwrap()
        };
        assert_eq!(
            run(Some("/tmp/.mount_x")).trim(),
            "/tmp/.mount_x/usr/lib/ardour9/ardour-9"
        );
        assert_eq!(run(None).trim(), "/usr/local/lib/ardour9/ardour-9");
        let _ = std::fs::remove_file(&p);
        // Script non di shell o senza il percorso: non si toccano.
        for (a, b) in [
            ("pkexec '${CI_PREFIX}/bin/x' \"$@\"\n", "pkexec ''\"${CI_PREFIX}\"'/bin/x' \"$@\"\n"),
            ("a=\"l'uso ${CI_PREFIX}/x' \"\n", "a=\"l'uso ${CI_PREFIX}/x' \"\n"),
            ("# c'è ${CI_PREFIX} e l'altro\n", "# c'è ${CI_PREFIX} e l'altro\n"),
            ("echo l\\'a ${CI_PREFIX} 'b'\n", "echo l\\'a ${CI_PREFIX} 'b'\n"),
            ("awk '{ ${CI_PREFIX}\n", "awk '{ ${CI_PREFIX}\n"),
        ] {
            assert_eq!(super::expand_in_quotes(a), b);
        }
        let t = super::keep_pkexec_first("#!/bin/sh\nexport PATH=\"$E:$PATH\"\nPATH=/bin ls\npkexec x\n").unwrap();
        assert_eq!(t.lines().count(), 5);
        assert!(t.lines().nth(2).unwrap().ends_with("PATH=\"$APPDIR/usr/lib/compila-installa-pkexec:$PATH\""));
        assert!(super::keep_pkexec_first("#!/bin/sh\nPATH=/bin\nls\n").is_none());
        assert!(super::relocate_script_text("#!/usr/bin/python3\nprint('/usr/local')\n").is_none());
        assert!(super::relocate_script_text("#!/bin/sh\necho ciao\n").is_none());
    }

    #[test]
    fn script_con_file_fuori_dal_prefisso() {
        let d = ["/usr/lib/foo".to_string()];
        assert_eq!(
            super::relocate_outside("#!/bin/sh\nexec /usr/lib/foo/x \"$@\"\n/usr/lib/foobar\n", &d).unwrap(),
            "#!/bin/sh\nexec ${APPDIR:+$APPDIR/usr/lib/compila-installa-sistema}/usr/lib/foo/x \"$@\"\n/usr/lib/foobar\n"
        );
        assert!(super::relocate_outside("#!/bin/sh\necho $D/usr/lib/foobar\n", &d).is_none());
    }

    #[test]
    fn desktop_principale() {
        let main = "[Desktop Entry]\nName=N\nExec=nemo %U\nCategories=Utility;\n";
        let auto = "[Desktop Entry]\nName=N\nExec=nemo-autorun\nNoDisplay=true\n";
        let s = |t, f, p| super::desktop_score(t, std::path::Path::new(f), p, "nemo");
        assert!(s(main, "nemo.desktop", "nemo") > s(auto, "nemo-autorun.desktop", "nemo-autorun"));
    }

    #[test]
    fn appimage_regola_generale() {
        use super::*;
        let d = std::env::temp_dir().join(format!("ci-regola-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let bin = d.join("usr/bin");
        let apps = d.join("usr/share/applications");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&apps).unwrap();
        // Script di avvio (come Ardour) + un vero programma ELF + un .desktop con percorso fisso.
        std::fs::write(
            bin.join("ardour9"),
            "#!/bin/sh\nexec /usr/local/lib/ardour9/ardour \"$@\"\n",
        )
        .unwrap();
        std::fs::copy("/bin/true", bin.join("aiuto")).unwrap();
        std::fs::write(
            apps.join("ardour9.desktop"),
            "[Desktop Entry]\nName=Ardour 9\nExec=/usr/local/bin/ardour9 %f\nIcon=ardour9\nStartupWMClass=Ardour\nCategories=AudioVideo;AudioEditing;X-Sound;\nTerminal=false\n",
        )
        .unwrap();
        fix_desktop_exec_paths(&d);
        let t = std::fs::read_to_string(apps.join("ardour9.desktop")).unwrap();
        assert!(t.contains("Exec=ardour9 %f"), "{t}");
        let (exe, desk) = entry_program(&d, "ardour").unwrap();
        assert_eq!(exe, "ardour9");
        assert!(desk.is_some());
        assert_eq!(file_kind(&bin.join("ardour9")), FileKind::ShellScript);
        assert_eq!(file_kind(&bin.join("aiuto")), FileKind::Elf);
        // Senza .desktop si sceglie il programma ELF, non lo script.
        std::fs::remove_file(apps.join("ardour9.desktop")).unwrap();
        assert_eq!(entry_program(&d, "x").unwrap().0, "aiuto");
        // .desktop pulito: categorie principali soltanto, argomenti %f tenuti.
        let c = clean_desktop_text(Some(&t), "ardour9", "ardour", "ardour9", false);
        assert!(
            c.contains("Exec=ardour9 %f")
                && c.contains("Categories=AudioVideo;X-Sound;\n")
                && c.contains("Terminal=false")
                && c.contains("StartupWMClass=Ardour\n"),
            "{c}"
        );
        let none = clean_desktop_text(None, "htop", "htop", "htop", false);
        assert!(none.contains("Terminal=true") && none.contains("Categories=Utility;"));
        // Errore di linuxdeploy su uno script → si toglie --executable e si riprova.
        let (tx, _rx) = std::sync::mpsc::channel();
        let ctx = crate::runner::Ctx::new(tx, std::sync::Arc::default());
        let mut f = Fixes::default();
        let err = vec![
            "│ Deploying executable /x/usr/bin/ardour9".to_string(),
            "│ terminate called after throwing an instance of 'linuxdeploy::core::elf_file::ElfFileParseError'".to_string(),
            "│   what():  Invalid magic bytes in file header".to_string(),
        ];
        assert!(diagnose_linuxdeploy(&err, &mut f, &d, &ctx).is_some());
        assert!(f.no_executable);
        // Ardour: avvisi sul copyright (da ignorare) + .desktop rifiutato da appimagetool.
        let err = vec![
            "│ WARNING: Could not find copyright files for file /x/usr/lib/ardour9/libardour.so.3 using dpkg-query".to_string(),
            "│ [appimage/stdout] /x/ardour9.desktop: error: value \"AudioVideo;AudioEditing;\" for key \"Categories\" in group \"Desktop Entry\" contains an unregistered value \"AudioEditing\"".to_string(),
            "│ [appimage/stderr] ERROR: Desktop file contains errors. Please fix them. Please see".to_string(),
            "│ ERROR: Failed to run plugin: appimage (exit code: 1)".to_string(),
        ];
        assert!(diagnose_linuxdeploy(&err, &mut f, &d, &ctx).is_some());
        assert!(f.clean_desktop && f.extra_libs.is_empty());
        // Icona.
        let err = vec!["ERROR: Could not find suitable icon for Icon entry: foo".to_string()];
        assert!(diagnose_linuxdeploy(&err, &mut f, &d, &ctx).is_some());
        assert!(f.generic_icon);
        // Libreria che si trova nel sistema → aggiunta con --library.
        let err = vec!["ERROR: Could not find dependency: libc.so.6".to_string()];
        assert!(diagnose_linuxdeploy(&err, &mut f, &d, &ctx).is_some());
        assert!(
            f.extra_libs
                .iter()
                .any(|p| p.to_string_lossy().contains("libc.so"))
        );
        assert_eq!(
            sonames_in("libytk.so.2: cannot open shared object file"),
            vec!["libytk.so.2"]
        );
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod tests_librerie_del_pc {
    #[test]
    fn di_riserva() {
        let d = std::env::temp_dir().join(format!("ci-riserva-pc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("usr/lib")).unwrap();
        for n in ["libsystemd.so.0", "libQt5Core.so.5"] {
            std::fs::write(d.join("usr/lib").join(n), "x").unwrap();
        }
        assert_eq!(super::reserve_pc_tool_libs(&d), ["libsystemd.so.0"]);
        assert!(d.join(super::FALLBACK_DIR).join("libsystemd.so.0").is_file() && d.join("usr/lib/libQt5Core.so.5").is_file());
        assert!(d.join("apprun-hooks/compila-installa-riserva.sh").is_file());
        assert!(super::reserve_pc_tool_libs(&d).is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod tests_pkexec {
    #[test]
    fn comando_python_dietro_pkexec() {
        let t = std::env::temp_dir().join(format!("ci-pkexec-py-{}", std::process::id()));
        std::fs::create_dir_all(t.join("usr/bin")).unwrap();
        let bin = t.join("usr/bin");
        std::fs::write(bin.join("prog"), "#!/usr/bin/python3\nimport x\n").unwrap();
        std::fs::write(bin.join("a"), "#!/bin/bash\nAPP=\"/usr/bin/prog\"\npkexec \"${APP}\"\n").unwrap();
        std::fs::write(bin.join("b"), "#!/bin/sh\n# prog\necho ciao\n").unwrap();
        assert!(super::names_python_program(&bin.join("a"), &t));
        assert!(!super::names_python_program(&bin.join("b"), &t));
        super::python_scripts_from_path(&t);
        assert_eq!(std::fs::read_to_string(bin.join("prog")).unwrap(), "#!/usr/bin/env python3\nimport x\n");
        let _ = std::fs::remove_dir_all(&t);
    }

    #[test]
    fn rilancia_l_appimage_come_amministratore() {
        let t = std::env::temp_dir().join(format!("ci-pkexec-{}", std::process::id()));
        let app = t.join("AppDir");
        std::fs::create_dir_all(app.join("usr/bin")).unwrap();
        use std::os::unix::fs::PermissionsExt;
        let exe = app.join("usr/bin/prog");
        std::fs::write(&exe, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let fake = t.join("pkexec-vero");
        std::fs::write(&fake, "#!/bin/sh\necho \"$@\"\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let shim = t.join("pkexec");
        std::fs::write(&shim, super::PKEXEC_SHIM).unwrap();
        let run = |args: &[&str]| {
            let o = std::process::Command::new("sh")
                .arg(&shim)
                .args(args)
                .env("CI_PKEXEC_VERO", &fake)
                .env("APPDIR", &app)
                .env("APPIMAGE", "/x/prog.AppImage")
                .env("CI_PATH_SISTEMA", "/usr/bin:/bin")
                .env("DISPLAY", ":1")
                .output()
                .unwrap();
            String::from_utf8_lossy(&o.stdout).trim().to_string()
        };
        let out = run(&["prog", "--a", "b"]);
        assert!(out.starts_with("env DISPLAY=:1"), "{out}");
        assert!(out.ends_with("CI_ESEGUI=prog /x/prog.AppImage --a b"), "{out}");
        let out = run(&["/usr/sbin/non-esiste/prog", "c"]);
        assert!(out.ends_with("CI_ESEGUI=prog /x/prog.AppImage c"), "{out}");
        // Sul PC c'è un'altra versione installata (Btrfs Assistant 2 e uno più vecchio
        // nell'AppImage): vince quella dell'AppImage, ma solo se è del progetto.
        std::fs::create_dir_all(t.join("bin")).unwrap();
        for n in ["prog", "di-contorno"] {
            for d in [t.join("bin"), app.join("usr/bin")] {
                std::fs::write(d.join(n), "#!/bin/sh\n").unwrap();
                std::fs::set_permissions(d.join(n), std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        let path = format!("{}:/usr/bin:/bin", t.join("bin").display());
        let own = app.join("usr/lib/compila-installa-pkexec");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(own.join("programmi"), "prog\n").unwrap();
        let run = |args: &[&str]| {
            let o = std::process::Command::new("sh")
                .arg(&shim)
                .args(args)
                .env("CI_PKEXEC_VERO", &fake)
                .env("APPDIR", &app)
                .env("APPIMAGE", "/x/prog.AppImage")
                .env("CI_PATH_SISTEMA", &path)
                .env("DISPLAY", ":1")
                .output()
                .unwrap();
            String::from_utf8_lossy(&o.stdout).trim().to_string()
        };
        let out = run(&["prog", "--xdg-desktop", "a b"]);
        assert!(out.ends_with("CI_ESEGUI=prog /x/prog.AppImage --xdg-desktop a b"), "{out}");
        assert_eq!(run(&["di-contorno", "x"]), "di-contorno x");
        let out = run(&["env", "A=b c", "D=", "prog", "E=f", "-x"]);
        assert!(out.starts_with("env DISPLAY=:1") && out.ends_with("A=b c D= CI_ESEGUI=prog /x/prog.AppImage E=f -x"), "{out}");
        assert_eq!(run(&["env", "A=b", "ls", "-l"]), "env A=b ls -l");
        assert_eq!(run(&["env", "-i", "prog"]), "env -i prog");
        let words: Vec<String> = ["env", "A=b", "CI_ESEGUI=prog", "/x/prog.AppImage", "--c", "d"].map(String::from).into();
        let (name, args) = super::elevated_command(&words).unwrap();
        assert_eq!((name, args), ("prog", &words[4..]));
        assert!(super::elevated_command(&words[..2]).is_none());
        // Un programma del sistema o un'opzione di pkexec: si passa al vero pkexec così com'è.
        assert_eq!(run(&["ls", "-l"]), "ls -l");
        assert_eq!(run(&["--version"]), "--version");
        // Le opzioni di pkexec non nascondono il programma (GParted).
        let out = run(&["--disable-internal-agent", "prog", "x"]);
        assert!(out.starts_with("--disable-internal-agent env DISPLAY=:1") && out.ends_with("CI_ESEGUI=prog /x/prog.AppImage x"), "{out}");
        assert_eq!(run(&["--keep-cwd", "ls", "-l"]), "--keep-cwd ls -l");
        assert_eq!(run(&["--user", "ospite", "prog"]), "--user ospite prog");
        assert!(run(&["--user", "root", "prog"]).ends_with("CI_ESEGUI=prog /x/prog.AppImage"));
        let _ = std::fs::remove_dir_all(&t);
    }
}

#[cfg(test)]
mod tests_fuori_prefisso {
    use super::*;

    #[test]
    fn programmi_fuori_da_bin() {
        let d = std::env::temp_dir().join(format!("ci-sbin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let (root, app) = (d.join("root"), d.join("app"));
        for (f, t) in [("usr/local/share/x/a", "1"), ("usr/sbin/demone", "#!/bin/sh\n"), ("usr/share/demone/dati", "2"), ("opt/qtprog/bin/qtprog", "3"), ("opt/tutto/dati/x", "4")] {
            std::fs::create_dir_all(root.join(f).parent().unwrap()).unwrap();
            std::fs::write(root.join(f), t).unwrap();
        }
        std::fs::create_dir_all(app.join("usr/games")).unwrap();
        std::fs::write(app.join("usr/games/gioco"), "x").unwrap();
        assert_eq!(add_outside_prefix(&root, &app), 4);
        assert!(app.join("usr/bin/qtprog").is_file() && app.join("usr/lib/tutto/dati/x").is_file());
        assert_eq!(gather_programs(&app), ["demone", "gioco"]);
        assert!(app.join("usr/bin/demone").is_file() && app.join("usr/sbin/demone").is_file());
        assert!(app.join(SYSTEM_MIRROR).join("usr/share/demone/dati").is_file());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn moduli_nss() {
        let d = std::env::temp_dir().join(format!("ci-nss-{}", std::process::id()));
        std::fs::create_dir_all(d.join("nss")).unwrap();
        for f in ["libnss3.so", "libsoftokn3.so", "nss/libfreebl3.so"] {
            std::fs::write(d.join(f), "").unwrap();
        }
        assert_eq!(nss_modules(&[d.join("libnss3.so")]), [d.join("libsoftokn3.so"), d.join("nss/libfreebl3.so")]);
        assert!(nss_modules(&[d.join("libnssutil3.so")]).is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn moduli_python_in_share() {
        let d = std::env::temp_dir().join(format!("ci-share-{}", std::process::id()));
        for p in ["bin", "lib/gufw/python/gufw/view"] {
            std::fs::create_dir_all(d.join(p)).unwrap();
        }
        std::fs::write(d.join("bin/gufw-pkexec"), "#!/bin/bash\npython3 /usr/share/gufw/gufw/gufw.py $1\n").unwrap();
        std::fs::write(d.join("lib/gufw/python/gufw/gufw.py"), "").unwrap();
        std::fs::write(d.join("lib/gufw/python/gufw/view/a.py"), "").unwrap();
        assert_eq!(modules_in_share(&d, &d.join("lib/gufw/python"), &["gufw-pkexec".into()]), ["gufw"]);
        assert!(d.join("share/gufw/gufw/gufw.py").is_file() && d.join("share/gufw/gufw/view/a.py").is_file());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn progetto_senza_programmi() {
        let d = std::env::temp_dir().join(format!("ci-noprog-{}", std::process::id()));
        let f = d.join("usr/local/share/gnome-shell/extensions/x@y/extension.js");
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, "").unwrap();
        assert!(explain_no_program(&d)[0].contains("GNOME Shell"));
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod tests_consigliati {
    #[test]
    fn plugin_consigliati() {
        let t = "libkf6kiocore6\tkio6\tkio6 (>= 6.1), kf6-kio-doc\nlibva2\tlibva\tva-driver-all | va-driver\n\
                 libqt6gui6\tqt6-base\tqt6-svg-plugins, qt6-wayland (= 6.8) | x\nlibz1\tzlib\t\n";
        let p = |a: &str, b: &str| (a.to_string(), b.to_string());
        assert_eq!(super::recommended_by(t), [p("kio6", "kio6"), p("qt6-base", "qt6-svg-plugins"), p("qt6-base", "qt6-wayland")]);
        let s = super::package_sources("Package: kio6\nSource: kf6-kio (6.1)\n\nPackage: qt6-wayland\nVersion: 6\n");
        assert_eq!((s["kio6"].as_str(), s["qt6-wayland"].as_str()), ("kf6-kio", "qt6-wayland"));
    }

    #[test]
    fn qt_designer() {
        let d = std::env::temp_dir().join(format!("ci-designer-{}", std::process::id()));
        let qml = d.join("qml");
        std::fs::create_dir_all(qml.join("QtQuick/Controls/designer/images")).unwrap();
        std::fs::create_dir_all(qml.join("Mio/designer")).unwrap();
        std::fs::write(qml.join("Mio/designer/qmldir"), "module Mio.designer").unwrap();
        let moved = super::hide_qml_designer(&qml);
        assert_eq!(moved.len(), 1);
        assert!(!qml.join("QtQuick/Controls/designer").exists() && qml.join("Mio/designer/qmldir").exists());
        std::fs::rename(&moved[0].1, &moved[0].0).unwrap();
        assert!(qml.join("QtQuick/Controls/designer/images").is_dir());

        let app = d.join("AppDir");
        std::fs::create_dir_all(app.join("usr/bin")).unwrap();
        let exe = app.join("usr/bin/prog");
        std::fs::write(&exe, b"\x7fELF niente").unwrap();
        assert!(!super::uses_designer(&app, &exe));
        std::fs::write(&exe, b"\x7fELF _ZN9QUiLoaderC1Ev").unwrap();
        assert!(super::uses_designer(&app, &exe));
        let _ = std::fs::remove_dir_all(&d);
    }
}
