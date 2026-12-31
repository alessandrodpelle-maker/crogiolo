//! Log salvato in modo leggibile: dopo la diagnosi, le fasi in ordine con poche righe ciascuna
//! (l'errore completo dove una fallisce) e in fondo tutto ciò che hanno scritto gli strumenti,
//! diviso per fase. Le righe uguali o dello stesso tipo si scrivono una volta sola, con
//! l'elenco di ciò che cambia: non si perde nulla, ma si trova.

use std::collections::HashMap;

/// Righe di spiegazione mostrate per fase: le altre sono nei dettagli.
const NOTES: usize = 14;
/// Righe finali mostrate per intero quando una fase fallisce.
const TAIL: usize = 60;
/// Da quante righe dello stesso tipo conviene un gruppo.
const GROUP: usize = 4;

/// Una fase del lavoro: ciò che dice l'app e ciò che scrivono gli strumenti.
#[derive(Default)]
struct Phase {
    /// Titolo com'è nel log, con l'orario («[00:24:49] Installazione…»).
    title: String,
    /// Riga finale: «✔ … (2 s)» o «✘ … — terminato con codice 1 (2 s)».
    end: Option<String>,
    notes: Vec<String>,
    tools: Vec<String>,
}

impl Phase {
    fn failed(&self) -> bool {
        self.end.as_deref().is_some_and(|e| e.starts_with('✘'))
    }
}

/// Orario («[00:24:49] ») e testo di una riga del log, senza le barre del contenitore; quante
/// barre c'erano dice a che livello è.
fn split(l: &str) -> (&str, usize, &str) {
    let (time, rest) = match l.strip_prefix('[').and_then(|r| r.split_once("] ")) {
        Some((t, r)) if t.len() == 8 && t.chars().all(|c| c.is_ascii_digit() || c == ':') => (t, r),
        _ => ("", l),
    };
    match rest.strip_prefix('│') {
        Some(r) => (time, 1, r.strip_prefix(' ').unwrap_or(r)),
        None => (time, 0, rest),
    }
}

/// Divide il log nelle sue fasi.
fn phases(lines: &[String]) -> Vec<Phase> {
    let mut out = vec![Phase::default()];
    // Per ogni livello: il comando in corso e il titolo della fase che lo ha avviato.
    let mut running = [false, false];
    let mut titles = [String::new(), String::new()];
    for l in lines {
        let (time, level, text) = split(l);
        let t = text.trim();
        // Il comando «podman run» del PC contiene il lavoro del contenitore: ciò che arriva da lì
        // ha le sue fasi.
        let title = t.strip_prefix('▶').map(str::trim);
        let closes = !time.is_empty() && t.starts_with(['✔', '✘']) && !titles[level].is_empty() && t[3..].trim_start().starts_with(titles[level].as_str());
        if closes {
            running[level] = false;
            let title = std::mem::take(&mut titles[level]);
            // La fase che si chiude può non essere l'ultima (il contenitore ne ha aperte altre).
            let i = out.iter().rposition(|p| p.title.ends_with(&title) && p.end.is_none()).unwrap_or(out.len() - 1);
            out[i].end = Some(t.to_string());
            continue;
        }
        if let Some(n) = title.filter(|_| !time.is_empty()) {
            running[level] = false;
            titles[level] = n.to_string();
            out.push(Phase { title: format!("[{time}] {n}"), ..Default::default() });
            continue;
        }
        let Some(p) = out.last_mut() else { continue };
        if t.starts_with(['⏸', '⏵']) {
            // La pausa la mette l'utente a metà di un comando: non è una riga di quel comando.
            p.notes.push(t.to_string());
        } else if t.starts_with("$ ") {
            running[level] = true;
            p.tools.push(t.to_string());
        } else if running[level] || t.starts_with('┊') {
            p.tools.push(text.trim_end().to_string());
        } else if !t.is_empty() {
            p.notes.push(text.trim_end().to_string());
        }
    }
    out.retain(|p| !p.title.is_empty() || !p.notes.is_empty() || !p.tools.is_empty());
    out
}

