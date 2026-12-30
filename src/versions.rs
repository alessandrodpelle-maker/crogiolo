//! Librerie troppo vecchie: il progetto chiede una versione più nuova di quella che la
//! distro (o il contenitore) offre. Nessun pacchetto lo risolve, quindi va riconosciuto
//! subito e spiegato, invece di scaricare dipendenze e fermarsi a metà.

use crate::deps::Missing;
use crate::pkgmgr::Pm;
use std::path::Path;

#[derive(Debug, Clone, PartialEq)]
pub struct TooOld {
    /// Nome della libreria come la chiama il progetto (Qt6, libtorrent-rasterbar…).
    pub what: String,
    /// Versione minima richiesta.
    pub need: String,
    /// Versione disponibile (installata o nei repository), se si conosce.
    pub have: Option<String>,
}

/// Una libreria troppo nuova: il progetto accetta solo versioni fino a un certo punto
/// («['>=0.14.0', '<0.15.0']»), e quella della distro è oltre. Una versione ancora più nuova
/// non serve a niente: servono le correzioni della distro, o una base più vecchia.
#[derive(Debug, Clone, PartialEq)]
pub struct TooNew {
    pub what: String,
    /// Tutte le condizioni del progetto: operatore e versione.
    pub limits: Vec<(String, String)>,
    pub have: String,
}

impl TooNew {
    /// Questa versione rispetta tutte le condizioni del progetto?
    pub fn fits(&self, v: &str) -> bool {
        self.limits.iter().all(|(op, n)| satisfies(v, op, n))
    }

    /// Il limite superato, da mostrare: «< 0.15.0».
    pub fn limit(&self) -> String {
        self.limits
            .iter()
            .find(|(op, n)| !satisfies(&self.have, op, n))
            .map(|(op, n)| if op == "=" { n.clone() } else { format!("{op} {n}") })
            .unwrap_or_default()
    }
}

fn satisfies(v: &str, op: &str, need: &str) -> bool {
    match op {
        ">=" => !older(v, need),
        ">" => older(need, v),
        "<" => older(v, need),
        "<=" => !older(need, v),
        "!=" => older(v, need) || older(need, v),
        _ => !older(v, need) && !older(need, v),
    }
}

/// «>=0.14.0,<0.15.0», «'>= 0.14.0', '<0.15.0'» → operatori e versioni.
fn limits(text: &str) -> Vec<(String, String)> {
    text.split([',', '\'', '"', '[', ']', ';'])
        .map(str::trim)
        .filter_map(|p| {
            let i = p.find(|c: char| !"<>=!~ ".contains(c))?;
            let (op, v) = (p[..i].trim(), p[i..].trim());
            let v = v.split_whitespace().next()?;
            if !v.starts_with(|c: char| c.is_ascii_digit()) {
                return None;
            }
            let op = match op {
                "" | ">=" | "~=" => ">=",
                "=" | "==" => "=",
                ">" | "<" | "<=" | "!=" => op,
                _ => return None,
            };
            Some((op.to_string(), v.to_string()))
        })
        .collect()
}

/// Una versione che il progetto rifiuta: troppo vecchia o troppo nuova.
enum Unfit {
    Old(TooOld),
    New(TooNew),
}

/// Quale delle due, dalle condizioni del progetto e dalla versione trovata.
fn classify(what: &str, limits: Vec<(String, String)>, have: &str) -> Option<Unfit> {
    let min = limits.iter().find(|(op, n)| matches!(op.as_str(), ">=" | ">" | "=") && older(have, n) || op == ">" && !satisfies(have, op, n));
    if let Some((_, n)) = min {
        return Some(Unfit::Old(TooOld { what: what.into(), need: n.clone(), have: Some(have.into()) }));
    }
    let t = TooNew { what: what.into(), limits, have: have.into() };
    (!t.fits(have)).then_some(Unfit::New(t))
}

/// Righe del log che servono a [`from_log`] (le altre non si tengono in memoria).
pub fn is_relevant(l: &str) -> bool {
    l.contains("Could not find a configuration file")
        || l.contains("requested version")
        || l.contains(", version: ")
        || l.contains("unsuitable version")
        || l.contains("Requested '")
        || l.contains("but need:")
        || (l.contains(" >= ") && l.contains("not found"))
        || l.contains("Invalid version, need")
        || l.contains("required version is '")
        || l.contains("requires a different Python")
        || l.contains("Missing dep: ")
        || l.contains("missing dependency ")
        // Righe di errore: dicono quali versioni hanno fermato davvero la configurazione.
        || l.contains("Error")
        || l.contains("ERROR")
}

/// Come [`from_log`], ma solo le versioni che hanno fermato la configurazione: una riga di
/// errore le nomina (o sta subito sopra). Le dipendenze facoltative troppo vecchie vengono
/// solo saltate dal progetto e non sono un errore.
pub fn fatal_from_log(lines: &[String]) -> Vec<TooOld> {
    from_log(lines).into_iter().filter(|t| stops(lines, &t.what)).collect()
}

/// Le librerie troppo nuove che hanno fermato la configurazione.
pub fn too_new_from_log(lines: &[String]) -> Vec<TooNew> {
    scan(lines).1.into_iter().filter(|t| stops(lines, &t.what)).collect()
}

