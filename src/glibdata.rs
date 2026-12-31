//! Dati che le librerie GNOME (GLib, GTK, gdk-pixbuf) cercano nel sistema mentre il
//! programma gira: gli schemi delle impostazioni (GSettings), anche quelli delle librerie e
//! non solo del programma, e i caricatori di immagini di glycin, che da GNOME 49 sono
//! programmi a parte. Su un PC con un'altra distro mancano: vanno dentro l'AppImage.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

use crate::runner::Ctx;

const SCHEMAS: &str = "usr/share/glib-2.0/schemas";
const SYSTEM_SCHEMAS: &str = "/usr/share/glib-2.0/schemas";

/// Tutte le librerie (percorso nel sistema o nell'AppDir) che servono ai programmi e alle
/// librerie dell'AppDir, più quelle indicate e le loro.
pub fn linked_libraries(appdir: &Path, extra: &[PathBuf], ld_path: &str) -> Vec<PathBuf> {
    let mut elf: Vec<PathBuf> = crate::package::list_files(appdir)
        .into_iter()
        .map(|r| appdir.join(r))
        .filter(|p| crate::package::is_elf(p))
        .chain(extra.iter().cloned())
        .collect();
    elf.sort();
    elf.dedup();
    let mut out: BTreeSet<PathBuf> = extra.iter().cloned().collect();
    for text in crate::slim::ldd(&elf, ld_path) {
        for l in text.lines() {
            if let Some(p) = l.split("=> ").nth(1).and_then(|r| r.split_whitespace().next())
                && p.starts_with('/')
            {
                out.insert(PathBuf::from(p));
            }
        }
    }
    out.into_iter().collect()
}

/// Cartelle della distro con programmi che una libreria avvia da sé, con il percorso scritto
/// dentro la libreria (i processi di WebKit, gst-plugin-scanner di GStreamer…): né la
/// compilazione né linuxdeploy li vedono, e su un PC che non li ha il programma si chiude.
pub fn program_dirs(linked: &[PathBuf]) -> Vec<PathBuf> {
    // Parti del sistema: servono al PC, non al programma (o sono già gestite altrove).
    const SKIP: &[&str] = &["glycin", "systemd", "dbus", "polkit", "gconv", "/dri", "/qt", "pkcs11", "p11-kit", "openssh", "/gcc", "utempter", "/pt_chown"];
    let mut out: BTreeSet<PathBuf> = BTreeSet::new();
    for lib in linked {
        let name = lib.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        if !(lib.starts_with("/usr/lib") || lib.starts_with("/lib") || lib.starts_with("/usr/lib64"))
            || name.starts_with("libc.so")
            || name.starts_with("ld-linux")
            || name.starts_with("libQt")
        {
            continue;
        }
        let Ok(bytes) = std::fs::read(lib) else { continue };
        for p in absolute_paths(&bytes) {
            if SKIP.iter().any(|s| p.contains(s)) {
                continue;
            }
            let path = PathBuf::from(&p);
            let dir = if path.is_dir() { path } else { path.parent().map(Path::to_path_buf).unwrap_or_default() };
            // Non le cartelle comuni (/usr/libexec, /usr/lib/x86_64-linux-gnu).
            let depth = dir.components().count();
            let common = depth <= 3 || (depth == 4 && dir.to_string_lossy().ends_with("-linux-gnu"));
            if !common && !out.contains(&dir) && has_programs(&dir) {
                out.insert(dir);
            }
        }
    }
    // Moduli in una sottocartella diretta (WebKit: injected-bundle).
    let subs: Vec<PathBuf> = out
        .iter()
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flat_map(|r| r.flatten().map(|e| e.path()))
        .filter(|p| p.is_dir() && std::fs::read_dir(p).is_ok_and(|r| r.flatten().any(|e| e.path().extension().is_some_and(|x| x == "so"))))
        .collect();
    out.extend(subs);
    out.into_iter().collect()
}

