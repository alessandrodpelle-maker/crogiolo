//! Cronologia dei lavori: ogni lavoro (compilazione, pacchetto, installazione) si salva da
//! solo in un file di testo, completo e anonimizzato, in `~/.local/state/crogiolo/log`.
//!
//! In cima al file c'è la «Diagnosi», pensata per chi legge (una persona o un assistente):
//! esito, passo fallito e codice d'uscita, causa riconosciuta in parole semplici, correzioni
//! automatiche tentate, cosa fare. Poi ambiente (versioni degli strumenti, impostazioni), il
//! log completo con l'orario dei passi e, in fondo, gli estratti dei log interni degli
//! strumenti (meson-log.txt, CMakeConfigureLog.yaml/CMakeError.log, config.log).

use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Massimo di file nella cronologia: oltre, si tolgono i più vecchi.
const MAX_LOGS: usize = 200;

pub fn dir() -> PathBuf {
    let d = preferred_dir();
    if writable(&d) {
        return d;
    }
    // La cartella normale non è scrivibile (per esempio creata da root con sudo): si usa
    // quella di riserva, così la cronologia non si perde.
    fallback_dir()
}

fn preferred_dir() -> PathBuf {
    crate::folders::Folder::History.path()
}

fn fallback_dir() -> PathBuf {
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_else(std::env::temp_dir);
    crate::config::work_dir(cache).join("log")
}

/// La cartella esiste (o si crea) e ci si può scrivere davvero.
fn writable(d: &Path) -> bool {
    if std::fs::create_dir_all(d).is_err() {
        return false;
    }
    let probe = d.join(format!(".prova-{}", std::process::id()));
    let ok = std::fs::write(&probe, b"").is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

/// Perché la cronologia non si può salvare (None se va tutto bene): lo si dice in chiaro
/// nel log dell'app invece di perdere il file in silenzio.
pub fn problem() -> Option<String> {
    let d = preferred_dir();
    if writable(&d) {
        return None;
    }
    let owner = std::fs::metadata(d.parent().unwrap_or(&d))
        .ok()
        .map(|m| {
            use std::os::unix::fs::MetadataExt;
            m.uid()
        });
    let hint = if owner == Some(0) {
        " (la cartella appartiene a root: probabilmente l'app è stata avviata una volta con sudo)"
    } else {
        ""
    };
    let fb = fallback_dir();
    Some(if writable(&fb) {
        format!(
            "⚠ Non posso scrivere in {}{hint}: la cronologia dei log va in {}.",
            d.display(),
            fb.display()
        )
    } else {
        format!(
            "⚠ Non posso salvare i log né in {} né in {}{hint}: la cronologia non funziona.",
            d.display(),
            fb.display()
        )
    })
}

/// Un lavoro in corso: le righe vanno subito su disco (anche se l'app si chiude a metà).
pub struct JobLog {
    path: PathBuf,
    file: std::io::BufWriter<std::fs::File>,
    started: Instant,
    /// Quando è cominciato il passo, sull'orologio di [`JobLog::active`].
    step_started: Option<Duration>,
    pauses: Pauses,
    header: String,
    project: Option<PathBuf>,
    /// Impostazioni cambiate a lavoro in corso, con l'orario.
    changes: Vec<String>,
    /// Primo errore di scrittura: senza, un log monco sembrerebbe completo.
    write_error: Option<String>,
}

/// Le pause chieste dall'utente: il loro tempo non è lavoro.
#[derive(Default)]
struct Pauses {
    count: usize,
    /// Tempo delle pause finite.
    total: Duration,
    /// Orario in cui è stata premuta «Pausa», finché non si riprende.
    asked: Option<String>,
    /// Da quando il lavoro è fermo davvero: un passo da root finisce prima di fermarsi.
    since: Option<Instant>,
}

/// Inizio della riga che `runner` scrive quando il passo in corso non si può sospendere.
pub const NOT_PAUSABLE: &str = "⏸ Questo passo (gestore dei pacchetti) non si può sospendere";

/// Inizio della riga che `main` scrive quando il limite della CPU cambia durante il lavoro.
pub const CPU_CHANGED: &str = "Limite della CPU aggiornato: ";

/// Le impostazioni in testa sono quelle dell'avvio: i cambi successivi vanno subito sotto.
fn with_changes(header: &str, changes: &[String]) -> String {
    if changes.is_empty() {
        return header.to_string();
    }
    let block = format!("Cambiato durante il lavoro:\n{}", changes.iter().map(|c| format!("  {c}\n")).collect::<String>());
    let at = header
        .find("\nImpostazioni: ")
        .and_then(|i| header[i + 1..].find('\n').map(|n| i + n + 2))
        .unwrap_or(header.len());
    format!("{}{block}{}", &header[..at], &header[at..])
}

fn now(fmt: &str) -> String {
    gtk::glib::DateTime::now_local()
        .ok()
        .and_then(|d| d.format(fmt).ok())
        .map(|s| s.to_string())
        .unwrap_or_default()
}

/// Nome sicuro per un file.
fn safe(s: &str) -> String {
    let t: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "-_.+".contains(c) {
                c
            } else {
                '-'
            }
        })
        .collect();
    // Con data e tipo di lavoro il nome deve stare nei 143 caratteri delle home cifrate.
    if t.is_empty() { "progetto".into() } else { t.chars().take(80).collect() }
}

/// File nuovo da scrivere e poi rileggere.
fn create(path: &Path) -> Option<std::fs::File> {
    std::fs::File::options().read(true).write(true).create(true).truncate(true).open(path).ok()
}

impl JobLog {
    /// `header`: le righe con app, distro, impostazioni (vedi [`environment`]).
    pub fn start(name: &str, job: &str, header: String, project: Option<PathBuf>) -> Option<JobLog> {
        let d = dir();
        if !writable(&d) {
            return None;
        }
        prune(&d);
        let path = d.join(format!(
            "{}-{}-{}.in-corso.txt",
            now("%Y%m%d-%H%M%S"),
            safe(name),
            safe(job)
        ));
        let file = create(&path)?;
        let mut log = JobLog {
            path,
            file: std::io::BufWriter::new(file),
            started: Instant::now(),
            step_started: None,
            pauses: Pauses::default(),
            header,
            project,
            changes: Vec::new(),
            write_error: None,
        };
        // Subito nel file: se l'app si chiude a metà, restano.
        log.write(&crate::actions::job_started());
        Some(log)
    }

    /// Righe già pronte, scritte subito sul disco senza dati personali.
    fn write(&mut self, lines: &[String]) {
        for l in lines {
            if let Err(e) = writeln!(self.file, "{}", crate::privacy::anonymize(l)) {
                self.write_error.get_or_insert(e.to_string());
            }
        }
        if let Err(e) = self.file.flush() {
            self.write_error.get_or_insert(e.to_string());
        }
    }

    /// Scrive ciò che ha fatto chi usa l'app dall'ultima volta.
    pub fn actions(&mut self) {
        let new = crate::actions::pending();
        if !new.is_empty() {
            self.write(&new);
        }
    }

    /// Tempo di lavoro finora, senza le pause.
    fn active(&self) -> Duration {
        let paused = self.pauses.total + self.pauses.since.map_or(Duration::ZERO, |s| s.elapsed());
        self.started.elapsed().saturating_sub(paused)
    }

    /// L'utente ha premuto «Pausa» o «Riprendi». Le righe hanno l'orario nel testo: dentro un
    /// passo quello davanti non si conserva.
    pub fn pause(&mut self, on: bool) {
        if on == self.pauses.asked.is_some() {
            return;
        }
        let time = now("%H:%M:%S");
        if on {
            self.pauses.count += 1;
            self.pauses.since = Some(Instant::now());
            self.lines(&[format!("⏸ In pausa dalle {time}")]);
            self.pauses.asked = Some(time);
        } else {
            let still = self.end_pause();
            self.lines(&[format!("⏵ Ripresa alle {time}, dopo {still} di pausa")]);
        }
    }

    /// Chiude la pausa in corso, la mette tra i cambi in cima e dice quanto è durata.
    fn end_pause(&mut self) -> String {
        let still = self.pauses.since.take().map_or(Duration::ZERO, |s| s.elapsed());
        self.pauses.total += still;
        let still = human_secs(still.as_secs());
        if let Some(t) = self.pauses.asked.take() {
            self.changes.push(format!("[{t}] in pausa per {still}"));
        }
        still
    }