/// Un errore nomina questa libreria: sulla stessa riga, oppure in un'intestazione subito sopra
/// («CMake Error at …:», «configure: error: … were not met:»).
fn stops(lines: &[String], what: &str) -> bool {
    let is_err = |l: &str| l.to_lowercase().contains("error");
    lines.iter().enumerate().any(|(i, l)| {
        l.contains(what)
            && (is_err(l) || lines[i.saturating_sub(2)..i].iter().any(|x| is_err(x) && x.trim_end().ends_with(':')))
    })
}

/// Confronto numerico «6.4.2» < «6.6.0». Le parti non numeriche si ignorano.
pub fn older(have: &str, need: &str) -> bool {
    let nums = |s: &str| -> Vec<u64> {
        s.split(['.', '-', '+', '~'])
            .map_while(|p| {
                p.chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect::<String>()
                    .parse()
                    .ok()
            })
            .collect()
    };
    let (h, n) = (nums(have), nums(need));
    for i in 0..n.len().max(h.len()) {
        let (a, b) = (
            h.get(i).copied().unwrap_or(0),
            n.get(i).copied().unwrap_or(0),
        );
        if a != b {
            return a < b;
        }
    }
    false
}

fn quoted(s: &str) -> Vec<String> {
    s.split('"')
        .skip(1)
        .step_by(2)
        .map(str::to_string)
        .collect()
}