/// Percorsi assoluti sotto /usr/lib e /usr/libexec scritti in un file.
fn absolute_paths(bytes: &[u8]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for s in bytes.split(|b| *b == 0) {
        if s.starts_with(b"/usr/lib")
            && s.len() < 300
            && let Ok(t) = std::str::from_utf8(s)
            && !t.contains(['%', ' ', '\n'])
        {
            out.insert(t.trim_end_matches('/').to_string());
        }
    }
    out
}

/// La cartella contiene programmi compilati (non librerie), senza permessi speciali?
fn has_programs(dir: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::read_dir(dir).is_ok_and(|r| {
        r.flatten().any(|e| {
            let p = e.path();
            !e.file_name().to_string_lossy().contains(".so")
                && std::fs::metadata(&p).is_ok_and(|m| {
                    let mode = m.permissions().mode();
                    m.is_file() && mode & 0o111 != 0 && mode & 0o6000 == 0
                })
                && crate::package::is_elf(&p)
        })
    })
}

pub fn links(linked: &[PathBuf], prefix: &str) -> bool {
    linked.iter().any(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(prefix)))
}

/// `hay` contiene `needle`? (ricerca veloce sul primo byte, per file grandi)
pub fn contains(hay: &[u8], needle: &[u8]) -> bool {
    let Some((&first, rest)) = needle.split_first() else { return true };
    let mut from = 0;
    while let Some(i) = hay[from..].iter().position(|b| *b == first) {
        let at = from + i + 1;
        if hay[at..].starts_with(rest) {
            return true;
        }
        from = at;
    }
    false
}

/// Parole con un punto («org.gtk.Settings.FileChooser») contenute in un file, una lettura sola.
/// Solo quelle in `known`.
fn dotted_words(bytes: &[u8], known: &HashSet<String>, out: &mut HashSet<String>) {
    for w in bytes.split(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))) {
        if w.len() >= 5
            && w.len() < 200
            && w.contains(&b'.')
            && let Ok(s) = std::str::from_utf8(w)
            && known.contains(s)
            && !out.contains(s)
        {
            out.insert(s.to_string());
        }
    }
}

/// «id» degli schemi di un file .gschema.xml.
fn schema_ids(xml: &str) -> Vec<String> {
    xml.split("<schema")
        .skip(1)
        .filter_map(|p| {
            let tag = p.split('>').next()?;
            let i = tag.find(" id=")?;
            tag[i + 4..].split(['"', '\'']).nth(1).map(str::to_string)
        })
        .collect()
}

/// Cartelle dei caricatori di immagini di gdk-pixbuf con quello per gli SVG. Quasi tutte le icone
/// di GTK 3 sono SVG: su un PC senza quel caricatore (e senza glycin, che lo sostituisce) i
/// pulsanti mostrano il segno di immagine mancante. Se qui non c'è si installa.
/// Vale anche se il progetto non ha icone sue: usa quelle del tema del PC e quelle aggiunte dopo
/// ([`add_icons`]).
pub fn svg_loaders(linked: &[PathBuf], ctx: &Ctx) -> Vec<PathBuf> {
    if !links(linked, "libgtk-3") || links(linked, "libglycin-") {
        return vec![];
    }
    let find = || -> Vec<PathBuf> {
        library_dirs()
            .into_iter()
            .map(|b| b.join("gdk-pixbuf-2.0/2.10.0/loaders"))
            .filter(|d| std::fs::read_dir(d).is_ok_and(|r| r.flatten().any(|e| e.file_name().to_string_lossy().contains("svg"))))
            .collect()
    };
    let mut dirs = find();
    if dirs.is_empty() && crate::container::inside() {
        let pm = crate::pkgmgr::current();
        let missing = pm.missing(&pm.available(&["librsvg2-common".to_string()]));
        if !missing.is_empty() {
            crate::install_missing(missing, "Installazione del lettore di icone SVG", ctx);
            dirs = find();
        }
    }
    dirs
}

