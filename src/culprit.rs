//! Che cosa mancava al controllo che ha fermato la configurazione, quando il messaggio non lo
//! dice in un modo riconoscibile («Unable to find ncurses library»): si legge il controllo
//! stesso, nei file di CMake o nel registro di configure.

use crate::deps::Missing;
use std::path::Path;

/// Comandi CMake di un testo, in ordine: (nome minuscolo, argomenti, riga di inizio).
fn cmake_commands(text: &str) -> Vec<(String, Vec<String>, usize)> {
    let mut out = Vec::new();
    let (mut name, mut args, mut cur) = (String::new(), Vec::new(), String::new());
    let (mut depth, mut line, mut start) = (0usize, 1usize, 1usize);
    let (mut quoted, mut comment, mut escaped) = (false, false, false);
    for c in text.chars() {
        if c == '\n' {
            line += 1;
            comment = false;
        }
        if comment {
            continue;
        }
        // «\"» dentro un testo non lo chiude.
        if std::mem::take(&mut escaped) {
            cur.push(c);
            continue;
        }
        if c == '\\' && depth > 0 {
            escaped = true;
            cur.push(c);
            continue;
        }
        match c {
            '"' if depth > 0 => {
                quoted = !quoted;
            }
            '#' if !quoted => comment = true,
            '(' if !quoted => {
                depth += 1;
                if depth == 1 {
                    start = line;
                    args.clear();
                    cur.clear();
                }
            }
            ')' if !quoted && depth > 0 => {
                depth -= 1;
                if !cur.is_empty() {
                    args.push(std::mem::take(&mut cur));
                }
                if depth == 0 {
                    out.push((name.trim().to_lowercase(), std::mem::take(&mut args), start));
                    name.clear();
                }
            }
            c if depth == 0 => {
                if c.is_whitespace() && c == '\n' {
                    name.clear();
                } else {
                    name.push(c);
                }
            }
            c if (c.is_whitespace() || c == ';') && !quoted => {
                if !cur.is_empty() {
                    args.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    out
}

/// Quello che un comando di ricerca cercava, se il suo risultato finisce in `var`.
fn searched(name: &str, args: &[String], var: &str) -> Option<Missing> {
    let plain = |s: &&String| !s.contains(['$', '/']) && !s.is_empty();
    // Primo nome dopo la variabile, saltando la parola NAMES.
    let first_name = || args.iter().skip(1).find(|a| *a != "NAMES").filter(|a| !a.contains('$')).cloned();
    let is_var = args.first().is_some_and(|a| a == var);
    match name {
        "find_library" if is_var => {
            first_name().map(|n| Missing::Lib(n.trim_start_matches("lib").split(".so").next().unwrap_or("").trim_end_matches(".a").into()))
        }
        "find_path" | "find_file" if is_var => first_name().map(Missing::Header),
        "find_program" if is_var => first_name().map(Missing::Program),
        "check_include_file" | "check_include_files" | "check_include_file_cxx" if args.iter().skip(1).any(|a| a == var) => {
            args.iter().take_while(|a| *a != var).filter(|a| !a.contains('$')).last().map(|h| Missing::Header(h.clone()))
        }
        "check_library_exists" if args.last().is_some_and(|a| a == var) => args.first().filter(plain).map(|l| Missing::Lib(l.clone())),
        "pkg_check_modules" | "pkg_search_module" if args.first().is_some_and(|p| var == format!("{p}_FOUND") || var == p) => args
            .iter()
            .skip(1)
            .find(|a| !["REQUIRED", "QUIET", "IMPORTED_TARGET", "GLOBAL", "NO_CMAKE_PATH", "NO_CMAKE_ENVIRONMENT_PATH"].contains(&a.as_str()))
            .map(|m| m.split(['>', '<', '=']).next().unwrap_or("").to_string())
            .filter(|m| !m.is_empty() && !m.contains('$'))
            .map(Missing::PkgConfig),
        "find_package" => args
            .first()
            .filter(|p| var.strip_suffix("_FOUND").is_some_and(|v| v.eq_ignore_ascii_case(p)))
            .filter(plain)
            .map(|p| Missing::CMake(p.clone())),
        _ => None,
    }
}

/// `text`: il file CMake; `line`: la riga di `message(FATAL_ERROR …)`.
fn cmake_cause(text: &str, line: usize) -> Vec<Missing> {
    let commands: Vec<_> = cmake_commands(text).into_iter().take_while(|(_, _, l)| *l < line).collect();
    // L'if che racchiude il messaggio.
    let mut open = 0usize;
    let cond = commands.iter().rev().find(|(n, _, _)| match n.as_str() {
        "endif" => {
            open += 1;
            false
        }
        "if" if open > 0 => {
            open -= 1;
            false
        }
        "if" => true,
        _ => false,
    });
    let Some((_, cond, at)) = cond else { return vec![] };
    let mut out: Vec<Missing> = Vec::new();
    for w in cond.windows(2).filter(|w| w[0] == "NOT") {
        let var = w[1].trim_start_matches("${").trim_end_matches('}');
        let found = commands.iter().rev().filter(|(_, _, l)| l <= at).find_map(|(n, a, _)| searched(n, a, var));
        let Some(m) = found else { continue };
        // «find_path(mysql_INCLUDE_PATH mysql.h /usr/include /usr/include/mysql)»: il progetto
        // dice in quale cartella la distro la mette.
        if let Missing::Header(h) = &m {
            let args = commands.iter().rev().find(|(n, a, _)| n.starts_with("find_") && a.first().is_some_and(|v| v == var)).map(|(_, a, _)| a);
            for d in args.into_iter().flatten().filter(|d| d.starts_with("/usr/") && !d.starts_with("/usr/local") && *d != "/usr/include") {
                let f = Missing::File(format!("{}/{h}", d.trim_end_matches('/')));
                if !out.contains(&f) {
                    out.push(f);
                }
            }
        }
        if !out.contains(&m) {
            out.push(m);
        }
    }
    out
}

/// Messaggi «CMake Error at file.cmake:111 (message):» scritti dal progetto.
pub fn cmake(dir: &Path, output: &[String]) -> Vec<Missing> {
    let mut out: Vec<Missing> = Vec::new();
    for l in output {
        let Some((_, r)) = l.split_once("CMake Error at ") else { continue };
        let Some((at, _)) = r.split_once(" (message)") else { continue };
        let Some((file, line)) = at.rsplit_once(':') else { continue };
        let (path, Ok(line)) = (dir.join(file), line.parse::<usize>()) else { continue };
        if !path.starts_with(dir) {
            continue;
        }
        let text = std::fs::read(&path).map(|b| String::from_utf8_lossy(&b).to_string()).unwrap_or_default();
        for m in cmake_cause(&text, line) {
            if !out.contains(&m) {
                out.push(m);
            }
        }
    }
    for m in cmake_unset(dir, output) {
        if !out.contains(&m) {
            out.push(m);
        }
    }
    out
}

/// Riga con il solo nome di una variabile di CMake («BTRFSUTIL_LIB», anche seguita da «(ADVANCED)»).
pub fn unset_variable(line: &str) -> Option<&str> {
    let v = line.trim().trim_end_matches("(ADVANCED)").trim_end();
    let name = v.len() >= 3 && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    let upper = v.bytes().all(|b| !b.is_ascii_lowercase()) && v.bytes().any(|b| b.is_ascii_uppercase());
    (name && (upper || v.contains('_'))).then_some(v)
}

/// «The following variables are used in this project, but they are set to NOTFOUND»: sotto ci sono
/// le variabili, non le librerie. Cosa cercavano lo dicono i find_library e find_path del progetto.
fn cmake_unset(dir: &Path, output: &[String]) -> Vec<Missing> {
    let mut vars: Vec<&str> = Vec::new();
    let mut inside = false;
    for l in output.iter().map(|l| l.trim_start_matches('│').trim()) {
        if l.contains("but they are set to NOTFOUND") {
            inside = true;
        } else if inside && !l.is_empty() {
            if let Some(v) = unset_variable(l) {
                vars.push(v);
            } else if !l.starts_with("Please set them") && !l.starts_with("linked by") && !l.starts_with("used as") {
                inside = false;
            }
        }
    }
    let mut out = Vec::new();
    if vars.is_empty() {
        return out;
    }
    for f in crate::package::list_files(dir) {
        let n = f.to_string_lossy();
        if !(n.ends_with("CMakeLists.txt") || n.ends_with(".cmake")) || n.starts_with(crate::detect::BUILD_DIR) {
            continue;
        }
        let text = std::fs::read(dir.join(&f)).map(|b| String::from_utf8_lossy(&b).to_string()).unwrap_or_default();
        for (name, args, _) in cmake_commands(&text) {
            if let Some(m) = vars.iter().find_map(|v| searched(&name, &args, v))
                && !out.contains(&m)
            {
                out.push(m);
            }
        }
    }
    out
}

/// Ultimo controllo fallito prima dell'errore, in config.log: quasi sempre è la causa.
/// `modules`: nome del controllo → moduli pkg-config («PKG_CHECK_MODULES([CAP], [libcap])»).
fn configure_cause(log: &str, modules: impl Fn(&str) -> Vec<String>) -> Vec<Missing> {
    let mut last: Option<String> = None;
    let mut checking = String::new();
    for l in log.lines() {
        let Some((_, m)) = l.strip_prefix("configure:").and_then(|r| r.split_once(": ")) else { continue };
        if let Some(c) = m.strip_prefix("checking ") {
            checking = c.trim_start_matches("for ").trim().to_string();
        } else if m == "result: no" {
            last = Some(checking.clone());
        } else if m.starts_with("error: ") {
            break;
        }
    }
    let Some(c) = last.filter(|c| !c.is_empty()) else { return vec![] };
    if let Some((_, lib)) = c.split_once(" in -l") {
        return vec![Missing::Lib(lib.split_whitespace().next().unwrap_or("").to_string())];
    }
    if c.ends_with(".h") && !c.contains(' ') {
        return vec![Missing::Header(c)];
    }
    if c.contains(' ') {
        return vec![];
    }
    modules(&c).into_iter().map(Missing::PkgConfig).collect()
}

/// Controlli scritti a mano: «if $PKG_CONFIG --exists cups; then … else as_fn_error "No CUPS
/// pkgconfig file present…"». Si cerca il messaggio nello script e si risale al modulo chiesto.
fn hand_written_check(script: &str, log: &str) -> Vec<Missing> {
    let Some(msg) = log.lines().find_map(|l| l.strip_prefix("configure:")?.split_once(": error: ")).map(|(_, m)| m.trim()) else {
        return vec![];
    };
    let lines: Vec<&str> = script.lines().collect();
    let Some(at) = (msg.len() > 8).then(|| lines.iter().position(|l| l.contains("as_fn_error") && l.contains(msg))).flatten() else {
        return vec![];
    };
    for l in lines[at.saturating_sub(12)..at].iter().rev() {
        if l.contains("as_fn_error") {
            break;
        }
        let Some((_, rest)) = l.split_once("--exists ").filter(|_| l.contains("PKG_CONFIG") || l.contains("pkg-config")) else {
            continue;
        };
        let name: String = rest
            .trim_start_matches(['"', '\'', ' '])
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || "+-._".contains(*c))
            .collect();
        if !name.is_empty() && !name.starts_with('-') {
            return vec![Missing::PkgConfig(name)];
        }
    }
    vec![]
}

/// Moduli di «PKG_CHECK_MODULES([NOME], [a >= 1 b])» in un file di autoconf.
fn pkg_modules(text: &str, name: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    // I commenti di pkg.m4 («PKG_CHECK_MODULES(), but does not set variables…») non sono controlli.
    let code: String = text.lines().map(|l| l.split("dnl ").next().unwrap_or(l)).filter(|l| !l.trim_start().starts_with('#')).collect::<Vec<_>>().join("\n");
    for part in code.split("PKG_CHECK_").skip(1) {
        let Some((_, r)) = part.split_once('(') else { continue };
        let mut it = r.splitn(3, ',');
        let clean = |s: &str| s.trim().trim_matches(['[', ']', '"', '\'', ')']).trim().to_string();
        if it.next().map(clean).as_deref() != Some(name) {
            continue;
        }
        let list = it.next().unwrap_or("").split(')').next().map(clean).unwrap_or_default();
        let mut skip = false;
        for w in list.split_whitespace() {
            if skip {
                skip = false;
            } else if [">=", ">", "=", "<", "<="].contains(&w) {
                skip = true;
            } else if !w.contains(['$', '@', '(']) && !out.iter().any(|o| o == w) {
                out.push(w.to_string());
            }
        }
    }
    out
}

pub fn configure(dir: &Path) -> Vec<Missing> {
    let log = std::fs::read(dir.join("config.log")).map(|b| String::from_utf8_lossy(&b).to_string()).unwrap_or_default();
    let script = std::fs::read(dir.join("configure")).map(|b| String::from_utf8_lossy(&b).to_string()).unwrap_or_default();
    let asked = hand_written_check(&script, &log);
    if !asked.is_empty() {
        return asked;
    }
    configure_cause(&log, |name| {
        let mut out = Vec::new();
        for f in crate::package::list_files(dir) {
            let n = f.to_string_lossy();
            if (n.ends_with(".m4") || n.ends_with("configure.ac") || n.ends_with("configure.in"))
                && let Ok(b) = std::fs::read(dir.join(&f))
            {
                for m in pkg_modules(&String::from_utf8_lossy(&b), name) {
                    if !out.contains(&m) {
                        out.push(m);
                    }
                }
            }
        }
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: &str = "if(BUILD_X)\n  check_include_file(ncurses.h NCURSES_H)\n  find_library(NCURSES_LIB NAMES ncurses)\n  if(NOT NCURSES_H OR NOT NCURSES_LIB)\n    message(FATAL_ERROR \"Unable to find ncurses library\")\n  endif(NOT NCURSES_H)\nendif()\npkg_check_modules(AO QUIET ao>=1.0)\nif(AO_FOUND)\n set(A 1)\nendif()\nif(NOT AO_FOUND)\n  message(FATAL_ERROR \"no\")\nendif()\n";

    #[test]
    fn variabili_vuote_di_cmake() {
        let d = std::env::temp_dir().join(format!("ci-notfound-{}", std::process::id()));
        std::fs::create_dir_all(d.join("src")).unwrap();
        std::fs::write(d.join("src/CMakeLists.txt"), "find_library(BTRFSUTIL_LIB btrfsutil)\nfind_library(ALTRA altra)\n").unwrap();
        let l = ["CMake Error: The following variables are used in this project, but they are set to NOTFOUND.", "Please set them or make sure they are set and tested correctly in the CMake files:", "BTRFSUTIL_LIB", "    linked by target \"x\" in directory /x", "", "-- Generating done (0.0s)", "ALTRA"].map(String::from);
        assert_eq!(cmake(&d, &l), [Missing::Lib("btrfsutil".into())]);
        // Come nella compilazione vera, che del log tiene solo le righe utili.
        let kept: Vec<String> = l[..6].iter().filter(|l| crate::deps::is_relevant(l)).cloned().collect();
        assert_eq!(cmake(&d, &kept), [Missing::Lib("btrfsutil".into())]);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn controllo_di_cmake() {
        assert_eq!(cmake_cause(T, 5), [Missing::Header("ncurses.h".into()), Missing::Lib("ncurses".into())]);
        assert_eq!(cmake_cause(T, 13), [Missing::PkgConfig("ao".into())]);
        let t = "find_path(M mysql.h ${X} /usr/include/mysql /usr/local/include/mysql)\nif(NOT M)\nmessage(FATAL_ERROR a)\nendif()\n";
        assert_eq!(cmake_cause(t, 3), [Missing::File("/usr/include/mysql/mysql.h".into()), Missing::Header("mysql.h".into())]);
        assert!(cmake_cause("message(FATAL_ERROR \"x\")\n", 1).is_empty());
    }

    #[test]
    fn controllo_scritto_a_mano() {
        let s = "if test -n \"$PKG_CONFIG\"; then :\n  if $PKG_CONFIG --exists cups; then :\n  d=1\nelse $as_nop\n  as_fn_error $? \"No CUPS pkgconfig file present.\" \"$LINENO\" 5\nfi\n";
        let log = "configure:9: result: no\nconfigure:10: error: No CUPS pkgconfig file present.\n";
        assert_eq!(hand_written_check(s, log), [Missing::PkgConfig("cups".into())]);
        assert!(hand_written_check(s, "configure:10: error: altro motivo qui\n").is_empty());
    }

    #[test]
    fn commenti_di_pkg_m4() {
        let m4 = "dnl Similar to PKG_CHECK_MODULES(), but does not set variables or print errors.\ndnl\ndnl Please remember that m4 expands\n# PKG_CHECK_MODULES([], [nemmeno questo])\nPKG_CHECK_MODULES([WV], [wv-1.0 >= 1.2.0])\n";
        assert!(pkg_modules(m4, "").is_empty());
        assert_eq!(pkg_modules(m4, "WV"), ["wv-1.0"]);
        assert!(configure_cause("configure:1: checking for \nconfigure:2: result: no\nconfigure:3: error: x\n", |n| pkg_modules(m4, n)).is_empty());
    }

    #[test]
    fn controllo_di_configure() {
        let log = "configure:1: checking for CHECK\nconfigure:2: result: yes\nconfigure:3: checking for CAP\nconfigure:9: result: no\nconfigure:10: error: '--disable-linux-caps' is incompatible\n";
        let m4 = "PKG_CHECK_MODULES([CAP], [libcap >= 2.2], [have=yes], [have=no])";
        assert_eq!(configure_cause(log, |n| pkg_modules(m4, n)), [Missing::PkgConfig("libcap".into())]);
        let log = "configure:1: checking for foo in -lbar\nconfigure:2: result: no\nconfigure:3: error: no bar\n";
        assert_eq!(configure_cause(log, |_| vec![]), [Missing::Lib("bar".into())]);
    }

    #[test]
    fn virgolette_dentro_un_testo() {
        let t = "string(REPLACE \"\\\"\" \"\" a b)\nfind_library(X_LIB x)\nif(NOT X_LIB)\n message(FATAL_ERROR \"manca\")\nendif()\n";
        assert_eq!(super::cmake_cause(t, 4), [crate::deps::Missing::Lib("x".into())]);
    }
}