/// Versione installata di un modulo pkg-config.
fn installed_pc_version(name: &str) -> Option<String> {
    if cfg!(test) {
        return None;
    }
    crate::runner::capture("pkg-config", &["--modversion", name])
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// Riconosce nel log gli errori «serve la versione X» di CMake, pkg-config, meson e configure.
pub fn from_log(lines: &[String]) -> Vec<TooOld> {
    scan(lines).0
}

fn scan(lines: &[String]) -> (Vec<TooOld>, Vec<TooNew>) {
    let mut out: Vec<TooOld> = Vec::new();
    let mut new: Vec<TooNew> = Vec::new();
    let mut unfit: Vec<Unfit> = Vec::new();
    let mut push = |t: TooOld| {
        if !out.iter().any(|o| o.what == t.what) {
            out.push(t);
        }
    };
    let clean: Vec<String> = lines
        .iter()
        .map(|l| l.trim_start_matches(['│', ' ']).trim_end().to_string())
        .collect();
    for (i, l) in clean.iter().enumerate() {
        // CMake (config): Could not find a configuration file for package "Qt6" that is
        // compatible with requested version "6.6.0". … Qt6Config.cmake, version: 6.4.2
        if l.contains("Could not find a configuration file for package") {
            let joined: String = clean[i..clean.len().min(i + 3)].join(" ");
            let q = quoted(&joined);
            if joined.contains("requested version") && q.len() >= 2 {
                let have = clean[i..clean.len().min(i + 8)]
                    .iter()
                    .find_map(|x| x.split("version: ").nth(1).map(|v| v.trim().to_string()));
                match have {
                    // «version: 6.1» con richiesta «5.0»: quella trovata è più nuova, ma CMake dice
                    // che non è compatibile. (Con «(64bit)» il problema è l'architettura.)
                    Some(h) if !older(&h, &q[1]) => {
                        if !h.contains("bit)") {
                            unfit.push(Unfit::New(TooNew { what: q[0].clone(), limits: vec![("=".into(), q[1].clone())], have: h }));
                        }
                    }
                    have => push(TooOld { what: q[0].clone(), need: q[1].clone(), have }),
                }
            }
        }
        // CMake (modulo): Could NOT find ZLIB: Found unsuitable version "1.2", but required is at least "1.3"
        if l.contains("Could NOT find") && l.contains("unsuitable version") {
            let name = l
                .split("Could NOT find ")
                .nth(1)
                .and_then(|r| r.split([':', ' ']).next())
                .unwrap_or("")
                .to_string();
            let q = quoted(l);
            if !name.is_empty() && q.len() >= 2 {
                push(TooOld {
                    what: name,
                    need: q[1].clone(),
                    have: Some(q[0].clone()),
                });
            }
        }
        // Messaggio del progetto: «Package LibtorrentRasterbar >= 2.0.10 not found»
        if let Some(rest) = l.split("Package ").nth(1)
            && let Some((name, ver)) = rest.split_once(" >= ")
            && ver.contains("not found")
            && !name.contains(' ')
        {
            let need = ver.split_whitespace().next().unwrap_or("").to_string();
            push(TooOld {
                what: name.to_string(),
                need,
                have: None,
            });
        }
        // Script di meson: «glad (required: >= 2.0, found: 0.1.30) was not found in PYTHONPATH»
        if let Some((head, rest)) = l.split_once(" (required: >= ")
            && let Some((need, rest2)) = rest.split_once(", found: ")
        {
            let name = head.rsplit([' ', ':']).next().unwrap_or("").to_string();
            let have = rest2.split(')').next().unwrap_or("").trim().to_string();
            if !name.is_empty() && !need.contains(' ') {
                push(TooOld {
                    what: name,
                    need: need.trim().to_string(),
                    have: (have != "none" && !have.is_empty()).then_some(have),
                });
            }
        }
        // configure di FFmpeg e simili: «ERROR: libvpl >= 2.6 not found»
        if let Some(rest) = l.strip_prefix("ERROR: ")
            && let Some((name, ver)) = rest.split_once(" >= ")
            && ver.trim_end().ends_with("not found")
            && !name.contains(' ')
        {
            push(TooOld {
                what: name.to_string(),
                need: ver.split_whitespace().next().unwrap_or("").to_string(),
                have: None,
            });
        }
        // pip: «ERROR: Package 'yt-dlp' requires a different Python: 3.10.12 not in '>=3.11'»
        if let Some(rest) = l.split("requires a different Python: ").nth(1)
            && let Some((have, need)) = rest.split_once(" not in ")
        {
            unfit.extend(classify("Python", limits(need), have.trim()));
        }
        // Riepiloghi di configure: «Missing dep: gegl-0.4 >= 0.4.38», «Error: missing dependency
        // gexiv2 >= 0.10.6». Se la libreria è installata ma più vecchia, è troppo vecchia.
        for marker in ["Missing dep: ", "missing dependency "] {
            if let Some(rest) = l.split(marker).nth(1) {
                let w: Vec<&str> = rest.split_whitespace().collect();
                if let [name, ">=" | ">", need, ..] = w.as_slice()
                    && let Some(have) = installed_pc_version(name)
                    && crate::builddep::version_cmp(&have, need).is_lt()
                {
                    push(TooOld {
                        what: name.to_string(),
                        need: need.to_string(),
                        have: Some(have),
                    });
                }
            }
        }
        // pkg-config: Requested 'gtk+-3.0 >= 3.24' but version of GTK+ is 3.22.30
        if let Some(rest) = l.split("Requested '").nth(1)
            && let Some((req, tail)) = rest.split_once("' but version of ")
            && let Some((name, need)) = req.split_once(">=")
        {
            let have = tail.split(" is ").nth(1).map(|v| v.trim().to_string());
            push(TooOld {
                what: name.trim().to_string(),
                need: need.trim().to_string(),
                have,
            });
        }
        // meson: «Dependency qt6 found: NO. Found 6.4.2 but need: '>= 6.6'» e
        // «Dependency libplacebo found: NO found 6.338.2 but need: '>=7.387.0'»
        if l.contains("found: NO") && l.contains("but need:") {
            let name = l
                .split("ependency ")
                .nth(1)
                // «Program blueprint-compiler found: NO found 0.19.0 but need: '>= 0.20.0'»
                .or_else(|| l.split("Program ").nth(1))
                .and_then(|r| r.split_whitespace().next());
            let have = l
                .split("found: NO")
                .nth(1)
                .and_then(|r| r.split(['F', 'f']).nth(1))
                .and_then(|r| r.strip_prefix("ound "))
                .and_then(|r| r.split_whitespace().next());
            // Prima di «; matched:» le condizioni non rispettate; dopo la versione può esserci il
            // percorso del programma tra parentesi.
            let need = l.split("need:").nth(1).unwrap_or("").split(" (").next().unwrap_or("");
            let need = limits(&need.replace("matched:", ""));
            let name = name.map(|n| n.trim_matches(['\'', '"']));
            match (name, have.map(|h| h.trim_end_matches('.'))) {
                (Some(n), Some(h)) => unfit.extend(classify(n, need, h)),
                (Some(n), None) => {
                    if let Some((_, v)) = need.into_iter().find(|(op, _)| op.starts_with('>')) {
                        push(TooOld { what: n.to_string(), need: v, have: None });
                    }
                }
                _ => {}
            }
        }
        // pkgconf: «Package 'gexiv2' has version '0.16.2', required version is '< 0.15.0'»
        if let Some((head, need)) = l.split_once(", required version is '")
            && let Some((name, have)) = head.split_once("' has version '")
        {
            let name = name.rsplit('\'').next().unwrap_or(name);
            unfit.extend(classify(name, limits(need), have.trim_end_matches('\'')));
        }
        // meson: «Invalid version, need 'libplacebo' ['>=7.387.0'] found '6.338.2'»
        if let Some(rest) = l.split("Invalid version, need ").nth(1) {
            // Tra il nome e la versione trovata possono esserci più condizioni.
            if let Some((head, have)) = rest.split_once("] found '")
                && let Some((name, need)) = head.split_once('[')
            {
                let have = have.split('\'').next().unwrap_or(have);
                unfit.extend(classify(name.trim().trim_matches('\''), limits(need), have));
            }
        }
        for u in unfit.drain(..) {
            match u {
                Unfit::Old(t) => push(t),
                Unfit::New(t) if !new.iter().any(|n| n.what == t.what) => new.push(t),
                Unfit::New(_) => {}
            }
        }
    }
    (out, new)
}

const OTHER_SYSTEMS: [&str; 14] =
    ["apple", "macos", "osx", "darwin", "win32", "win64", "windows", "msvc", "mingw", "android", "ios", "emscripten", "wasm", "haiku"];

/// File CMake per un altro sistema («platform_apple.cmake»): le sue richieste qui non valgono.
fn for_other_system(name: &str) -> bool {
    name.to_lowercase().split(|c: char| !c.is_ascii_alphanumeric()).any(|w| OTHER_SYSTEMS.contains(&w))
}

/// Il testo senza ciò che sta dentro «if(APPLE)», «elseif(WIN32)»…
fn without_other_systems(text: &str) -> String {
    let other = |cond: &str| {
        let c = cond.to_lowercase();
        let words: Vec<&str> = c.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).filter(|w| !w.is_empty()).collect();
        !words.is_empty() && words.iter().all(|w| OTHER_SYSTEMS.contains(w) || ["or", "cygwin", "minix"].contains(w))
    };
    let mut out = String::new();
    // Per ogni «if» aperto: il ramo attuale è di un altro sistema?
    let mut open: Vec<bool> = Vec::new();
    for l in text.lines() {
        let t = l.trim().to_lowercase();
        let call = |k: &str| t.strip_prefix(k).map(str::trim_start).and_then(|r| r.strip_prefix('(')).map(str::to_string);
        if let Some(c) = call("if") {
            open.push(other(&c));
        } else if let Some(c) = call("elseif") {
            if let Some(o) = open.last_mut() {
                *o = other(&c);
            }
        } else if call("else").is_some() {
            if let Some(o) = open.last_mut() {
                *o = false;
            }
        } else if call("endif").is_some() {
            open.pop();
        } else if !open.contains(&true) {
            out.push_str(l);
            out.push('\n');
        }
    }
    out
}