/// Le cartelle delle librerie della distro.
fn library_dirs() -> Vec<PathBuf> {
    let mut bases = vec![PathBuf::from("/usr/lib64"), PathBuf::from("/usr/lib")];
    bases.extend(std::fs::read_dir("/usr/lib").into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.to_string_lossy().ends_with("-linux-gnu")));
    bases
}

/// Moduli di GTK per scrivere con IBus e Fcitx (cinese, giapponese, coreano…): versione di GTK,
/// cartella, pacchetti con i nomi delle varie distro.
const INPUT_MODULES: &[(&str, &str, &[&str])] = &[
    ("libgtk-x11-2", "gtk-2.0/2.10.0/immodules", &["ibus-gtk", "ibus-gtk2", "fcitx5-frontend-gtk2", "fcitx5-gtk2"]),
    ("libgtk-3", "gtk-3.0/3.0.0/immodules", &["ibus-gtk3", "fcitx5-frontend-gtk3", "fcitx5-gtk3"]),
    ("libgtk-4", "gtk-4.0/4.0.0/immodules", &["ibus-gtk4", "fcitx5-frontend-gtk4", "fcitx5-gtk4"]),
];

/// Cartelle dei moduli di scrittura della versione di GTK usata dal programma. GTK apre quelli del
/// PC, che usano la libibus del PC con la GLib dell'AppImage: se il PC è più recente non si caricano
/// («undefined symbol: g_task_set_static_name»), e su altre distro stanno in un'altra cartella.
/// Con quelli della stessa distro della GTK inclusa funzionano ovunque: con IBus e Fcitx parlano
/// attraverso D-Bus, che non dipende dalla versione.
pub fn input_modules(linked: &[PathBuf], ctx: &Ctx) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for (lib, dir, pkgs) in INPUT_MODULES {
        if !links(linked, lib) {
            continue;
        }
        if crate::container::inside() {
            let pm = crate::pkgmgr::current();
            let names: Vec<String> = pkgs.iter().map(|p| p.to_string()).collect();
            let missing = pm.missing(&pm.available(&names));
            if !missing.is_empty() {
                crate::install_missing(missing, "Installazione dei moduli di scrittura (IBus, Fcitx)", ctx);
            }
        }
        out.extend(library_dirs().into_iter().map(|b| b.join(dir)).filter(|d| {
            std::fs::read_dir(d).is_ok_and(|r| {
                r.flatten().any(|e| {
                    let n = e.file_name().to_string_lossy().to_string();
                    n.contains("ibus") || n.contains("fcitx")
                })
            })
        }));
    }
    out
}

/// Raccolte di icone riconoscibili dal prefisso dei nomi, usate da intere famiglie di programmi.
const ICON_SETS: &[(&str, &str)] = &[("xsi-", "xapp-symbolic-icons")];