    /// Righe del lavoro: i passi (▶ ✔ ✘) prendono l'orario e, alla fine, la durata.
    pub fn lines(&mut self, lines: &[String]) {
        for l in lines {
            let t = l.trim_start_matches(['│', ' ']);
            if let Some(c) = t.strip_prefix(CPU_CHANGED) {
                self.changes.push(format!("[{}] limite della CPU: {}", now("%H:%M:%S"), c.trim_end_matches(", da subito.")));
            }
            if t.starts_with(NOT_PAUSABLE) && self.pauses.asked.is_some() {
                self.pauses.since = None;
            }
            let line = if t.starts_with('▶') {
                self.step_started = Some(self.active());
                format!("[{}] {l}", now("%H:%M:%S"))
            } else if ends_step(l) {
                let dur = self
                    .step_started
                    .take()
                    .map(|s| format!(" ({})", human_secs(self.active().saturating_sub(s).as_secs())))
                    .unwrap_or_default();
                // Finito il passo che non si poteva sospendere, la pausa comincia davvero.
                if self.pauses.asked.is_some() && self.pauses.since.is_none() {
                    self.pauses.since = Some(Instant::now());
                }
                format!("[{}] {l}{dur}", now("%H:%M:%S"))
            } else {
                l.clone()
            };
            if let Err(e) = writeln!(self.file, "{}", crate::privacy::anonymize(&line)) {
                self.write_error.get_or_insert(e.to_string());
            }
        }
        // Le righe arrivano a blocchi: si scrivono subito, così se l'app o il PC si fermano a
        // metà il log c'è fino all'ultimo blocco.
        if let Err(e) = self.file.flush() {
            self.write_error.get_or_insert(e.to_string());
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Chiude il lavoro: scrive la diagnosi in cima e gli estratti in fondo, e rinomina il
    /// file con l'esito. Ritorna il percorso finale.
    pub fn finish(mut self, ok: bool, cancelled: bool) -> Option<PathBuf> {
        self.actions();
        crate::actions::job_ended();
        if let Err(e) = self.file.flush() {
            self.write_error.get_or_insert(e.to_string());
        }
        // Si rilegge dal file già aperto, non dal percorso: se nel frattempo qualcuno lo ha
        // cancellato, le righe ci sono ancora.
        let mut body = Vec::new();
        let f = self.file.get_mut();
        if let Err(e) = f.rewind().and_then(|()| f.read_to_end(&mut body)) {
            self.write_error.get_or_insert(e.to_string());
        }
        let lines: Vec<String> = String::from_utf8_lossy(&body).lines().map(String::from).collect();
        drop(body);
        self.end_pause();
        let (actions, lines) = crate::actions::take_out(lines);
        let mut head = diagnosis(&lines, ok, cancelled, self.active().as_secs());
        head.push_str(&match self.pauses.count {
            0 => "Pause: nessuna\n".to_string(),
            n => format!("Pause: {n}, in tutto {} (non contate nella durata e nei tempi dei passi)\n", human_secs(self.pauses.total.as_secs())),
        });
        head.push_str(&totals(&lines));
        head.push_str(&step_times(&lines));
        if let Some(e) = &self.write_error {
            head.push_str(&format!("⚠ Log incompleto, errore del disco mentre lo scrivevo: {e}\n"));
        } else if lines.is_empty() {
            head.push_str("⚠ Log vuoto: il lavoro non ha scritto nessuna riga. È un difetto dell'app: segnalalo.\n");
        }
        head.push('\n');
        head.push_str(&with_changes(&self.header, &self.changes));
        head.push_str(&crate::actions::section(&actions));
        let tail = match &self.project {
            Some(p) if !ok && !cancelled => tool_logs(p),
            _ => String::new(),
        };
        let esito = if cancelled {
            "annullato"
        } else if ok {
            "ok"
        } else {
            "errore"
        };
        let name = self.path.file_name()?.to_string_lossy().replace("in-corso", esito);
        let final_path = self.path.with_file_name(name);
        // Le righe del lavoro sono già anonime e si scrivono una alla volta: con log di molti MB
        // non se ne tengono in memoria altre copie.
        let _ = std::fs::create_dir_all(self.path.parent()?);
        let mut out = std::io::BufWriter::new(std::fs::File::create(&final_path).ok()?);
        // Diagnosi e fasi si ricavano dalle righe in italiano: si traduce solo il risultato.
        out.write_all(crate::i18n::log_text(&crate::privacy::anonymize(&head)).as_bytes()).ok()?;
        out.write_all(crate::i18n::log_body(&crate::logview::organize(&lines, key_messages)).as_bytes()).ok()?;
        out.write_all(crate::i18n::log_body(&crate::privacy::anonymize(&tail)).as_bytes()).ok()?;
        out.flush().ok()?;
        let _ = std::fs::remove_file(&self.path);
        Some(final_path)
    }
}

pub fn human_secs(s: u64) -> String {
    match s {
        0..=59 => format!("{s} s"),
        60..=3599 => format!("{} min {} s", s / 60, s % 60),
        _ => format!("{} h {} min", s / 3600, (s % 3600) / 60),
    }
}

/// Nomi dei lavori usati nei nomi dei file (i più lunghi prima).
const JOBS: &[&str] = &[
    "compila-e-pacchetto",
    "compila",
    "pacchetto",
    "strumenti",
    "dipendenze",
    "indice",
    "altro",
];

/// Dati scaricati e spazio usato. I lavori che cambiano contenitore hanno un totale per ognuno.
fn totals(lines: &[String]) -> String {
    let all = |start: &str| -> Vec<&str> { lines.iter().filter_map(|l| l.trim_start_matches(['│', ' ']).strip_prefix(start)).map(str::trim).collect() };
    let mut data = all("⬇ Scaricati da internet per preparare questo contenitore: ");
    data.extend(all("⬇ Scaricati da internet in tutto il lavoro nel contenitore: "));
    let mut t = String::new();
    if !data.is_empty() {
        t.push_str(&format!("Dati scaricati da internet: {}\n", data.join(" + ")));
    }
    if let Some(s) = all("💾 Spazio usato dal lavoro: ").last() {
        t.push_str(&format!("Spazio usato: {s}\n"));
    }
    t
}

/// La riga chiude un passo («✔ …»). Quelle rientrate («  ✔ Si avvia») sono controlli fatti durante il
/// passo: se prendessero loro la durata, il resto del passo non si conterebbe.
fn ends_step(l: &str) -> bool {
    let l = l.strip_prefix('│').map_or(l, |r| r.strip_prefix(' ').unwrap_or(r));
    l.starts_with(['✔', '✘'])
}

/// Elenco dei passi con la loro durata, per capire subito dove si perde tempo.
pub fn step_times(lines: &[String]) -> String {
    let mut rows = Vec::new();
    let mut step: Option<String> = None;
    for l in lines {
        let t = l.trim_start_matches(['│', ' ']);
        let Some((_, rest)) = t.strip_prefix('[').and_then(|r| r.split_once("] ")) else {
            continue;
        };
        let rest = rest.trim_start_matches(['│', ' ']);
        if let Some(n) = rest.strip_prefix('▶') {
            step = Some(n.trim().to_string());
            continue;
        }
        if !(rest.starts_with('✔') || rest.starts_with('✘')) {
            continue;
        }
        let short = strip_duration(rest);
        if short.len() == rest.len() {
            continue; // nessuna durata: non è la fine di un passo
        }
        let dur = rest[short.len()..].trim().trim_matches(['(', ')']);
        // Il nome è quello del passo avviato («▶ …»), l'esito dal segno finale.
        let mark = if rest.starts_with('✔') { '✔' } else { '✘' };
        let name = step.take().unwrap_or_else(|| {
            short
                .trim_start_matches(['✔', '✘'])
                .split(" — terminato con codice")
                .next()
                .unwrap_or("")
                .trim()
                .to_string()
        });
        rows.push(format!("  {dur:>10}  {mark} {name}"));
    }
    if rows.is_empty() {
        return String::new();
    }
    format!("Tempi dei passi:\n{}\n", rows.join("\n"))
}

/// Toglie la durata «(9 s)», «(1 min 2 s)», «(1 h 3 min)» aggiunta in fondo ai passi.
pub fn strip_duration(l: &str) -> &str {
    if let Some(i) = l.rfind(" (")
        && let Some(inner) = l[i + 2..].strip_suffix(')')
        && !inner.is_empty()
        && inner.split(' ').all(|w| {
            matches!(w, "s" | "min" | "h") || w.chars().all(|c| c.is_ascii_digit())
        })
        && inner.chars().any(|c| c.is_ascii_digit())
    {
        return &l[..i];
    }
    l
}

/// Tiene la cronologia entro [`MAX_LOGS`] file.
fn prune(d: &Path) {
    let mut v = list_in(d);
    if v.len() >= MAX_LOGS {
        v.sort_by(|a, b| a.path.cmp(&b.path));
        for e in &v[..v.len() + 1 - MAX_LOGS] {
            let _ = std::fs::remove_file(&e.path);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Diagnosi

/// Sezione per chi legge: com'è andata, perché, cosa ha provato l'app e cosa fare.
pub fn diagnosis(lines: &[String], ok: bool, cancelled: bool, secs: u64) -> String {
    let clean: Vec<String> = lines
        .iter()
        .map(|l| {
            let l = l.trim_start_matches(['│', ' ']);
            // Toglie «[12:00:00] » davanti ai passi.
            match l.strip_prefix('[').and_then(|r| r.split_once("] ")) {
                Some((t, rest)) if t.len() == 8 && t.chars().nth(2) == Some(':') => {
                    strip_duration(rest.trim_start_matches(['│', ' '])).to_string()
                }
                _ => l.to_string(),
            }
        })
        .collect();
    let mut d = String::new();
    d.push_str(&format!("{}\nDIAGNOSI\n{}\n", "=".repeat(70), "=".repeat(70)));
    let esito = if cancelled {
        "annullato da chi usa l'app"
    } else if ok {
        "riuscito"
    } else {
        "NON riuscito"
    };
    if secs > 0 {
        d.push_str(&format!("Esito: {esito} (durata {})\n", human_secs(secs)));
    } else {
        d.push_str(&format!("Esito: {esito}\n"));
    }
    if ok || cancelled {
        if let Some(p) = clean.iter().rev().find_map(|l| l.strip_prefix("✔ Pacchetto creato: ")) {
            d.push_str(&format!("Pacchetto: {p}\n"));
        }
        let mut warned: Vec<&str> = Vec::new();
        for l in clean.iter().filter_map(|l| l.strip_prefix("⚠ Il programma resta aperto ma ha dato un errore")) {
            if !warned.contains(&l) {
                warned.push(l);
                d.push_str(&format!("Da controllare: il programma resta aperto ma ha dato un errore{l}\n"));
            }
        }
        // Non è un difetto, ma chi legge deve sapere che qui la finestra non si è vista.
        if let Some(l) = clean.iter().rev().find(|l| l.starts_with("ℹ Il programma vuole ")) {
            d.push_str(&format!("Nota: {}\n", l.trim_start_matches('ℹ').trim()));
        }
        // Ciò che succede solo a chi non è amministratore, o dopo la password.
        for start in [
            "⚠ Dopo la password il programma si chiude",
            "⚠ Da utente normale si chiude",
            "⚠ Il servizio di sistema del programma non funziona",
            "⚠ All'avvio si apre una finestra di dialogo",
        ] {
            if let Some(l) = clean.iter().rev().find(|l| l.starts_with(start)) {
                d.push_str(&format!("Da controllare: {}\n", l.trim_start_matches('⚠').trim()));
                if start.contains("password")
                    && let Some(c) = clean.iter().rev().find(|l| l.starts_with("Dopo la password avvia"))
                {
                    d.push_str(&format!("  {c}\n"));
                }
            }
        }
        let fixes = fixes_tried(&clean);
        if !fixes.is_empty() {
            d.push_str("Correzioni automatiche fatte durante il lavoro:\n");
            for f in fixes {
                d.push_str(&format!("  - {f}\n"));
            }
        }
        return d;
    }
    // Passo fallito: l'ultimo «✘ <passo> — terminato con codice N».
    if let Some(l) = clean
        .iter()
        .rev()
        .find(|l| l.starts_with('✘') && l.contains("terminato con codice"))
    {
        let (step, code) = l
            .trim_start_matches('✘')
            .trim()
            .split_once(" — terminato con codice ")
            .unwrap_or((l.as_str(), "?"));
        d.push_str(&format!("Passo fallito: {step}\nCodice d'uscita: {code}"));
        if let Some(m) = exit_meaning(code.trim()) {
            d.push_str(&format!(" ({m})"));
        }
        d.push('\n');
    }
    // Causa riconosciuta. Gli errori di configurazione già superati (una configurazione
    // riuscita dopo: dipendenze installate, librerie aggiornate) non sono la causa.
    let from = clean
        .iter()
        .rposition(|l| l.starts_with("✔ Configurazione"))
        .map_or(0, |i| i + 1);
    let recent = &clean[from..];
    let mut causes: Vec<String> = Vec::new();
    // Di prove di avvio ce n'è una per tentativo: conta l'ultima. Che cosa mancava lo dicono i
    // messaggi del programma, che nel log stanno dietro «┊».
    if let Some(l) = recent.iter().rfind(|l| l.starts_with("L'AppImage non parte: ")) {
        causes.push(l.clone());
        let start = recent.iter().rposition(|l| l.starts_with("▶ Prova dell'AppImage")).unwrap_or(0);
        for m in crate::runtime::missing_names(&crate::runtime::parse_launch(&program_output(&recent[start..]).join("\n"))) {
            causes.push(format!("al programma manca: {m}"));
        }
    }
    for t in crate::versions::fatal_from_log(recent) {
        causes.push(format!(
            "libreria troppo vecchia: {} serve almeno la {}{}",
            t.what,
            t.need,
            t.have.map(|h| format!(", qui c'è la {h}")).unwrap_or_default()
        ));
    }
    let too_new = crate::versions::too_new_from_log(recent);
    for t in &too_new {
        causes.push(format!("libreria troppo nuova: il progetto vuole {} {}, qui c'è la {}", t.what, t.limit(), t.have));
    }
    // Mancanti: solo quelli dell'ultimo tentativo di configurazione (quelli dei giri prima
    // sono stati installati nel frattempo).
    let last_try = recent
        .iter()
        .rposition(|l| l.starts_with("▶ Configurazione"))
        .map_or(recent, |i| &recent[i..]);
    // Ciò che manca al programma durante la prova di avvio è già detto sopra, giro per giro.
    let last_try: Vec<String> = last_try.iter().filter(|l| !l.starts_with('┊')).cloned().collect();
    // Una libreria troppo nuova c'è: meson la dà per «not found» lo stesso.
    let missing: Vec<_> = crate::deps::parse_log(&last_try).into_iter().filter(|m| !too_new.iter().any(|t| t.what == m.name())).collect();
    // Se è cambiata una libreria, ciò che la configurazione non ha trovato era facoltativo.
    let changed = recent.iter().any(|l| l.starts_with('✘') && l.contains("ha cambiato il modo in cui va usata"));
    if !missing.is_empty() && !changed {
        causes.push(format!(
            "manca: {}",
            missing
                .iter()
                .map(|m| m.describe())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let unknown = unknown_packages(failed_section(&clean));
    if !unknown.is_empty() {
        causes.push(format!("la distro non ha un pacchetto con questo nome: {}", unknown.join(", ")));
    }
    if disk_full(&clean) {
        causes.insert(0, "il disco è pieno".into());
    }
    if clean.iter().any(|l| crate::longnames::is_error(l)) {
        causes.insert(
            0,
            "un file ha il nome troppo lungo per la cartella in cui si lavora (una home cifrata con \
             eCryptfs arriva a 143 caratteri, le cartelle normali a 255)"
                .into(),
        );
    }
    if clean.iter().any(|l| l.contains("Couldn't create temporary file") && l.contains("apt-key")) {
        causes.push(
            "apt non può scrivere in /tmp (cartella senza i permessi 1777): non controlla le \
             firme dei repository e si ferma"
                .into(),
        );
    }
    // Messaggi dell'app che spiegano già il problema (righe «✘» che non sono passi).
    for l in clean
        .iter()
        .filter(|l| l.starts_with('✘') && !l.contains("terminato con codice"))
    {
        let m = l.trim_start_matches('✘').trim().to_string();
        if !causes.contains(&m) {
            causes.push(m);
        }
    }
    if causes.is_empty() {
        d.push_str("Causa: non riconosciuta automaticamente. Primi messaggi d'errore:\n");
        let mut errs = first_errors(failed_section(&clean), 8);
        // Nessuna riga con «error»: le ultime del passo fallito, che di solito dicono il motivo.
        if errs.is_empty() {
            let last: Vec<&String> = failed_section(&clean).iter().filter(|l| !l.trim().is_empty() && !l.starts_with(['▶', '$'])).collect();
            errs = last[last.len().saturating_sub(8)..].iter().map(|l| l.chars().take(300).collect()).collect();
        }
        for e in errs {
            d.push_str(&format!("  | {e}\n"));
        }
    } else {
        d.push_str("Causa riconosciuta:\n");
        for c in causes.iter().take(10) {
            d.push_str(&format!("  - {c}\n"));
        }
        let errs = first_errors(failed_section(&clean), 5);
        if !errs.is_empty() {
            d.push_str("Messaggi d'errore originali:\n");
            for e in errs {
                d.push_str(&format!("  | {e}\n"));
            }
        }
    }
    let fixes = fixes_tried(&clean);
    if fixes.is_empty() {
        d.push_str("Correzioni automatiche tentate: nessuna\n");
    } else {
        d.push_str("Correzioni automatiche tentate:\n");
        for f in fixes {
            d.push_str(&format!("  - {f}\n"));
        }
    }
    d.push_str("Cosa fare:\n");
    // I contenitori li prepara l'app con un elenco suo: il programma da compilare non c'entra.
    if !unknown.is_empty() && failed_section(&clean).first().is_some_and(|l| l.starts_with("▶ Preparazione del ")) {
        d.push_str("  - È un errore dell'app, non del programma: intanto scegli «Automatico» o un altro contenitore nelle Impostazioni.\n");
    }
    for a in advice(recent, &missing) {
        d.push_str(&format!("  - {a}\n"));
    }
    d
}

/// Causa e cosa fare dalla diagnosi in cima a un log salvato, per la schermata di fine
/// lavoro: al massimo `n` voci ciascuna.
pub fn summary(path: &Path, n: usize) -> (Vec<String>, Vec<String>) {
    use std::io::BufRead;
    let Ok(f) = std::fs::File::open(path) else { return (vec![], vec![]) };
    let head = std::io::BufReader::new(f).lines().take(120).map_while(Result::ok);
    summary_of(head, n)
}

fn summary_of(lines: impl Iterator<Item = String>, n: usize) -> (Vec<String>, Vec<String>) {
    let (mut why, mut what): (Vec<String>, Vec<String>) = (vec![], vec![]);
    let mut part = 0;
    for l in lines {
        // Il log salvato è nella lingua dell'app di quel momento.
        let is = |heads: &[&str]| heads.iter().any(|h| l.starts_with(h));
        match l.trim_start_matches("  - ").trim_start_matches("  | ") {
            _ if is(&["Causa riconosciuta", "Causa: non riconosciuta", "Recognised cause", "Cause: not recognised"]) => part = 1,
            _ if is(&["Cosa fare:", "What to do:"]) => part = 2,
            // La causa rimanda ai messaggi originali: senza di loro non dice niente.
            _ if is(&["Messaggi d'errore originali:", "Original error messages:"]) && why.last().is_some_and(|w: &String| w.ends_with(':')) => part = 1,
            item if l.starts_with("  ") && part == 1 && why.len() < n => why.push(item.to_string()),
            item if l.starts_with("  ") && part == 2 && what.len() < n => what.push(item.to_string()),
            _ if l.starts_with("  ") => {}
            _ if part == 2 => break,
            _ => part = 0,
        }
    }
    (why, what)
}

fn exit_meaning(code: &str) -> Option<&'static str> {
    Some(match code {
        "127" => "programma non trovato",
        "126" => "programma non eseguibile",
        "137" => "fermato: memoria esaurita o annullato",
        "139" => "il programma è andato in crash (segmentation fault)",
        "143" => "fermato",
        _ => return None,
    })
}

/// I messaggi d'errore che contano del passo fallito (per spiegarlo subito nel log).
pub fn key_errors(lines: &[String], n: usize) -> Vec<String> {
    let clean: Vec<String> = lines
        .iter()
        .map(|l| l.trim_start_matches(['│', ' ']).to_string())
        .collect();
    first_errors(failed_section(&clean), n)
}

/// Le righe del passo fallito (dall'ultimo «▶» prima del primo «✘ … terminato con codice»),
/// dove stanno i messaggi che contano; se non si trova, tutto il log.
fn failed_section(lines: &[String]) -> &[String] {
    let Some(end) = lines
        .iter()
        .position(|l| l.starts_with('✘') && l.contains("terminato con codice"))
    else {
        return lines;
    };
    let start = lines[..end]
        .iter()
        .rposition(|l| l.starts_with('▶'))
        .unwrap_or(0);
    &lines[start..end]
}

/// Pacchetti che il gestore della distro non conosce, per cui l'installazione si è fermata.
fn unknown_packages(lines: &[String]) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for l in lines {
        let l = l.trim_start_matches(['│', '┊', ' ']);
        let name = l
            .strip_prefix("No match for argument: ")
            .or_else(|| l.strip_prefix("E: Unable to locate package "))
            .or_else(|| l.strip_prefix("error: target not found: "))
            .or_else(|| l.strip_prefix("No provider of '").and_then(|r| r.split("' found").next()));
        if let Some(n) = name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty())
            && !v.contains(&n)
        {
            v.push(n);
        }
    }
    v
}

/// Errori del compilatore Go: «percorso/file.go:335:11: messaggio», senza la parola «error».
pub fn go_error(l: &str) -> bool {
    l.split_once(".go:").is_some_and(|(p, r)| {
        let mut it = r.splitn(3, ':');
        !p.contains(' ')
            && it.next().is_some_and(|n| n.parse::<u32>().is_ok())
            && it.next().is_some_and(|n| n.parse::<u32>().is_ok())
            && it.next().is_some_and(|m| m.starts_with(' '))
    }) && !l.contains("warning:")
}

/// Come [`key_errors`], ma su righe già di un passo solo.
pub fn key_messages(lines: &[String], n: usize) -> Vec<String> {
    first_errors(lines, n)
}

/// Le righe d'errore vere (non avvisi), le ultime `n`, senza doppioni.
fn first_errors(lines: &[String], n: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for l in lines {
        let l = l.trim_start_matches(['┊', ' ']);
        let low = l.to_lowercase();
        // «error» come parola, non dentro i nomi dei pacchetti (liberror-perl…).
        let word = |w: &str| {
            low.match_indices(w).any(|(i, _)| {
                let before = low[..i].chars().next_back();
                let after = low[i + w.len()..].chars().next();
                !before.is_some_and(|c| c.is_alphanumeric() || c == '-' || c == '_')
                    && !after.is_some_and(|c| c.is_alphanumeric() || c == '-' || c == '_')
            })
        };
        let is_err = (word("error") || word("errore") || word("errors") || word("fatal"))
            && !low.contains("warning")
            && !low.contains("-werror")
            && !low.contains("-wno-error")
            && !l.starts_with('$')
            && !l.starts_with('✘');
        let missing_file = l.ends_with("No such file or directory")
            || l.ends_with("not found")
            || l.contains("executable file not found")
            || go_error(l)
            || python_error(l);
        if is_err || missing_file {
            let short: String = l.chars().take(300).collect();
            if !out.contains(&short) {
                out.push(short);
            }
        }
    }
    // Di solito l'errore che conta è in fondo: si tengono gli ultimi.
    let skip = out.len().saturating_sub(n);
    out.split_off(skip)
}

/// Ciò che ha scritto il programma durante le prove di avvio (righe «┊»).
fn program_output(lines: &[String]) -> Vec<String> {
    lines.iter().filter_map(|l| l.strip_prefix('┊')).map(|l| l.strip_prefix(' ').unwrap_or(l).to_string()).collect()
}

/// «ModuleNotFoundError: …», «gi.repository.GLib.Error: …»: l'ultima riga di un errore di Python.
fn python_error(l: &str) -> bool {
    l.split_once(": ").is_some_and(|(n, _)| {
        (n.ends_with("Error") || n.ends_with("Exception"))
            && n.starts_with(|c: char| c.is_ascii_alphabetic())
            && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
    })
}

/// L'ultimo errore di Python con il suo «Traceback» scritto da un programma.
pub fn last_python_error(text: &str) -> Option<String> {
    let (_, after) = text.rsplit_once("Traceback (most recent call last)")?;
    after.lines().find(|l| python_error(l)).map(|l| l.chars().take(300).collect())
}

/// Righe in cui l'app racconta cosa ha corretto o installato da sola.
fn fixes_tried(lines: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for l in lines {
        let t = l.trim();
        let interesting = t.starts_with("Correzione:")
            || t.contains("installo e riprovo")
            || t.starts_with("▶ Funzioni facoltative")
            || t.starts_with("▶ Rifaccio")
            // Ogni nuovo tentativo dice che cosa cambia e finisce così.
            || t.starts_with('▶') && t.contains("riprovo")
            || t.starts_with("Li installo:")
            || t.starts_with("Modulo QML non incluso")
            || t.starts_with("Manca all'avvio:")
            || t.starts_with("Moduli Python e librerie che il programma usa")
            || t.starts_with("Librerie GObject che il programma usa")
            || t.starts_with("Librerie di riserva")
            || t.starts_with("Percorsi fissi");
        let t = t.trim_start_matches('▶').trim();
        if interesting && !out.iter().any(|o| o == t) {
            out.push(t.to_string());
        }
    }
    out
}

fn disk_full(lines: &[String]) -> bool {
    lines.iter().any(|l| {
        l.contains("No space left on device") || l.contains("You don't have enough free space") || l.starts_with("✘ Il disco è pieno")
    })
}

fn advice(lines: &[String], missing: &[crate::deps::Missing]) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    if disk_full(lines) {
        v.push("Libera spazio nella scheda «Spazio e pulizia» dell'app (immagini del contenitore, vecchie compilazioni) e riprova.".into());
    }
    if lines.iter().any(|l| crate::longnames::is_error(l)) {
        v.push("Nelle Impostazioni scegli per «Sorgenti e file di lavoro» una cartella fuori dalla home cifrata (per esempio su un altro disco) e prepara di nuovo il programma. Se il sorgente è una tua cartella, spostala lì: i file fuori dalla home non sono cifrati.".into());
    }
    if lines.iter().any(|l| crate::versions::is_explanation(l))
        || !crate::versions::fatal_from_log(lines).is_empty()
    {
        v.push("Le librerie della distro sono troppo vecchie per questa versione: scegli un contenitore più recente nelle Impostazioni (AppImage) oppure una versione precedente del programma.".into());
    }
    for l in lines {
        if let Some(x) = l.trim().strip_prefix("➜ Soluzione più semplice: ") {
            let x = x.trim().to_string();
            if !v.contains(&x) {
                v.insert(0, x);
            }
        }
    }
    if !missing.is_empty() {
        v.push("Se le dipendenze mancanti non si sono installate da sole, cerca il loro nome nel gestore dei pacchetti della distro (o usa «Installa le dipendenze selezionate»).".into());
    }
    // Se la compilazione è riuscita e si è fermata la prova di avvio, quei pacchetti non c'entrano.
    let launch_failed = lines.iter().any(|l| l.starts_with("L'AppImage non parte: "));
    if lines.iter().rfind(|l| l.starts_with("L'AppImage non parte: ")).is_some_and(|l| crate::runtime::own_file_missing(l)) {
        v.push("La compilazione è riuscita, ma il programma non trova un suo file: cambiare la base del contenitore non serve. Controlla nel README del progetto se ci sono file da copiare a mano.".into());
    } else if launch_failed {
        v.push("La compilazione è riuscita, ma il programma non parte: qui sopra c'è quello che gli manca. Puoi provare con un'altra base del contenitore nelle Impostazioni (o «Automatico»).".into());
    }
    let absent: Vec<&str> = lines
        .iter()
        .filter(|l| l.contains("non esiste nei repository"))
        .filter_map(|l| l.split('«').nth(1)?.split('»').next())
        .collect();
    if !absent.is_empty() && !launch_failed {
        v.push(format!("Alcune dipendenze non hanno un pacchetto in questa distro ({}): cerca il nome giusto nel gestore dei pacchetti o nelle istruzioni del progetto; se esistono solo in altre versioni della distro, scegli un'altra base del contenitore (o «Automatico»).", absent.join(", ")));
    }
    if lines.iter().any(|l| l.contains("Killed signal") || l.contains("out of memory") || l.contains("terminato con codice 137")) {
        v.push("La memoria non è bastata: nelle Impostazioni riduci i core usati e riprova.".into());
    }
    v.push("Se non si risolve, invia questo file: contiene tutto quello che serve per capire il problema (senza il tuo nome utente, il nome del PC e i percorsi della tua home).".into());
    v
}

// ---------------------------------------------------------------------------------------------
// Ambiente

/// Prima riga della versione di uno strumento, se c'è.
fn tool_version(prog: &str, arg: &str) -> Option<String> {
    crate::detect::which(prog)?;
    let o = std::process::Command::new(prog).arg(arg).output().ok()?;
    let t = if o.stdout.is_empty() { o.stderr } else { o.stdout };
    String::from_utf8_lossy(&t)
        .lines()
        .find(|l| !l.trim().is_empty())
        .map(|l| l.trim().to_string())
}

/// Ambiente del lavoro: versioni degli strumenti e impostazioni attive.
pub fn environment(extra: &[(String, String)]) -> String {
    let mut t = String::new();
    t.push_str(&format!("{}\nAMBIENTE\n{}\n", "=".repeat(70), "=".repeat(70)));
    t.push_str(&format!(
        "App: Crogiolo {} ({})\n",
        env!("CARGO_PKG_VERSION"),
        crate::selfupdate::installed_label()
    ));
    t.push_str(&machine());
    t.push_str(&format!(
        "Gestore dei pacchetti: {}\n",
        crate::pkgmgr::current().label()
    ));
    for (k, v) in extra {
        t.push_str(&format!("{k}: {v}\n"));
    }
    t.push_str(&format!(
        "Impostazioni: architettura {}, core {} di {}, CPU max {}% su ogni core, priorità bassa {}, funzioni facoltative {}, ccache {}, linker veloce {}\n",
        crate::detect::arch_profile().key(),
        crate::detect::cores(),
        std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1),
        crate::cleanup::cpu_max(),
        yes(crate::cleanup::low_priority()),
        yes(crate::detect::optional_features()),
        yes(crate::detect::ccache_enabled()),
        yes(crate::detect::fast_linker_wanted()),
    ));
    t.push_str(&disks());
    t.push_str("Strumenti:\n");
    for (p, a) in [
        ("gcc", "--version"),
        ("g++", "--version"),
        ("clang", "--version"),
        ("make", "--version"),
        ("cmake", "--version"),
        ("meson", "--version"),
        ("ninja", "--version"),
        ("pkg-config", "--version"),
        ("python3", "--version"),
        ("cargo", "--version"),
        ("podman", "--version"),
        ("dpkg-deb", "--version"),
        ("rpmbuild", "--version"),
    ] {
        if let Some(v) = tool_version(p, a) {
            t.push_str(&format!("  {p}: {v}\n"));
        }
    }
    if let Some(ld) = crate::package::linuxdeploy_path() {
        t.push_str(&format!("  linuxdeploy: {}\n", ld.display()));
    }
    t
}

/// Il PC che compila: distro, processore e RAM. Servono a capire i tempi e gli errori per
/// memoria esaurita. Niente numeri di serie, nome del PC o altri identificativi.
pub fn machine() -> String {
    let read = |p: &str| std::fs::read_to_string(p).unwrap_or_default();
    let cpuinfo = read("/proc/cpuinfo");
    let model = cpu_model(&cpuinfo).or_else(|| {
        // Su ARM /proc/cpuinfo non ha il nome del processore: lscpu lo ricava dai codici.
        let t = crate::runner::capture("lscpu", &[])?;
        t.lines().find_map(|l| l.strip_prefix("Model name:")).map(|v| v.trim().to_string())
    });
    let threads = crate::detect::all_cores();
    let cores = match physical_cores(&cpuinfo) {
        Some(c) if c < threads => format!("{c} core fisici, {threads} logici"),
        _ => format!("{threads} core"),
    };
    format!(
        "Distro: {}\nProcessore: {} ({cores}, {})\n{}",
        real_distro(&read("/etc/os-release"), &read("/etc/lsb-release"), &[read("/etc/mx-version"), read("/etc/antix-version")]),
        model.as_deref().unwrap_or("sconosciuto"),
        std::env::consts::ARCH,
        ram(&read("/proc/meminfo")),
    )
}

fn cpu_model(cpuinfo: &str) -> Option<String> {
    let v = cpuinfo.lines().find_map(|l| l.strip_prefix("model name"))?.split_once(':')?.1;
    let v = v.split_whitespace().collect::<Vec<_>>().join(" ");
    (!v.is_empty()).then_some(v)
}

/// Core veri, senza contare due volte quelli con Hyper-Threading/SMT.
fn physical_cores(cpuinfo: &str) -> Option<usize> {
    let mut seen = std::collections::BTreeSet::new();
    let mut socket = "";
    for l in cpuinfo.lines() {
        let Some((k, v)) = l.split_once(':') else { continue };
        match k.trim() {
            "physical id" => socket = v.trim(),
            "core id" => {
                seen.insert((socket, v.trim()));
            }
            _ => {}
        }
    }
    (!seen.is_empty()).then_some(seen.len())
}

fn ram(meminfo: &str) -> String {
    let gib = |key: &str| {
        let kb: f64 = meminfo.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))?.split_whitespace().next()?.parse().ok()?;
        Some(kb / 1024.0 / 1024.0)
    };
    let show = |v: Option<f64>| v.map_or("?".into(), |v| format!("{v:.1} GiB"));
    let swap = match gib("SwapTotal") {
        Some(0.0) => "nessuno swap".to_string(),
        s => format!("swap {} di cui liberi {}", show(s), show(gib("SwapFree"))),
    };
    format!("RAM: {}, disponibili all'avvio del lavoro {}, {swap}\n", show(gib("MemTotal")), show(gib("MemAvailable")))
}

/// Il nome vero della distro. Alcune derivate (MX, antiX) lasciano in os-release quello di
/// Debian: il loro sta nei file `own` o in lsb-release.
fn real_distro(os_release: &str, lsb: &str, own: &[String]) -> String {
    let get = |t: &str, k: &str| {
        t.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).map(|v| v.trim().trim_matches('"').to_string()).filter(|v| !v.is_empty())
    };
    let flat = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
    let pretty = get(os_release, "PRETTY_NAME").unwrap_or_else(|| "sconosciuta".into());
    let own = own.iter().filter_map(|t| t.lines().next()).map(|l| l.trim().to_string()).find(|l| !l.is_empty());
    let name = own.or_else(|| {
        let id = get(lsb, "DISTRIB_ID")?;
        let known = flat(&format!("{pretty} {}", get(os_release, "ID").unwrap_or_default()));
        (!known.contains(&flat(&id))).then(|| get(lsb, "DISTRIB_DESCRIPTION").unwrap_or(id))
    });
    match name {
        Some(n) if flat(&n) != flat(&pretty) => format!("{n} (base {pretty})"),
        _ => pretty,
    }
}

