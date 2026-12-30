//! Ricette di altre distribuzioni (Arch, AUR, Flathub, Fedora, nixpkgs, Gentoo, Linux From Scratch):
//! quando Debian e Ubuntu non hanno il programma, dicono quali librerie gli servono e con quali
//! opzioni si compila. Si leggono come testo e basta: niente di quello che contengono viene eseguito,
//! e delle opzioni si tengono solo quelle con una forma semplice. Si scarica solo la ricetta di quel
//! programma, una fonte per volta, e solo se la compilazione si è fermata.
use std::path::Path;

use crate::detect::BuildSystem;
use crate::pkgmgr::Pm;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Origin {
    Arch,
    Aur,
    Flathub,
    Fedora,
    Nix,
    Gentoo,
    Lfs,
}

impl Origin {
    pub const ALL: [Origin; 7] = [Origin::Arch, Origin::Flathub, Origin::Aur, Origin::Fedora, Origin::Nix, Origin::Gentoo, Origin::Lfs];

    pub fn label(self) -> &'static str {
        match self {
            Origin::Arch => "Arch Linux",
            Origin::Aur => "AUR (Arch)",
            Origin::Flathub => "Flathub",
            Origin::Fedora => "Fedora",
            Origin::Nix => "nixpkgs",
            Origin::Gentoo => "Gentoo",
            Origin::Lfs => "Linux From Scratch",
        }
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct Recipe {
    pub version: String,
    /// Nomi delle dipendenze come li scrive quella distribuzione.
    pub names: Vec<String>,
    pub options: Vec<String>,
}

/// Una ricetta non supera qualche decina di KB: oltre è una pagina sbagliata.
const MAX_BYTES: &str = "600000";

fn get(url: &str) -> Option<String> {
    let o = std::process::Command::new("curl")
        .args(["-fsSL", "--proto", "=https", "--proto-redir", "=https", "--max-time", "20", "--max-filesize", MAX_BYTES, url])
        .output()
        .ok()?;
    (o.status.success() && !o.stdout.is_empty()).then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

/// Solo nomi di pacchetto normali finiscono in un indirizzo.
fn plain(n: &str) -> bool {
    !n.is_empty() && n.len() < 80 && !n.starts_with(['.', '-']) && n.chars().all(|c| c.is_ascii_alphanumeric() || "+-._".contains(c))
}

/// Nome dell'applicazione su Flathub: quello del file .desktop o dei metadati del progetto.
pub fn app_ids(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for p in crate::package::list_files(dir) {
        let n = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let Some(id) = [".metainfo.xml", ".appdata.xml", ".desktop"].iter().find_map(|e| n.trim_end_matches(".in").trim_end_matches(".cmake").strip_suffix(e)) else { continue };
        if id.split('.').count() >= 3 && plain(id) && !v.iter().any(|x| x == id) {
            v.push(id.to_string());
        }
    }
    v.truncate(3);
    v
}

/// Scarica e legge la ricetta del programma da una fonte. `names`: nomi possibili, dal più probabile.
pub fn fetch(origin: Origin, names: &[String], ids: &[String]) -> Option<Recipe> {
    let names: Vec<String> = names.iter().map(|n| n.to_lowercase()).filter(|n| plain(n)).take(3).collect();
    let first = |f: &dyn Fn(&str) -> Option<String>| names.iter().find_map(|n| f(n));
    const RAW: &str = "https://raw.githubusercontent.com";
    let r = match origin {
        Origin::Arch => pkgbuild(&first(&|n| get(&format!("https://gitlab.archlinux.org/archlinux/packaging/packages/{}/-/raw/main/PKGBUILD", n.replace('+', "plus"))))?),
        Origin::Aur => pkgbuild(&first(&|n| [n.to_string(), format!("{n}-git")].iter().find_map(|n| get(&format!("{RAW}/archlinux/aur/refs/heads/{n}/PKGBUILD"))))?),
        Origin::Flathub => flatpak(&ids.iter().find_map(|i| ["yaml", "yml", "json"].iter().find_map(|e| get(&format!("{RAW}/flathub/{i}/HEAD/{i}.{e}"))))?),
        Origin::Fedora => spec(&first(&|n| get(&format!("https://src.fedoraproject.org/rpms/{n}/raw/rawhide/f/{n}.spec")))?),
        Origin::Nix => nix(&first(&|n| get(&format!("{RAW}/NixOS/nixpkgs/master/pkgs/by-name/{}/{n}/package.nix", n.get(..2)?)))?),
        Origin::Gentoo => ebuild(&first(&gentoo_file)?),
        Origin::Lfs => {
            let index = get("https://www.linuxfromscratch.org/blfs/view/svn/index.html")?;
            blfs(&first(&|n| get(&format!("https://www.linuxfromscratch.org/blfs/view/svn/{}", blfs_page(&index, n)?)))?)
        }
    };
    (!r.names.is_empty() || !r.options.is_empty()).then_some(r)
}

/// In Gentoo i programmi stanno in cartelle per argomento, che non si possono indovinare: si chiede
/// a packages.gentoo.org dov'è, poi si prende la versione più nuova.
fn gentoo_file(n: &str) -> Option<String> {
    gentoo_recipe(n).map(|(_, _, text)| text)
}

/// Cartella («media-gfx/inkscape»), versione e testo della ricetta di Gentoo.
fn gentoo_recipe(n: &str) -> Option<(String, String, String)> {
    let found = get(&format!("https://packages.gentoo.org/packages/search?q={}", n.replace('+', "%2B")))?;
    let at = found.split("/packages/").skip(1).filter_map(|x| x.split(['"', '\'', '?', '<', '#']).next()).find(|x| x.split_once('/').is_some_and(|(c, p)| p == n && plain(c)))?;
    let page = get(&format!("https://packages.gentoo.org/packages/{at}"))?;
    let mut v: Vec<&str> = page.split(&format!("{n}-")).skip(1).filter_map(|x| x.split_once(".ebuild").map(|(v, _)| v)).filter(|v| v.len() < 30 && plain(v) && !v.starts_with("9999")).collect();
    v.sort_by(|a, b| crate::builddep::version_cmp(a, b));
    let version = v.last()?.to_string();
    let text = get(&format!("https://raw.githubusercontent.com/gentoo/gentoo/master/{at}/{n}-{version}.ebuild"))?;
    Some((at.to_string(), version, text))
}

/// Distribuzioni ufficiali di cui si usano le correzioni al codice, non solo gli elenchi.
pub const PATCHED: [Origin; 3] = [Origin::Arch, Origin::Fedora, Origin::Gentoo];

/// Correzioni che una distribuzione conserva accanto alla sua ricetta, nell'ordine in cui le applica,
/// con la versione del programma a cui servono. Solo se `same` accetta la versione.
pub fn patches(origin: Origin, names: &[String], same: impl Fn(&str) -> bool) -> Option<(String, Vec<(String, String)>)> {
    let names: Vec<String> = names.iter().map(|n| n.to_lowercase()).filter(|n| plain(n)).take(3).collect();
    let (version, files, base) = names.iter().find_map(|n| match origin {
        Origin::Arch => {
            let base = format!("https://gitlab.archlinux.org/archlinux/packaging/packages/{}/-/raw/main", n.replace('+', "plus"));
            let t = get(&format!("{base}/PKGBUILD"))?;
            let version = shell_value(&t, "pkgver");
            Some((version.clone(), pkgbuild_patches(&t, n, &version), base))
        }
        Origin::Fedora => {
            let base = format!("https://src.fedoraproject.org/rpms/{n}/raw/rawhide/f");
            let t = get(&format!("{base}/{n}.spec"))?;
            let version = spec(&t).version;
            Some((version.clone(), spec_patches(&t, n, &version), base))
        }
        Origin::Gentoo => {
            let (at, version, t) = gentoo_recipe(n)?;
            let version = version.split("-r").next().unwrap_or(&version).to_string();
            Some((version.clone(), ebuild_patches(&t, n, &version), format!("https://raw.githubusercontent.com/gentoo/gentoo/master/{at}/files")))
        }
        _ => None,
    })?;
    if version.is_empty() || !same(&version) {
        return None;
    }
    let list: Vec<(String, String)> = files.into_iter().take(20).filter_map(|f| get(&format!("{base}/{f}")).map(|t| (f, t))).collect();
    (!list.is_empty()).then_some((version, list))
}

fn is_patch(f: &str) -> bool {
    plain(f) && (f.ends_with(".patch") || f.ends_with(".diff"))
}

fn expand(f: &str, vars: &[(&str, &str)]) -> String {
    vars.iter().fold(f.to_string(), |f, (k, v)| f.replace(k, v))
}

/// Le correzioni elencate tra i file della ricetta. Fuori quelle che Arch toglie invece di mettere («patch -R»).
fn pkgbuild_patches(t: &str, name: &str, version: &str) -> Vec<String> {
    let vars = [("${pkgver}", version), ("$pkgver", version), ("${pkgname}", name), ("$pkgname", name), ("${pkgbase}", name), ("$pkgbase", name)];
    let removed = |f: &str| t.lines().any(|l| l.contains(f) && l.contains("patch ") && l.split_whitespace().any(|w| w.starts_with("-R") || w == "--reverse"));
    array(t, "source").iter().map(|f| expand(f, &vars)).filter(|f| is_patch(f) && !removed(f)).collect()
}

fn spec_patches(t: &str, name: &str, version: &str) -> Vec<String> {
    let vars = [("%{name}", name), ("%{version}", version)];
    t.lines()
        .filter_map(|l| l.trim().strip_prefix("Patch")?.split_once(':'))
        .filter(|(n, _)| n.chars().all(|c| c.is_ascii_digit()))
        // Di una correzione presa da un sito Fedora tiene una copia con lo stesso nome.
        .map(|(_, f)| expand(f.trim().rsplit('/').next().unwrap_or(""), &vars))
        .filter(|f| is_patch(f))
        .collect()
}

fn ebuild_patches(t: &str, name: &str, version: &str) -> Vec<String> {
    let full = format!("{name}-{version}");
    let vars = [("\"", ""), ("${FILESDIR}/", ""), ("${P}", full.as_str()), ("${PN}", name), ("${PV}", version)];
    let t = t.replace("\n\t", "\n");
    array(&t, "PATCHES").iter().map(|f| expand(f, &vars)).filter(|f| is_patch(f)).collect()
}

fn add(v: &mut Vec<String>, n: &str) {
    if plain(n) && n.chars().any(|c| c.is_ascii_alphabetic()) && !v.iter().any(|x| x == n) {
        v.push(n.to_string());
    }
}

/// Opzioni di compilazione nel testo: «-DNOME=valore» e «--enable/disable/with/without-…». Fuori quelle con
/// variabili, comandi o percorsi: valgono solo per quella distribuzione.
fn options(text: &str) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for w in text.split(|c: char| c.is_whitespace() || "\"'(),[]\\".contains(c)) {
        let cmake = w.strip_prefix("-D").is_some_and(|r| r.split_once('=').is_some_and(|(k, x)| !k.is_empty() && !x.is_empty()));
        let configure = ["--enable-", "--disable-", "--with-", "--without-"].iter().any(|p| w.len() > p.len() && w.starts_with(p));
        let simple = w.chars().all(|c| c.is_ascii_alphanumeric() || "-_=.:+".contains(c));
        let name = w.trim_start_matches("-D").split(['=', ':']).next().unwrap_or("");
        let theirs = name.starts_with("CMAKE_") || ["PREFIX", "prefix", "libdir", "RPATH", "DOCDIR", "FLATPAK", "NIX", "TEST", "tests", "werror"].iter().any(|x| name.contains(x));
        if (cmake || configure) && simple && !theirs && !v.iter().any(|x| x == w) {
            v.push(w.to_string());
        }
    }
    v
}

/// Contenuto di «nome=( … )» in uno script bash, senza i commenti. Vale anche «nome+=(».
fn array(text: &str, name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut inside = false;
    for l in text.lines() {
        let l = l.split(" #").next().unwrap_or(l).trim();
        let rest = if inside {
            l
        } else {
            match l.strip_prefix(name).and_then(|r| r.strip_prefix("+=(").or_else(|| r.strip_prefix("=("))) {
                Some(r) => r,
                None => continue,
            }
        };
        if l.starts_with('#') {
            continue;
        }
        let (body, end) = rest.split_once(')').map_or((rest, false), |(b, _)| (b, true));
        inside = !end;
        out.extend(body.split_whitespace().map(|w| w.trim_matches(['"', '\'']).to_string()));
    }
    out
}

fn shell_value(text: &str, name: &str) -> String {
    text.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix('=')).map(|v| v.trim_matches(['"', '\'']).to_string()).filter(|v| !v.contains('$')).unwrap_or_default()
}