/// Icone simboliche che il programma chiede per nome ma che stanno in un pacchetto a parte (non
/// nel tema Adwaita e nemmeno nel progetto), come la raccolta «xsi-*» dei programmi di Linux Mint.
/// Sul PC di chi usa l'AppImage quel pacchetto di solito manca e i pulsanti restano vuoti: si
/// installa nel contenitore e si copiano solo le icone usate. Ritorna quante sono.
pub fn add_icons(root: &Path, appdir: &Path, ctx: &Ctx) -> usize {
    const THEME: &str = "usr/share/icons/hicolor";
    let mut names: HashSet<String> = HashSet::new();
    for f in crate::package::list_files(root) {
        let p = root.join(f);
        if std::fs::metadata(&p).is_ok_and(|m| m.is_file() && m.len() < 300 << 20)
            && let Ok(b) = std::fs::read(&p)
        {
            for w in b.split(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))) {
                if w.ends_with(b"-symbolic")
                    && w.len() < 100
                    && let Ok(s) = std::str::from_utf8(w)
                {
                    names.insert(s.to_string());
                }
            }
        }
    }
    let own: HashSet<String> = crate::package::list_files(appdir)
        .iter()
        .filter(|p| p.extension().is_some_and(|e| e == "svg" || e == "png"))
        .filter_map(|p| p.file_stem().map(|s| s.to_string_lossy().to_string()))
        .collect();
    names.retain(|n| !own.contains(n));
    if names.is_empty() {
        return 0;
    }
    let pm = crate::pkgmgr::current();
    let keys: Vec<String> = names.iter().map(|n| format!("icon:{n}")).collect();
    let found = crate::index::lookup(pm, &keys);
    // Un pacchetto conta solo se dà almeno tre icone: un nome solo può coincidere per caso con
    // l'icona di un altro programma.
    let mut count: std::collections::BTreeMap<&String, usize> = Default::default();
    for v in found.values() {
        for p in v {
            *count.entry(p).or_default() += 1;
        }
    }
    let mut pkgs: Vec<String> = count.into_iter().filter(|(_, n)| *n >= 3).map(|(p, _)| p.clone()).collect();
    // Raccolte nate dopo questa release: si prendono dalla release successiva che le ha.
    let mut from_newer: Vec<&str> = Vec::new();
    if crate::container::inside() && pm == crate::pkgmgr::Pm::Apt {
        for (prefix, pkg) in ICON_SETS {
            let used = names.iter().filter(|n| n.starts_with(prefix)).count();
            // Il prefisso è solo di questa raccolta: basta un nome.
            if used == 0 || pkgs.iter().any(|p| p == pkg) {
                continue;
            }
            // Già installata da un tentativo precedente (non è nell'indice di questa base).
            if !pm.available(&[pkg.to_string()]).is_empty() {
                from_newer.push(prefix);
                pkgs.push(pkg.to_string());
            } else {
                ctx.line(format!("  Il programma usa {used} icone della raccolta «{pkg}», che questa base non ha: la prendo da una versione più recente."));
                let want = crate::newer::Want { binary: pkg.to_string(), need: None, same_numbering: false, absent: true };
                if crate::newer::solve(&[want], ctx) {
                    from_newer.push(prefix);
                    pkgs.push(pkg.to_string());
                }
            }
        }
    }
    if pkgs.is_empty() {
        return 0;
    }
    let to_install = pm.missing(&pkgs);
    if !to_install.is_empty() {
        crate::install_missing(to_install, "Installazione delle icone usate dal programma", ctx);
    }
    let mut wanted: HashSet<&str> = found.iter().filter(|(_, v)| v.iter().any(|p| pkgs.contains(p))).filter_map(|(k, _)| k.strip_prefix("icon:")).collect();
    wanted.extend(names.iter().map(String::as_str).filter(|n| from_newer.iter().any(|p| n.starts_with(p))));
    let system = Path::new("/").join(THEME);
    let mut n = 0;
    for rel in crate::package::list_files(&system) {
        if rel.extension().is_some_and(|e| e == "svg")
            && rel.file_stem().is_some_and(|s| wanted.contains(s.to_string_lossy().as_ref()))
        {
            let dest = appdir.join(THEME).join(&rel);
            if let Some(d) = dest.parent() {
                let _ = std::fs::create_dir_all(d);
            }
            n += usize::from(std::fs::copy(system.join(&rel), &dest).is_ok());
        }
    }
    let index = appdir.join(THEME).join("index.theme");
    if n > 0 && !index.exists() {
        let _ = std::fs::copy(system.join("index.theme"), index);
    }
    if n > 0 {
        ctx.line(format!("  Icone usate dal programma prese da {}: {n}", pkgs.join(", ")));
    }
    n
}