/// Dischi su cui si lavora: tipo, spazio e limite dei nomi. Una home cifrata, un disco FAT o
/// quasi pieno spiegano da soli molti errori.
fn disks() -> String {
    let mut t = String::new();
    let places = [("file di lavoro", crate::source::cache_dir()), ("contenitori", crate::cleanup::podman_storage())];
    for (what, p) in places {
        let there = p.ancestors().find(|d| d.is_dir()).unwrap_or(&p).to_path_buf();
        let kind = crate::runner::capture("findmnt", &["-nro", "FSTYPE", "-T", &there.display().to_string()]).unwrap_or_default();
        let kind = kind.lines().last().unwrap_or("").trim().to_string();
        t.push_str(&format!(
            "Disco ({what}): {}, liberi {}, nomi di file fino a {} caratteri{}\n",
            if kind.is_empty() { "tipo sconosciuto" } else { &kind },
            crate::cleanup::free_space(&there).map(crate::cleanup::human).unwrap_or_else(|| "?".into()),
            crate::longnames::limit(&there),
            if kind == "ecryptfs" { " (home cifrata con eCryptfs)" } else { "" },
        ));
    }
    t
}

fn yes(b: bool) -> &'static str {
    if b { "sì" } else { "no" }
}

// ---------------------------------------------------------------------------------------------
// Log interni degli strumenti

