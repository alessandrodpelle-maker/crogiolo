//! Pre-analisi del progetto: legge CMakeLists.txt, meson.build, configure.ac e wscript e
//! raccoglie le dipendenze OBBLIGATORIE prima di configurare. Così si installano tutte in
//! un colpo solo (una password) invece di scoprirle una alla volta dagli errori.
//!
//! È una lettura testuale e prudente: considera solo ciò che è dichiarato obbligatorio
//! (REQUIRED, required: true, ecc.). Quello che sfugge lo recupera il ciclo automatico.

use std::path::{Path, PathBuf};

use crate::deps::Missing;
use crate::detect::BuildSystem;

const SKIP_DIRS: &[&str] = &[
    "_build-ci",
    "_build-ci-altro",
    "_pkg-ci",
    "build",
    ".git",
    "test",
    "tests",
    "third_party",
    "thirdparty",
    "3rdparty",
    "external",
    "vendor",
    "subprojects",
    "examples",
    "doc",
    "docs",
];

/// File di build del progetto (al massimo 200, profondità 4).
pub fn build_files(dir: &Path, names: &[&str]) -> Vec<PathBuf> {
    fn walk(cur: &Path, depth: usize, names: &[&str], out: &mut Vec<PathBuf>) {
        if depth > 4 || out.len() >= 200 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(cur) else {
            return;
        };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let name = e.file_name().to_string_lossy().to_string();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                if !SKIP_DIRS.contains(&name.to_lowercase().as_str()) && !name.starts_with('.') {
                    walk(&e.path(), depth + 1, names, out);
                }
            } else if ft.is_file() && names.contains(&name.as_str()) {
                out.push(e.path());
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, 0, names, &mut out);
    out
}

/// Argomenti delle chiamate `func(...)` nel testo (parentesi annidate gestite).
pub fn calls(text: &str, func: &str, case_insensitive: bool) -> Vec<String> {
    // Solo ASCII: «İ» in minuscolo occupa più byte, e le posizioni non varrebbero più per `text`.
    let hay = if case_insensitive {
        text.to_ascii_lowercase()
    } else {
        text.to_string()
    };
    let needle = if case_insensitive {
        func.to_ascii_lowercase()
    } else {
        func.to_string()
    };
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(pos) = hay[from..].find(&needle) {
        let start = from + pos;
        from = start + needle.len();
        // Deve essere un nome intero, non la coda di un altro (es. «my_dependency(»).
        if start > 0 {
            let prev = hay.as_bytes()[start - 1] as char;
            if prev.is_ascii_alphanumeric()
                || prev == '_'
                || (prev == '.' && !func.starts_with("check_"))
            {
                continue;
            }
        }
        let rest = &hay[from..];
        let Some(open) = rest.find(|c: char| !c.is_whitespace()) else {
            break;
        };
        if !rest[open..].starts_with('(') {
            continue;
        }
        let body_start = from + open + 1;
        let mut depth = 1;
        let mut end = None;
        for (i, c) in text[body_start..].char_indices() {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(body_start + i);
                        break;
                    }
                }
                _ => {}
            }
        }
        if let Some(e) = end {
            out.push(text[body_start..e].to_string());
            from = e;
        }
    }
    out
}

/// «glib-2.0>=2.32» → «glib-2.0»; scarta operatori, versioni e variabili.
fn module_name(tok: &str) -> Option<String> {
    let t = tok.trim_matches(|c: char| "\"'[],".contains(c));
    let t = t.split(['<', '>', '=']).next().unwrap_or("").trim();
    if t.is_empty()
        || t.contains('$')
        || t.contains('@')
        || t.starts_with(|c: char| c.is_ascii_digit())
    {
        return None;
    }
    Some(t.to_string())
}

/// Variabili CMake semplici («set(MODULI Core Widgets)») e la versione di Qt che il progetto
/// sceglie con «find_package(QT NAMES Qt6 Qt5)».
fn cmake_vars(text: &str) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = Vec::new();
    for args in calls(text, "set", true) {
        let mut toks = args.split_whitespace();
        let Some(name) = toks.next() else { continue };
        let value: Vec<&str> = toks.take_while(|t| !["CACHE", "PARENT_SCOPE"].contains(t)).collect();
        if !value.is_empty() && !v.iter().any(|(n, _)| n == name) {
            let value = value.join(" ").replace('"', "").replace(';', " ");
            v.push((name.to_string(), value));
        }
    }
    let known = v.clone();
    for args in calls(text, "find_package", true) {
        let args = cmake_expand(&args, &known);
        let toks: Vec<&str> = args.split_whitespace().collect();
        if toks.get(1) == Some(&"NAMES")
            && let Some(n) = toks.get(2)
            && let Some(major) = n.strip_prefix("Qt").filter(|m| m.chars().all(|c| c.is_ascii_digit()))
        {
            v.retain(|(n, _)| n != "QT_VERSION_MAJOR");
            v.push(("QT_VERSION_MAJOR".into(), major.to_string()));
        }
    }
    v
}

/// Mette al posto di `${NOME}` i valori noti (anche uno dentro l'altro).
fn cmake_expand(args: &str, vars: &[(String, String)]) -> String {
    let mut s = args.to_string();
    for _ in 0..4 {
        if !s.contains("${") || s.len() > 10_000 {
            break;
        }
        for (n, v) in vars {
            let key = format!("${{{n}}}");
            if s.contains(&key) {
                s = s.replace(&key, v);
            }
        }
    }
    s
}

