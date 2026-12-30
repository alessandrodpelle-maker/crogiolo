//! Come la distro compila lo stesso programma: le opzioni di configurazione e il sistema di
//! compilazione scritti in `debian/rules`. Si usano solo quando la compilazione normale non
//! riesce: quello che la distro disattiva o sceglie è quasi sempre ciò che lì non funziona.

use crate::detect::BuildSystem;
use std::collections::HashMap;
use std::path::Path;

#[derive(Debug, Default, PartialEq)]
pub struct Recipe {
    /// Sistema scelto dalla distro («dh --buildsystem=qmake6»).
    pub system: Option<BuildSystem>,
    pub options: Vec<String>,
}

/// Righe logiche di un makefile: quelle che finiscono con «\» proseguono nella successiva.
fn logical_lines(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for l in text.lines() {
        if let Some(l) = l.strip_suffix('\\') {
            cur.push_str(l);
            cur.push(' ');
        } else {
            cur.push_str(l);
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Sostituisce le variabili note; le altre («$(shell …)», «$(DEB_HOST_MULTIARCH)») restano, e
/// l'opzione che le contiene si scarta.
fn expand(text: &str, vars: &HashMap<String, String>, depth: usize) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(i) = rest.find('$') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let close = match rest.as_bytes().get(1) {
            Some(b'(') => ')',
            Some(b'{') => '}',
            _ => {
                out.push('$');
                rest = &rest[1..];
                continue;
            }
        };
        let Some(end) = rest.find(close) else { break };
        match vars.get(&rest[2..end]) {
            Some(v) if depth > 0 => out.push_str(&expand(v, vars, depth - 1)),
            _ => out.push_str(&rest[..=end]),
        }
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Le variabili di dpkg sull'architettura di questo PC. Vuote su quelle non previste.
fn arch_vars() -> HashMap<String, String> {
    let (arch, triplet) = match std::env::consts::ARCH {
        "x86_64" => ("amd64", "x86_64-linux-gnu"),
        "aarch64" => ("arm64", "aarch64-linux-gnu"),
        _ => return HashMap::new(),
    };
    let mut v = HashMap::new();
    for who in ["HOST", "BUILD"] {
        for (k, x) in [("ARCH", arch), ("ARCH_CPU", arch), ("ARCH_OS", "linux"), ("ARCH_BITS", "64"), ("ARCH_ENDIAN", "little"), ("MULTIARCH", triplet), ("GNU_TYPE", triplet)] {
            v.insert(format!("DEB_{who}_{k}"), x.to_string());
        }
    }
    v
}

/// Una condizione di make («ifeq ($(DEB_HOST_ARCH),amd64)») che dipende solo da valori noti.
/// None quando non si può sapere: valgono allora solo le righe fuori dalla condizione.
fn condition(line: &str, vars: &HashMap<String, String>) -> Option<bool> {
    let line = line.trim();
    let (word, rest) = line.split_at(line.find([' ', '\t', '('])?);
    let equal = match word {
        "ifeq" => true,
        "ifneq" => false,
        _ => return None,
    };
    let mut text = rest.trim().strip_prefix('(')?.strip_suffix(')')?.to_string();
    // Dalle parentesi più interne: variabili note, poi «filter» e «strip».
    for _ in 0..20 {
        let Some(start) = text.rfind("$(") else { break };
        let end = start + text[start..].find(')')?;
        let inner = &text[start + 2..end];
        let value = if let Some((f, args)) = inner.split_once(' ') {
            match f {
                "strip" => args.split_whitespace().collect::<Vec<_>>().join(" "),
                "filter" | "filter-out" => {
                    let (what, from) = args.split_once(',')?;
                    if what.contains('%') {
                        return None;
                    }
                    let what: Vec<&str> = what.split_whitespace().collect();
                    let keep: Vec<&str> = from.split_whitespace().filter(|w| what.contains(w) == (f == "filter")).collect();
                    keep.join(" ")
                }
                _ => return None,
            }
        } else {
            vars.get(inner).filter(|v| !v.contains('$'))?.clone()
        };
        text.replace_range(start..=end, &value);
    }
    let (a, b) = text.split_once(',')?;
    (!text.contains('$')).then(|| (a.trim() == b.trim()) == equal)
}

/// Parole di un comando, con le virgolette della shell.
fn words(text: &str) -> Vec<String> {
    let (mut out, mut cur, mut quote, mut any) = (Vec::new(), String::new(), None, false);
    for c in text.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => cur.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                any = true;
            }
            None if c.is_whitespace() => {
                if any || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                any = false;
            }
            None => cur.push(c),
        }
    }
    if any || !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Opzione utile fuori dalla distro? Le cartelle di installazione le decide l'app.
fn useful(opt: &str, sys: BuildSystem) -> bool {
    if opt.contains(['$', '`', '(', ')', ';', '|', '&']) {
        return false;
    }
    let name = opt.split(['=', ':']).next().unwrap_or("");
    let value = opt.split_once('=').map_or("", |(_, v)| v);
    // Una cartella di sistema che configure chiede e da sé non trova
    // («--with-cups-serverbin-dir=/usr/lib/cups») serve anche qui.
    let system_dir = matches!(sys, BuildSystem::Autotools | BuildSystem::Autogen) && name.starts_with("--with-") && name.ends_with("dir") && value.starts_with("/usr/");
    // Gli altri percorsi della distro qui non valgono.
    // Così pure dati di un altro pacchetto già installato («-Ducd_path=/usr/share/unicode»).
    let lower = name.to_lowercase();
    let data_path = value.starts_with("/usr/share/")
        && !["install", "prefix", "doc", "man", "data", "locale", "icon", "help"].iter().any(|n| lower.contains(n))
        && Path::new(value).exists();
    if system_dir || data_path && opt.starts_with('-') {
        return true;
    }
    if value.starts_with('/') || value.contains("debian/") || value.starts_with("..") {
        return false;
    }
    match sys {
        BuildSystem::CMake => {
            opt.starts_with("-D")
                && opt.contains('=')
                && !["CMAKE_INSTALL", "CMAKE_BUILD_TYPE", "CMAKE_VERBOSE", "TOOLCHAIN", "BUILD_TESTING", "LIB_SUFFIX", "FLAGS"].iter().any(|n| name.contains(n))
        }
        BuildSystem::Meson => {
            opt.starts_with("-D")
                && opt.contains('=')
                && !["-Dprefix", "-Dbuildtype", "-Dwerror", "-Ddebug", "-Doptimization", "dir"].iter().any(|n| name == *n || (*n == "dir" && name.ends_with(n)))
        }
        BuildSystem::Autotools | BuildSystem::Autogen => {
            // «LIBS=-ljack -lrtaudio»: librerie che il progetto non aggiunge da sé.
            (name == "LIBS" && !value.is_empty() && value.split_whitespace().all(|w| w.starts_with("-l")))
                || ["--enable-", "--disable-", "--with-", "--without-"].iter().any(|p| opt.starts_with(p))
                && !["silent-rules", "maintainer-mode", "dependency-tracking", "rpath"].iter().any(|n| name.ends_with(n))
        }
        BuildSystem::QMake => {
            !opt.starts_with('-')
                && opt.contains('=')
                && !["PREFIX", "DIR", "PATH", "FLAGS", "VERSION"].iter().any(|n| name.to_uppercase().contains(n))
        }
        _ => false,
    }
}

fn system_named(name: &str) -> Option<BuildSystem> {
    Some(match name.split('+').next().unwrap_or(name) {
        "cmake" => BuildSystem::CMake,
        "meson" => BuildSystem::Meson,
        "autoconf" => BuildSystem::Autotools,
        "qmake" | "qmake6" | "qmake_qt4" => BuildSystem::QMake,
        "makefile" => BuildSystem::Makefile,
        "pybuild" => BuildSystem::Python,
        "cargo" => BuildSystem::Cargo,
        "golang" => BuildSystem::Go,
        _ => return None,
    })
}

/// Legge debian/rules. `sys` è il sistema in uso: valgono solo le opzioni scritte per quello
/// (o per quello scelto dalla distro, se è un altro).
pub fn parse(rules: &str, sys: BuildSystem) -> Recipe {
    let mut vars: HashMap<String, String> = HashMap::new();
    // Condizioni aperte (ifeq/ifdef): vera, falsa o sconosciuta.
    let mut open: Vec<Option<bool>> = Vec::new();
    let arch = arch_vars();
    let mut commands: Vec<String> = Vec::new();
    for l in logical_lines(rules) {
        let t = l.trim();
        let active = open.iter().all(|c| *c == Some(true));
        if l.starts_with('\t') {
            if active {
                commands.push(t.trim_start_matches(['@', '-']).to_string());
            }
            continue;
        }
        let first = t.split([' ', '\t', '(']).next().unwrap_or("");
        match first {
            "ifeq" | "ifneq" | "ifdef" | "ifndef" => {
                let mut known = arch.clone();
                known.extend(vars.iter().map(|(k, v)| (k.clone(), v.clone())));
                open.push(condition(t, &known));
            }
            "else" => {
                if let Some(c) = open.last_mut() {
                    // «else ifeq …»: non si segue.
                    *c = if t == "else" { c.map(|v| !v) } else { c.filter(|v| *v).map(|_| false) };
                }
            }
            "endif" => {
                open.pop();
            }
            _ => {
                let t = t.strip_prefix("export ").unwrap_or(t);
                let Some((name, value)) = t.split_once('=') else { continue };
                let (name, add) = match name.strip_suffix('+') {
                    Some(n) => (n, true),
                    None => (name.trim_end_matches([':', '?']), false),
                };
                let name = name.trim();
                if t.starts_with('#') || !active || name.is_empty() || name.contains([' ', ':', '$', '%']) {
                    continue;
                }
                let e = vars.entry(name.to_string()).or_default();
                if add {
                    e.push(' ');
                    e.push_str(value.trim());
                } else {
                    *e = value.trim().to_string();
                }
            }
        }
    }
    let mut commands: Vec<Vec<String>> = commands.iter().map(|c| words(&expand(c, &vars, 4))).collect();
    // «-D nome=valore» è un'opzione sola.
    for c in &mut commands {
        while let Some(i) = c.iter().position(|w| w == "-D").filter(|i| i + 1 < c.len()) {
            let value = c.remove(i + 1);
            c[i] = format!("-D{value}");
        }
    }
    let mut recipe = Recipe::default();
    for c in commands.iter().filter(|c| c.iter().any(|w| w.starts_with("dh"))) {
        for (i, w) in c.iter().enumerate() {
            let named = w.strip_prefix("--buildsystem=").or_else(|| w.strip_prefix("-S").filter(|n| !n.is_empty())).or_else(|| {
                (w == "--buildsystem" || w == "-S").then(|| c.get(i + 1).map(String::as_str)).flatten()
            });
            if recipe.system.is_none() {
                recipe.system = named.and_then(system_named);
            }
        }
    }
    let sys = recipe.system.unwrap_or(sys);
    // Solo il primo comando: gli altri compilano varianti (senza grafica, statica…).
    let conf = commands.iter().find(|c| {
        c.iter().any(|w| w == "dh_auto_configure" || w.ends_with("/configure") || w == "cmake" || w == "meson" || w.starts_with("qmake"))
    });
    for w in conf.into_iter().flatten() {
        if useful(w, sys) && !recipe.options.contains(w) {
            recipe.options.push(w.clone());
        }
    }
    // Definizioni che il progetto lascia decidere a chi compila (il suono con ALSA o JACK).
    if matches!(sys, BuildSystem::Autotools | BuildSystem::Autogen) {
        let defines: Vec<String> = ["CPPFLAGS", "CFLAGS", "CXXFLAGS"]
            .iter()
            .filter_map(|n| vars.get(&format!("DEB_{n}_MAINT_APPEND")))
            .flat_map(|v| words(&expand(v, &vars, 4)))
            .filter(|w| w.starts_with("-D") && !w.contains(['$', '`', '/', '"', '\'', ' ']) && !w.contains("FORTIFY"))
            .collect();
        if !defines.is_empty() {
            recipe.options.push(format!("CPPFLAGS={}", defines.join(" ")));
        }
    }
    recipe
}

/// Variabili che la distro esporta per tutta la compilazione («export PROG_UNZIP = bunzip2»),
/// senza quelle che riguardano solo il suo pacchetto.
pub fn exports(rules: &str) -> Vec<(String, String)> {
    let mut depth = 0usize;
    let mut out: Vec<(String, String)> = Vec::new();
    for l in logical_lines(rules) {
        let t = l.trim();
        match t.split([' ', '\t', '(']).next().unwrap_or("") {
            "ifeq" | "ifneq" | "ifdef" | "ifndef" => depth += 1,
            "endif" => depth = depth.saturating_sub(1),
            "export" if depth == 0 && !l.starts_with('\t') => {
                let Some((name, value)) = t["export".len()..].split_once('=') else { continue };
                let (name, value) = (name.trim_end_matches([':', '?']).trim(), value.trim());
                let private = ["DEB", "DH_", "DPKG", "PYBUILD", "QT_SELECT", "LC_", "LANG", "HOME", "PATH", "PYTHONPATH", "CFLAGS", "CXXFLAGS", "CPPFLAGS", "LDFLAGS", "CC", "CXX"];
                if value.is_empty()
                    || value.contains(['$', '`', '\'', '"', '/'])
                    || private.iter().any(|p| name.starts_with(p))
                    || !name.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
                {
                    continue;
                }
                out.push((name.to_string(), value.to_string()));
            }
            _ => {}
        }
    }
    out
}

/// Script che stanno nei sorgenti del progetto e che la distro esegue per configurare o compilare
/// («override_dh_auto_build: dh_auto_build; ./packdata.sh»).
pub fn project_scripts(rules: &str, dir: &Path) -> Vec<String> {
    const TARGETS: [&str; 6] = [
        "override_dh_auto_configure", "override_dh_auto_build", "execute_before_dh_auto_configure", "execute_after_dh_auto_configure",
        "execute_before_dh_auto_build", "execute_after_dh_auto_build",
    ];
    let mut inside = false;
    let mut out: Vec<String> = Vec::new();
    for l in logical_lines(rules) {
        let Some(cmd) = l.strip_prefix('\t') else {
            if let Some((name, _)) = l.split_once(':') {
                inside = name.split_whitespace().any(|n| TARGETS.contains(&n));
            }
            continue;
        };
        let cmd = cmd.trim().trim_start_matches(['@', '-']).trim();
        if !inside || cmd.contains(['$', '`', ';', '|', '&', '>', '<']) || cmd.contains("..") {
            continue;
        }
        let w: Vec<&str> = cmd.split_whitespace().collect();
        let script = match w[..] {
            ["sh" | "bash" | "python3" | "perl", s, ..] => s,
            [s, ..] if s.starts_with("./") => s,
            _ => continue,
        };
        let name = script.trim_start_matches("./");
        if name.starts_with(['/', '-']) || name.starts_with("debian/") || matches!(name, "configure" | "autogen.sh" | "bootstrap") {
            continue;
        }
        if dir.join(name).is_file() && !out.iter().any(|o| o == cmd) {
            out.push(cmd.to_string());
        }
    }
    out
}

/// Comandi con cui la distro mette da sé i file al loro posto («override_dh_auto_install:
/// install -D prog.py $(CURDIR)/debian/prog/usr/games/prog»), con `dest` al posto della cartella
/// del pacchetto. Valgono solo quelli che scrivono lì dentro.
pub fn install_commands(rules: &str, dest: &str) -> Vec<String> {
    const TARGETS: [&str; 5] = ["override_dh_auto_install", "override_dh_install", "execute_after_dh_auto_install", "execute_after_dh_install", "install"];
    let mut vars: HashMap<String, String> = HashMap::new();
    let mut inside = false;
    let mut depth = 0usize;
    let mut out = Vec::new();
    for l in logical_lines(rules) {
        let t = l.trim();
        if let Some(cmd) = l.strip_prefix('\t') {
            if !inside || depth > 0 {
                continue;
            }
            let cmd = expand(cmd.trim().trim_start_matches(['@', '-']), &vars, 4);
            let first = cmd.split_whitespace().next().unwrap_or("");
            if !["install", "cp", "mkdir", "ln", "mv", "make", "$(MAKE)", "${MAKE}"].contains(&first) {
                continue;
            }
            let cmd: String = cmd.replace("$(MAKE)", "make").replace("${MAKE}", "make").replace("${CURDIR}", "$(CURDIR)");
            // «$(CURDIR)/debian/<pacchetto>/usr/…» e «debian/<pacchetto>/usr/…» diventano `dest`.
            let cmd = cmd.replace("$(CURDIR)/", "").replace("$(CURDIR)", ".");
            let mut line = String::new();
            let mut hit = false;
            let mut rest = cmd.as_str();
            while let Some(i) = rest.find("debian/") {
                let after = &rest[i + 7..];
                let name = after.split(|c: char| c == '/' || c.is_whitespace() || c == '"' || c == '\'').next().unwrap_or("");
                let next = &after[name.len()..];
                line.push_str(&rest[..i]);
                if !name.contains('.') && (next.is_empty() || next.starts_with(['/', ' ', '"', '\''])) && !name.is_empty() {
                    line.push_str(dest);
                    hit = true;
                    rest = next;
                } else {
                    line.push_str("debian/");
                    rest = after;
                }
            }
            line.push_str(rest);
            // Variabili rimaste, percorsi del sistema o comandi in più: non si eseguono.
            let outside = words(&line).iter().any(|w| (w.starts_with('/') || w.contains("=/")) && !w.contains(dest) || w.contains(".."));
            if hit && !outside && !line.contains(['$', '`', ';', '|', '&', '>', '<']) {
                out.push(line);
            }
            continue;
        }
        match t.split([' ', '\t', '(']).next().unwrap_or("") {
            "ifeq" | "ifneq" | "ifdef" | "ifndef" => depth += 1,
            "endif" => depth = depth.saturating_sub(1),
            _ => {
                if let Some((name, value)) = t.strip_prefix("export ").unwrap_or(t).split_once('=')
                    && !name.trim_end_matches([':', '?', ' ']).contains([' ', ':', '$', '%', '#'])
                {
                    vars.insert(name.trim_end_matches([':', '?', ' ']).to_string(), value.trim().to_string());
                } else if let Some((name, _)) = t.split_once(':') {
                    inside = name.split_whitespace().any(|n| TARGETS.contains(&n));
                }
            }
        }
    }
    out
}

/// Il progetto ha davvero i file di questo sistema di compilazione? Ritorna quello giusto
/// (un configure ancora da creare vuol dire [`BuildSystem::Autogen`]).
pub fn available(sys: BuildSystem, dir: &Path) -> Option<BuildSystem> {
    let has = |f: &str| dir.join(f).exists();
    match sys {
        BuildSystem::CMake if has("CMakeLists.txt") => Some(sys),
        BuildSystem::Meson if has("meson.build") => Some(sys),
        BuildSystem::Autotools if has("configure") => Some(sys),
        BuildSystem::Autotools if has("configure.ac") || has("configure.in") => Some(BuildSystem::Autogen),
        BuildSystem::QMake if crate::detect::qmake_project(dir).is_some() => Some(sys),
        BuildSystem::Makefile if has("Makefile") || has("makefile") || has("GNUmakefile") => Some(sys),
        BuildSystem::Python if has("pyproject.toml") || has("setup.py") => Some(sys),
        BuildSystem::Cargo if has("Cargo.toml") => Some(sys),
        BuildSystem::Go if has("go.mod") => Some(sys),
        _ => None,
    }
}

/// Opzione che genera la documentazione per chi programma (Doxygen, gtk-doc): la distro la mette in
/// un pacchetto a parte, in un'AppImage non serve e può costare più della compilazione (QGIS).
pub fn makes_api_docs(option: &str) -> bool {
    let low = option.trim_start_matches("-D").trim_start_matches('-').to_lowercase().replace('-', "_");
    let (name, value) = low.split_once('=').unwrap_or((&low, "yes"));
    let name = name.split(':').next().unwrap_or(name);
    let on = !["off", "no", "false", "0", "disabled"].contains(&value) && !name.starts_with("disable_") && !name.starts_with("without_");
    let words: Vec<&str> = name.split('_').collect();
    on && (words.iter().any(|w| ["apidoc", "apidocs", "doxygen", "qhp", "gtkdoc"].contains(w))
        || words.windows(2).any(|w| matches!(w, ["api" | "gtk", "doc" | "docs"])))
}

/// meson si ferma sulle opzioni che non conosce: si tengono quelle che il progetto dichiara.
pub fn known_options(options: Vec<String>, sys: BuildSystem, dir: &Path) -> Vec<String> {
    let options: Vec<String> = options.into_iter().filter(|o| !makes_api_docs(o)).collect();
    if sys != BuildSystem::Meson {
        return options;
    }
    let declared = ["meson_options.txt", "meson.options"].iter().filter_map(|f| std::fs::read_to_string(dir.join(f)).ok()).collect::<String>();
    options
        .into_iter()
        .filter(|o| {
            let n = o.trim_start_matches("-D").split('=').next().unwrap_or("");
            declared.contains(&format!("'{n}'")) || declared.contains(&format!("\"{n}\""))
        })
        .collect()
}

/// Il progetto CMake si compila ancora con Qt 5 se non glielo si chiede («option(BUILD_WITH_QT6
/// "…" OFF)», Krita), ma la distro usa Qt 6 e qui ci sono le sue librerie: le opzioni della
/// distro che parlano di Qt 6, o almeno quella del progetto.
pub fn qt6_options(cmake: &str, distro: &[String]) -> Vec<String> {
    let switch = crate::prescan::calls(cmake, "option", true).into_iter().find_map(|a| {
        let name = a.split_whitespace().next()?.to_string();
        let off = a.trim_end().rsplit(char::is_whitespace).next().is_some_and(|v| v.eq_ignore_ascii_case("off"));
        (name.to_uppercase().contains("QT6") && off).then_some(name)
    });
    let Some(name) = switch else { return vec![] };
    let theirs: Vec<String> = distro.iter().filter(|o| o.starts_with("-D") && o.to_uppercase().contains("QT6")).cloned().collect();
    if theirs.iter().any(|o| o.starts_with(&format!("-D{name}="))) { theirs } else { vec![format!("-D{name}=ON")] }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qt6_spento_di_norma() {
        let cmake = "option(BUILD_WITH_QT6 \"Build against Qt 6\" OFF)\noption(X \"y\" ON)\n";
        let distro: Vec<String> = ["-DBUILD_WITH_QT6=ON", "-DFOUNDATION_BUILD=OFF", "-DALLOW_UNSTABLE=QT6"].map(String::from).to_vec();
        assert_eq!(qt6_options(cmake, &distro), ["-DBUILD_WITH_QT6=ON", "-DALLOW_UNSTABLE=QT6"]);
        assert_eq!(qt6_options(cmake, &[]), ["-DBUILD_WITH_QT6=ON"]);
        assert!(qt6_options("option(USE_QT6 \"x\" ON)", &distro).is_empty());
    }

    #[test]
    fn legge_le_opzioni_della_distro() {
        let t = "#!/usr/bin/make -f\nexport DEB_BUILD_MAINT_OPTIONS = hardening=+all\nCONF = -DWITH_X=OFF \\\n  -DCMAKE_INSTALL_LIBDIR=lib/$(DEB_HOST_MULTIARCH)\nifeq ($(DEB_HOST_ARCH),armhf)\nCONF += -DARM=ON\nendif\nCONF += -DNAME=\"a b\" -DK=$(shell date)\n%:\n\tdh $@\noverride_dh_auto_configure:\n\tdh_auto_configure -- $(CONF) -DCMAKE_BUILD_TYPE=None -DQT6=ON\n";
        let r = parse(t, BuildSystem::CMake);
        assert_eq!(r, Recipe { system: None, options: vec!["-DWITH_X=OFF".into(), "-DNAME=a b".into(), "-DQT6=ON".into()] });
    }

    #[test]
    fn opzioni_con_lo_spazio() {
        let t = "override_dh_auto_configure:\n\tdh_auto_configure -- -D patched-vte=true -Dx=false\n";
        assert_eq!(parse(t, BuildSystem::Meson).options, ["-Dpatched-vte=true", "-Dx=false"]);
    }

    #[test]
    fn variabili_esportate_dalla_distro() {
        let t = "export DEB_BUILD_MAINT_OPTIONS = hardening=+all\nexport PROG_UNZIP = bunzip2\nexport V:=$(X)\n%:\n\tdh $@\n";
        assert_eq!(exports(t), [("PROG_UNZIP".to_string(), "bunzip2".to_string())]);
    }

    #[test]
    fn definizioni_e_librerie_della_distro() {
        let t = "export DEB_CPPFLAGS_MAINT_APPEND = -D__UNIX_JACK__ -D_FORTIFY_SOURCE=2\noverride_dh_auto_configure:\n\tdh_auto_configure -- LIBS='-ljack -lrtaudio'\n";
        assert_eq!(parse(t, BuildSystem::Autotools).options, ["LIBS=-ljack -lrtaudio", "CPPFLAGS=-D__UNIX_JACK__"]);
        assert!(parse(t, BuildSystem::CMake).options.is_empty());
    }

    #[test]
    fn documentazione_per_programmatori() {
        for o in ["-DWITH_APIDOC=TRUE", "-DGENERATE_QHP=TRUE", "--enable-gtk-doc", "-Dgtk_doc=true", "-DBUILD_API_DOCS:BOOL=ON"] {
            assert!(super::makes_api_docs(o), "{o}");
        }
        for o in ["-DWITH_APIDOC=FALSE", "--disable-gtk-doc", "-DWITH_3D=TRUE", "-DBUILD_DOC=ON", "-DAPI_KEY=x"] {
            assert!(!super::makes_api_docs(o), "{o}");
        }
    }

    #[test]
    fn sistema_scelto_dalla_distro() {
        let t = "%:\n\tdh $@ --buildsystem=qmake6\n\noverride_dh_auto_configure:\n\tdh_auto_configure -- VERSION=$(V) PREFIX=/usr CONFIG+=no_docks\n";
        let r = parse(t, BuildSystem::CMake);
        assert_eq!(r, Recipe { system: Some(BuildSystem::QMake), options: vec!["CONFIG+=no_docks".into()] });
        let t = "%:\n\tdh $@ -Smeson\noverride_dh_auto_configure:\n\t./configure --prefix=/usr --disable-foo\n";
        assert_eq!(parse(t, BuildSystem::Autotools).system, Some(BuildSystem::Meson));
        assert_eq!(parse("a:\n\tdh_auto_configure -- --with-cups-serverbin-dir=/usr/lib/cups --with-x=/opt/y\n", BuildSystem::Autogen).options, ["--with-cups-serverbin-dir=/usr/lib/cups"]);
        assert_eq!(parse("a:\n\t./configure --prefix=/usr --disable-foo --with-x=/usr\n", BuildSystem::Autotools).options, ["--disable-foo"]);
    }

    #[test]
    fn installazione_della_distro() {
        let t = "B=debian/bam\n%:\n\tdh $@\n\noverride_dh_auto_install:\n\tdh_auto_install\n\tinstall -D bam.py $(CURDIR)/debian/bam/usr/games/bam\n\tmake install-mo PREFIX=$(CURDIR)/debian/bam\n\tcp -a data $(B)/usr/share/bam\n\tcp /etc/passwd debian/bam/x\n\tinstall $(X) debian/bam\nclean:\n\tcp a debian/bam\n";
        assert_eq!(
            install_commands(t, "/t"),
            ["install -D bam.py /t/usr/games/bam", "make install-mo PREFIX=/t", "cp -a data /t/usr/share/bam"]
        );
    }

    #[test]
    fn script_del_progetto() {
        let d = std::env::temp_dir().join(format!("ci-script-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("packdata.sh"), "").unwrap();
        let r = "override_dh_auto_build:\n\tdh_auto_build\n\tcd man ; docbook x | gzip > y\n\t./packdata.sh\n\t./manca.sh\n\noverride_dh_clean:\n\tsh packdata.sh via\n";
        assert_eq!(super::project_scripts(r, &d), ["./packdata.sh"]);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    #[cfg(target_arch = "x86_64")]
    fn opzioni_dentro_le_condizioni() {
        let t = "override_dh_auto_configure:\nifneq ($(filter $(DEB_HOST_ARCH_CPU), amd64 i386),)\n\tdh_auto_configure -- -DWITH_QT5=TRUE\nelse\n\tdh_auto_configure -- -DX=0 -DWITH_QT5=TRUE\nendif\n";
        assert_eq!(parse(t, BuildSystem::CMake).options, ["-DWITH_QT5=TRUE"]);
        let v = arch_vars();
        assert_eq!(condition("ifeq ($(DEB_HOST_ARCH),armhf)", &v), Some(false));
        assert_eq!(condition("ifeq (,$(filter nocheck,$(DEB_BUILD_OPTIONS)))", &v), None);
        assert_eq!(condition("ifneq (,$(filter $(DEB_HOST_ARCH_OS),linux kfreebsd))", &v), Some(true));
        assert_eq!(condition("ifdef X", &v), None);
        let t = "ifeq ($(shell x),y)\nCONF=-DA=1\nelse\nCONF=-DA=2\nendif\na:\n\tdh_auto_configure -- $(CONF) -DB=1\n";
        assert_eq!(parse(t, BuildSystem::CMake).options, ["-DB=1"]);
        let t = "ifeq ($(DEB_HOST_ARCH),armhf)\nCONF=-DA=1\nelse ifeq ($(DEB_HOST_ARCH),amd64)\nCONF=-DA=2\nelse\nCONF=-DA=3\nendif\na:\n\tdh_auto_configure -- $(CONF) -DB=1\n";
        assert_eq!(parse(t, BuildSystem::CMake).options, ["-DB=1"]);
    }
}