/// Versioni minime dichiarate nei file CMake del progetto: `find_package(Qt6 6.6 …)`,
/// anche con variabili (`set(minQt6Version 6.6.0)` + `find_package(Qt6 ${minQt6Version} …)`),
/// e `pkg_check_modules(… "libfoo>=1.2")`.
pub fn required_cmake(dir: &Path) -> Vec<(Missing, String)> {
    let mut texts = Vec::new();
    let mut stack = vec![(dir.to_path_buf(), 0)];
    while let Some((d, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            if p.is_dir() {
                if depth < 3 && !name.starts_with('.') && !name.starts_with('_') && name != "build"
                {
                    stack.push((p, depth + 1));
                }
            } else if (name == "CMakeLists.txt" || name.ends_with(".cmake") && !for_other_system(&name))
                && let Ok(t) = std::fs::read_to_string(&p)
            {
                texts.push(without_other_systems(&t));
            }
        }
    }
    let all = texts.join("\n");
    // Variabili: set(nome valore)
    let mut vars: Vec<(String, String)> = Vec::new();
    for l in all.lines() {
        let l = l.trim();
        // CMake non distingue maiuscole e ammette spazi prima della parentesi: «set (X "1.2")».
        let lower = l.to_ascii_lowercase();
        if let Some(rest) = lower
            .strip_prefix("set")
            .map(str::trim_start)
            .filter(|r| r.starts_with('('))
            .map(|r| &l[l.len() - r.len() + 1..])
        {
            let toks: Vec<&str> = rest.trim_end_matches(')').split_whitespace().collect();
            let v = toks.get(1).map(|v| v.trim_matches('"')).unwrap_or("");
            if toks.len() == 2 && v.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                vars.push((toks[0].to_string(), v.to_string()));
            }
        }
    }
    let expand = |t: &str| -> Option<String> {
        let t = t.trim_matches('"');
        if let Some(v) = t.strip_prefix("${").and_then(|r| r.strip_suffix('}')) {
            return vars.iter().find(|(k, _)| k == v).map(|(_, x)| x.clone());
        }
        t.chars()
            .next()
            .filter(|c| c.is_ascii_digit())
            .map(|_| t.to_string())
    };
    let mut out: Vec<(Missing, String)> = Vec::new();
    let mut add = |m: Missing, v: String| {
        if let Some(i) = out.iter().position(|(x, _)| *x == m) {
            if older(&out[i].1, &v) {
                out[i].1 = v;
            }
        } else {
            out.push((m, v));
        }
    };
    for l in all.lines() {
        let l = l.trim();
        let lower = l.to_ascii_lowercase();
        if let Some(rest) = lower
            .strip_prefix("find_package")
            .map(str::trim_start)
            .filter(|r| r.starts_with('('))
            .map(|r| &l[l.len() - r.len() + 1..])
        {
            let toks: Vec<&str> = rest.trim_end_matches(')').split_whitespace().collect();
            // Solo le dipendenze obbligatorie: quelle facoltative non fermano la compilazione.
            if toks.len() >= 2
                && toks.contains(&"REQUIRED")
                && !toks[0].contains('$')
                && let Some(v) = expand(toks[1])
            {
                add(Missing::CMake(toks[0].to_string()), v);
            }
        }
        if (lower.contains("pkg_check_modules(") || lower.contains("pkg_search_module("))
            && l.split_whitespace()
                .any(|t| t.trim_end_matches(')') == "REQUIRED")
        {
            for tok in l.split(['"', ' ', '(', ')']) {
                if let Some((n, v)) = tok.split_once(">=")
                    && !n.is_empty()
                    && let Some(v) = expand(v)
                {
                    add(Missing::PkgConfig(n.to_string()), v);
                }
            }
        }
    }
    out
}