fn pkgbuild(t: &str) -> Recipe {
    let mut names = Vec::new();
    for a in ["depends", "makedepends", "depends_x86_64", "makedepends_x86_64"] {
        for w in array(t, a) {
            // «libgtk-3.so» è una libreria già data da un pacchetto dello stesso elenco.
            let n = w.split(['<', '>', '=', ':']).next().unwrap_or("");
            if !n.ends_with(".so") {
                add(&mut names, n);
            }
        }
    }
    let build = t.split_once("\nbuild()").map_or("", |(_, b)| b.split("\n}").next().unwrap_or(""));
    Recipe { version: shell_value(t, "pkgver"), names, options: options(build) }
}

/// Manifesto Flatpak (YAML o JSON): i nomi dei moduli sono le librerie, le opzioni sono quelle
/// dell'ultimo modulo, che è il programma.
fn flatpak(t: &str) -> Recipe {
    let clean = |l: &str| l.trim().trim_start_matches("- ").trim_matches(['{', ',', '"', '\'', ' ']).to_string();
    let mut names = Vec::new();
    let mut last: Vec<String> = Vec::new();
    let mut inside = false;
    for l in t.lines() {
        let c = clean(l);
        let key = c.replace('"', "");
        if let Some(n) = key.strip_prefix("name:") {
            add(&mut names, n.trim());
        }
        if key.starts_with("config-opts:") {
            last.clear();
            inside = !l.contains(']');
            last.extend(options(l));
        } else if inside {
            let item = l.trim_start().starts_with("- ") || l.trim_start().starts_with(['"', '\'', '#']);
            inside = item && !l.contains(']') && !key.contains(": ");
            if inside && !l.trim_start().starts_with('#') {
                last.extend(options(&c));
            }
        }
    }
    // L'ultimo modulo è il programma stesso.
    names.pop();
    Recipe { version: String::new(), names, options: last }
}

