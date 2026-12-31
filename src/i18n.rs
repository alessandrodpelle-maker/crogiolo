//! Lingua dell'interfaccia: italiano (predefinito) o inglese.
//!
//! I testi nel codice sono in italiano. In inglese si traducono quando si mostrano: le
//! etichette con [`tr`], le righe del log e i messaggi composti con [`tr_line`], che
//! riconosce anche i modelli con parti variabili («Aggiorna a {}»). Quello che non è in
//! tabella resta in italiano. Il log interno (per cercare le dipendenze e la causa di un
//! errore) resta in italiano: il file salvato si traduce alla fine, con [`log_text`].

use std::collections::HashMap;
use std::sync::OnceLock;

/// L'interfaccia è in inglese? Dalle impostazioni, o dalla lingua del sistema
/// (italiano se la lingua è italiana o non è impostata).
pub fn english() -> bool {
    static EN: OnceLock<bool> = OnceLock::new();
    *EN.get_or_init(|| {
        if cfg!(test) {
            return false;
        }
        match crate::cleanup::language().as_str() {
            "it" => false,
            "en" => true,
            _ => system_is_english(),
        }
    })
}

fn system_is_english() -> bool {
    let v = ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
        .unwrap_or_default();
    wants_english(&v)
}

fn wants_english(v: &str) -> bool {
    let first = v.split(':').next().unwrap_or("");
    !(first.is_empty()
        || first == "C"
        || first == "POSIX"
        || first.starts_with("C.")
        || first.starts_with("it"))
}

/// Segni che possono precedere un testo: si tolgono dalle righe e dalle tabelle.
const MARKS: [char; 8] = [' ', '│', '▶', '✔', '✘', '⚠', 'ℹ', '■'];

fn table() -> &'static HashMap<&'static str, &'static str> {
    static T: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    T.get_or_init(|| {
        let all = || LOG_EXACT.iter().chain(LOG_TEMPLATES).chain(TEMPLATES).chain(EXACT).copied();
        all().map(|(it, en)| (it.trim_start_matches(MARKS), en.trim_start_matches(MARKS))).chain(all()).collect()
    })
}

/// Traduzione di un testo fisso.
pub fn tr(s: &'static str) -> &'static str {
    if !english() {
        return s;
    }
    if let Some(t) = translate(s) {
        return t;
    }
    // Con spazi o simboli attorno (« Coda », «✔ Strumenti pronti»): la riga tradotta resta
    // in memoria una volta sola per testo, i testi fissi sono pochi.
    static EXTRA: OnceLock<std::sync::Mutex<HashMap<&'static str, &'static str>>> = OnceLock::new();
    let mut extra = EXTRA.get_or_init(Default::default).lock().unwrap();
    extra.entry(s).or_insert_with(|| {
        let t = translate_line(s);
        if t == s {
            s
        } else {
            Box::leak(t.into_boxed_str())
        }
    })
}

fn translate(s: &str) -> Option<&'static str> {
    table().get(s).copied()
}

/// In inglese anche se l'app è in italiano.
pub fn english_line(s: &str) -> String {
    translate_line(s)
}

/// Traduzione di una riga qualsiasi: testo fisso, modello con parti variabili, con o senza
/// i segni iniziali del log («│ », «▶ », «✔ »…).
pub fn tr_line(s: &str) -> String {
    if !english() {
        return s.to_string();
    }
    translate_line(s)
}

fn translate_line(s: &str) -> String {
    // Prefisso: rientro, «│ » del contenitore, simbolo di stato.
    let mut cut = 0;
    for (i, c) in s.char_indices() {
        if c == ' ' || c == '│' || c == '▶' || c == '✔' || c == '✘' || c == '⚠' || c == 'ℹ' || c == '■'
        {
            cut = i + c.len_utf8();
        } else {
            break;
        }
    }
    let (head, body) = s.split_at(cut);
    // Spazi finali (le cornici «  Coda  ») restano.
    let trimmed = body.trim_end();
    let tail = &body[trimmed.len()..];
    match translate_text(trimmed, 0) {
        Some(t) => format!("{head}{t}{tail}"),
        None => s.to_string(),
    }
}