/// Versioni minime in meson.build: dependency('qt6', version: '>= 6.6').
pub fn required_meson(dir: &Path) -> Vec<(Missing, String)> {
    let Ok(text) = std::fs::read_to_string(dir.join("meson.build")) else {
        return vec![];
    };
    let compact: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = Vec::new();
    for part in compact.split("dependency(").skip(1) {
        let body = part.split(')').next().unwrap_or("");
        let name = body.split(['\'', '"']).nth(1).unwrap_or("");
        // «required: get_option(…)» o «required: false»: dipendenza facoltativa.
        if let Some(r) = body.split("required").nth(1)
            && !r.trim_start_matches([' ', ':']).starts_with("true")
        {
            continue;
        }
        if let Some(v) = body.split("version").nth(1)
            && let Some(req) = v.split(['\'', '"']).nth(1)
            && let Some(ver) = req.trim().strip_prefix(">=")
            && !name.is_empty()
        {
            out.push((Missing::PkgConfig(name.to_string()), ver.trim().to_string()));
        }
    }
    out
}

/// Versione disponibile di un pacchetto: installata, altrimenti quella che si installerebbe.
/// Con un'epoca («7:6.1.1») la numerazione del pacchetto non è quella della libreria (es.
/// ffmpeg 6.1 contiene libavformat 60.16): in quel caso non si può confrontare → None.
pub fn available(pm: Pm, pkg: &str) -> Option<String> {
    let strip = |v: &str| -> Option<String> {
        if v.contains(':') {
            return None;
        }
        Some(v.split(['-', '+', '~']).next().unwrap_or(v).to_string())
    };
    match pm {
        Pm::Apt => {
            let o = std::process::Command::new("apt-cache")
                .args(["policy", pkg])
                .env("LC_ALL", "C")
                .output()
                .ok()?;
            let t = String::from_utf8_lossy(&o.stdout).to_string();
            let get = |k: &str| {
                t.lines()
                    .find_map(|l| l.trim().strip_prefix(k).map(|v| v.trim().to_string()))
                    .filter(|v| v != "(none)" && !v.is_empty())
            };
            get("Installed:")
                .or_else(|| get("Candidate:"))
                .and_then(|v| strip(&v))
        }
        Pm::Dnf | Pm::Zypper | Pm::Pacman => {
            let o = std::process::Command::new("rpm")
                .args(["-q", "--qf", "%{VERSION}\n", pkg])
                .output()
                .ok()
                .filter(|o| o.status.success())?;
            // Una riga per architettura, se il pacchetto è installato in due.
            Some(String::from_utf8_lossy(&o.stdout).lines().next()?.trim().to_string())
        }
    }
}

/// Python minimo dichiarato dal progetto: «requires-python = ">=3.11,<4"» (pyproject.toml),
/// «python_requires» (setup.cfg, setup.py). pip rifiuterebbe comunque quelli più vecchi.
fn required_python(dir: &Path) -> Option<String> {
    ["pyproject.toml", "setup.cfg", "setup.py"].into_iter().find_map(|f| min_python(&std::fs::read_to_string(dir.join(f)).ok()?))
}

fn min_python(text: &str) -> Option<String> {
    text.lines().map(str::trim).filter(|l| !l.starts_with('#')).find_map(|l| {
        let rest = l.strip_prefix("requires-python").or_else(|| l.split_once("python_requires").map(|(_, r)| r))?;
        let rest = rest.trim_start().strip_prefix('=')?;
        let (_, v) = rest.split_once(">=")?;
        let v: String = v.trim_start().chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
        (v.starts_with("3.")).then(|| v.trim_end_matches('.').to_string())
    })
}

/// Controllo prima di scaricare le dipendenze: per ogni versione minima dichiarata, la
/// versione che la distro offre.
pub fn precheck(dir: &Path, sys: crate::detect::BuildSystem, pm: Pm) -> Vec<TooOld> {
    use crate::detect::BuildSystem;
    let req = match sys {
        BuildSystem::CMake => required_cmake(dir),
        BuildSystem::Meson => required_meson(dir),
        _ => vec![],
    };
    let mut out = Vec::new();
    if sys == BuildSystem::Python
        && let Some(need) = required_python(dir)
        && let Some(have) = crate::runner::capture("python3", &["-c", "import sys; print('%d.%d.%d' % sys.version_info[:3])"]).map(|v| v.trim().to_string())
        && older(&have, &need)
    {
        out.push(TooOld { what: "Python".into(), need, have: Some(have) });
    }
    for (m, need) in req {
        let what = match &m {
            Missing::CMake(n) | Missing::PkgConfig(n) => n.clone(),
            _ => continue,
        };
        // Le parti di Qt hanno la versione di Qt: basta il pacchetto principale.
        let pkg = crate::deps::resolve(std::slice::from_ref(&m))
            .into_iter()
            .filter(|s| s.selected)
            .find_map(|s| s.packages.into_iter().next());
        let Some(pkg) = pkg else { continue };
        // Versione esatta se la libreria è già installata (pkg-config); altrimenti quella del
        // pacchetto, solo se chiara (almeno «X.Y», senza epoca): un pacchetto con una
        // numerazione diversa da quella della libreria non deve bloccare per sbaglio.
        if let Some(have) = installed_version(&m).or_else(|| available(pm, &pkg))
            && have
                .split('.')
                .take_while(|p| p.chars().next().is_some_and(|c| c.is_ascii_digit()))
                .count()
                >= 2
            && older(&have, &need)
        {
            out.push(TooOld {
                what,
                need,
                have: Some(have),
            });
        }
    }
    out
}