fn spec(t: &str) -> Recipe {
    let mut names = Vec::new();
    for l in t.lines() {
        let Some(r) = l.trim().strip_prefix("BuildRequires:") else { continue };
        for w in r.split([' ', '\t', ',']).filter(|w| !w.is_empty() && !w.contains('%') && !w.starts_with(['<', '>', '='])) {
            // «pkgconfig(x)» e «cmake(X)»: il nome che cerca anche il progetto.
            let w = w.trim_end_matches("(x86-64)");
            if let Some((kind, n)) = w.split_once('(') {
                let n = n.trim_end_matches(')');
                if ["pkgconfig", "cmake"].contains(&kind) && plain(n) {
                    names.push(format!("{kind}({n})"));
                }
            } else if !w.starts_with(|c: char| c.is_ascii_digit()) {
                add(&mut names, w);
            }
        }
    }
    names.dedup();
    let build = t.split_once("\n%build").map_or("", |(_, b)| b.split("\n%install").next().unwrap_or(""));
    let version = t.lines().find_map(|l| l.strip_prefix("Version:")).map(|v| v.trim().to_string()).filter(|v| !v.contains('%')).unwrap_or_default();
    Recipe { version, names, options: options(build) }
}

fn nix(t: &str) -> Recipe {
    let mut names = Vec::new();
    let mut inside = false;
    for l in t.lines() {
        let l = l.split('#').next().unwrap_or("").trim();
        if !inside {
            let Some((_, r)) = ["nativeBuildInputs = ", "buildInputs = ", "propagatedBuildInputs = ", "pythonDeps = "].iter().find_map(|k| l.split_once(k)) else { continue };
            inside = r.contains('[') && !r.contains(']') || r.is_empty();
            for w in r.split_once('[').map_or("", |(_, x)| x).split(']').next().unwrap_or("").split_whitespace() {
                add(&mut names, w);
            }
            continue;
        }
        if l.contains(']') {
            inside = l.ends_with('[');
            continue;
        }
        for w in l.split_whitespace().filter(|w| !w.contains(['(', ')', '=', '"', '$'])) {
            add(&mut names, w);
        }
    }
    // (lib.cmakeBool "X" true), (lib.cmakeFeature "X" "y"), (lib.mesonBool "x" false)
    let mut opts = options(t);
    for (kind, yes, no) in [("cmakeBool \"", "ON", "OFF"), ("mesonBool \"", "true", "false"), ("mesonEnable \"", "enabled", "disabled")] {
        for x in t.split(kind).skip(1) {
            let Some((n, r)) = x.split_once('"') else { continue };
            let on = match r.trim_start().split(')').next().unwrap_or("").trim() {
                "true" => yes,
                "false" => no,
                _ => continue,
            };
            opts.extend(options(&format!("-D{n}={on}")));
        }
    }
    let version = t.lines().find_map(|l| l.trim().strip_prefix("version = \"")).and_then(|v| v.split('"').next()).unwrap_or("").to_string();
    Recipe { version, names, options: opts }
}