/// Tipo di una riga: le parole restano, percorsi, numeri e nomi di file no. Il secondo valore è
/// ciò che cambia. Le righe con un errore o un avviso restano sempre per conto loro.
fn kind(l: &str) -> Option<(String, String)> {
    let low = l.to_lowercase();
    if ["error", "warn", "fail", "fatal", "undefined", "not found", "cannot", "attenzione", "errore"].iter().any(|w| low.contains(w)) || l.starts_with("$ ") || l.starts_with('┊') {
        return None;
    }
    let (mut shape, mut args) = (Vec::new(), Vec::new());
    for w in l.split_whitespace() {
        let changes = w != "in/as" && w.contains('/') || w.contains('.') && w.len() > 3 || w.contains(|c: char| c.is_ascii_digit()) || w.starts_with("lib") && !matches!(w, "library" | "libraries" | "library:");
        if !changes {
            shape.push(w);
            continue;
        }
        if shape.last() != Some(&"…") {
            shape.push("…");
        }
        // «[12/345]»: il conteggio di ninja e make non serve in un elenco.
        if !(w.starts_with('[') && w.ends_with([']', '%'])) {
            args.push(w);
        }
    }
    let words = shape.iter().filter(|w| **w != "…" && w.chars().any(char::is_alphabetic)).count();
    (words > 0 && !args.is_empty()).then(|| (shape.join(" "), args.join(" ")))
}

/// Le righe di una fase senza ripetizioni.
fn grouped(lines: &[String]) -> Vec<String> {
    let mut same: HashMap<&str, usize> = HashMap::new();
    let mut kinds: HashMap<String, Vec<String>> = HashMap::new();
    let mut order: Vec<(&str, Option<String>)> = Vec::new();
    for l in lines {
        let n = same.entry(l.as_str()).or_insert(0);
        *n += 1;
        if *n > 1 {
            continue;
        }
        let k = kind(l).map(|(k, a)| {
            kinds.entry(k.clone()).or_default().push(a);
            k
        });
        order.push((l, k));
    }
    let mut out = Vec::new();
    for (l, k) in order {
        if l.trim().is_empty() {
            continue;
        }
        let Some(k) = k.filter(|k| kinds.get(k).is_none_or(|v| v.len() >= GROUP || v.is_empty())) else {
            let n = same[l];
            out.push(if n > 1 { format!("{l}  (×{n})") } else { l.to_string() });
            continue;
        };
        // L'elenco sta al posto della prima riga di quel tipo; le altre non si ripetono.
        let args = std::mem::take(kinds.entry(k.clone()).or_default());
        if args.is_empty() {
            continue;
        }
        out.push(format!("{k}  (×{})", args.len()));
        out.extend(listed(&args));
    }
    out
}

/// Elenco compatto: i nomi della stessa cartella insieme, su righe non troppo lunghe. Con due
/// percorsi (da dove, verso dove) il nome si scrive una volta: «/a/ → /b/: x y».
fn listed(args: &[String]) -> Vec<String> {
    let mut dirs: Vec<(String, Vec<&str>)> = Vec::new();
    let cut = |p: &str| p.trim_end_matches('/').rfind('/').filter(|i| *i > 0).map(|i| i + 1);
    for a in args {
        let words: Vec<&str> = a.split(' ').collect();
        let (d, f) = match words.as_slice() {
            [one] => cut(one).map_or((String::new(), *one), |i| (one[..i].to_string(), &one[i..])),
            [from, to] if from.contains('/') && to.contains('/') => match (cut(from), cut(to)) {
                (Some(i), _) if to.ends_with('/') => (format!("{} → {to}", &from[..i]), &from[i..]),
                (Some(i), Some(j)) if from[i..] == to[j..] => (format!("{} → {}", &from[..i], &to[..j]), &from[i..]),
                _ => (String::new(), a.as_str()),
            },
            _ => (String::new(), a.as_str()),
        };
        match dirs.iter_mut().find(|(x, _)| *x == d) {
            Some((_, v)) => v.push(f),
            None => dirs.push((d, vec![f])),
        }
    }
    let mut out = Vec::new();
    for (d, files) in alike(dirs) {
        let sep = if files.iter().any(|f| f.contains(' ')) { " | " } else { " " };
        let mut row = if d.is_empty() { "    ".to_string() } else { format!("    {d}: ") };
        let mut empty = true;
        for f in files {
            if !empty && row.chars().count() + f.chars().count() > 180 {
                out.push(std::mem::replace(&mut row, "      ".into()));
                empty = true;
            }
            if !empty {
                row.push_str(sep);
            }
            row.push_str(f);
            empty = false;
        }
        out.push(row);
    }
    out
}