/// I modelli che possono andare bene per un testo che inizia così, da quello con più testo fisso:
/// il primo che va bene è il più preciso. Divisi per primo byte, perché un log ha migliaia di righe
/// e i modelli sono centinaia.
fn templates(s: &str) -> &'static [(&'static str, &'static str)] {
    type Templates = Vec<(&'static str, &'static str)>;
    static T: OnceLock<Vec<Templates>> = OnceLock::new();
    let by_first = T.get_or_init(|| {
        let all = TEMPLATES.iter().chain(LOG_TEMPLATES).chain(EXACT).filter(|(it, _)| it.contains("{}"));
        let mut v: Templates = all.map(|(it, en)| (it.trim_start_matches(MARKS), en.trim_start_matches(MARKS))).collect();
        v.sort_by_key(|(it, _)| std::cmp::Reverse(it.len() - 2 * it.matches("{}").count()));
        let fits = |b: u8| v.iter().filter(|(it, _)| it.starts_with("{}") || it.as_bytes()[0] == b).copied().collect();
        (0..=u8::MAX).map(fits).collect()
    });
    &by_first[usize::from(s.bytes().next().unwrap_or(0))]
}

/// Traduzione di un testo senza segni davanti, se c'è. Le parti variabili dei modelli possono
/// essere a loro volta testi noti («Passo fallito: Preparazione del contenitore …»).
fn translate_text(s: &str, depth: usize) -> Option<String> {
    if let Some(t) = translate(s) {
        return Some(t.to_string());
    }
    // Il titolo è un testo a sé, anche quando ha parti variabili.
    if let Some((step, code)) = s.rsplit_once(" — terminato con codice ") {
        return Some(format!("{} — exited with code {code}", translate_part(step, depth + 1)));
    }
    // Quando si cambia base il motivo sta dopo: «➜ Passo al contenitore X [x]: ha già …».
    if let Some(rest) = s.strip_prefix("➜ Passo al contenitore ") {
        return Some(format!("➜ Switching to container {}", translate_part(rest, depth + 1)));
    }
    for (it, en) in templates(s) {
        if let Some(parts) = match_template(it, s) {
            let parts: Vec<String> = parts.iter().map(|p| translate_part(p, depth + 1)).collect();
            return Some(fill(en, &parts));
        }
    }
    None
}

fn translate_part(s: &str, depth: usize) -> String {
    if depth > 4 || !s.contains(|c: char| c.is_alphabetic()) {
        return s.to_string();
    }
    // Il titolo di una fase, con l'orario.
    if s.starts_with('[') {
        return log_line_en(s);
    }
    // Elenchi («programma «x», libreria «y»») prima dei modelli, che ne prenderebbero due insieme.
    if s.contains(", ") {
        let parts: Vec<Option<String>> = s.split(", ").map(|p| translate_text(p, depth)).collect();
        if parts.iter().all(Option::is_some) {
            return parts.into_iter().flatten().collect::<Vec<_>>().join(", ");
        }
        if let Some(t) = translate_text(s, depth) {
            return t;
        }
        return s.split(", ").zip(parts).map(|(p, t)| t.unwrap_or_else(|| p.to_string())).collect::<Vec<_>>().join(", ");
    }
    translate_text(s, depth).unwrap_or_else(|| s.to_string())
}

/// Riga del file di log nella lingua di chi usa l'app.
pub fn log_line(s: &str) -> String {
    if english() { log_line_en(s) } else { s.to_string() }
}

/// Il file di log nella lingua di chi usa l'app, con la lingua scritta in cima. I messaggi degli
/// strumenti (compilatori, gestori dei pacchetti) sono in inglese comunque.
pub fn log_text(s: &str) -> String {
    if english() { log_text_en(s) } else { format!("Lingua del log: italiano\n{s}") }
}

pub(crate) fn log_text_en(s: &str) -> String {
    format!("Log language: English\n{}", log_body_en(s))
}

/// Come [`log_text`], per i pezzi dopo il primo.
pub fn log_body(s: &str) -> std::borrow::Cow<'_, str> {
    if english() { log_body_en(s).into() } else { s.into() }
}

fn log_body_en(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 64);
    for l in s.lines() {
        out.push_str(&log_line_en(l));
        out.push('\n');
    }
    // Nome corto della cartella del progetto (vedi logview.rs).
    out.replace("«progetto»", "«project»")
}