fn ebuild(t: &str) -> Recipe {
    let mut names = Vec::new();
    let mut inside = false;
    for l in t.lines() {
        let l = l.trim();
        if ["DEPEND", "RDEPEND", "BDEPEND", "COMMON_DEPEND", "CDEPEND"].iter().any(|k| l.strip_prefix(k).is_some_and(|r| r.starts_with("=\"") || r.starts_with("+=\""))) {
            inside = true;
        }
        if !inside {
            continue;
        }
        for w in l.split(|c: char| c.is_whitespace() || c == '"') {
            // «>=dev-libs/boost-1.74:=[python]», «!…» sono conflitti.
            let w = w.trim_start_matches(['>', '<', '=', '~']);
            if let Some((cat, n)) = w.split_once('/').filter(|(c, _)| !c.starts_with('!') && (c.contains('-') || *c == "virtual")) {
                let n = n.split([':', '[', '$']).next().unwrap_or("");
                // Via la revisione e la versione: «med-4.0.0-r1» → «med», «boost-1.74» → «boost».
                let n = n.rsplit_once("-r").filter(|(_, v)| !v.is_empty() && v.chars().all(|c| c.is_ascii_digit())).map_or(n, |(a, _)| a);
                let n = n.rsplit_once('-').filter(|(_, v)| v.starts_with(|c: char| c.is_ascii_digit())).map_or(n, |(a, _)| a);
                // «qtbase-${QT}» ha perso la variabile: resta il trattino.
                let n = n.trim_end_matches('-');
                if plain(cat) {
                    add(&mut names, n);
                }
            }
        }
        inside = l.matches('"').count() != if l.contains("=\"") { 2 } else { 1 };
    }
    Recipe { version: String::new(), names, options: options(t) }
}