/// Cartelle uguali tranne un pezzo e con gli stessi file (una per lingua, una per misura delle
/// icone): una riga sola, «locale/{it,de,fr}/LC_MESSAGES/».
fn alike(dirs: Vec<(String, Vec<&str>)>) -> Vec<(String, Vec<&str>)> {
    type Group<'a> = (String, String, Vec<String>, Vec<&'a str>);
    let mut groups: Vec<Group> = Vec::new();
    for (d, mut files) in dirs {
        files.sort_unstable();
        let place = groups.iter_mut().find(|(first, _, names, f)| {
            *f == files && {
                let (a, b): (Vec<&str>, Vec<&str>) = (first.split('/').collect(), d.split('/').collect());
                a.len() == b.len() && {
                    let diff: Vec<usize> = (0..a.len()).filter(|i| a[*i] != b[*i]).collect();
                    // Con «da → verso» lo stesso pezzo cambia da entrambe le parti.
                    !diff.is_empty() && diff.iter().all(|i| a[*i] == a[diff[0]] && b[*i] == b[diff[0]]) && (names.len() == 1 || names[0] == a[diff[0]])
                }
            }
        });
        match place {
            Some((first, shown, names, _)) => {
                let i = first.split('/').zip(d.split('/')).position(|(a, b)| a != b).unwrap_or(0);
                let (old, new) = (first.split('/').nth(i).unwrap_or(""), d.split('/').nth(i).unwrap_or(""));
                if names.len() == 1 {
                    names[0] = old.to_string();
                }
                names.push(new.to_string());
                let braces = format!("{{{}}}", names.join(","));
                let old = old.to_string();
                *shown = first.split('/').map(|p| if p == old { braces.as_str() } else { p }).collect::<Vec<_>>().join("/");
            }
            None => groups.push((d.clone(), d, vec![String::new()], files)),
        }
    }
    groups.into_iter().map(|(_, shown, _, files)| (shown, files)).collect()
}

/// Cartelle lunghe che tornano in quasi ogni riga, con il nome corto da usare al loro posto.
fn short_names(lines: &[String]) -> Vec<(String, &'static str)> {
    let find = |mark: &str| {
        lines.iter().find_map(|l| {
            let end = l.find(mark)? + mark.len();
            let start = l[..end].rfind([' ', '"', '\'', '=', ':']).map_or(0, |i| i + 1);
            let p = &l[start..end];
            p.starts_with(['/', '~']).then(|| p.to_string())
        })
    };
    let mut v = Vec::new();
    if let Some(p) = find("/_pkg-ci/AppDir") {
        v.push((p, "«AppDir»"));
    }
    if let Some(p) = find("/_pkg-ci").or_else(|| find("/_build-ci")) {
        let project = p.trim_end_matches("/_pkg-ci").trim_end_matches("/_build-ci").to_string();
        v.push((project, "«progetto»"));
    }
    v
}

fn rule(title: &str) -> String {
    format!("{0}\n{title}\n{0}\n", "=".repeat(70))
}