/// Copia gli schemi della distro che il programma o le sue librerie nominano, e li compila
/// insieme a quelli del progetto. Senza, il programma si chiude all'avvio («Settings schema …
/// is not installed»), e nel contenitore non si vede perché lì gli schemi ci sono.
pub fn add_schemas(appdir: &Path, linked: &[PathBuf], ctx: &Ctx) -> bool {
    let dir = appdir.join(SCHEMAS);
    // Schemi in una cartella privata del programma: li troverebbe con GSETTINGS_SCHEMA_DIR, che
    // però qui indica già gli schemi dell'AppImage. Si mettono insieme agli altri.
    for rel in crate::package::list_files(appdir) {
        let name = rel.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        if name.ends_with(".gschema.xml") && !rel.starts_with(SCHEMAS) && !dir.join(&name).exists() && std::fs::create_dir_all(&dir).is_ok() {
            let _ = std::fs::copy(appdir.join(&rel), dir.join(&name));
        }
    }
    let own = std::fs::read_dir(&dir)
        .is_ok_and(|r| r.flatten().any(|e| e.file_name().to_string_lossy().ends_with(".gschema.xml")));
    let gio = links(linked, "libgio-2.0");
    if !own && !gio {
        return false;
    }
    let mut from_libs = 0;
    if gio {
        // Uno schema può estenderne o contenerne altri: si ripete finché non se ne aggiungono.
        let all: Vec<(PathBuf, String)> = std::fs::read_dir(SYSTEM_SCHEMAS)
            .map(|r| {
                r.flatten()
                    .map(|e| e.path())
                    .filter(|p| p.to_string_lossy().ends_with(".gschema.xml"))
                    .filter_map(|p| std::fs::read_to_string(&p).ok().map(|t| (p, t)))
                    .collect()
            })
            .unwrap_or_default();
        // Si cercano solo i nomi degli schemi che ci sono, in tutti i file insieme.
        let known: HashSet<String> = all.iter().flat_map(|(_, t)| schema_ids(t)).collect();
        let files: Vec<PathBuf> = crate::package::list_files(appdir).into_iter().map(|r| appdir.join(r)).chain(linked.iter().cloned()).collect();
        let mut words: HashSet<String> = crate::slim::parallel(&files, |f| {
            let mut found = HashSet::new();
            if std::fs::metadata(f).is_ok_and(|m| m.len() < 300 << 20)
                && let Ok(b) = std::fs::read(f)
            {
                dotted_words(&b, &known, &mut found);
            }
            found
        })
        .into_iter()
        .flatten()
        .collect();
        let mut taken: Vec<bool> = vec![false; all.len()];
        loop {
            let mut again = false;
            for (i, (p, t)) in all.iter().enumerate() {
                if taken[i] || !schema_ids(t).iter().any(|id| words.contains(id)) {
                    continue;
                }
                taken[i] = true;
                again = true;
                dotted_words(t.as_bytes(), &known, &mut words);
                let Some(n) = p.file_name() else { continue };
                if !dir.join(n).exists()
                    && std::fs::create_dir_all(&dir).is_ok()
                    && std::fs::copy(p, dir.join(n)).is_ok()
                {
                    from_libs += 1;
                }
            }
            if !again {
                break;
            }
        }
        // Valori con un nome (enum) usati dagli schemi: file a parte, piccoli.
        if from_libs > 0
            && let Ok(rd) = std::fs::read_dir(SYSTEM_SCHEMAS)
        {
            for e in rd.flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".enums.xml")) {
                let to = dir.join(e.file_name());
                if !to.exists() {
                    let _ = std::fs::copy(e.path(), to);
                }
            }
        }
    }
    if !own && from_libs == 0 {
        return false;
    }
    if crate::detect::which("glib-compile-schemas").is_none() && crate::container::inside() {
        crate::install_missing(
            crate::pkgmgr::current().available(&["libglib2.0-bin".to_string(), "glib2".to_string()]),
            "Installazione degli strumenti di GLib",
            ctx,
        );
    }
    let out = std::process::Command::new("glib-compile-schemas").arg(&dir).output();
    match out {
        Ok(o) if o.status.success() => {}
        o => {
            ctx.line("  ⚠ Non riesco a compilare gli schemi delle impostazioni (glib-compile-schemas): il programma potrebbe non partire.");
            if let Ok(o) = o {
                String::from_utf8_lossy(&o.stderr).lines().take(5).for_each(|l| ctx.line(format!("    {l}")));
            }
            return false;
        }
    }
    let ok = crate::package::write_hook(
        &appdir.join("apprun-hooks/compila-installa-gsettings.sh"),
        "# crogiolo: schemi delle impostazioni (GSettings) dell'AppImage\n\
         export GSETTINGS_SCHEMA_DIR=\"$APPDIR/usr/share/glib-2.0/schemas${GSETTINGS_SCHEMA_DIR:+:$GSETTINGS_SCHEMA_DIR}\"\ntrue\n",
    )
    .is_ok();
    if ok {
        ctx.line(format!(
            "  Schemi delle impostazioni (GSettings) compilati e inclusi{}.",
            if from_libs > 0 { format!(", {from_libs} usati dalle librerie") } else { String::new() }
        ));
    }
    ok
}