fn strip_comments(text: &str, marker: &str) -> String {
    text.lines()
        .map(|l| l.split(marker).next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn scan_cmake(text: &str) -> Vec<Missing> {
    let text = strip_comments(text, "#");
    let mut v = Vec::new();
    const KW: &[&str] = &[
        "REQUIRED",
        "QUIET",
        "IMPORTED_TARGET",
        "GLOBAL",
        "NO_CMAKE_PATH",
        "NO_CMAKE_ENVIRONMENT_PATH",
    ];
    for (func, only_first) in [("pkg_check_modules", false), ("pkg_search_module", true)] {
        for args in calls(&text, func, true) {
            let toks: Vec<&str> = args.split_whitespace().collect();
            if !toks.contains(&"REQUIRED") {
                continue;
            }
            let mods: Vec<String> = toks
                .iter()
                .skip(1) // prefisso delle variabili
                .filter(|t| !KW.contains(t))
                .filter_map(|t| module_name(t))
                .collect();
            let take = if only_first { 1 } else { mods.len() };
            v.extend(mods.into_iter().take(take).map(Missing::PkgConfig));
        }
    }
    // Pacchetti obbligatori dichiarati a parte (stile KDE):
    // «set_package_properties(Poppler PROPERTIES … TYPE REQUIRED)».
    let mut required_elsewhere: Vec<String> = Vec::new();
    for args in calls(&text, "set_package_properties", true) {
        let toks: Vec<&str> = args.split_whitespace().collect();
        if toks.windows(2).any(|w| w[0] == "TYPE" && w[1] == "REQUIRED")
            && let Some(n) = toks.first().and_then(|t| module_name(t))
        {
            required_elsewhere.push(n);
        }
    }
    // Linguaggi: «project(x LANGUAGES C Fortran)», «enable_language(Fortran)».
    for args in calls(&text, "project", true).into_iter().take(1) {
        let toks: Vec<&str> = args.split_whitespace().collect();
        for t in toks.iter().skip_while(|t| !t.eq_ignore_ascii_case("LANGUAGES")).skip(1) {
            if let Some(p) = language_program(t) {
                v.push(Missing::Program(p.into()));
            }
        }
    }
    for args in calls(&text, "enable_language", true) {
        if let Some(p) = args.split_whitespace().next().and_then(language_program) {
            v.push(Missing::Program(p.into()));
        }
    }
    // «find_program(VAR nome REQUIRED)» (CMake 3.18+), «find_program(VAR NAMES a b REQUIRED)».
    for args in calls(&text, "find_program", true) {
        let toks: Vec<&str> = args.split_whitespace().collect();
        if !toks.contains(&"REQUIRED") {
            continue;
        }
        let name = if toks.get(1) == Some(&"NAMES") { toks.get(2) } else { toks.get(1) };
        if let Some(n) = name
            && n.chars().all(|c| c.is_ascii_alphanumeric() || "-_.+".contains(c))
        {
            v.push(Missing::Program((*n).to_string()));
        }
    }
    let vars = cmake_vars(&text);
    for args in calls(&text, "find_package", true) {
        let args = cmake_expand(&args, &vars);
        let mut toks: Vec<&str> = args.split_whitespace().collect();
        // «find_package(QT NAMES Qt6 Qt5 …)»: il pacchetto è il primo dei nomi.
        if toks.get(1) == Some(&"NAMES") && toks.len() > 2 {
            let end = toks.iter().skip(2).position(|t| t.chars().all(|c| c.is_ascii_uppercase() || c == '_')).map_or(toks.len(), |i| i + 2);
            let first = toks[2];
            toks.drain(..end);
            toks.insert(0, first);
        }
        let Some(name) = toks.first().and_then(|t| module_name(t)) else {
            continue;
        };
        if !(toks.contains(&"REQUIRED") || required_elsewhere.contains(&name)) {
            continue;
        }
        // Famiglie divise in componenti, ciascuno con il suo file di configurazione
        // («find_package(KF5 REQUIRED COMPONENTS Archive I18n)» → KF5Archive, KF5I18n).
        let family = ["Qt5", "Qt6", "KF5", "KF6", "KPim5", "KPim6"].contains(&name.as_str());
        let comps: Vec<String> = toks
            .iter()
            .skip_while(|t| **t != "COMPONENTS" && **t != "REQUIRED")
            .skip(1)
            .take_while(|t| !["OPTIONAL_COMPONENTS", "CONFIG", "NO_MODULE", "MODULE", "QUIET", "EXACT", "PATHS", "HINTS"].contains(t))
            .filter(|t| **t != "COMPONENTS" && **t != "REQUIRED")
            .filter(|t| t.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
            .map(|t| t.to_string())
            .collect();
        if name == "Boost" {
            // Le intestazioni e solo le parti usate, invece di tutte (libboost-all-dev).
            v.extend(boost_parts(&comps.iter().map(String::as_str).collect::<Vec<_>>()));
        } else if family && !comps.is_empty() {
            v.extend(comps.iter().map(|c| Missing::CMake(format!("{name}{c}"))));
        } else {
            v.push(Missing::CMake(name));
        }
    }
    v
}

/// Compilatore di un linguaggio dichiarato (meson project()/add_languages(), CMake
/// project(LANGUAGES)/enable_language()). C e C++ ci sono sempre.
fn language_program(lang: &str) -> Option<&'static str> {
    Some(match lang.to_ascii_lowercase().as_str() {
        "vala" => "valac",
        "fortran" => "gfortran",
        "d" => "ldc2",
        "rust" => "rustc",
        "cython" => "cython3",
        "nasm" => "nasm",
        "objc" => "gobjc",
        "objcpp" | "objcxx" => "gobjc++",
        "cs" | "csharp" => "mcs",
        "swift" => "swiftc",
        "asm_nasm" => "nasm",
        _ => return None,
    })
}

/// Linguaggi e programmi obbligatori di meson: «project('x', 'vala', 'c')»,
/// «add_languages('vala')», «find_program('help2man')» (senza «required: false»).
fn meson_programs(text: &str) -> Vec<Missing> {
    let mut v = Vec::new();
    let quoted = |args: &str| -> Vec<String> {
        args.split(['\'', '"']).skip(1).step_by(2).map(str::to_string).collect()
    };
    for args in calls(text, "project", false).into_iter().take(1) {
        // Dopo il nome: i linguaggi, fino alla prima parola chiave «xxx:».
        let head = args.split(':').next().unwrap_or(&args);
        for l in quoted(head).into_iter().skip(1) {
            if let Some(p) = language_program(&l) {
                v.push(Missing::Program(p.into()));
            }
        }
    }
    for args in calls(text, "add_languages", false) {
        let compact: String = args.split_whitespace().collect();
        if compact.contains("required:") && !compact.contains("required:true") {
            continue;
        }
        let head = args.split(':').next().unwrap_or(&args);
        for l in quoted(head) {
            if let Some(p) = language_program(&l) {
                v.push(Missing::Program(p.into()));
            }
        }
    }
    for args in calls(text, "find_program", false) {
        let compact: String = args.split_whitespace().collect();
        if compact.contains("required:") && !compact.contains("required:true") {
            continue;
        }
        // Più nomi alternativi: basta il primo (il più comune).
        if let Some(n) = quoted(args.split(':').next().unwrap_or(&args)).into_iter().next()
            && !n.contains(['/', '@', ' '])
            && !n.is_empty()
            && !n.ends_with(".py")
            && !n.ends_with(".sh")
        {
            v.push(Missing::Program(n));
        }
    }
    v
}

/// Le intestazioni di Boost e le sue librerie compilate, una per una.
fn boost_parts(parts: &[&str]) -> Vec<Missing> {
    std::iter::once(Missing::Header("boost/version.hpp".into()))
        .chain(parts.iter().filter(|c| **c != "headers").map(|c| {
            let c = c.trim_end_matches(|c: char| c.is_ascii_digit());
            Missing::CMake(format!("boost_{c}"))
        }))
        .collect()
}

pub fn scan_meson(text: &str) -> Vec<Missing> {
    let text = strip_comments(text, "#");
    let mut v = meson_programs(&text);
    // Nome in una variabile: «fontconfig_name = 'fontconfig'», poi «dependency(fontconfig_name, …)».
    let var = |name: &str| {
        text.lines().find_map(|l| {
            let (n, value) = l.split_once('=')?;
            let value = value.trim();
            let q = value.strip_prefix('\'')?.strip_suffix('\'')?;
            (n.trim() == name && !q.contains('\'')).then(|| q.to_string())
        })
    };
    for args in calls(&text, "dependency", false) {
        let compact: String = args.split_whitespace().collect();
        // Solo le dipendenze obbligatorie: niente «required: false» o legate a un'opzione.
        if compact.contains("required:") && !compact.contains("required:true") {
            continue;
        }
        // Il nome è il primo argomento: la prima scritta tra virgolette può essere la versione.
        let first = args.split(',').next().unwrap_or("").trim();
        let Some(name) = (if first.starts_with('\'') { Some(first.trim_matches('\'').to_string()) } else { var(first) }) else {
            continue;
        };
        match name.as_str() {
            "threads" | "dl" | "openmp" | "appleframeworks" | "" => {}
            "boost" | "qt5" | "qt6" => {
                let modules = args.split("modules").nth(1).map(|r| r.trim_start_matches([' ', ':'])).unwrap_or("");
                let list = match modules.strip_prefix('[') {
                    Some(r) => r.split(']').next().unwrap_or(""),
                    None => modules.split(',').next().unwrap_or(""),
                };
                let list: Vec<&str> = list.split(['\'', '"']).skip(1).step_by(2).collect();
                if name == "boost" {
                    v.extend(boost_parts(&list));
                } else {
                    v.extend(crate::deps::meson_qt(&name, &list));
                }
            }
            n if n.contains('@') => {}
            n => v.push(Missing::PkgConfig(n.into())),
        }
    }
    v
}

/// meson: toglie i blocchi «if get_option('x')» quando «x» è spenta di norma: quello che chiedono
/// non serve (spesso sono parti abbandonate, con librerie che la distro non ha più).
fn without_off_options(text: &str, options: &str) -> String {
    let off: Vec<String> = calls(&strip_comments(options, "#"), "option", false)
        .into_iter()
        .filter(|a| {
            let c: String = a.split_whitespace().collect();
            c.contains("type:'boolean'") && c.contains("value:false")
        })
        .filter_map(|a| a.split('\'').nth(1).map(str::to_string))
        .collect();
    let mut out = String::with_capacity(text.len());
    let mut skipping = 0;
    for l in text.lines() {
        let t = l.split('#').next().unwrap_or("").trim();
        let opens = t.starts_with("if ") || t.starts_with("if(");
        if skipping > 0 {
            if opens {
                skipping += 1;
            } else if t == "endif" || (skipping == 1 && (t == "else" || t.starts_with("elif ") || t.starts_with("elif("))) {
                skipping -= 1;
            }
        } else if off.iter().any(|o| t == format!("if get_option('{o}')")) {
            skipping = 1;
        }
        if skipping == 0 {
            out.push_str(l);
        }
        out.push('\n');
    }
    out
}

/// Argomenti di una macro m4 separati dalle virgole di primo livello.
fn m4_args(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0;
    let mut cur = String::new();
    for c in body.chars() {
        match c {
            '[' | '(' => {
                depth += 1;
                cur.push(c);
            }
            ']' | ')' => {
                depth -= 1;
                cur.push(c);
            }
            ',' if depth == 0 => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    out.push(cur);
    out.into_iter()
        .map(|a| {
            a.trim()
                .trim_start_matches('[')
                .trim_end_matches(']')
                .trim()
                .to_string()
        })
        .collect()
}

/// Sostituisce le macro definite con m4_define/AC_DEFUN semplici
/// («m4_define([gegl_major_minor_version], [0.4])»): «gegl-gegl_major_minor_version» → «gegl-0.4».
fn m4_substitute(text: &str) -> String {
    let mut defs: Vec<(String, String)> = Vec::new();
    for body in calls(text, "m4_define", false) {
        let a = m4_args(&body);
        if a.len() >= 2
            && !a[0].is_empty()
            && a[0].chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            && !a[1].contains(['(', '[', '$', '\n'])
        {
            defs.push((a[0].clone(), a[1].clone()));
        }
    }
    // Prima i nomi più lunghi (un nome può contenerne un altro).
    defs.sort_by_key(|(k, _)| std::cmp::Reverse(k.len()));
    // Una definizione può usarne altre: si ripete finché il testo non cambia più.
    let mut out = text.to_string();
    for _ in 0..5 {
        let before = out.clone();
        for (k, v) in &defs {
            out = replace_word(&out, k, v);
        }
        if out == before {
            break;
        }
    }
    out
}

/// Sostituisce `k` solo come parola intera (come fa m4: lettere, cifre e «_»).
fn replace_word(text: &str, k: &str, v: &str) -> String {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find(k) {
        let before_ok = rest[..i].chars().next_back().is_none_or(|c| !word(c))
            && (i > 0 || out.chars().next_back().is_none_or(|c| !word(c)));
        let after_ok = rest[i + k.len()..].chars().next().is_none_or(|c| !word(c));
        out.push_str(&rest[..i]);
        out.push_str(if before_ok && after_ok { v } else { k });
        rest = &rest[i + k.len()..];
    }
    out.push_str(rest);
    out
}

/// L'azione «se manca» di una macro rende la dipendenza facoltativa, a meno che non fermi
/// la configurazione o raccolga gli errori («AC_MSG_ERROR», «add_deps_error», …).
fn action_is_fatal(action: &str) -> bool {
    let a = action.to_lowercase();
    a.trim().is_empty() || a.contains("error") || a.contains("msg_failure")
}

/// Moduli che esistono solo su altri sistemi (Windows, macOS): mai da cercare su Linux.
fn other_platform(module: &str) -> bool {
    let m = module.to_lowercase();
    ["windows", "win32", "win64", "quartz", "macos", "cocoa", "darwin"].iter().any(|p| m.contains(p))
}

pub fn scan_autoconf(text: &str) -> Vec<Missing> {
    let text = m4_substitute(&strip_comments(text, "dnl "));
    let mut v = Vec::new();
    // Macro classiche che controllano una libreria precisa.
    for (macro_name, module, action_arg) in [
        ("AM_PATH_GLIB_2_0", "glib-2.0", 2),
        ("AM_PATH_GTK_2_0", "gtk+-2.0", 2),
        ("AM_PATH_GTK_3_0", "gtk+-3.0", 2),
        ("AM_PATH_ALSA", "alsa", 2),
        ("AM_PATH_SDL2", "sdl2", 2),
        ("AM_PATH_SDL", "sdl", 2),
        ("AM_PATH_LIBGCRYPT", "libgcrypt", 2),
        ("AM_PATH_GPGME", "gpgme", 2),
    ] {
        for body in calls(&text, macro_name, false) {
            let a = m4_args(&body);
            if a.get(action_arg).is_none_or(|x| action_is_fatal(x)) {
                v.push(Missing::PkgConfig(module.into()));
            }
        }
    }
    if !calls(&text, "IT_PROG_INTLTOOL", false).is_empty() {
        v.push(Missing::Program("intltool-update".into()));
    }
    if !calls(&text, "AM_GNU_GETTEXT", false).is_empty() || !calls(&text, "AM_GLIB_GNU_GETTEXT", false).is_empty() {
        v.push(Missing::Program("msgfmt".into()));
    }
    for body in calls(&text, "PKG_CHECK_MODULES", false) {
        let a = m4_args(&body);
        // Con il 4° argomento (azione se manca) la dipendenza è facoltativa, salvo errori.
        if a.len() >= 4 && !action_is_fatal(&a[3]) {
            continue;
        }
        if let Some(mods) = a.get(1) {
            // «modulo >= versione»: la parola dopo un confronto è una versione, non un modulo.
            let mut skip = false;
            for w in mods.split_whitespace() {
                if matches!(w, ">=" | "<=" | "=" | ">" | "<" | "!=") {
                    skip = true;
                    continue;
                }
                if std::mem::take(&mut skip) {
                    continue;
                }
                if other_platform(w) {
                    continue;
                }
                if let Some(m) = module_name(w) {
                    v.push(Missing::PkgConfig(m));
                }
            }
        }
    }
    v
}

pub fn scan_waf(text: &str) -> Vec<Missing> {
    let mut v = Vec::new();
    for func in ["check_pkg", "check_cfg"] {
        for args in calls(text, func, false) {
            let compact: String = args.split_whitespace().collect();
            if compact.contains("mandatory=False") {
                continue;
            }
            let name = if func == "check_cfg" {
                compact
                    .split("package=")
                    .nth(1)
                    .and_then(|r| r.split(['\'', '"']).nth(1))
            } else {
                args.split(['\'', '"']).nth(1)
            };
            if let Some(n) = name.and_then(module_name) {
                v.push(Missing::PkgConfig(n));
            }
        }
    }
    // Controlli con un frammento di codice: «#include <boost/version.hpp>» → serve l'header.
    for func in ["check_cxx", "check_cc"] {
        for args in calls(text, func, false) {
            let compact: String = args.split_whitespace().collect();
            if compact.contains("mandatory=False") {
                continue;
            }
            for part in args.split("#include").skip(1) {
                if let Some(h) = part
                    .trim_start()
                    .strip_prefix('<')
                    .and_then(|r| r.split('>').next())
                    .filter(|h| !h.is_empty() && !h.contains(char::is_whitespace))
                {
                    v.push(Missing::Header(h.to_string()));
                }
            }
            if let Some(h) = compact
                .split("header_name=")
                .nth(1)
                .and_then(|r| r.split(['\'', '"']).nth(1))
                .filter(|h| !h.is_empty())
            {
                v.push(Missing::Header(h.to_string()));
            }
        }
    }
    // Con --freedesktop (che attiviamo noi) Ardour usa itstool per i file del menù.
    if (text.contains("'--freedesktop'") || text.contains("\"--freedesktop\""))
        && text.contains("itstool")
    {
        v.push(Missing::Program("itstool".into()));
    }
    v
}

/// Dipendenze obbligatorie dichiarate dal progetto (senza doppioni).
pub fn declared(dir: &Path, sys: BuildSystem) -> Vec<Missing> {
    type Scanner = fn(&str) -> Vec<Missing>;
    let (names, scan): (&[&str], Scanner) = match sys {
        BuildSystem::CMake => (&["CMakeLists.txt"], scan_cmake),
        BuildSystem::Meson => (&["meson.build"], scan_meson),
        BuildSystem::Autotools | BuildSystem::Autogen => {
            (&["configure.ac", "configure.in"], scan_autoconf)
        }
        BuildSystem::Waf => (&["wscript"], scan_waf),
        BuildSystem::QMake => return scan_qmake(dir),
        _ => return vec![],
    };
    let meson_options = ["meson.options", "meson_options.txt"].iter().find_map(|n| std::fs::read_to_string(dir.join(n)).ok()).unwrap_or_default();
    let mut out: Vec<Missing> = Vec::new();
    for f in build_files(dir, names) {
        if let Ok(mut text) = std::fs::read_to_string(&f) {
            if sys == BuildSystem::Meson {
                text = without_off_options(&text, &meson_options);
            }
            for m in scan(&text) {
                if !out.contains(&m) {
                    out.push(m);
                }
            }
        }
    }
    out
}

/// Famiglia di un progetto, da ciò che chiedono i suoi file di compilazione: i programmi della
/// stessa famiglia usano quasi le stesse librerie, e nel contenitore se le dividono.
pub fn family(dir: &Path) -> &'static str {
    const FILES: &[&str] = &["CMakeLists.txt", "meson.build", "configure.ac", "configure.in", "wscript", "Cargo.toml", "pyproject.toml", "setup.py"];
    let mut text = String::new();
    for f in build_files(dir, FILES) {
        text.push_str(&std::fs::read_to_string(&f).unwrap_or_default());
        text.push('\n');
    }
    let pro = std::fs::read_dir(dir)
        .is_ok_and(|r| r.flatten().any(|e| e.path().extension().is_some_and(|x| x == "pro")));
    family_of(&text, pro.then(|| crate::detect::qmake_qt(dir)))
}

/// Come [`family`], dal testo dei file; `qmake` è la versione di Qt di un progetto qmake.
fn family_of(text: &str, qmake: Option<u8>) -> &'static str {
    let t = text.to_lowercase();
    let has = |w: &[&str]| w.iter().any(|x| t.contains(x));
    let qt6 = has(&["qt6", "qt 6", "qt_major_version 6", "qt_min_version \"6", "qt_min_version 6"]) || qmake == Some(6);
    if has(&["kf6", "kf_min_version \"6", "kf_min_version 6"]) || (has(&["extra-cmake-modules", "find_package(ecm"]) && qt6) {
        "kde6"
    } else if has(&["kf5", "find_package(ecm"]) {
        "kde5"
    } else if qt6 {
        "qt6"
    } else if has(&["qt5"]) || qmake.is_some() {
        "qt5"
    } else if has(&["gtk4", "libadwaita"]) {
        "gtk4"
    } else if has(&["gtk+-3", "gtk-3", "gtk3", "xapp"]) {
        "gtk3"
    } else {
        "altri"
    }
}

/// Modulo di «QT += …» → nome del pacchetto CMake («network» → «Qt6Network»). Quelli che
/// stanno nel pacchetto di base di Qt non servono: ci sono già.
pub fn qt_module(module: &str, qt: u8) -> Option<String> {
    let m = module.trim().trim_end_matches("-private").to_lowercase();
    let name = match m.as_str() {
        "" | "core" | "gui" | "widgets" | "network" | "sql" | "xml" | "concurrent" | "dbus" | "testlib"
        | "printsupport" | "opengl" => return None,
        "svg" => "Svg",
        "svgwidgets" => "SvgWidgets",
        "openglwidgets" if qt >= 6 => return None,
        "multimedia" => "Multimedia",
        "multimediawidgets" => "MultimediaWidgets",
        "qml" => "Qml",
        "quick" => "Quick",
        "quickwidgets" => "QuickWidgets",
        "quickcontrols2" => "QuickControls2",
        "declarative" => "Quick",
        "webengine" | "webenginecore" => "WebEngineCore",
        "webenginewidgets" => "WebEngineWidgets",
        "webenginequick" => "WebEngineQuick",
        "webchannel" => "WebChannel",
        "websockets" => "WebSockets",
        "webkit" | "webkitwidgets" => "WebKit",
        "serialport" => "SerialPort",
        "serialbus" => "SerialBus",
        "bluetooth" => "Bluetooth",
        "nfc" => "Nfc",
        "positioning" => "Positioning",
        "location" => "Location",
        "sensors" => "Sensors",
        "charts" => "Charts",
        "datavisualization" => "DataVisualization",
        "3dcore" => "3DCore",
        "3drender" => "3DRender",
        "3dinput" => "3DInput",
        "3dextras" => "3DExtras",
        "x11extras" => "X11Extras",
        "waylandclient" => "WaylandClient",
        "xmlpatterns" => "XmlPatterns",
        "script" => "Script",
        "scripttools" => "ScriptTools",
        "texttospeech" => "TextToSpeech",
        "core5compat" => "Core5Compat",
        "statemachine" => "StateMachine",
        "scxml" => "Scxml",
        "networkauth" => "NetworkAuth",
        "help" => "Help",
        "designer" => "Designer",
        "uitools" => "UiTools",
        "linguisttools" => "LinguistTools",
        "pdf" => "Pdf",
        "httpserver" => "HttpServer",
        "remoteobjects" => "RemoteObjects",
        _ => return None,
    };
    Some(format!("Qt{qt}{name}"))
}

/// Dipendenze dei progetti qmake: Qt stessa (nella versione adatta), i moduli di «QT +=», i
/// moduli pkg-config di «PKGCONFIG +=», le librerie di «LIBS += -lfoo» e gli strumenti per le
/// traduzioni se il progetto ne ha.
fn scan_qmake(dir: &Path) -> Vec<Missing> {
    let qt = crate::detect::qmake_qt(dir);
    // qmake sta nel pacchetto di sviluppo di Qt: con quello c'è anche la base (core, gui, widgets).
    let mut v = vec![Missing::Program(if qt == 6 { "qmake6" } else { "qmake" }.into())];
    let mut add = |m: Missing| {
        if !v.contains(&m) {
            v.push(m);
        }
    };
    let mut translations = false;
    for f in crate::detect::qmake_files(dir) {
        let Ok(text) = std::fs::read_to_string(&f) else { continue };
        translations |= text.contains("lrelease") || text.contains("TRANSLATIONS");
        for (key, val) in qmake_values(&text) {
            match key {
                "QT" => val.split_whitespace().filter_map(|m| qt_module(m, qt)).for_each(|m| add(Missing::CMake(m))),
                "PKGCONFIG" => val.split_whitespace().filter_map(module_name).for_each(|m| add(Missing::PkgConfig(m))),
                _ => val
                    .split_whitespace()
                    .filter_map(|w| w.strip_prefix("-l"))
                    .filter(|l| l.len() > 1 && l.chars().all(|c| c.is_ascii_alphanumeric() || "_-+.".contains(c)))
                    .for_each(|l| add(Missing::Lib(l.to_string()))),
            }
        }
    }
    if translations {
        add(Missing::CMake(format!("Qt{qt}LinguistTools")));
    }
    v
}

/// Valori di QT, PKGCONFIG e LIBS nei .pro, comprese le righe continuate con «\\». I blocchi
/// per altri sistemi («win32 { … }», «macx:LIBS += …») non contano.
fn qmake_values(text: &str) -> Vec<(&'static str, String)> {
    const OTHER: &[&str] = &["win32", "win64", "macx", "mac", "macos", "osx", "windows", "android", "ios", "msvc", "mingw", "haiku", "os2", "wasm", "freebsd"];
    let text = strip_comments(text, "#").replace("\\\r\n", " ").replace("\\\n", " ");
    let mut out = Vec::new();
    // Per ogni blocco aperto: vero se è di un altro sistema.
    let mut blocks: Vec<bool> = Vec::new();
    for l in text.lines() {
        let t = l.trim();
        let head = t.split(['=', '{']).next().unwrap_or("").to_lowercase();
        let foreign = head
            .split([':', '|', ' ', '(', ')', '}'])
            .any(|w| OTHER.contains(&w) || OTHER.iter().any(|o| w.strip_prefix(o).is_some_and(|r| r.starts_with('-'))));
        if !foreign
            && !blocks.contains(&true)
            && let Some((left, val)) = t.split_once("+=").or_else(|| t.split_once('='))
        {
            let var = left.rsplit([':', '{', ' ']).find(|w| !w.is_empty()).unwrap_or("");
            for k in ["QT", "PKGCONFIG", "LIBS"] {
                if var == k {
                    out.push((k, val.trim_end_matches('}').trim().to_string()));
                }
            }
        }
        for c in t.chars() {
            match c {
                '{' => blocks.push(foreign),
                '}' => {
                    blocks.pop();
                }
                _ => {}
            }
        }
    }
    out
}

/// Indirizzi del progetto dichiarati nei metadati (AC_INIT, HOMEPAGE_URL di CMake, DOAP,
/// metainfo/appdata, pyproject/setup): servono a riconoscerlo tra i pacchetti della distro.
pub fn homepages(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut files: Vec<PathBuf> = Vec::new();
    for sub in [dir.to_path_buf(), dir.join("data"), dir.join("desktop"), dir.join("share")] {
        if let Ok(rd) = std::fs::read_dir(&sub) {
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().to_lowercase();
                if ["configure.ac", "configure.in", "cmakelists.txt", "meson.build", "pyproject.toml", "setup.py", "setup.cfg", "wscript"]
                    .contains(&n.as_str())
                    || n.ends_with(".doap")
                    || n.contains(".metainfo.xml")
                    || n.contains(".appdata.xml")
                {
                    files.push(e.path());
                }
            }
        }
    }
    for f in files {
        let Ok(text) = std::fs::read_to_string(&f) else { continue };
        for l in text.lines() {
            let low = l.to_lowercase();
            // Solo le righe che parlano del progetto stesso (non i download di altre librerie).
            let t = l.trim_start();
            if !(low.contains("homepage")
                || low.contains("ac_init")
                || t.starts_with("Repository")
                || t.starts_with("Source")
                || t.starts_with("url="))
            {
                continue;
            }
            for part in l.split(|c: char| c.is_whitespace() || "\"'<>[](),".contains(c)) {
                if (part.starts_with("http://") || part.starts_with("https://")) && part.len() > 10 {
                    let u = part.trim_end_matches(['.', ';']).to_string();
                    if !out.contains(&u) {
                        out.push(u);
                    }
                }
            }
        }
    }
    out
}

/// Delle dipendenze dichiarate, quelle che mancano davvero sul sistema.
pub fn missing(declared: &[Missing], pm: crate::pkgmgr::Pm) -> Vec<Missing> {
    // Un solo pkg-config per tutti i moduli (prima: un processo per modulo).
    let pc_known: Option<std::collections::HashSet<String>> = crate::detect::which("pkg-config")
        .and_then(|_| crate::runner::capture("pkg-config", &["--list-all"]))
        .map(|out| {
            out.lines()
                .filter_map(|l| l.split_whitespace().next().map(str::to_string))
                .collect()
        });
    // Pacchetti noti per gli altri tipi: una sola interrogazione del gestore dei pacchetti.
    let known: Vec<(usize, String)> = declared
        .iter()
        .enumerate()
        .filter(|(_, m)| !(matches!(m, Missing::PkgConfig(_)) && pc_known.is_some()))
        .filter_map(|(i, m)| crate::known::lookup(m, pm).map(|p| (i, p.to_string())))
        .collect();
    let mut names: Vec<String> = known.iter().map(|(_, p)| p.clone()).collect();
    names.sort();
    names.dedup();
    let not_installed = pm.missing(&names);
    declared
        .iter()
        .enumerate()
        .filter(|(i, m)| match (m, &pc_known) {
            (Missing::PkgConfig(n), Some(set)) => !set.contains(n),
            // Per gli altri tipi controlliamo il pacchetto noto (se non è noto, lasciamo
            // decidere al ciclo automatico).
            _ => known
                .iter()
                .find(|(k, _)| k == i)
                .is_some_and(|(_, p)| not_installed.contains(p)),
        })
        .map(|(_, m)| m.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meson_nomi_e_opzioni_spente() {
        // GIMP: il nome sta in una variabile e la prima scritta tra virgolette è la versione.
        let m = scan_meson("fc_name = 'fontconfig'\nfc = dependency(fc_name, version: '>='+fc_min)\nx = dependency(altro, version: '>='+y)\n");
        assert_eq!(m, vec![Missing::PkgConfig("fontconfig".into())]);
        let options = "option('webkit', type: 'boolean', value: false)\noption('pdf', type: 'boolean', value: true)\n";
        let text = "if get_option('webkit')\n  if a\n    b = 1\n  endif\n  w = dependency('webkit2gtk-4.0')\nelse\n  e = dependency('e')\nendif\nif get_option('pdf')\n  p = dependency('poppler-glib')\nendif\n";
        assert_eq!(scan_meson(&without_off_options(text, options)), vec![Missing::PkgConfig("e".into()), Missing::PkgConfig("poppler-glib".into())]);
    }

    #[test]
    fn variabili_cmake() {
        let t = "set(WITH_QT Qt6)\nset(MODS Core SvgWidgets)\nfind_package(QT NAMES ${WITH_QT} COMPONENTS ${MODS} REQUIRED)\n\
                 find_package(Qt${QT_VERSION_MAJOR} COMPONENTS ${MODS} Network REQUIRED)\n";
        let v = scan_cmake(t);
        for n in ["Qt6Core", "Qt6SvgWidgets", "Qt6Network"] {
            assert!(v.contains(&Missing::CMake(n.into())), "{v:?}");
        }
        let m = scan_meson("x = dependency('qt6', modules: ['Core', 'Qml'], version: '>=6')\n");
        assert_eq!(m, [Missing::CMake("Qt6Core".into()), Missing::CMake("Qt6Qml".into())]);
    }

    #[test]
    fn cmake_xournalpp() {
        let text = r#"
find_package(PkgConfig REQUIRED)
pkg_check_modules(GLIB REQUIRED "glib-2.0 >= 2.32.0" gtk+-3.0>=3.18.9 poppler-glib)
pkg_check_modules(Audio REQUIRED IMPORTED_TARGET "portaudiocpp >= 12" sndfile>=1.0.25)
pkg_check_modules(Opt QUIET libfoo)  # facoltativo
pkg_search_module(QPDF REQUIRED libqpdf>=10.6.0 qpdf)
find_package(Lua 5.3 REQUIRED)
find_package(Optional)
find_package(${VAR} REQUIRED)
"#;
        let m = scan_cmake(text);
        let pc = |n: &str| Missing::PkgConfig(n.into());
        for x in [
            pc("glib-2.0"),
            pc("gtk+-3.0"),
            pc("poppler-glib"),
            pc("portaudiocpp"),
            pc("sndfile"),
            pc("libqpdf"),
        ] {
            assert!(m.contains(&x), "{x:?} in {m:?}");
        }
        assert!(!m.contains(&pc("libfoo")));
        assert!(!m.contains(&pc("qpdf")));
        assert!(m.contains(&Missing::CMake("Lua".into())));
        assert!(m.contains(&Missing::CMake("PkgConfig".into())));
        assert!(!m.contains(&Missing::CMake("Optional".into())));
        assert_eq!(
            m.iter().filter(|x| matches!(x, Missing::CMake(_))).count(),
            2
        );
    }

    #[test]
    fn progetto_qmake() {
        let t = "QT += core gui network \\\n  svg multimedia\n# QT += quick\nwin32 {\n LIBS += -lws2_32\n}\nmacx:LIBS += -lfoo\n\
                 unix:!macx { LIBS += -lz }\nunix:LIBS += -L/x -lusb-1.0\nPKGCONFIG += libssh $$X\n";
        let v = qmake_values(t);
        assert_eq!(v[0].1.split_whitespace().last(), Some("multimedia"));
        assert!(!v.iter().any(|(_, x)| x.contains("ws2_32") || x.contains("foo") || x.contains("quick")), "{v:?}");
        assert!(v.contains(&("LIBS", "-L/x -lusb-1.0".into())));
        assert!(v.contains(&("PKGCONFIG", "libssh $$X".into())));
        assert_eq!(qt_module("svg", 5).as_deref(), Some("Qt5Svg"));
        assert_eq!(qt_module("widgets", 6), None);
        assert_eq!(qt_module("gui-private", 6), None);
    }

    #[test]
    fn linguaggi_e_programmi() {
        let m = scan_meson("project('timeshift', 'vala', 'c', version: '1.0')\nfind_program('help2man')\nfind_program('x', required: false)\nadd_languages('fortran', required: false)\n");
        assert!(m.contains(&Missing::Program("valac".into())));
        assert!(m.contains(&Missing::Program("help2man".into())));
        assert!(!m.contains(&Missing::Program("x".into())));
        assert!(!m.contains(&Missing::Program("gfortran".into())));
        let c = scan_cmake("project(foo LANGUAGES C Fortran)\nfind_program(PATCHELF patchelf REQUIRED)\nfind_program(OPT optional)\n");
        assert!(c.contains(&Missing::Program("gfortran".into())));
        assert!(c.contains(&Missing::Program("patchelf".into())));
        assert!(!c.contains(&Missing::Program("optional".into())));
    }

    #[test]
    fn meson_autoconf_waf() {
        let m = scan_meson(
            "gtk = dependency('gtk4', version: '>= 4.10')\n\
             opt = dependency('libnotify', required: false)\n\
             feat = dependency('x11', required: get_option('x11'))\n\
             thr = dependency('threads')\n\
             b = dependency('boost', modules: ['system'])\n",
        );
        assert_eq!(
            m,
            vec![
                Missing::PkgConfig("gtk4".into()),
                Missing::Header("boost/version.hpp".into()),
                Missing::CMake("boost_system".into())
            ]
        );
        let a = scan_autoconf(
            "PKG_CHECK_MODULES([GTK], [gtk+-3.0 >= 3.22 glib-2.0])\n\
             PKG_CHECK_MODULES([OPT], [libfoo], [have=yes], [have=no])\n",
        );
        assert_eq!(
            a,
            vec![
                Missing::PkgConfig("gtk+-3.0".into()),
                Missing::PkgConfig("glib-2.0".into())
            ]
        );
        let w = scan_waf(
            "autowaf.check_pkg(conf, 'glib-2.0', uselib_store='GLIB', atleast_version='2.28')\n\
             autowaf.check_pkg(conf, 'libfoo', uselib_store='FOO', mandatory=False)\n\
             conf.check_cfg(package='lv2', args='--cflags --libs')\n",
        );
        assert_eq!(
            w,
            vec![
                Missing::PkgConfig("glib-2.0".into()),
                Missing::PkgConfig("lv2".into())
            ]
        );
    }

    #[test]
    fn waf_fragments() {
        let w = r##"
    conf.check_cxx(fragment = "#include <boost/version.hpp>\n#if !defined (BOOST_VERSION)\nint main(void) { return 0; }\n",
              execute = False,
              mandatory = True,
              msg = 'Checking for boost library >= 1.68')
    conf.check_cc(header_name='alsa/asoundlib.h', mandatory=False)
    conf.check_cc(header_name='sndfile.h')
    opt.add_option('--freedesktop', action='store_true')
    itstool = 1
"##;
        let v = scan_waf(w);
        assert!(v.contains(&Missing::Header("boost/version.hpp".into())));
        assert!(v.contains(&Missing::Header("sndfile.h".into())));
        assert!(!v.contains(&Missing::Header("alsa/asoundlib.h".into())));
        assert!(v.contains(&Missing::Program("itstool".into())));
    }

    #[test]
    fn autoconf_con_macro_e_raccolta_errori() {
        let t = "m4_define([gegl_major_minor_version], [0.4])\n\
                 m4_define([gegl_required_version], [0.4.38])\n\
                 IT_PROG_INTLTOOL(0.40.1)\n\
                 PKG_CHECK_MODULES(GEGL, gegl-gegl_major_minor_version >= gegl_required_version,,\n\
                   [add_deps_error([gegl-gegl_major_minor_version >= gegl_required_version])])\n\
                 PKG_CHECK_MODULES(OPT, libheif >= 1.0,, [have_heif=no])\n\
                 AM_PATH_GTK_2_0(2.24.32, :, AC_MSG_ERROR(Test for GTK+ failed.))\n\
                 AM_PATH_ALSA(1.0.0, have_alsa=yes, have_alsa=no)\n";
        let m = scan_autoconf(t);
        assert!(m.contains(&Missing::PkgConfig("gegl-0.4".into())));
        assert!(m.contains(&Missing::PkgConfig("gtk+-2.0".into())));
        assert!(m.contains(&Missing::Program("intltool-update".into())));
        assert!(!m.contains(&Missing::PkgConfig("libheif".into())));
        assert!(!m.contains(&Missing::PkgConfig("alsa".into())));
    }

    #[test]
    fn cmake_componenti_e_proprieta() {
        let t = "find_package(Qt5 ${QT_REQUIRED_VERSION} CONFIG REQUIRED COMPONENTS Core DBus Widgets)\n\
                 find_package(KF5 ${KF5_REQUIRED_VERSION} REQUIRED COMPONENTS Archive I18n KIO OPTIONAL_COMPONENTS Wallet)\n\
                 find_package(Poppler COMPONENTS Qt5)\n\
                 set_package_properties(Poppler PROPERTIES TYPE REQUIRED PURPOSE \"pdf\")\n\
                 find_package(Foo)\n";
        let m = scan_cmake(t);
        for n in ["Qt5Core", "Qt5DBus", "Qt5Widgets", "KF5Archive", "KF5I18n", "KF5KIO", "Poppler"] {
            assert!(m.contains(&Missing::CMake(n.into())), "{n}: {m:?}");
        }
        assert!(!m.contains(&Missing::CMake("KF5".into())));
        assert!(!m.contains(&Missing::CMake("KF5Wallet".into())));
        assert!(!m.contains(&Missing::CMake("Foo".into())));
    }
}

#[cfg(test)]
mod tests_m4_annidate {
    use super::*;

    #[test]
    fn definizioni_annidate_e_versioni() {
        let t = "m4_define([gegl_major_minor_version], [0.4])\nm4_define([gegl_micro_version], [38])\n\
                 m4_define([gegl_required_version],\n          [gegl_major_minor_version.gegl_micro_version])\n\
                 PKG_CHECK_MODULES(GEGL, gegl-gegl_major_minor_version >= gegl_required_version,,\n\
                 [add_deps_error([gegl])])\nPKG_CHECK_MODULES(GIO_WINDOWS, gio-windows-2.0,,\n[add_deps_error([gio-windows-2.0])])\n";
        let m = scan_autoconf(t);
        assert_eq!(m, vec![Missing::PkgConfig("gegl-0.4".into())]);
        assert_eq!(replace_word("abc ab_c ab", "ab", "X"), "abc ab_c X");
    }
}

#[cfg(test)]
mod tests_famiglia {
    use super::family_of;

    #[test]
    fn famiglia_dei_progetti() {
        for (text, qmake, want) in [
            ("set(QT_MIN_VERSION \"6.6.0\")\nset(KF6_MIN_VERSION \"6.0\")\nfind_package(ECM)", None, "kde6"),
            ("find_package(ECM 5.90 REQUIRED NO_MODULE)\nfind_package(KF5 COMPONENTS I18n)\nfind_package(Qt5)", None, "kde5"),
            ("find_package(ECM)\nfind_package(Qt6 COMPONENTS Widgets)", None, "kde6"),
            ("find_package(Qt6 COMPONENTS Widgets)", None, "qt6"),
            ("find_package(Qt${QT_VERSION} )\nfind_package(Qt5)", None, "qt5"),
            ("", Some(6), "qt6"),
            ("", Some(5), "qt5"),
            ("dependency('gtk4', version: '>= 4.12')", None, "gtk4"),
            ("PKG_CHECK_MODULES(GTK, gtk+-3.0 >= 3.22)", None, "gtk3"),
            ("dependency('sdl2')", None, "altri"),
        ] {
            assert_eq!(family_of(text, qmake), want, "{text}");
        }
    }

    #[test]
    fn lettere_che_cambiano_lunghezza() {
        // «İ» in minuscolo occupa un byte in più: le posizioni devono restare quelle del testo.
        assert_eq!(super::calls("# İİİ\nFIND_PACKAGE(Qt6 è)", "find_package", true), ["Qt6 è"]);
    }

    #[test]
    fn opzioni_spente_e_nomi_che_iniziano_per_el() {
        let t = "if get_option('doc')\n  element = dependency('a')\n  elenco = dependency('b')\nelse\n  c = dependency('c')\nendif\n";
        let out = super::without_off_options(t, "option('doc', type: 'boolean', value: false)");
        assert!(!out.contains("'a'") && !out.contains("'b'") && out.contains("'c'"), "{out}");
    }
}