/// Versione installata secondo pkg-config (la stessa che vedranno meson e CMake).
fn installed_version(m: &Missing) -> Option<String> {
    let Missing::PkgConfig(n) = m else {
        return None;
    };
    let o = std::process::Command::new("pkg-config")
        .args(["--modversion", n])
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let v = String::from_utf8_lossy(&o.stdout).trim().to_string();
    (!v.is_empty()).then_some(v)
}

/// Nome della distro dove si compila (nel contenitore: quella del contenitore).
pub fn distro_name() -> String {
    std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|t| {
            t.lines().find_map(|l| {
                l.strip_prefix("PRETTY_NAME=")
                    .map(|v| v.trim_matches('"').to_string())
            })
        })
        .unwrap_or_else(|| "questa distro".into())
}

/// È la prima riga della spiegazione di [`explain`]?
pub fn is_explanation(l: &str) -> bool {
    l.contains("chiede librerie più nuove")
}

/// Spiegazione delle librerie troppo nuove. `older_base`: contenitore più vecchio che ha la
/// versione giusta, se c'è.
pub fn explain_new(list: &[TooNew], older_base: Option<&str>) -> Vec<String> {
    let mut v = vec![format!("✘ Questa versione del programma non accetta le librerie di {}, che sono più nuove:", distro_name())];
    for t in list {
        v.push(format!("   • {}: il progetto vuole una versione {}, qui c'è la {}", t.what, t.limit(), t.have));
    }
    v.push("  Non è un pacchetto che manca, e un contenitore più recente non aiuta.".into());
    match older_base {
        Some(b) => v.push(format!("  ➜ Soluzione più semplice: scegli il contenitore {b} (oppure «Automatico») nelle Impostazioni: lì la versione è quella giusta.")),
        None => v.push("  ➜ Soluzione più semplice: prova una versione più recente del programma, già adattata a queste librerie.".into()),
    }
    v
}