/// Estratti utili dei log che gli strumenti scrivono nella cartella di compilazione.
pub fn tool_logs(project: &Path) -> String {
    let mut out = String::new();
    let dirs: Vec<PathBuf> = std::fs::read_dir(project)
        .map(|r| {
            r.flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.is_dir()
                        && p.file_name()
                            .is_some_and(|n| n.to_string_lossy().starts_with("_build-ci"))
                })
                .collect()
        })
        .unwrap_or_default();
    let mut candidates: Vec<(PathBuf, usize)> = Vec::new();
    for b in dirs.iter().chain(std::iter::once(&project.to_path_buf())) {
        for (rel, n) in [
            ("meson-logs/meson-log.txt", 80),
            ("CMakeFiles/CMakeConfigureLog.yaml", 80),
            ("CMakeFiles/CMakeError.log", 80),
            ("CMakeFiles/CMakeOutput.log", 30),
            ("config.log", 80),
        ] {
            let p = b.join(rel);
            if p.is_file() {
                candidates.push((p, n));
            }
        }
    }
    // config.log di autotools sta nel sorgente.
    for (p, n) in candidates {
        // Questi log possono contenere byte che non sono UTF-8: si leggono lo stesso.
        let Ok(bytes) = std::fs::read(&p) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        let lines: Vec<&str> = text.lines().collect();
        let start = lines.len().saturating_sub(n);
        out.push_str(&format!(
            "{}\nESTRATTO DI {} (ultime {} righe di {})\n{}\n",
            "=".repeat(70),
            p.display(),
            lines.len() - start,
            lines.len(),
            "=".repeat(70)
        ));
        for l in &lines[start..] {
            out.push_str(l);
            out.push('\n');
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Elenco per la scheda «Cronologia»

pub struct Entry {
    pub path: PathBuf,
    pub when: String,
    pub project: String,
    pub job: String,
    pub outcome: String,
    pub size: u64,
}

fn list_in(d: &Path) -> Vec<Entry> {
    let mut v: Vec<Entry> = std::fs::read_dir(d)
        .map(|r| {
            r.flatten()
                .filter_map(|e| {
                    let p = e.path();
                    let n = p.file_name()?.to_string_lossy().to_string();
                    let stem = n.strip_suffix(".txt")?;
                    let (rest, outcome) = stem.rsplit_once('.')?;
                    // 20261217-180500-nome-lavoro
                    let mut parts = rest.splitn(3, '-');
                    let (day, time, tail) = (parts.next()?, parts.next()?, parts.next()?);
                    // Il lavoro può contenere trattini («compila-e-pacchetto»): si cercano i
                    // nomi noti in fondo, altrimenti l'ultima parte.
                    let (project, job) = JOBS
                        .iter()
                        .find_map(|j| tail.strip_suffix(j)?.strip_suffix('-').map(|p| (p, *j)))
                        .or_else(|| tail.rsplit_once('-'))
                        .unwrap_or((tail, ""));
                    let when = if day.len() == 8 && time.len() == 6 {
                        format!(
                            "{}/{}/{} {}:{}",
                            &day[6..8],
                            &day[4..6],
                            &day[..4],
                            &time[..2],
                            &time[2..4]
                        )
                    } else {
                        format!("{day} {time}")
                    };
                    Some(Entry {
                        size: e.metadata().map(|m| m.len()).unwrap_or(0),
                        path: p,
                        when,
                        project: project.to_string(),
                        job: job.to_string(),
                        outcome: outcome.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort_by(|a, b| b.path.cmp(&a.path));
    v
}

/// I log salvati, dal più recente.
pub fn list() -> Vec<Entry> {
    list_in(&dir())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RAM di un lavoro con un log grande: `CI_LOG=file cargo test --release ram_log_grande -- --ignored --nocapture`.
    #[test]
    fn pacchetti_sconosciuti_nella_diagnosi() {
        let l: Vec<String> = [
            "▶ Installazione delle dipendenze del progetto",
            "$ [root] dnf install -y pkgconfig(yelp-tools) vala",
            "Failed to resolve the transaction:",
            "No match for argument: pkgconfig(yelp-tools)",
            "✘ Installazione delle dipendenze del progetto — terminato con codice 1",
        ]
        .map(String::from)
        .to_vec();
        let d = super::diagnosis(&l, false, false, 3);
        assert!(d.contains("  - la distro non ha un pacchetto con questo nome: pkgconfig(yelp-tools)"), "{d}");
        assert!(!d.contains("errore dell'app"), "{d}");
        let mut c = l.clone();
        c[0] = "▶ Preparazione del PC pulito di prova Fedora (ultima versione) (solo la prima volta)".into();
        c[4] = "✘ Preparazione del PC pulito di prova Fedora (ultima versione) (solo la prima volta) — terminato con codice 1".into();
        assert!(super::diagnosis(&c, false, false, 3).contains("errore dell'app"));
        // Un errore mai visto: almeno le ultime righe del passo.
        let mut n = l;
        n[3] = "qualcosa di mai visto".into();
        assert!(super::diagnosis(&n, false, false, 3).contains("  | qualcosa di mai visto"));
    }

    #[test]
    fn disco_pieno_nella_diagnosi() {
        let l = vec!["cartella compat: No space left on device (os error 28)".to_string(), "✘ Compilazione — terminato con codice 1".into()];
        let d = super::diagnosis(&l, false, false, 3);
        assert!(d.contains("il disco è pieno") && d.contains("Libera spazio"), "{d}");
    }

    /// Prova di avvio non riuscita: la Diagnosi nomina il modulo dell'ultimo giro e non accusa i
    /// pacchetti che non c'entrano.
    #[test]
    fn nome_troppo_lungo_nella_diagnosi() {
        let l = vec!["error: unable to create file tests/x.out: File name too long".to_string(), "✘ Scaricamento del repository (git clone) — terminato con codice 1".into()];
        let d = diagnosis(&l, false, false, 0);
        assert!(d.contains("Causa riconosciuta") && d.contains("143") && d.contains("fuori dalla home cifrata"), "{d}");
        assert!(safe(&"a".repeat(200)).len() <= 80);
    }

    #[test]
    fn totali_in_cima() {
        let l: Vec<String> = ["│ ⬇ Scaricati da internet in tutto il lavoro nel contenitore: 7 MB", "│ ⬇ Scaricati da internet in tutto il lavoro nel contenitore: 64 MB", "│ 💾 Spazio usato dal lavoro: 1.2 GB tra sorgenti e file compilati, 800 MB di dipendenze installate"].map(String::from).to_vec();
        assert_eq!(super::totals(&l), "Dati scaricati da internet: 7 MB + 64 MB\nSpazio usato: 1.2 GB tra sorgenti e file compilati, 800 MB di dipendenze installate\n");
        assert_eq!(super::totals(&[]), "");
    }

    #[test]
    fn cambi_durante_il_lavoro_in_cima() {
        let h = "App: x\nImpostazioni: CPU max 90%\nDisco: ext4\n";
        assert_eq!(with_changes(h, &[]), h);
        let c = ["[22:36:05] limite della CPU: 80%".to_string()];
        assert_eq!(
            with_changes(h, &c),
            "App: x\nImpostazioni: CPU max 90%\nCambiato durante il lavoro:\n  [22:36:05] limite della CPU: 80%\nDisco: ext4\n"
        );
        // Dal messaggio vero dell'app fino al file finito.
        let header = environment(&[]);
        let path = std::env::temp_dir().join(format!("ci-cambi-{}.in-corso.txt", std::process::id()));
        let mut j = JobLog {
            file: std::io::BufWriter::new(create(&path).unwrap()),
            path,
            started: Instant::now(),
            step_started: None,
            pauses: Pauses::default(),
            header,
            project: None,
            changes: Vec::new(),
            write_error: None,
        };
        j.lines(&["▶ Compilazione".into(), format!("  {CPU_CHANGED}4 core su 4, ognuno al massimo al 80%, da subito."), "✔ Compilazione".into()]);
        let done = j.finish(true, false).unwrap();
        let text = std::fs::read_to_string(&done).unwrap();
        let _ = std::fs::remove_file(done);
        println!("{text}");
        let top = text.split("FASI, IN ORDINE").next().unwrap();
        assert!(top.contains("] limite della CPU: 4 core su 4, ognuno al massimo al 80%\n"), "{text}");
    }

    #[test]
    fn pause_nel_log() {
        let path = std::env::temp_dir().join(format!("ci-pause-{}.in-corso.txt", std::process::id()));
        let mut j = JobLog {
            file: std::io::BufWriter::new(create(&path).unwrap()),
            path,
            started: Instant::now(),
            step_started: None,
            pauses: Pauses::default(),
            header: "App: x\nImpostazioni: CPU max 90%\n".into(),
            project: None,
            changes: Vec::new(),
            write_error: None,
        };
        let wait = |ms| std::thread::sleep(Duration::from_millis(ms));
        // Dentro un comando: il tempo fermo non è del passo.
        j.lines(&["▶ Compilazione (make)".into(), "  $ make".into(), "gcc a.c".into()]);
        j.pause(true);
        j.pause(true);
        wait(1200);
        j.pause(false);
        j.lines(&["gcc b.c".into(), "✔ Compilazione (make)".into()]);
        // Un passo da root va avanti: la pausa comincia quando finisce.
        j.lines(&["▶ Installazione".into(), "  $ apt-get install".into()]);
        j.pause(true);
        j.lines(&[format!("  {NOT_PAUSABLE}: la pausa parte dal passo successivo.")]);
        wait(1200);
        j.lines(&["✔ Installazione".into()]);
        wait(1200);
        // Annullato mentre è fermo.
        let done = j.finish(false, true).unwrap();
        let text = std::fs::read_to_string(&done).unwrap();
        let _ = std::fs::remove_file(done);
        println!("{text}");
        assert!(text.contains("(durata 1 s)\n") && text.contains("Pause: 2, in tutto 2 s (non contate"), "{text}");
        assert!(text.contains("0 s  ✔ Compilazione (make)") && text.contains("1 s  ✔ Installazione"), "{text}");
        assert_eq!(text.matches("] in pausa per 1 s\n").count(), 2, "{text}");
        let steps = text.split("FASI, IN ORDINE").nth(1).unwrap().split("DETTAGLI").next().unwrap();
        assert!(steps.contains("⏸ In pausa dalle ") && steps.contains("⏵ Ripresa alle ") && steps.contains(", dopo 1 s di pausa"), "{text}");
        let en = crate::i18n::log_text_en(&text);
        for s in ["Pauses: 2, 2 s in all (not counted", "] paused for 1 s", "⏸ Paused at ", "⏵ Resumed at ", ", after 1 s of pause"] {
            assert!(en.contains(s), "{s}\n{en}");
        }
    }

    #[test]
    fn nuovi_tentativi_nella_diagnosi() {
        let l: Vec<String> = [
            "[19:55:40] │ ✘ Compilazione (make) — terminato con codice 2 (2 s)",
            "[19:55:42] │ ▶ Il codice è scritto per compilatori più vecchi: riprovo con le opzioni di compatibilità (-std=gnu17 -fcommon), come fanno le distro.",
            "[19:56:25] │ ✔ Compilazione (make) (3 s)",
        ]
        .map(String::from)
        .into();
        for ok in [true, false] {
            let d = super::diagnosis(&l, ok, false, 3);
            assert!(d.contains("\n  - Il codice è scritto per compilatori più vecchi: riprovo con le opzioni di compatibilità (-std=gnu17 -fcommon)"), "{d}");
        }
    }

    #[test]
    fn dati_del_pc() {
        let deb = "PRETTY_NAME=\"Debian GNU/Linux 13 (trixie)\"\nID=debian\n";
        let mint = "PRETTY_NAME=\"Linux Mint 22.3\"\nID=linuxmint\n";
        let mx = "MX-25_x64 Infinity November 9, 2025\n".to_string();
        assert_eq!(real_distro(deb, "", &[mx]), "MX-25_x64 Infinity November 9, 2025 (base Debian GNU/Linux 13 (trixie))");
        assert_eq!(real_distro(deb, "DISTRIB_ID=MX\nDISTRIB_DESCRIPTION=\"MX 25 Infinity\"", &[]), "MX 25 Infinity (base Debian GNU/Linux 13 (trixie))");
        assert_eq!(real_distro(mint, "DISTRIB_ID=LinuxMint\nDISTRIB_DESCRIPTION=\"Linux Mint 22.3 Zena\"", &["".into()]), "Linux Mint 22.3");
        assert_eq!(real_distro(deb, "", &[]), "Debian GNU/Linux 13 (trixie)");
        let cpu = "model name\t: Intel(R) Core(TM)  i5\nphysical id\t: 0\ncore id\t: 0\n\nphysical id\t: 0\ncore id\t: 0\n\nphysical id\t: 0\ncore id\t: 1\n";
        assert_eq!((cpu_model(cpu).as_deref(), physical_cores(cpu)), (Some("Intel(R) Core(TM) i5"), Some(2)));
        assert_eq!((cpu_model(""), physical_cores("")), (None, None));
        assert_eq!(
            ram("MemTotal: 16252928 kB\nMemAvailable: 8388608 kB\nSwapTotal: 0 kB\nSwapFree: 0 kB\n"),
            "RAM: 15.5 GiB, disponibili all'avvio del lavoro 8.0 GiB, nessuno swap\n"
        );
        let e = environment(&[]);
        println!("{e}");
        assert!(e.contains("\nProcessore: ") && e.contains("\nRAM: "), "{e}");
    }

    #[test]
    fn dischi_nel_log() {
        let d = disks();
        assert!(d.contains("file di lavoro") && d.contains("nomi di file fino a"), "{d}");
    }

    #[test]
    fn modulo_python_mancante_nella_diagnosi() {
        let mut l: Vec<String> = vec!["│   ⚠ «mold» non esiste nei repository: lo salto".into()];
        for m in ["gi", "xapp"] {
            l.extend([
                "[16:04:48] │ ▶ Prova dell'AppImage creata".to_string(),
                "│     ┊ Traceback (most recent call last):".into(),
                format!("│     ┊ ModuleNotFoundError: No module named '{m}'"),
                "│   L'AppImage non parte: si è chiusa con il codice 1".into(),
            ]);
        }
        l.insert(5, "│   Manca all'avvio: python3-gi".into());
        l.push("[16:05:40] ✘ Compilazione e AppImage — terminato con codice 1".into());
        let d = super::diagnosis(&l, false, false, 3);
        assert_eq!(d.matches("L'AppImage non parte").count(), 1, "{d}");
        assert!(d.contains("al programma manca: modulo Python «xapp»") && !d.contains("Python «gi»"), "{d}");
        assert!(d.contains("| ModuleNotFoundError: No module named 'xapp'"), "{d}");
        assert!(d.contains("- Manca all'avvio: python3-gi") && !d.contains("mold"), "{d}");
    }

    #[test]
    fn errore_di_python_a_programma_aperto() {
        let t = "avviso: x\nTraceback (most recent call last):\n  File \"a.py\", line 1, in <module>\nFileNotFoundError: [Errno 2] No such file: '/sys/x'\naltro\n";
        assert_eq!(super::last_python_error(t).as_deref(), Some("FileNotFoundError: [Errno 2] No such file: '/sys/x'"));
        assert_eq!(super::last_python_error("Error: x\n"), None);
        let e = "⚠ Il programma resta aperto ma ha dato un errore, controlla: KeyError: x".to_string();
        let d = super::diagnosis(&[e.clone(), e], true, false, 3);
        assert_eq!(d.matches("Da controllare: ").count(), 1, "{d}");
        let l = ["│   Dopo la password avvia: prog --x y", "│   ⚠ Dopo la password il programma si chiude: Unknown option 'x'"].map(String::from);
        let d = super::diagnosis(&l, true, false, 3);
        assert!(d.contains("Da controllare: Dopo la password il programma si chiude: Unknown") && d.contains("  Dopo la password avvia: prog --x y"), "{d}");
    }

    #[test]
    fn errori_di_go() {
        assert!(super::go_error("/root/go/pkg/mod/x@v3/server.go:335:11: could not determine what C.y refers to"));
        assert!(!super::go_error("go: downloading github.com/x/y.go v1.2.3"));
    }

    #[test]
    #[ignore]
    fn ram_log_grande() {
        let kb = |k: &str| {
            std::fs::read_to_string("/proc/self/status")
                .unwrap()
                .lines()
                .find_map(|l| l.strip_prefix(k).map(|v| v.trim().to_string()))
                .unwrap_or_default()
        };
        let path = std::env::var("CI_LOG").unwrap();
        println!("inizio: {} ", kb("VmRSS:"));
        let mut jl = JobLog::start("ram", "prova", String::new(), None).unwrap();
        for l in std::io::BufRead::lines(std::io::BufReader::new(std::fs::File::open(path).unwrap())) {
            jl.lines(&[l.unwrap_or_default()]);
        }
        println!("scritto: {}", kb("VmRSS:"));
        let t = Instant::now();
        let p = jl.finish(false, false).unwrap();
        println!("chiuso: {} (massimo {}) in {:?}", kb("VmRSS:"), kb("VmHWM:"), t.elapsed());
        crate::give_back_memory();
        println!("dopo: {}", kb("VmRSS:"));
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn chiudono_il_passo_solo_le_righe_non_rientrate() {
        for l in ["✔ make", "✘ make — terminato con codice 2", "│ ✔ Prova dell'AppImage creata"] {
            assert!(super::ends_step(l), "{l}");
        }
        for l in ["  ✔ Si avvia", "│   ✔ Tutte le librerie ci sono, dentro l'AppImage", "make: ✔", "│ ▶ make"] {
            assert!(!super::ends_step(l), "{l}");
        }
    }

    #[test]
    fn diagnosi_di_un_errore() {
        let log: Vec<String> = [
            "[18:05:00] ▶ Compilazione (make)",
            "pandoc -f markdown-smart -t plain README.md -o README.txt",
            "make: pandoc-zz: No such file or directory",
            "make: *** [Makefile:146: README.txt] Error 127",
            "[18:05:01] ✘ Compilazione (make) — terminato con codice 2 (1 s)",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let d = diagnosis(&log, false, false, 61);
        assert!(d.contains("Esito: NON riuscito (durata 1 min 1 s)"), "{d}");
        assert_eq!(strip_duration("✘ chiede librerie più nuove: (9 s)"), "✘ chiede librerie più nuove:");
        assert_eq!(strip_duration("✘ make — terminato con codice 2 (1 min 3 s)"), "✘ make — terminato con codice 2");
        assert_eq!(strip_duration("✘ manca (libfoo)"), "✘ manca (libfoo)");
        let t = step_times(&[
            "[10:00:00] ▶ make".to_string(),
            "[10:01:02] ✘ make — terminato con codice 2 (1 min 2 s)".to_string(),
            "[10:01:02] ✔ Pacchetto creato: /x".to_string(),
        ]);
        assert_eq!(t, "Tempi dei passi:\n   1 min 2 s  ✘ make\n");
        assert!(d.contains("Passo fallito: Compilazione (make)"), "{d}");
        assert!(d.contains("Codice d'uscita: 2"), "{d}");
        assert!(d.contains("programma «pandoc-zz»"), "{d}");
        assert!(d.contains("Error 127"), "{d}");
        let ok = diagnosis(&["✔ Pacchetto creato: /x/a.deb".to_string()], true, false, 3);
        assert!(ok.contains("Esito: riuscito") && ok.contains("Pacchetto: /x/a.deb"));
    }

    /// «Svuota» nella Cronologia durante un lavoro: il log finito deve avere tutte le righe.
    #[test]
    fn log_cancellato_durante_il_lavoro() {
        let d = std::env::temp_dir().join(format!("ci-cancellato-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let path = d.join("a.in-corso.txt");
        let mut j = JobLog {
            file: std::io::BufWriter::new(create(&path).unwrap()),
            path,
            started: Instant::now(),
            step_started: None,
            pauses: Pauses::default(),
            header: String::new(),
            project: None,
            changes: Vec::new(),
            write_error: None,
        };
        j.lines(&["▶ Compilazione".into(), "$ make".into(), "gcc -c prima.c".into()]);
        j.file.flush().unwrap();
        std::fs::remove_dir_all(&d).unwrap();
        j.lines(&["gcc -c dopo.c".into(), "✔ Compilazione".into()]);
        let text = std::fs::read_to_string(j.finish(true, false).unwrap()).unwrap();
        let _ = std::fs::remove_dir_all(&d);
        assert!(text.contains("1. ✔ [") && text.contains("prima.c") && text.contains("dopo.c") && !text.contains("⚠"), "{text}");
    }

    #[test]
    fn elenco_dei_log() {
        let d = std::env::temp_dir().join(format!("ci-joblog-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("20261217-180500-yt-dlp-compila.errore.txt"), "x").unwrap();
        std::fs::write(d.join("20261217-190000-htop-pacchetto.ok.txt"), "xy").unwrap();
        std::fs::write(d.join("20261217-170000-mx-tools-compila-e-pacchetto.ok.txt"), "z").unwrap();
        let v = list_in(&d);
        assert_eq!(v.len(), 3);
        assert_eq!(v[2].project, "mx-tools");
        assert_eq!(v[2].job, "compila-e-pacchetto");
        assert_eq!(v[0].project, "htop");
        assert_eq!(v[0].outcome, "ok");
        assert_eq!(v[1].project, "yt-dlp");
        assert_eq!(v[1].job, "compila");
        assert_eq!(v[1].when, "17/12/2026 18:05");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn cartella_non_scrivibile() {
        let d = std::env::temp_dir().join(format!("ci-nonscrivibile-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        assert!(writable(&d.join("log")));
        // Un file al posto della cartella: non si può creare.
        std::fs::write(d.join("file"), "x").unwrap();
        assert!(!writable(&d.join("file/log")));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn errori_del_passo_fallito() {
        let log: Vec<String> = [
            "▶ Preparazione del contenitore",
            "Setting up liberror-perl (0.17029-1) ...",
            "✔ Preparazione del contenitore",
            "▶ Compilazione e AppImage nel contenitore",
            "$ podman run --init x",
            "Error: lookup init binary: exec: \"catatonit\": executable file not found in $PATH",
            "✘ Compilazione e AppImage nel contenitore — terminato con codice 125",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let e = first_errors(failed_section(&log), 5);
        assert_eq!(e.len(), 1, "{e:?}");
        assert!(e[0].contains("catatonit"));
        assert!(first_errors(&["Unpacking liberror-perl".to_string()], 5).is_empty());
    }
}

#[cfg(test)]
mod tests_cause_superate {
    #[test]
    fn errori_di_configurazione_gia_risolti() {
        let lines: Vec<String> = [
            "│ ▶ Configurazione (cmake)",
            "│ CMake Error at CMakeLists.txt:91 (find_package):",
            "│   Could not find a configuration file for package \"KTorrent6\" that is compatible with requested version \"26.07.70\".",
            "│ ✘ Configurazione (cmake) — terminato con codice 1",
            "│ ✔ Installazione di libktorrent nel contenitore",
            "│ ✔ Configurazione (cmake)",
            "│ ✔ Compilazione (cmake)",
            "│ ▶ Prova dell'AppImage creata",
            "│   L'AppImage non parte: si è chiusa con il codice 1",
            "│ ✘ Il pacchetto non è stato creato.",
            "✘ Compilazione e AppImage nel contenitore Ubuntu 26.04 LTS — terminato con codice 1",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let d = super::diagnosis(&lines, false, false, 0);
        assert!(d.contains("L'AppImage non parte: si è chiusa con il codice 1"), "{d}");
        assert!(!d.contains("troppo vecchia"), "{d}");
        assert!(!d.contains("troppo vecchie"), "{d}");
    }
}

#[cfg(test)]
mod tests_log_vero {
    /// Diagnosi di un log vero: CI_LOG=<file> cargo test diagnosi_log_vero -- --ignored --nocapture
    #[test]
    #[ignore]
    fn diagnosi_log_vero() {
        let f = std::env::var("CI_LOG").unwrap();
        let text = std::fs::read_to_string(f).unwrap();
        let body = text.split("LOG COMPLETO").nth(1).unwrap_or(&text);
        let lines: Vec<String> = body.lines().map(str::to_string).collect();
        println!("{}", super::diagnosis(&lines, false, false, 0));
    }
}

#[cfg(test)]
mod summary_tests {
    #[test]
    fn causa_e_cosa_fare() {
        let log = "DIAGNOSI\nEsito: NON riuscito\nCausa riconosciuta:\n  - manca: zlib\n  - due\nMessaggi d'errore originali:\n  | x.c:1: error\n\
                   Correzioni automatiche tentate: nessuna\nCosa fare:\n  - installa zlib\n\nAltro\n  - no\n";
        let (why, what) = super::summary_of(log.lines().map(String::from), 4);
        assert_eq!(why, ["manca: zlib", "due"]);
        assert_eq!(what, ["installa zlib"]);
        // Lo stesso log salvato in inglese si legge allo stesso modo.
        let en = crate::i18n::log_text_en(log);
        let (why, what) = super::summary_of(en.lines().map(String::from), 4);
        assert_eq!((why.len(), what.len()), (2, 1), "{en}");
        let en = crate::i18n::log_text_en("Causa: non riconosciuta automaticamente. Primi messaggi d'errore:\n  | a.c:3: error: b\n");
        let (why, _) = super::summary_of(en.lines().map(String::from), 4);
        assert_eq!(why, ["a.c:3: error: b"]);
        let en = crate::i18n::log_text_en("Causa riconosciuta:\n  - I messaggi che contano:\nMessaggi d'errore originali:\n  | a.c:3: error: b\n");
        let (why, _) = super::summary_of(en.lines().map(String::from), 4);
        assert_eq!(why.last().map(String::as_str), Some("a.c:3: error: b"));
        let (why, _) = super::summary_of("Causa: non riconosciuta automaticamente. Primi messaggi d'errore:\n  | a.c:3: error: b\n".lines().map(String::from), 4);
        assert_eq!(why, ["a.c:3: error: b"]);
        let (why, _) = super::summary_of("Causa riconosciuta:\n  - I messaggi che contano:\nMessaggi d'errore originali:\n  | a.c:3: error: b\n".lines().map(String::from), 4);
        assert_eq!(why, ["I messaggi che contano:", "a.c:3: error: b"]);
    }
}