/// Come [`translate_line`], per le righe del file: davanti possono avere numero della fase,
/// orario, trattino o durata, in fondo la durata del passo o quante volte si ripetono.
fn log_line_en(s: &str) -> String {
    let mut body = s;
    loop {
        let t = body.trim_start_matches(MARKS);
        let t = t.strip_prefix("- ").unwrap_or(t);
        // «[22:35:35] »
        let t = match t.strip_prefix('[').and_then(|r| r.split_once("] ")) {
            Some((h, rest)) if h.len() == 8 && h.bytes().all(|b| b.is_ascii_digit() || b == b':') => rest,
            _ => t,
        };
        // «3. ✔ …» e «16 min 33 s  ✔ …»
        let t = match t.split_once(['✔', '✘', '▶', '■']) {
            Some((n, rest)) if !n.is_empty() && n.split_whitespace().all(|w| matches!(w, "s" | "min" | "h") || w.trim_end_matches('.').bytes().all(|b| b.is_ascii_digit())) => rest,
            _ => t,
        };
        if t.len() == body.len() {
            break;
        }
        body = t;
    }
    // Comandi e parole degli strumenti e dei programmi restano come sono.
    if body.is_empty() || body.starts_with(['$', '┊', '|', '#', '=']) {
        return s.to_string();
    }
    let head = &s[..s.len() - body.len()];
    let text = body.trim_end();
    // «--- Fase 8: [11:47:40] Configurazione (./configure) (115 righe) ---»
    if let Some(((n, title), lines)) = text
        .strip_prefix("--- Fase ")
        .and_then(|t| t.strip_suffix(" righe) ---"))
        .and_then(|t| t.rsplit_once(" ("))
        .and_then(|(t, lines)| Some((t.split_once(": ")?, lines)))
    {
        return format!("--- Step {n}: {} ({lines} lines) ---", log_line_en(title));
    }
    let short = match text.rsplit_once("  (×") {
        Some((a, n)) if n.trim_end_matches(')').bytes().all(|b| b.is_ascii_digit()) => a,
        _ => crate::joblog::strip_duration(text),
    };
    if let Some(t) = translate_text(short, 0) {
        return format!("{head}{t}{}", &body[short.len()..]);
    }
    s.to_string()
}

/// Se `s` segue il modello (con «{}» al posto delle parti variabili) ritorna le parti.
fn match_template<'a>(template: &str, s: &'a str) -> Option<Vec<&'a str>> {
    let mut pieces = template.split("{}").peekable();
    let first = pieces.next()?;
    let mut rest = s.strip_prefix(first)?;
    let mut out = Vec::new();
    // Una parte può essere vuota solo se è attaccata a ciò che la precede («inclusi{}.»).
    let end = |c: char| c.is_alphanumeric() || matches!(c, ')' | '»');
    let mut glued = first.ends_with(end);
    while let Some(p) = pieces.next() {
        let v = if pieces.peek().is_none() {
            std::mem::take(&mut rest).strip_suffix(p)?
        } else {
            let at = rest.find(p)?;
            let v = &rest[..at];
            rest = &rest[at + p.len()..];
            v
        };
        if v.is_empty() && !glued && !p.is_empty() {
            return None;
        }
        glued = p.is_empty() || p.ends_with(end);
        out.push(v);
    }
    rest.is_empty().then_some(out)
}

fn fill(template: &str, parts: &[String]) -> String {
    let mut out = String::new();
    let mut it = parts.iter();
    let mut pieces = template.split("{}").peekable();
    while let Some(p) = pieces.next() {
        out.push_str(p);
        if pieces.peek().is_some() {
            out.push_str(it.next().map_or("", String::as_str));
        }
    }
    out
}