/// glycin lancia i suoi caricatori con bwrap, che mostra loro solo /usr del PC: quelli
/// dell'AppImage lì non si vedono. Questo «bwrap», primo nel PATH dell'AppImage, riconosce
/// quei lanci e avvia il caricatore dell'AppImage; tutto il resto va al bwrap del PC.
const BWRAP_SHIM: &str = r#"#!/bin/sh
# crogiolo: caricatori di immagini (glycin) dell'AppImage
_ci_c=""
for _ci_a in "$@"; do
    case "$_ci_a" in
        */glycin-loaders/*/glycin-*) _ci_c="$_ci_a" ;;
    esac
    _ci_u="$_ci_a"
done
if [ -n "$_ci_c" ]; then
    _ci_l="$APPDIR/usr/libexec/glycin-loaders/${_ci_c#*/glycin-loaders/}"
    if [ -x "$_ci_l" ]; then
        # Via le opzioni di bwrap: restano gli argomenti dopo l'ultimo nome del caricatore.
        while :; do
            _ci_r=""
            for _ci_a in "$@"; do [ "$_ci_a" = "$_ci_c" ] && _ci_r=1; done
            [ -n "$_ci_r" ] || break
            shift
        done
        exec "$_ci_l" "$@"
    fi
fi
# Prova con cui glycin controlla se bwrap funziona.
case "$*" in
    *"--tmpfs /tmp-home"*) case "${_ci_u:-}" in */true) exit 0 ;; esac ;;
esac
PATH="${CI_PATH_SISTEMA:-/usr/bin:/bin}"; export PATH
exec bwrap "$@"
"#;

/// Moduli GTK chiesti dal desktop con una variabile (Mint: «GTK_MODULES=xapp-gtk3-module»). Sono
/// fatti per la GTK del PC: quella dell'AppImage non li può caricare e a ogni avvio scrive «Failed
/// to load module». Restano solo quelli che l'AppImage ha con sé. Niente comandi del PC.
const GTK_MODULES_HOOK: &str = r#"# crogiolo: moduli GTK del desktop, solo quelli inclusi nell'AppImage
_ci_moduli() {
    _ci_out=
    _ci_resto="$1:"
    while [ -n "$_ci_resto" ]; do
        _ci_m="${_ci_resto%%:*}"
        _ci_resto="${_ci_resto#*:}"
        case "$_ci_m" in ""|*/*) continue ;; esac
        for _ci_f in "$APPDIR"/usr/lib/gtk-[234].0/modules/lib"$_ci_m".so "$APPDIR"/usr/lib/*/gtk-[234].0/modules/lib"$_ci_m".so; do
            if [ -e "$_ci_f" ]; then
                _ci_out="${_ci_out:+$_ci_out:}$_ci_m"
                break
            fi
        done
    done
}
if [ -n "${GTK_MODULES:-}" ]; then
    _ci_moduli "$GTK_MODULES"
    if [ -n "$_ci_out" ]; then export GTK_MODULES="$_ci_out"; else unset GTK_MODULES; fi