/// Spiegazione per chi usa l'app, con cosa può fare.
pub fn explain(list: &[TooOld], in_container: bool) -> Vec<String> {
    let mut v = vec![format!(
        "✘ Questa versione del programma chiede librerie più nuove di quelle di {}:",
        distro_name()
    )];
    for t in list {
        v.push(match &t.have {
            Some(h) => format!(
                "   • {}: serve almeno la {}, qui c'è la {}",
                t.what, t.need, h
            ),
            None => format!(
                "   • {}: serve almeno la {}, qui c'è una versione più vecchia",
                t.what, t.need
            ),
        });
    }
    v.push(
        "  Non è un pacchetto che manca: nessuna installazione lo risolve, perciò mi fermo qui."
            .into(),
    );
    v.push("  Cosa puoi fare:".into());
    v.push(
        "   – compilare una versione precedente del programma, fatta per librerie di questa età;"
            .into(),
    );
    if in_container {
        v.push("   – in Impostazioni scegliere un contenitore più recente (es. Debian stable): l'AppImage però partirà solo sulle distro altrettanto recenti.".into());
    } else {
        v.push("   – creare un'AppImage con «Dipendenze incluse» e un contenitore recente (Impostazioni), che però partirà solo sulle distro altrettanto recenti.".into());
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versioni() {
        assert!(older("6.4.2", "6.6.0"));
        assert!(!older("6.8.2", "6.6.0"));
        assert!(older("2.0.8", "2.0.10"));
        assert!(!older("1.3", "1.2.11"));
        assert!(!older("6.6", "6.6.0"));
    }

    #[test]
    fn errori_di_versione() {
        let log: Vec<String> = [
            "│ CMake Error at cmake/Modules/CheckPackages.cmake:49 (find_package):",
            "│   Could not find a configuration file for package \"Qt6\" that is compatible",
            "│   with requested version \"6.6.0\".",
            "│   The following configuration files were considered but not accepted:",
            "│     /usr/lib/x86_64-linux-gnu/cmake/Qt6/Qt6Config.cmake, version: 6.4.2",
            "│   Package LibtorrentRasterbar >= 2.0.10 not found with CMake or pkg-config.",
            "Requested 'gtk+-3.0 >= 3.24' but version of GTK+ is 3.22.30",
            "Dependency qt6 found: NO. Found 6.4.2 but need: '>= 6.6'",
            "  Could NOT find ZLIB: Found unsuitable version \"1.2.8\", but required is at least \"1.2.11\" (found /usr/lib/libz.so)",
            "Dependency libplacebo found: NO found 6.338.2 but need: '>=7.387.0'",
            "ERROR: Package 'yt-dlp' requires a different Python: 3.10.12 not in '>=3.11'",
            "meson.build:30:13: ERROR: Dependency lookup for libass with method 'pkgconfig' failed: Invalid version, need 'libass' ['>=0.17'] found '0.15.2'.",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let v = from_log(&log);
        let names: Vec<&str> = v.iter().map(|t| t.what.as_str()).collect();
        assert_eq!(
            names,
            [
                "Qt6",
                "LibtorrentRasterbar",
                "gtk+-3.0",
                "qt6",
                "ZLIB",
                "libplacebo",
                "Python",
                "libass"
            ]
        );
        assert_eq!(v[5].need, "7.387.0");
        assert_eq!(v[5].have.as_deref(), Some("6.338.2"));
        assert_eq!(v[6].need, "3.11");
        assert_eq!(v[6].have.as_deref(), Some("3.10.12"));
        assert_eq!(v[7].need, "0.17");
        assert_eq!(v[7].have.as_deref(), Some("0.15.2"));
        assert_eq!(v[0].need, "6.6.0");
        assert_eq!(v[0].have.as_deref(), Some("6.4.2"));
        assert_eq!(v[1].need, "2.0.10");
        assert_eq!(v[2].have.as_deref(), Some("3.22.30"));
        assert_eq!(v[3].need, "6.6");
        assert_eq!(v[4].have.as_deref(), Some("1.2.8"));
    }

    #[test]
    fn librerie_troppo_nuove() {
        let v = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // GIMP 3.2.8 su Debian Testing.
        let log = v(&[
            "│ Dependency gexiv2 for host machine found: NO. Found 0.16.2 but need: '<0.15.0' ; matched: '>=0.14.0'",
            "│ meson.build:473:20: ERROR: Dependency lookup for gexiv2 with method 'pkg-config' failed: Invalid version, need 'gexiv2' ['<0.15.0'] found '0.16.2'.",
        ]);
        assert!(from_log(&log).is_empty() && fatal_from_log(&log).is_empty());
        let n = too_new_from_log(&log);
        assert_eq!(n.len(), 1);
        assert_eq!((n[0].what.as_str(), n[0].limit().as_str(), n[0].have.as_str()), ("gexiv2", "< 0.15.0", "0.16.2"));
        assert!(n[0].fits("0.14.3") && !n[0].fits("0.12.1") && !n[0].fits("0.16.0"));
        // Più condizioni insieme: decide quella non rispettata.
        let two = |have: &str| v(&[&format!("a.build:1:1: ERROR: Dependency lookup for x with method 'pkgconfig' failed: Invalid version, need 'x' ['>=2.0', '<3'] found '{have}'.")]);
        assert_eq!(fatal_from_log(&two("1.9"))[0].need, "2.0");
        assert!(too_new_from_log(&two("1.9")).is_empty());
        assert_eq!(too_new_from_log(&two("3.1"))[0].limit(), "< 3");
        assert!(fatal_from_log(&two("3.1")).is_empty());
        // pkgconf, CMake, pip.
        let log = v(&[
            "configure: error: Package requirements (foo < 2) were not met:",
            "Package 'foo' has version '2.4', required version is '< 2'",
        ]);
        assert_eq!(too_new_from_log(&log)[0].what, "foo");
        let log = v(&[
            "CMake Error at CMakeLists.txt:9 (find_package):",
            "  Could not find a configuration file for package \"VTK\" that is compatible",
            "  with requested version \"8.2\".",
            "  The following configuration files were considered but not accepted:",
            "    /usr/lib/cmake/vtk/vtk-config.cmake, version: 9.5.2",
        ]);
        assert!(fatal_from_log(&log).is_empty());
        assert_eq!((too_new_from_log(&log)[0].limit().as_str(), too_new_from_log(&log)[0].have.as_str()), ("8.2", "9.5.2"));
        let log = v(&["ERROR: Package 'z' requires a different Python: 3.14.2 not in '<3.14,>=3.9'"]);
        assert!(fatal_from_log(&log).is_empty());
        assert_eq!(too_new_from_log(&log)[0].limit(), "< 3.14");
    }

    #[test]
    fn richieste_di_altri_sistemi() {
        assert!(super::for_other_system("platform_apple.cmake") && super::for_other_system("Win32.cmake"));
        assert!(!super::for_other_system("platform_unix.cmake") && !super::for_other_system("FindDarwinia.cmake"));
        let t = "a\nif(APPLE)\nb\n if(X)\nc\n endif()\nelseif (WIN32 OR MSVC)\nd\nelse()\ne\nendif()\nif(NOT WIN32)\nf\nendif()\nif(WITH_X AND APPLE)\ng\nendif()\n";
        assert_eq!(super::without_other_systems(t), "a\ne\nf\ng\n");
    }

    #[test]
    fn versioni_dichiarate_cmake() {
        let d = std::env::temp_dir().join(format!("ci-ver-{}", std::process::id()));
        std::fs::create_dir_all(d.join("cmake/Modules")).unwrap();
        std::fs::write(
            d.join("CMakeLists.txt"),
            "set(minQt6Version 6.6.0)\nset(minLibtorrentVersion 2.0.10)\ninclude(CheckPackages)\n",
        )
        .unwrap();
        std::fs::write(
            d.join("cmake/Modules/CheckPackages.cmake"),
            "find_package(Qt6 ${minQt6Version} REQUIRED COMPONENTS Core)\n\
             pkg_check_modules(LT REQUIRED IMPORTED_TARGET GLOBAL \"libtorrent-rasterbar>=${minLibtorrentVersion}\")\n\
             pkg_check_modules(OPT \"libfoo>=9.0\")\n\
             find_package(Wayland 9.0 COMPONENTS Client)\n\
             find_package(Boost REQUIRED)\n",
        )
        .unwrap();
        let r = required_cmake(&d);
        assert!(r.contains(&(Missing::CMake("Qt6".into()), "6.6.0".into())));
        assert!(r.contains(&(
            Missing::PkgConfig("libtorrent-rasterbar".into()),
            "2.0.10".into()
        )));
        assert_eq!(r.len(), 2);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn solo_versioni_bloccanti() {
        let log: Vec<String> = [
            "Dependency lua found: NO found 5.4.6 but need: '<5.3.0' ; matched: '>=5.1.0'",
            "Dependency dvdread found: NO found 6.1.3 but need: '>=7.1.1'",
            "Dependency libplacebo found: NO found 6.338.2 but need: '>=7.387.0'",
            "meson.build:30:13: ERROR: Dependency lookup for libplacebo with method 'pkgconfig' failed: Invalid version, need 'libplacebo' ['>=7.387.0'] found '6.338.2'.",
            "-- Could NOT find ZLIB: Found unsuitable version \"1.2.8\", but required is at least \"1.2.11\"",
            "CMake Error at cmake/Modules/CheckPackages.cmake:49 (find_package):",
            "  Could not find a configuration file for package \"Qt6\" that is compatible",
            "  with requested version \"6.6.0\".",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let all: Vec<String> = from_log(&log).into_iter().map(|t| t.what).collect();
        assert_eq!(all, ["dvdread", "libplacebo", "ZLIB", "Qt6"]);
        let f: Vec<String> = fatal_from_log(&log).into_iter().map(|t| t.what).collect();
        assert_eq!(f, ["libplacebo", "Qt6"]);
    }

    #[test]
    fn programma_troppo_vecchio() {
        let log = vec![
            "Program blueprint-compiler found: NO found 0.19.0 but need: '>= 0.20.0' (/usr/bin/blueprint-compiler)".to_string(),
            String::new(),
            "demo/meson.build:12:4: ERROR: Program 'blueprint-compiler' not found or not executable".to_string(),
        ];
        let v = fatal_from_log(&log);
        assert_eq!(v.len(), 1);
        assert_eq!((v[0].what.as_str(), v[0].need.as_str(), v[0].have.as_deref()), ("blueprint-compiler", "0.20.0", Some("0.19.0")));
    }

    #[test]
    fn versioni_dichiarate_meson() {
        let d = std::env::temp_dir().join(format!("ci-ver-meson-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            d.join("meson.build"),
            "libplacebo = dependency('libplacebo', version: '>=7.387.0',\n    default_options: ['x'])\n\
             dvdread = dependency('dvdread', version: '>= 4.1.0', required: get_option('dvdnav'))\n\
             wl = dependency('wayland-client', version: '>= 1.23.0', required: false)\n\
             gl = dependency('gl', version: '>= 1.0', required: true)\n",
        )
        .unwrap();
        let r = required_meson(&d);
        assert_eq!(
            r,
            vec![
                (Missing::PkgConfig("libplacebo".into()), "7.387.0".into()),
                (Missing::PkgConfig("gl".into()), "1.0".into())
            ]
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn python_minimo() {
        assert_eq!(super::min_python("[project]\nrequires-python = \">=3.11,<4\"\n").as_deref(), Some("3.11"));
        assert_eq!(super::min_python("setup(python_requires='>= 3.8',").as_deref(), Some("3.8"));
        assert_eq!(super::min_python("requires-python = \"<4\"\n"), None);
    }

    /// Controllo preventivo su un sorgente vero: `CI_DIR=… cargo test -- --ignored precheck_reale --nocapture`.
    #[test]
    #[ignore]
    fn precheck_reale() {
        let dir = std::path::PathBuf::from(std::env::var("CI_DIR").unwrap());
        let sys = crate::detect::detect(&dir);
        for t in precheck(&dir, sys, crate::pkgmgr::current()) {
            println!("{} serve {} c'è {:?}", t.what, t.need, t.have);
        }
    }
}

#[cfg(test)]
mod tests_variabili_cmake {
    #[test]
    fn versione_da_variabile_con_spazio() {
        let d = std::env::temp_dir().join(format!("ci-cmvar-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            d.join("CMakeLists.txt"),
            "set (KF_MIN_VERSION \"6.5.0\")\nfind_package (ECM ${KF_MIN_VERSION} REQUIRED NO_MODULE)\n",
        )
        .unwrap();
        let r = super::required_cmake(&d);
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(r, vec![(crate::deps::Missing::CMake("ECM".into()), "6.5.0".to_string())]);
    }
}