/// Le pagine di Linux From Scratch vanno a capo dentro i tag, anche tra «href=» e il valore.
fn one_line(html: &str) -> String {
    html.split_whitespace().collect::<Vec<_>>().join(" ").replace("= \"", "=\"")
}

fn blfs_page(index: &str, name: &str) -> Option<String> {
    one_line(index).split("href=\"").skip(1).find_map(|x| {
        let (href, r) = x.split_once('"')?;
        let page = href.split('#').next()?;
        let file = page.rsplit('/').next()?.strip_suffix(".html")?;
        let ok = file.eq_ignore_ascii_case(name) || r.split_once('>')?.1.split('<').next()?.trim().to_lowercase().rsplit_once('-').is_some_and(|(n, _)| n == name);
        (ok && !page.contains("..") && !page.contains(':') && page.len() < 80).then(|| page.trim_start_matches("./").to_string())
    })
}

fn blfs(t: &str) -> Recipe {
    let t = one_line(t);
    let mut names = Vec::new();
    for section in t.split("<h4").skip(1).filter(|s| {
        let h = s.split("</h4>").next().unwrap_or("");
        h.contains("Required") || h.contains("Recommended")
    }) {
        for x in section.split("href=\"").skip(1) {
            let Some(file) = x.split('"').next().and_then(|h| h.rsplit('/').next()) else { continue };
            // «python-modules.html#pygobject3» raccoglie molti pacchetti: il nome è quello dopo «#».
            let file = match file.split_once('#') {
                Some((f, part)) if f.ends_with("-modules.html") => part,
                Some((f, _)) => f.trim_end_matches(".html"),
                None => file.trim_end_matches(".html"),
            };
            add(&mut names, file);
        }
    }
    let commands: String = t.split("<kbd class=\"command\">").skip(1).filter_map(|x| x.split("</kbd>").next()).collect::<Vec<_>>().join("\n");
    Recipe { version: String::new(), names, options: options(&commands.replace("&amp;", "&")) }
}

/// Delle opzioni si tengono quelle che il progetto dichiara davvero e del suo sistema di compilazione.
pub fn declared_options(options: Vec<String>, sys: BuildSystem, dir: &Path) -> Vec<String> {
    let files: Vec<&str> = match sys {
        BuildSystem::CMake => vec!["CMakeLists.txt", ".cmake"],
        BuildSystem::Meson => vec!["meson_options.txt", "meson.options"],
        BuildSystem::Autotools | BuildSystem::Autogen => vec!["configure", "configure.ac", "configure.in"],
        _ => return vec![],
    };
    let text: String = crate::package::list_files(dir)
        .into_iter()
        .filter(|p| !p.starts_with(crate::detect::BUILD_DIR) && files.iter().any(|f| p.to_string_lossy().ends_with(f)))
        .filter_map(|p| std::fs::read_to_string(dir.join(p)).ok())
        .collect();
    let words: std::collections::HashSet<&str> = text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-').collect();
    let configure = matches!(sys, BuildSystem::Autotools | BuildSystem::Autogen);
    options
        .into_iter()
        .filter(|o| {
            if o.starts_with("-D") == configure || crate::recipe::makes_api_docs(o) {
                return false;
            }
            let n = o.trim_start_matches("-D").split(['=', ':']).next().unwrap_or("");
            if configure {
                let bare = ["--enable-", "--disable-", "--with-", "--without-"].iter().find_map(|p| n.strip_prefix(p)).unwrap_or(n);
                words.iter().any(|w| w.contains(bare))
            } else {
                words.contains(n)
            }
        })
        .collect()
}