fi
if [ -n "${GTK3_MODULES:-}" ]; then
    _ci_moduli "$GTK3_MODULES"
    if [ -n "$_ci_out" ]; then export GTK3_MODULES="$_ci_out"; else unset GTK3_MODULES; fi
fi
true
"#;

/// L'AppImage usa GTK 2 o 3 sua: i moduli GTK del desktop si filtrano all'avvio.
pub fn filter_gtk_modules(appdir: &Path, linked: &[PathBuf]) {
    if links(linked, "libgtk-3.so") || links(linked, "libgtk-x11-2.0.so") {
        let _ = crate::package::write_hook(&appdir.join("apprun-hooks/compila-installa-moduligtk.sh"), GTK_MODULES_HOOK);
    }
}

/// Caricatori di immagini di glycin (gdk-pixbuf 2.44 e GTK 4 recenti li usano per ogni icona).
/// Ritorna le cartelle di cui linuxdeploy deve mettere le dipendenze.
pub fn add_glycin(appdir: &Path, linked: &[PathBuf], ctx: &Ctx) -> Vec<PathBuf> {
    if !links(linked, "libglycin-") {
        return vec![];
    }
    const LOADERS: &str = "/usr/libexec/glycin-loaders";
    const CONF: &str = "/usr/share/glycin-loaders";
    if !Path::new(CONF).is_dir() {
        let pm = crate::pkgmgr::current();
        let p = pm.missing(&pm.available(&["glycin-loaders".to_string()]));
        if !p.is_empty() {
            crate::install_missing(p, "Installazione dei caricatori di immagini (glycin)", ctx);
        }
    }
    let shim_dir = appdir.join("usr/lib/compila-installa-glycin");
    let shim = shim_dir.join("bwrap");
    use std::os::unix::fs::PermissionsExt;
    let ok = copy_dir(Path::new(LOADERS), &appdir.join("usr/libexec/glycin-loaders"))
        && copy_dir(Path::new(CONF), &appdir.join("usr/share/glycin-loaders"))
        && std::fs::create_dir_all(&shim_dir).is_ok()
        && std::fs::write(&shim, BWRAP_SHIM).is_ok()
        && std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).is_ok()
        && crate::package::write_hook(
            &appdir.join("apprun-hooks/compila-installa-02-immagini.sh"),
            "# crogiolo: caricatori di immagini (glycin) dell'AppImage\n\
             export GLYCIN_DATA_DIR=\"$APPDIR/usr/share\"\n\
             export CI_PATH_SISTEMA=\"${CI_PATH_SISTEMA:-$PATH}\"\n\
             export PATH=\"$APPDIR/usr/lib/compila-installa-glycin:$PATH\"\ntrue\n",
        )
        .is_ok();
    if !ok {
        ctx.line("  ⚠ Caricatori di immagini (glycin) non trovati: icone e immagini potrebbero non vedersi su altri PC.");
        return vec![];
    }
    ctx.line("  Caricatori di immagini di GNOME (glycin) inclusi: icone e immagini si vedono anche dove mancano.");
    let mut v: Vec<PathBuf> = std::fs::read_dir(appdir.join("usr/libexec/glycin-loaders"))
        .map(|r| r.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect())
        .unwrap_or_default();
    v.sort();
    v
}