include!("i18n_en.rs");
include!("i18n_log_en.rs");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates() {
        assert_eq!(
            match_template("Aggiorna a {}", "Aggiorna a 3.5.3"),
            Some(vec!["3.5.3"])
        );
        assert_eq!(
            match_template("{}: completato", "htop: completato"),
            Some(vec!["htop"])
        );
        assert_eq!(match_template("Aggiorna a {}", "Rimuovi"), None);
        assert_eq!(fill("Update to {}", &["3.5.3".into()]), "Update to 3.5.3");
    }

    #[test]
    fn lines_keep_prefix() {
        assert_eq!(
            translate_line("│ ▶ Compilazione (make)"),
            "│ ▶ Build (make)"
        );
        assert_eq!(translate_line("✔ In coda: htop"), "✔ Queued: htop");
        assert_eq!(translate_line("Contenitore: Ubuntu 24.04 LTS (scelta a mano nelle Impostazioni)"), "Container: Ubuntu 24.04 LTS (chosen by hand in Settings)");
        let est = |t: &str| translate_line(&format!("⏱ Stima: 127 file da compilare, {t} con 4 lavori insieme (meno se già compilati in passato), più dipendenze e pacchetto. Spazio per i file compilati: circa 76 MB."));
        assert!(est("pochi minuti").contains(" a few minutes with 4 jobs"));
        assert!(est("tra 2 e 8 minuti").contains(" between 2 and 8 minutes with 4 jobs"));
        assert_eq!(
            translate_line("niente da tradurre 123"),
            "niente da tradurre 123"
        );
    }

    #[test]
    fn language_choice() {
        assert!(!wants_english("it_IT.UTF-8"));
        assert!(!wants_english(""));
        assert!(!wants_english("C.UTF-8"));
        assert!(wants_english("en_US.UTF-8"));
        assert!(wants_english("de_DE.UTF-8"));
        assert!(!wants_english("it:en"));
    }

    /// Ogni modello ha lo stesso numero di parti variabili in tutte e due le lingue.
    #[test]
    fn templates_consistent() {
        for (it, en) in TEMPLATES.iter().chain(LOG_TEMPLATES).chain(EXACT).chain(LOG_EXACT) {
            assert_eq!(it.matches("{}").count(), en.matches("{}").count(), "{it}");
        }
    }

    #[test]
    fn righe_del_file() {
        for (it, en) in [
            ("1. ✔ [22:35:35] Compilazione e AppImage nel contenitore Debian Testing (16 min 33 s)", "1. ✔ [22:35:35] Build and AppImage in the Debian Testing container (16 min 33 s)"),
            ("  pacchetto CMake «Qt6Core» → qt6-base-dev", "  CMake package «Qt6Core» → qt6-base-dev"),
            ("│ ➜ Passo al contenitore Ubuntu 26.04 LTS [ubuntu-26.04]: ha già Qt6 ≥ 6.5. Le librerie di questa base sono troppo vecchie per il progetto.", "│ ➜ Switching to container Ubuntu 26.04 LTS [ubuntu-26.04]: already has Qt6 ≥ 6.5. This base's libraries are too old for the project."),
            ("  Schemi delle impostazioni (GSettings) compilati e inclusi.", "  Settings schemas (GSettings) compiled and included."),
            ("--- Fase 8: [11:47:40] Configurazione (./configure) (115 righe) ---", "--- Step 8: [11:47:40] Configure (./configure) (115 lines) ---"),
            ("✘ Compilazione e AppImage nel contenitore Debian 12 — terminato con codice 125 (0 s)", "✘ Build and AppImage in the Debian 12 container — exited with code 125 (0 s)"),
            ("Righe uguali o dello stesso tipo sono raggruppate: (×N) dice quante erano.", "Equal or similar lines are grouped: (×N) says how many there were."),
            ("        12 s  ✔ Dipendenze della distro", "        12 s  ✔ Distro dependencies"),
            ("Passo fallito: Preparazione del contenitore Debian 12 (solo la prima volta)", "Failed step: Preparing the Debian 12 container (first time only)"),
            ("Esito: NON riuscito (durata 20 s)", "Result: FAILED (duration 20 s)"),
            ("Codice d'uscita: 127 (programma non trovato)", "Exit code: 127 (program not found)"),
            ("[10:00:01] │ ✘ Installazione di git — terminato con codice 1 (2 s)", "[10:00:01] │ ✘ Installing git — exited with code 1 (2 s)"),
            ("  - manca: programma «vala», libreria «-lm»", "  - missing: program «vala», library «-lm»"),
            ("  - libreria troppo vecchia: qt6 serve almeno la 6.6, qui c'è la 6.2", "  - library too old: qt6 needs at least 6.6, here it is 6.2"),
            ("  - libreria troppo vecchia: qt6 serve almeno la 6.6", "  - library too old: qt6 needs at least 6.6"),
            ("--- Fase 3: [10:00:00] Prima di cominciare (12 righe) ---", "--- Step 3: [10:00:00] Before starting (12 lines) ---"),
        ] {
            assert_eq!(log_line_en(it), en);
        }
        for same in ["$ dnf install -y Preparazione", "  | manca: x", "gcc: error: x.c: No such file or directory", "=====", "", "[12/40] Compiling C object a.c.o"] {
            assert_eq!(log_line_en(same), same);
        }
        assert!(log_text_en("DIAGNOSI\nx").starts_with("Log language: English\nDIAGNOSIS\n"));
    }

    /// Traduce un log vero: `CI_LOG=file CI_OUT=file cargo test log_vero_in_inglese -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn log_vero_in_inglese() {
        let out = std::env::var("CI_OUT").unwrap();
        for (n, f) in std::env::var("CI_LOG").unwrap().split(':').enumerate() {
            let t = String::from_utf8_lossy(&std::fs::read(f).unwrap()).to_string();
            let start = std::time::Instant::now();
            let en = log_text_en(&t);
            println!("{f}: {} righe in {:?}", t.lines().count(), start.elapsed());
            std::fs::write(format!("{out}{n}"), en).unwrap();
        }
    }
}