/// Le fasi in ordine, poche righe ciascuna, e tutti i dettagli tecnici divisi per fase.
/// `errors`: i messaggi che contano di un elenco di righe.
pub fn organize(lines: &[String], errors: impl Fn(&[String], usize) -> Vec<String>) -> String {
    let names = short_names(lines);
    let mut list = phases(lines);
    for l in list.iter_mut().flat_map(|p| p.notes.iter_mut().chain(p.tools.iter_mut())) {
        // I comandi restano com'erano, per poterli ripetere.
        if !l.starts_with("$ ") {
            for (long, short) in &names {
                if l.contains(long.as_str()) {
                    *l = l.replace(long.as_str(), short);
                }
            }
        }
    }
    // L'ultima fase fallita con un errore vero: un elenco non scaricato dopo la fine conta meno.
    let failed: Vec<usize> = (0..list.len()).filter(|i| list[*i].failed() && !list[*i].tools.is_empty()).collect();
    let last_failed = failed.iter().rfind(|i| !list[**i].title.contains("] Elenc")).or(failed.last()).copied();
    let mut middle = rule("FASI, IN ORDINE");
    let mut details = String::new();
    let mut shown: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for (i, p) in list.iter().enumerate() {
        let n = i + 1;
        let title = if p.title.is_empty() { "Prima di cominciare" } else { &p.title };
        let end = match &p.end {
            Some(e) => {
                let dur = &e[crate::joblog::strip_duration(e).len()..];
                let code = e.split(" — ").nth(1).map(|c| format!(" — {}", c.split(" (").next().unwrap_or(c))).unwrap_or_default();
                format!("{} ", e.chars().next().unwrap_or(' ')) + title + &code + dur
            }
            None => format!("▶ {title}"),
        };
        middle.push_str(&format!("{n}. {end}\n"));
        // Rifacendo un passo l'app ripete le stesse spiegazioni: si mostrano solo quelle nuove.
        let fresh: Vec<&String> = p.notes.iter().filter(|l| shown.insert(l.as_str())).collect();
        let repeated = p.notes.len() - fresh.len();
        for l in fresh.iter().take(NOTES) {
            // Tradotta prima di accorciarla: dopo non si riconoscerebbe più.
            let l = crate::i18n::log_line(l);
            let short: String = l.chars().take(240).collect();
            middle.push_str(&format!("     {short}{}\n", if short.len() < l.len() { "…" } else { "" }));
        }
        if repeated > 0 {
            middle.push_str(&format!("     ({repeated} righe uguali a prima)\n"));
        }
        let hidden = fresh.len() > NOTES || p.notes.iter().any(|l| l.chars().count() > 240);
        if fresh.len() > NOTES {
            middle.push_str(&format!("     … altre {} righe nei dettagli\n", fresh.len() - NOTES));
        }
        if p.failed() && !p.tools.is_empty() {
            if Some(i) == last_failed {
                let from = p.tools.len().saturating_sub(TAIL);
                let (early, tail) = p.tools.split_at(from);
                let first = errors(early, 10);
                if !first.is_empty() {
                    middle.push_str("     Errori precedenti:\n");
                    first.iter().for_each(|l| middle.push_str(&format!("     | {l}\n")));
                }
                middle.push_str("     Errore completo (ultime righe):\n");
                tail.iter().for_each(|l| middle.push_str(&format!("     | {l}\n")));
            } else {
                // Corretto dopo: bastano i messaggi che contano.
                errors(&p.tools, 6).iter().for_each(|l| middle.push_str(&format!("     | {l}\n")));
            }
        }
        if !p.tools.is_empty() || hidden {
            details.push_str(&format!("\n--- Fase {n}: {title} ({} righe) ---\n", p.tools.len()));
            if hidden {
                p.notes.iter().for_each(|l| details.push_str(&format!("{l}\n")));
            }
            grouped(&p.tools).iter().for_each(|l| details.push_str(&format!("{l}\n")));
        }
    }
    let legend: String = names.iter().map(|(long, short)| format!("{short} = {long}\n")).collect();
    format!("{middle}\n{}Righe uguali o dello stesso tipo sono raggruppate: (×N) dice quante erano.\n{legend}{details}", rule("DETTAGLI TECNICI, FASE PER FASE"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(l: &[&str]) -> Vec<String> {
        l.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn fasi_e_dettagli() {
        let l = v(&[
            "[10:00:00] ▶ Compilazione e AppImage nel contenitore Debian Testing",
            "$ podman run x",
            "│   ⚠ «mold» non esiste nei repository: lo salto",
            "[10:00:01] │ ▶ Configurazione (meson)",
            "│ $ meson setup",
            "│ Library m found: YES",
            "│ meson.build:4:1: ERROR: Dependency \"x\" not found",
            "[10:00:03] │ ✘ Configurazione (meson) — terminato con codice 1 (2 s)",
            "[10:00:03] │ ▶ Manca 1 dipendenza: la installo e riprovo (giro 1)",
            "│   modulo pkg-config «x» → libx-dev",
            "[10:00:04] │ ▶ Installazione",
            "│ $ apt",
            "│ Unpacking liba (1.0) ...",
            "│ Unpacking libb (2.0) ...",
            "│ Unpacking libc (3.0) ...",
            "│ Unpacking libd (4.0) ...",
            "│ ┊ fine",
            "[10:00:05] │ ✔ Installazione (1 s)",
            "│ ⬇ Scaricati 3 MB",
            "[10:00:06] ✔ Compilazione e AppImage nel contenitore Debian Testing (6 s)",
        ]);
        let t = organize(&l, |l, _| l.iter().filter(|x| x.contains("ERROR")).cloned().collect());
        let (mid, det) = t.split_once("DETTAGLI TECNICI").unwrap();
        assert!(mid.contains("1. ✔ [10:00:00] Compilazione e AppImage nel contenitore Debian Testing (6 s)"), "{t}");
        assert!(mid.contains("2. ✘ [10:00:01] Configurazione (meson) — terminato con codice 1 (2 s)"), "{t}");
        assert!(mid.contains("| meson.build:4:1: ERROR") && mid.contains("«x» → libx-dev") && mid.contains("Scaricati 3 MB"), "{t}");
        assert!(!mid.contains("Unpacking") && det.contains("(×4)") && det.contains("liba (1.0)") && det.contains("libd (4.0)"), "{t}");
        assert!(det.contains("--- Fase 2: [10:00:01] Configurazione (meson)"), "{t}");
    }

    #[test]
    fn niente_va_perso() {
        let l = v(&["Deploying file /a/b/x.so", "Deploying file /a/b/y.so", "Deploying file /a/c/z.so", "Deploying file /a/b/w.so", "WARNING: Not an ELF /q", "WARNING: Not an ELF /q", "fine"]);
        let g = grouped(&l);
        assert_eq!(g, v(&["Deploying file …  (×4)", "    /a/b/: w.so x.so y.so", "    /a/c/: z.so", "WARNING: Not an ELF /q  (×2)", "fine"]));
    }

    #[test]
    fn elenchi_compatti() {
        let l: Vec<String> = ["it", "de", "fr"].iter().flat_map(|c| ["a.qm", "b.qm"].map(|f| format!("Creating symlink for file /x/locale/{c}/M/{f} in/as /y/locale/{c}/M/{f}"))).collect();
        assert_eq!(grouped(&l), v(&["Creating symlink for file … in/as …  (×6)", "    /x/locale/{it,de,fr}/M/ → /y/locale/{it,de,fr}/M/: a.qm b.qm"]));
    }

    /// CI_LOG=file cargo test log_vero -- --ignored --nocapture: riscrive un log salvato con la forma nuova.
    #[test]
    #[ignore]
    fn log_vero() {
        let t = std::fs::read_to_string(std::env::var("CI_LOG").unwrap()).unwrap();
        let from = t.lines().position(|l| l == "LOG COMPLETO").map_or(0, |i| i + 2);
        let lines: Vec<String> = t.lines().skip(from).map(String::from).collect();
        println!("{}", organize(&lines, crate::joblog::key_messages));
    }
}