fn copy_dir(from: &Path, to: &Path) -> bool {
    from.is_dir()
        && std::fs::create_dir_all(to).is_ok()
        && std::process::Command::new("cp")
            .arg("-rL")
            .arg(from.join("."))
            .arg(to)
            .status()
            .is_ok_and(|s| s.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moduli_gtk_del_desktop() {
        let d = std::env::temp_dir().join(format!("ci-moduligtk-{}", std::process::id()));
        let m = d.join("usr/lib/x86_64-linux-gnu/gtk-3.0/modules");
        std::fs::create_dir_all(&m).unwrap();
        std::fs::write(m.join("libmio-modulo.so"), "").unwrap();
        let run = |v: &str| {
            let o = std::process::Command::new("/bin/sh")
                .args(["-euc", &format!("{GTK_MODULES_HOOK}echo \"${{GTK_MODULES-tolta}} ${{GTK3_MODULES-tolta}}\"")])
                .env("APPDIR", &d)
                .env("GTK_MODULES", v)
                .env("GTK3_MODULES", v)
                .env("PATH", "")
                .current_dir(&d)
                .output();
            o.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
        };
        assert_eq!(run("xapp-gtk3-module"), "tolta tolta");
        assert_eq!(run("gail:mio-modulo:/usr/lib/x.so:xapp-gtk3-module"), "mio-modulo mio-modulo");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn percorsi_scritti_nelle_librerie() {
        let v = absolute_paths(b"\x7fELF\0/usr/lib/x86_64-linux-gnu/webkit2gtk-4.1/\0ciao\0/usr/lib/%s\0/etc/x\0");
        assert_eq!(v.into_iter().collect::<Vec<_>>(), ["/usr/lib/x86_64-linux-gnu/webkit2gtk-4.1"]);
    }

    #[test]
    fn schemi_nominati() {
        assert_eq!(
            schema_ids("<schemalist><schema gettext-domain=\"x\" id=\"org.x.favorites\" path='/a/'/><schema id='org.b'>"),
            ["org.x.favorites", "org.b"]
        );
        let mut w = HashSet::new();
        let known = HashSet::from(["org.x.apps.favorites".to_string(), "org.b".to_string()]);
        dotted_words(b"\0\x01org.x.apps.favorites\0%s: foo\0org.altro\0", &known, &mut w);
        assert_eq!(w, HashSet::from(["org.x.apps.favorites".to_string()]));
    }

    /// Il finto bwrap avvia il caricatore dell'AppImage con i soli argomenti suoi.
    #[test]
    fn finto_bwrap() {
        use std::os::unix::fs::PermissionsExt;
        let d = std::env::temp_dir().join(format!("ci-bwrap-{}", std::process::id()));
        let l = d.join("usr/libexec/glycin-loaders/2+");
        std::fs::create_dir_all(&l).unwrap();
        let x = |p: &Path, t: &str| {
            std::fs::write(p, t).unwrap();
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        x(&l.join("glycin-svg"), "#!/bin/sh\necho \"$#:$*\"\n");
        x(&d.join("bwrap"), BWRAP_SHIM);
        let run = |args: &[&str]| {
            let o = std::process::Command::new("sh").arg(d.join("bwrap")).args(args).env("APPDIR", &d).output().unwrap();
            (o.status.code(), String::from_utf8_lossy(&o.stdout).trim().to_string())
        };
        let ld = "/usr/libexec/glycin-loaders/2+/glycin-svg";
        assert_eq!(run(&["--unshare-all", "--ro-bind", ld, ld, "--seccomp", "20", ld, "--dbus-fd", "19"]), (Some(0), "2:--dbus-fd 19".into()));
        assert_eq!(run(&["--tmpfs", "/tmp-home", "/usr/bin/true"]).0, Some(0));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Prova a mano: CI_ROOT=<staging> CI_APPDIR=<AppDir>, nel contenitore.
    #[test]
    #[ignore]
    fn icone_da_pacchetti() {
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = Ctx::new(tx, Default::default());
        let n = add_icons(Path::new(&std::env::var("CI_ROOT").unwrap()), Path::new(&std::env::var("CI_APPDIR").unwrap()), &ctx);
        for m in rx.try_iter() {
            if let crate::runner::Msg::Line(l) = m {
                println!("{l}");
            }
        }
        println!("icone: {n}");
    }
}