/// Una ricetta rimasta indietro porta l'altra versione di Qt (AUR: FreeCAD con Qt 5), e un progetto che
/// le trova tutte e due può mescolarle: valgono solo i pacchetti della versione già installata.
pub fn same_qt(packages: Vec<String>, installed: impl Fn(&str) -> bool) -> Vec<String> {
    let five = |p: &str| p.contains("qt5") || p.starts_with("qt") && p.contains("5-") || p.contains("kf5") || p.contains("pyside2") || p.contains("shiboken2");
    let six = |p: &str| p.contains("qt6") || p.contains("kf6") || p.contains("pyside6") || p.contains("shiboken6");
    match (installed("qtbase5-dev"), installed("qt6-base-dev")) {
        (false, true) => packages.into_iter().filter(|p| !five(p)).collect(),
        (true, false) => packages.into_iter().filter(|p| !six(p)).collect(),
        _ => packages,
    }
}

/// Come potrebbe chiamarsi in Debian il pacchetto di sviluppo di quel nome, dal più probabile. Chi
/// chiama tiene il primo che esiste.
pub fn debian_names(name: &str) -> Vec<String> {
    let low = name.to_lowercase();
    if low == "base-devel" {
        return vec![];
    }
    // «qt6.qtbase» (nixpkgs), «qt6-qtbase-devel» (Fedora), «qtbase» (Gentoo): qt6-base.
    let low = low.strip_prefix("kdepackages.").unwrap_or(&low).trim_end_matches("-devel").trim_end_matches("-dev").replace('.', "-").replace("qt6-qt", "qt6-").replace("qt5-qt", "qt5-");
    if ["gcc", "g++", "make", "git", "binutils", "glibc", "hicolor-icon-theme", "bash", "coreutils", "python", "python3", "rpm", "desktop-file-utils", "appstream"].contains(&low.as_str()) || low.is_empty() {
        return vec![];
    }
    let mut v: Vec<String> = Vec::new();
    for (from, name) in [(Pm::Pacman, low.clone()), (Pm::Dnf, format!("{low}-devel"))] {
        v.extend(crate::known::translate(&name, from, Pm::Apt).map(str::to_string));
    }
    if let Some(q) = low.strip_prefix("qt6-") {
        v.extend([format!("qt6-{q}-dev"), format!("libqt6{}-dev", q.replace('-', "")), format!("qt6-{q}-dev-tools")]);
    } else if let Some(q) = low.strip_prefix("qt5-") {
        v.extend([format!("qt{q}5-dev"), format!("libqt5{q}5-dev"), format!("libqt5{q}-dev")]);
    }
    for p in ["python-", "python3-"] {
        if let Some(m) = low.strip_prefix(p) {
            v.push(format!("python3-{m}"));
        }
    }
    // «opencascade-occt», «coin3d», «libxmu», «hdf5»: con e senza «lib», con e senza numeri in fondo.
    let base = low.strip_prefix("lib").unwrap_or(&low).to_string();
    let short = base.trim_end_matches(|c: char| c.is_ascii_digit() || c == '-').to_string();
    for b in [&base, &short] {
        v.extend([format!("lib{b}-dev"), format!("{b}-dev")]);
    }
    // Framework KDE: «ki18n» → libkf6i18n-dev, o kf6-… nelle versioni recenti.
    if low.starts_with('k') {
        for n in ["6", "5"] {
            v.extend([format!("libkf{n}{}-dev", low.trim_start_matches('k').replace('-', "")), format!("kf{n}-{low}-dev"), format!("libkf{n}{}-dev", low.replace('-', ""))]);
        }
    }
    // Nixpkgs e Gentoo scrivono i moduli Python senza prefisso («ply» in Debian è un altro programma).
    v.push(format!("python3-{low}"));
    // Un programma usato per compilare (doxygen, swig).
    v.push(low);
    let mut seen = std::collections::HashSet::new();
    v.retain(|x| plain(x) && seen.insert(x.clone()));
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn arch() {
        let t = "pkgname=krita\npkgver=5.1.5\ndepends=(kitemviews 'qt5-svg>=5.1' # commento\n         gsl)\nmakedepends=(boost)\noptdepends=('ffmpeg: to save animations')\nprepare() {\n  patch -p1 < a.patch\n}\nbuild() {\n  cmake -B build -S $pkgname-$pkgver \\\n    -DCMAKE_INSTALL_PREFIX=/usr \\\n    -DBUILD_X=ON -DY=\"$(rm -rf x)\" --enable-foo\n}\npackage() {\n -DNO=1\n}\n";
        assert_eq!(pkgbuild(t), Recipe { version: "5.1.5".into(), names: s(&["kitemviews", "qt5-svg", "gsl", "boost"]), options: s(&["-DBUILD_X=ON", "--enable-foo"]) });
    }

    #[test]
    fn flathub_yaml_e_json() {
        let y = "id: org.x.Y\nmodules:\n  - name: opencascade\n    config-opts:\n      - -DOCC=ON\n    sources:\n      - type: git\n  - name: x\n    buildsystem: cmake\n    config-opts:\n      - -DCMAKE_INSTALL_PREFIX=/app\n      # nota -DNO=1\n      - -DUSE_PCL=ON\n    sources:\n      - type: git\n";
        assert_eq!(flatpak(y), Recipe { version: "".into(), names: s(&["opencascade"]), options: s(&["-DUSE_PCL=ON"]) });
        let j = "{\n \"modules\": [\n  { \"name\": \"gsl\",\n    \"config-opts\": [\"--disable-static\"]\n  },\n  {\n   \"name\": \"app\",\n   \"config-opts\": [\n     \"-Dfoo=true\"\n   ],\n   \"sources\": []\n }]}";
        assert_eq!(flatpak(j), Recipe { version: "".into(), names: s(&["gsl"]), options: s(&["-Dfoo=true"]) });
    }

    #[test]
    fn fedora_nix_gentoo_lfs() {
        let f = "Version: 1.2\nBuildRequires:  cmake gcc-c++\nBuildRequires: pkgconfig(eigen3) >= 3.0\nBuildRequires: OCE-devel\nBuildRequires: %{py}\n%build\n%cmake -DA=ON -DB=%{x}\n%install\n";
        assert_eq!(spec(f), Recipe { version: "1.2".into(), names: s(&["cmake", "gcc-c++", "pkgconfig(eigen3)", "OCE-devel"]), options: s(&["-DA=ON"]) });
        let n = "{\n  version = \"1.1.4\";\n  nativeBuildInputs = [\n    cmake\n    qt6.wrapQtAppsHook\n  ];\n  buildInputs = [\n    coin3d # nota\n    qt6.qtbase\n  ]\n  ++ pythonDeps;\n  cmakeFlags = [\n    (lib.cmakeBool \"BUILD_QT6\" true)\n    (lib.cmakeBool \"T\" doCheck)\n  ];\n}";
        assert_eq!(nix(n), Recipe { version: "1.1.4".into(), names: s(&["cmake", "qt6.wrapQtAppsHook", "coin3d", "qt6.qtbase"]), options: s(&["-DBUILD_QT6=ON"]) });
        let g = "RDEPEND=\"\n\t>=dev-libs/boost-1.74:=[python]\n\t!media/x\n\tsci-libs/opencascade:=\n\t>=sci-libs/med-4.0.0-r1\n\t>=dev-qt/qtbase-${QT}:6\n\"\nsrc_configure() {\n -DENABLE_X=OFF -DP=$(usex y)\n}\n";
        assert_eq!(ebuild(g), Recipe { version: "".into(), names: s(&["boost", "opencascade", "med", "qtbase"]), options: s(&["-DENABLE_X=OFF"]) });
        let l = "<h4 class=\"x\">Required</h4><a class=\"xref\" href=\n  \"../x/gegl.html\">g</a><a href=\"../general/python-modules.html#pygobject3\">p</a><h4>Optional</h4><a href=\"../x/aalib.html\">g</a><kbd class=\n\"command\">meson setup --prefix=/usr -Dheadless-tests=disabled -Dbug=no</kbd>";
        assert_eq!(blfs(l), Recipe { version: "".into(), names: s(&["gegl", "pygobject3"]), options: s(&["-Dbug=no"]) });
        assert_eq!(blfs_page("<a href=\n \"xsoft/gimp.html\">Gimp-3.0.4</a>", "gimp").as_deref(), Some("xsoft/gimp.html"));
    }

    #[test]
    fn opzioni_del_progetto() {
        let t = std::env::temp_dir().join(format!("opzioni-{}", std::process::id()));
        std::fs::create_dir_all(&t).unwrap();
        std::fs::write(t.join("CMakeLists.txt"), "option(USE_PCL \"x\" OFF)\n").unwrap();
        assert_eq!(declared_options(s(&["-DUSE_PCL=ON", "-DALTRO=ON", "--enable-x"]), BuildSystem::CMake, &t), ["-DUSE_PCL=ON"]);
        std::fs::remove_dir_all(&t).unwrap();
    }

    /// Scarica davvero: `cargo test ricette_vere -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn ricette_vere() {
        for (o, n, id) in [(Origin::Aur, "mypaint", ""), (Origin::Flathub, "freecad", "org.freecad.FreeCAD"), (Origin::Nix, "freecad", ""), (Origin::Arch, "krita", ""), (Origin::Fedora, "krita", ""), (Origin::Gentoo, "freecad", ""), (Origin::Lfs, "gimp", ""), (Origin::Arch, "gimp", ""), (Origin::Fedora, "okular", ""), (Origin::Gentoo, "okular", ""), (Origin::Gentoo, "gimp", ""), (Origin::Lfs, "okular", ""), (Origin::Lfs, "audacious", "")] {
            println!("{o:?} {n}: {:?}", fetch(o, &s(&[n]), &s(&[id])));
        }
    }

    /// Scarica davvero: `cargo test correzioni_vere -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn correzioni_vere() {
        for o in PATCHED {
            for n in ["inkscape", "krita", "gimp"] {
                println!("{o:?} {n}: {:?}", patches(o, &s(&[n]), |_| true).map(|(v, l)| (v, l.into_iter().map(|(n, t)| (n, t.len())).collect::<Vec<_>>())));
            }
        }
    }

    #[test]
    fn una_sola_qt() {
        let all = s(&["libmed-dev", "libqt5svg5-dev", "qtbase5-dev", "qttools5-dev", "libpyside2-dev", "qt6-svg-dev"]);
        assert_eq!(same_qt(all.clone(), |p| p == "qt6-base-dev"), ["libmed-dev", "qt6-svg-dev"]);
        assert_eq!(same_qt(all.clone(), |p| p == "qtbase5-dev").len(), 5);
        assert_eq!(same_qt(all.clone(), |_| false), all);
    }

    #[test]
    fn nomi_in_debian() {
        let has = |n: &str, d: &str| assert!(debian_names(n).iter().any(|x| x == d), "{n}: {:?}", debian_names(n));
        for (n, d) in [("qt6.qtbase", "qt6-base-dev"), ("qt6-qtsvg-devel", "qt6-svg-dev"), ("libxmu", "libxmu-dev"), ("coin3d", "libcoin3d-dev"), ("hdf5", "libhdf5-dev"), ("python-scipy", "python3-scipy"), ("ki18n", "libkf6i18n-dev"), ("exiv2", "libexiv2-dev"), ("doxygen", "doxygen"), ("glib2", "libglib2.0-dev")] {
            has(n, d);
        }
        assert!(debian_names("base-devel").is_empty());
        assert!(!plain("../x") && !plain("a b") && !plain("a/b"));
    }

    #[test]
    fn correzioni_accanto_alla_ricetta() {
        let arch = "pkgver=1.4.4\nsource=(\"git+https://gitlab.com/x.git#tag=X_${pkgver//./_}\"\n        'poppler_26.05.patch'\n        \"$pkgname-$pkgver-qt.patch\"\n        'https://example.org/remota.patch'\n        'indietro.patch')\nprepare() {\n  patch -Np1 -i \"$srcdir/poppler_26.05.patch\"\n  patch -Rp1 -i ../indietro.patch\n}\n";
        assert_eq!(pkgbuild_patches(arch, "inkscape", "1.4.4"), ["poppler_26.05.patch", "inkscape-1.4.4-qt.patch"]);
        let fedora = "Version:        1.4.4\nPatch:          inkscape-%{version}-poppler-26.08.0.patch\nPatch1: https://example.org/commit/abc.patch\nPatchwork: no.patch\n";
        assert_eq!(spec_patches(fedora, "inkscape", "1.4.4"), ["inkscape-1.4.4-poppler-26.08.0.patch", "abc.patch"]);
        let gentoo = "PATCHES=(\n\t\"${FILESDIR}\"/${P}-poppler.patch\n\t\"${FILESDIR}/${PN}-1.4-gcc.patch\"\n)\n";
        assert_eq!(ebuild_patches(gentoo, "inkscape", "1.4.4"), ["inkscape-1.4.4-poppler.patch", "inkscape-1.4-gcc.patch"]);
    }
}
