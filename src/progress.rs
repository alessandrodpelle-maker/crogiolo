//! Avanzamento del lavoro in percentuale: quello della fase in corso e quello del totale.
//!
//! Dove gli strumenti dicono a che punto sono (ninja e waf «[45/320]», cmake/make «[ 67%]»,
//! curl, git, apt) la percentuale viene da lì. Le parti che non dicono niente (creazione
//! dell'AppImage, prove, configurazione) avanzano con il tempo, secondo quanto durano di solito.
//!
//! Il totale segue il tempo: avanza alla velocità che serve per arrivare in fondo nel tempo che
//! si stima manchi. Così non resta fermo e non salta; se una stima è sbagliata cambia passo,
//! ma non torna mai indietro.

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Phase {
    Prepare,
    Deps,
    Configure,
    Build,
    Package,
}

impl Phase {
    /// Secondi che la fase dura di solito, finché non si sa di meglio.
    fn typical(self) -> f64 {
        match self {
            Phase::Prepare => 10.0,
            Phase::Deps => 45.0,
            Phase::Configure => 12.0,
            Phase::Build => 60.0,
            Phase::Package => 5.0,
        }
    }

    /// Nome della fase per la barra.
    fn name(self) -> &'static str {
        match self {
            Phase::Prepare => "Preparazione",
            Phase::Deps => "Dipendenze",
            Phase::Configure => "Configurazione",
            Phase::Build => "Compilazione",
            Phase::Package => "Pacchetto",
        }
    }

    /// Fase dal titolo di un passo («Configurazione (cmake)», «Compilazione (meson)»…).
    pub fn from_title(t: &str) -> Option<Phase> {
        let t = t.to_lowercase();
        let has = |k: &str| t.contains(k);
        if has("nel contenitore") {
            // Passo «ombrello» sul sistema: le fasi vere arrivano dalle righe del contenitore.
            None
        } else if t.starts_with("compilazione di ") {
            // Una libreria che manca alla distro, non il programma.
            Some(Phase::Deps)
        } else if has("download") || has("scaricamento") || has("estrazione") {
            Some(Phase::Prepare)
        } else if has("configura") || has("generazione di configure") {
            Some(Phase::Configure)
        } else if has("staging")
            || has("creazione")
            || has("appdir")
            || has("appimage")
            || has("rpmbuild")
        {
            Some(Phase::Package)
        } else if t.starts_with("compilazione") {
            Some(Phase::Build)
        } else if has("dipendenz") || has("strumenti") || has("elenco") || has("contenitore") {
            Some(Phase::Deps)
        } else {
            None
        }
    }
}

/// Quanto manca di solito alla fine di un'AppImage quando appare una di queste righe: secondi
/// mediani misurati su 90 AppImage vere (dicembre 2026).
const APPIMAGE_LEFT: &[(&str, f64)] = &[
    ("▶ Installazione nella cartella di staging", 120.0),
    ("▶ Creazione dell'AppImage (glibc", 90.0),
    ("▶ Rifaccio l'AppImage", 112.0),
    ("✔ Creazione dell'AppImage", 68.0),
    ("✔ AppImageLauncher", 44.0),
    ("▶ Prova dell'AppImage creata", 45.0),
    ("✔ Tutte le librerie ci sono", 35.0),
    ("✔ Si avvia", 19.0),
    ("▶ Prova su un PC pulito", 17.0),
    ("▶ Preparazione del PC pulito", 60.0),
    ("▶ Prova dell'AppImage su un PC pulito", 16.0),
];
const APPIMAGE_TOTAL: f64 = 120.0;
/// Dipendenze quando il contenitore è da creare (base, strumenti, indice dei pacchetti).
const FIRST_TIME: f64 = 150.0;

/// Fin dove arrivano le barre prima che il lavoro (o la fase) sia finito davvero.
const TOP: f64 = 0.998;

/// Secondi che mancano, partiti da `left` e passati `spent`: oltre la stima non arrivano mai a
/// zero, anzi crescono, così la barra rallenta invece di fermarsi.
fn still(left: f64, spent: f64) -> f64 {
    if spent < left * 0.8 { left - spent } else { left * 0.2 + (spent - left * 0.8) }.max(0.5)
}

/// «⏱ Stima: 1804 file da compilare, tra 2 e 6 minuti con…»: secondi, a metà strada.
fn estimate_secs(l: &str) -> Option<f64> {
    let rest = l.strip_prefix("⏱ Stima: ")?.split_once(", ")?.1.split(" con ").next()?;
    if rest.starts_with("pochi minuti") {
        return Some(60.0);
    }
    let (mut nums, mut unit) = (Vec::new(), 60.0);
    let mut last_unit = None;
    for w in rest.split_whitespace() {
        if let Ok(n) = w.replace(',', ".").parse::<f64>() {
            nums.push((n, None));
        } else if w.starts_with("minut") || w.starts_with("or") {
            unit = if w.starts_with("or") { 3600.0 } else { 60.0 };
            last_unit = Some(unit);
            if let Some(n) = nums.last_mut() {
                n.1 = last_unit;
            }
        }
    }
    last_unit?;
    let v: Vec<f64> = nums.iter().map(|(n, u)| n * u.unwrap_or(unit)).collect();
    (v.len() == 2 && v[0] > 0.0).then(|| (v[0] * v[1]).sqrt())
}

/// Contatore nella riga: «[45/320]» (0,14 di 320) oppure «[ 67%]» (0,67 di 100).
pub fn counter(line: &str) -> Option<(f64, f64)> {
    let l = line.trim_start();
    let inner = l.strip_prefix('[')?.split(']').next()?.trim();
    if let Some(p) = inner.strip_suffix('%') {
        let v: f64 = p.trim().parse().ok()?;
        return (0.0..=100.0).contains(&v).then_some((v / 100.0, 100.0));
    }
    let (a, b) = inner.split_once('/')?;
    let (a, b): (f64, f64) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
    (b > 0.0 && (0.0..=b).contains(&a)).then_some((a / b, b))
}

/// Tutto in secondi di lavoro, contati da `tick`: le pause e il PC sospeso non contano.
#[derive(Default)]
pub struct Tracker {
    /// Fasi previste per questo lavoro, in ordine; una non prevista si aggiunge quando arriva.
    phases: Vec<Phase>,
    phase: Option<Phase>,
    /// Totale e fase in corso (0..1).
    value: f64,
    phase_value: f64,
    now: f64,
    /// Quando è iniziata la fase, e quanto mancava alla sua fine nel momento `left_at`.
    phase_start: f64,
    left: f64,
    left_at: f64,
    /// File sorgente del progetto: per make senza contatori si contano i file compilati.
    sources: usize,
    /// Librerie Rust in Cargo.lock: cargo non dice a quante è arrivato, ma le nomina.
    crates: usize,
    compiled: usize,
    /// Compilazione: quanto è fatto secondo gli strumenti (0..1), e il totale del contatore.
    build_frac: f64,
    counter_total: f64,
    has_counter: bool,
    /// Durata prevista della compilazione, dalla riga «⏱ Stima».
    build_guess: Option<f64>,
    /// Passo che dice a che punto è (curl, git, wget, apt, podman build, contatori di librerie).
    sub: Option<Sub>,
    /// Il lavoro crea un pacchetto? Con il suo nome per la barra («AppImage», «pacchetto .deb»).
    package: Option<&'static str>,
    /// Secondi previsti per creare il pacchetto (vedi `package_secs`).
    pack_secs: f64,
    /// Fasi già lasciate, con i secondi che sono durate.
    spent: Vec<(Phase, f64)>,
}

/// A che punto è una fase, per l'elenco nella finestra.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PhaseState {
    /// Finita, con i secondi che è durata (0 = saltata).
    Done(f64),
    Now,
    Waiting,
}

/// Avanzamento di un singolo passo che scarica o installa.
#[derive(Clone, Debug, Default)]
struct Sub {
    start: f64,
    frac: f64,
    /// apt: pacchetti da installare, e quanti ne sono stati scaricati, aperti e configurati.
    apt_total: usize,
    apt_get: usize,
    apt_unpack: usize,
    apt_setup: usize,
}

impl Sub {
    fn new(start: f64) -> Sub {
        Sub { start, ..Sub::default() }
    }

    /// Secondi che mancano al passo, dal ritmo tenuto finora.
    fn left(&self, now: f64) -> Option<f64> {
        let el = now - self.start;
        (el >= 3.0 && (0.02..1.0).contains(&self.frac)).then(|| el * (1.0 - self.frac) / self.frac)
    }

    fn apt_frac(&self) -> f64 {
        if self.apt_total == 0 {
            return 0.0;
        }
        // Con i pacchetti già in cache non ci sono righe «Get:».
        let (done, parts) = if self.apt_get > 0 {
            (self.apt_get + self.apt_unpack + self.apt_setup, 3)
        } else {
            (self.apt_unpack + self.apt_setup, 2)
        };
        (done as f64 / (parts * self.apt_total) as f64).min(1.0)
    }
}

/// Percentuale di un download: barra di curl («####  45.2%»), git («Receiving objects:  45%
/// (…)»), wget («50K .......... 12% 1,2M 3s») e il contatore di curl senza barra.
pub fn download_percent(line: &str) -> Option<f64> {
    let l = line.trim();
    let pct = |tok: &str| -> Option<f64> {
        let v: f64 = tok
            .strip_suffix('%')?
            .trim()
            .replace(',', ".")
            .parse()
            .ok()?;
        (0.0..=100.0).contains(&v).then_some(v / 100.0)
    };
    if l.starts_with('#') {
        return l.split_whitespace().last().and_then(pct);
    }
    for key in [
        "Receiving objects:",
        "Resolving deltas:",
        "Unpacking objects:",
    ] {
        if let Some(rest) = l.strip_prefix("remote: ").unwrap_or(l).strip_prefix(key) {
            return rest.split_whitespace().next().and_then(pct);
        }
    }
    // wget a punti: «  50K .......... .......... 12% 1,2M 3s»
    let words: Vec<&str> = l.split_whitespace().collect();
    if words.len() >= 3
        && words[0].ends_with('K')
        && words[1].starts_with('.')
        && let Some(p) = words.iter().find_map(|w| pct(w))
    {
        return Some(p);
    }
    // curl senza barra: «  45 32.1M   45 14.5M    0     0  5123k      0  0:00:06 …»
    if words.len() == 12
        && words[0].parse::<u8>().is_ok_and(|v| v <= 100)
        && words[2].parse::<u8>().is_ok()
        && words[9].contains(':')
    {
        return words[0].parse::<f64>().ok().map(|v| v / 100.0);
    }
    None
}

/// apt: «0 upgraded, 109 newly installed, 0 to remove and 0 not upgraded.» → 109.
fn apt_total(l: &str) -> Option<usize> {
    if !l.contains(" newly installed") {
        return None;
    }
    let mut n = 0;
    for part in l.split(',') {
        let p = part.trim();
        if p.ends_with("upgraded") && !p.contains("not upgraded") || p.ends_with("newly installed")
        {
            n += p.split_whitespace().next()?.parse::<usize>().ok()?;
        }
    }
    Some(n)
}

/// La riga è la compilazione di un file? (regole silenziose di automake «  CC  foo.o»,
/// oppure la riga completa del compilatore con «-c».)
fn is_compile_line(l: &str) -> bool {
    let t = l.trim_start();
    if t.starts_with("CC ") || t.starts_with("CXX ") {
        return true;
    }
    let words: Vec<&str> = t.split_whitespace().collect();
    let compiler = words.first().is_some_and(|w| {
        let w = w.rsplit('/').next().unwrap_or(w);
        ["cc", "gcc", "g++", "c++", "clang", "clang++"].contains(&w)
            || w.ends_with("-gcc")
            || w.ends_with("-g++")
    });
    compiler && words.contains(&"-c")
}

/// File sorgente C/C++ in una cartella (per stimare la compilazione con make).
pub fn count_sources(dir: &std::path::Path) -> usize {
    fn walk(d: &std::path::Path, depth: usize, n: &mut usize) {
        if depth > 8 || *n > 100_000 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(d) else { return };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                if !name.starts_with('.') && !name.starts_with("_build-ci") && name != "_pkg-ci" {
                    walk(&e.path(), depth + 1, n);
                }
            } else if [".c", ".cc", ".cpp", ".cxx"]
                .iter()
                .any(|x| name.ends_with(x))
            {
                *n += 1;
            }
        }
    }
    let mut n = 0;
    walk(dir, 0, &mut n);
    n
}

/// Librerie in Cargo.lock (0 se non è un progetto Rust).
pub fn count_crates(dir: &std::path::Path) -> usize {
    std::fs::read_to_string(dir.join("Cargo.lock"))
        .map(|t| t.lines().filter(|l| l.trim() == "[[package]]").count())
        .unwrap_or(0)
}

impl Tracker {
    /// Nuovo lavoro: le fasi previste e, se finisce con un pacchetto, quale.
    pub fn start(&mut self, phases: &[Phase], package: Option<&'static str>, pack_secs: f64) {
        let (sources, crates) = (self.sources, self.crates);
        *self = Tracker {
            phases: phases.to_vec(),
            sources,
            crates,
            package,
            pack_secs: pack_secs.max(1.0),
            ..Tracker::default()
        };
        if let Some(p) = phases.first() {
            self.enter(*p);
        }
    }

    /// «Fase 3 di 4: Compilazione» con la percentuale di quella fase. None se il lavoro ha una
    /// fase sola: basta il totale.
    pub fn phase_text(&self) -> Option<String> {
        let p = self.phase?;
        if self.phases.len() < 2 {
            return None;
        }
        let i = self.phases.iter().position(|x| *x == p)? + 1;
        let name = match (p, self.package) {
            (Phase::Package, Some(n)) => crate::i18n::tr(n),
            _ => crate::i18n::tr(p.name()),
        };
        Some(crate::i18n::tr_line(&format!("Fase {i} di {}: {name}", self.phases.len())))
    }

    /// File C/C++ e librerie Rust del progetto.
    pub fn set_sources(&mut self, files: usize, crates: usize) {
        self.sources = files;
        self.crates = crates;
    }

    /// Totale del lavoro (0..1).
    pub fn value(&self) -> f64 {
        self.value
    }

    /// Fase in corso (0..1).
    pub fn phase_value(&self) -> f64 {
        self.phase_value
    }

    /// Le fasi del lavoro in ordine, con il nome da mostrare. Vuoto se la fase è una sola.
    pub fn phase_list(&self) -> Vec<(&'static str, PhaseState)> {
        if self.phases.len() < 2 {
            return vec![];
        }
        let now = self.phase.and_then(|p| self.phases.iter().position(|x| *x == p));
        self.phases
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let name = match (p, self.package) {
                    (Phase::Package, Some(n)) => crate::i18n::tr(n),
                    _ => crate::i18n::tr(p.name()),
                };
                let state = match now {
                    Some(n) if i < n => PhaseState::Done(self.spent.iter().filter(|(x, _)| x == p).map(|(_, s)| s).sum()),
                    Some(n) if i == n => PhaseState::Now,
                    _ => PhaseState::Waiting,
                };
                (name, state)
            })
            .collect()
    }

    fn enter(&mut self, p: Phase) {
        if let Some(old) = self.phase {
            self.spent.push((old, self.now - self.phase_start));
        }
        if let Err(i) = self.phases.binary_search(&p) {
            self.phases.insert(i, p);
        }
        self.phase = Some(p);
        self.phase_value = 0.0;
        self.phase_start = self.now;
        self.left = self.expected(p);
        self.left_at = self.now;
        self.has_counter = false;
        self.counter_total = 0.0;
        self.compiled = 0;
        self.build_frac = 0.0;
    }

    fn appimage(&self) -> bool {
        self.package == Some("AppImage")
    }

    /// Secondi previsti per una fase intera.
    fn expected(&self, p: Phase) -> f64 {
        match p {
            Phase::Package => self.pack_secs,
            Phase::Build => self.build_guess.unwrap_or_else(|| p.typical()),
            _ => p.typical(),
        }
    }

    /// Secondi che mancano alla fase in corso.
    fn phase_left(&self) -> f64 {
        let by_time = still(self.left, self.now - self.left_at);
        if self.phase == Some(Phase::Build) && self.build_frac > 0.0 {
            // All'inizio conta di più la stima, poi il ritmo vero.
            let f = self.build_frac;
            let rate = (self.now - self.phase_start) * (1.0 - f) / f;
            let w = (f / 0.1).min(1.0);
            return (by_time * (1.0 - w) + rate * w).max(0.5);
        }
        match self.sub.as_ref().and_then(|s| s.left(self.now)) {
            Some(step) => step + by_time * 0.7,
            None => by_time,
        }
    }

    /// È passato altro tempo di lavoro: fase e totale avanzano. Ritorna true se si vede.
    pub fn tick(&mut self, dt: f64) -> bool {
        let Some(p) = self.phase else { return false };
        // PC sospeso o interfaccia ferma: quel tempo non è lavoro.
        let dt = dt.clamp(0.0, 2.0);
        self.now += dt;
        let before = (self.value, self.phase_value);
        let left = self.phase_left();
        let after: f64 = self.phases.iter().filter(|x| **x > p).map(|x| self.expected(*x)).sum();
        // «min»: anche con una stima troppo corta un solo giro non fa un salto.
        let go = |v: f64, left: f64| v + (1.0 - v) * (dt / left).min(0.05);
        self.value = go(self.value, left + after).min(TOP);
        let mut top = TOP;
        if self.has_counter {
            // Tra un file e l'altro si avanza al massimo fino al file dopo.
            top = (self.build_frac + 1.0 / self.counter_total.max(1.0)).min(top);
        }
        self.phase_value = go(self.phase_value, left).min(top).max(self.phase_value);
        (self.value, self.phase_value) != before
    }

    fn built(&mut self, f: f64) {
        self.build_frac = self.build_frac.max(f);
        self.phase_value = self.phase_value.max(self.build_frac.min(TOP));
    }

    /// Aggiorna con una riga del log; ritorna true se il valore è cambiato.
    pub fn line(&mut self, raw: &str) -> bool {
        let before = (self.phase, self.phase_value);
        // Le righe dal contenitore iniziano con «│ ».
        let l = raw.trim_start_matches('│').trim_start();
        // Inizio o fine di un passo: l'avanzamento del passo ricomincia.
        if l.starts_with("▶ ") || l.starts_with('✔') || l.starts_with('✘') {
            self.sub = None;
        } else {
            self.sub_line(l, true);
        }
        if let Some(s) = estimate_secs(l) {
            self.build_guess = Some(s);
        }
        if l.starts_with(crate::container::SWITCH_LINE) {
            // Si riparte da capo in un altro contenitore.
            self.enter(Phase::Deps);
        } else if let Some(title) = l.strip_prefix("▶ ") {
            if let Some(p) = Phase::from_title(title) {
                let p = match (p, self.phase) {
                    // Mentre si crea il pacchetto si installa e si scarica ancora qualcosa.
                    (Phase::Deps | Phase::Prepare, Some(Phase::Package)) => Phase::Package,
                    // La preparazione del sorgente è un lavoro a parte: qui si scarica altro.
                    (Phase::Prepare, Some(q)) if !self.phases.contains(&Phase::Prepare) => q,
                    _ => p,
                };
                // Una compilazione rifatta riconta da capo i file che restano.
                if self.phase != Some(p) || p == Phase::Build {
                    self.enter(p);
                }
            }
        } else if self.phase == Some(Phase::Build) {
            if let Some((f, total)) = counter(l) {
                if !self.has_counter || total > self.counter_total * 1.5 {
                    // Prima del lavoro vero ninja può contarne uno piccolo («[1/1] …»).
                    self.build_frac = f;
                    self.phase_value = f.min(TOP);
                    self.counter_total = total;
                    self.has_counter = true;
                } else if total >= self.counter_total * 0.5 {
                    self.counter_total = total;
                    self.built(f);
                }
            } else if !self.has_counter && self.sources > 0 && is_compile_line(l) {
                // make senza contatori: file compilati su file sorgente del progetto.
                self.compiled += 1;
                self.built((self.compiled as f64 / self.sources as f64).min(0.97));
            } else if !self.has_counter && self.crates > 0 && l.starts_with("Compiling ") {
                // In Cargo.lock ci sono anche librerie per altri sistemi, che qui non servono.
                self.compiled += 1;
                self.built((self.compiled as f64 / (self.crates as f64 * 0.75).max(1.0)).min(0.95));
            }
        }
        if self.phase == Some(Phase::Deps) && l.starts_with("▶ Preparazione del contenitore") {
            // Il contenitore si crea una volta sola: poi le dipendenze sono molto più brevi.
            self.left = FIRST_TIME;
            self.left_at = self.now;
        }
        if self.phase == Some(Phase::Package)
            && self.appimage()
            && let Some((_, s)) = APPIMAGE_LEFT.iter().find(|(k, _)| l.starts_with(k))
        {
            // Un programma piccolo arriva qui molto prima del solito: anche il resto sarà breve.
            let usual = APPIMAGE_TOTAL - s;
            if usual >= 30.0 {
                let pace = (self.now - self.phase_start) / usual;
                // Radice: le prove finali si accorciano meno della creazione.
                self.pack_secs = self.pack_secs.min(APPIMAGE_TOTAL * pace.max(0.02).sqrt());
            }
            self.left = s * self.pack_secs / APPIMAGE_TOTAL;
            self.left_at = self.now;
            if l.starts_with("▶ Rifaccio") {
                // Si rifà una parte: la fase torna dove è davvero, il totale resta dov'era.
                let spent = self.now - self.phase_start;
                self.phase_value = self.phase_value.min(spent / (spent + self.left));
            }
        }
        (self.phase, self.phase_value) != before
    }

    /// Lavoro riuscito. Ritorna quanto ci mette questo PC a creare un'AppImage, se si è misurato.
    pub fn finish(&mut self) -> Option<f64> {
        let took = self.now - self.phase_start;
        let secs = (self.phase == Some(Phase::Package) && self.appimage() && took > 20.0)
            .then(|| ((self.pack_secs + took) / 2.0).clamp(APPIMAGE_TOTAL * 0.3, APPIMAGE_TOTAL * 5.0));
        self.value = 1.0;
        self.phase_value = 1.0;
        self.sub = None;
        secs
    }

    /// Pezzo di riga riscritto sul posto (barra di curl o di git, che usano «\r»).
    pub fn partial(&mut self, raw: &str) -> bool {
        let l = raw.trim_start_matches('│').trim_start();
        self.sub_line(l, false)
    }

    /// Aggiorna l'avanzamento del passo in corso; ritorna true se è cambiato.
    fn sub_line(&mut self, l: &str, whole_line: bool) -> bool {
        let before = self.sub.as_ref().map(|s| s.frac);
        let now = self.now;
        // Fuori dalla compilazione del programma un contatore è di un passo (una libreria, dnf).
        let counted = (whole_line && self.phase != Some(Phase::Build)).then(|| counter(l)).flatten();
        if let Some(p) = download_percent(l).or(counted.map(|c| c.0)) {
            let s = self.sub.get_or_insert_with(|| Sub::new(now));
            s.frac = s.frac.max(p);
        } else if whole_line {
            if let Some(n) = apt_total(l) {
                self.sub = Some(Sub { apt_total: n, ..Sub::new(now) });
            } else if let Some(s) = self.sub.as_mut()
                && s.apt_total > 0
            {
                if l.starts_with("Get:") {
                    s.apt_get += 1;
                } else if l.starts_with("Unpacking ") {
                    s.apt_unpack += 1;
                } else if l.starts_with("Setting up ") {
                    s.apt_setup += 1;
                }
                s.frac = s.frac.max(s.apt_frac());
            }
        }
        self.sub.as_ref().map(|s| s.frac) != before
    }

    /// Tempo che manca, da mostrare con la fase: solo dove c'è un ritmo misurato (compilazione
    /// dopo 15 secondi e il 3%, download e installazioni), altrimenti sarebbe a caso.
    pub fn remaining(&self) -> Option<std::time::Duration> {
        let secs = if self.phase == Some(Phase::Build) {
            let ok = self.now - self.phase_start >= 15.0 && (0.03..1.0).contains(&self.build_frac);
            ok.then(|| self.phase_left())
        } else {
            self.sub.as_ref().and_then(|s| s.left(self.now)).filter(|s| *s >= 20.0)
        }?;
        std::time::Duration::try_from_secs_f64(secs).ok()
    }
}

/// Dove si ricorda quanto ci mette questo PC a creare un'AppImage.
fn appimage_secs_file() -> std::path::PathBuf {
    crate::source::cache_dir().join("secondi-appimage")
}

/// Secondi previsti per creare il pacchetto. Nel contenitore c'è anche la prova d'installazione.
pub fn package_secs(appimage: bool, container: bool) -> f64 {
    match (appimage, container) {
        (true, _) => std::fs::read_to_string(appimage_secs_file()).ok().and_then(|t| t.trim().parse().ok()).unwrap_or(APPIMAGE_TOTAL),
        (false, true) => 22.0,
        (false, false) => Phase::Package.typical(),
    }
}

pub fn remember_appimage_secs(v: f64) {
    let _ = std::fs::write(appimage_secs_file(), format!("{v:.0}\n"));
}

/// Percentuale da scrivere: per difetto, così «100%» vuol dire finito.
pub fn percent(v: f64) -> u32 {
    (v * 100.0 + 1e-6).floor() as u32
}

/// «circa 12 min», «circa 1 h 20 min», «meno di 1 min».
pub fn human_eta(d: std::time::Duration) -> String {
    let m = (d.as_secs() + 30) / 60;
    match m {
        0 => crate::i18n::tr("meno di 1 min").to_string(),
        1..=59 => format!("{} {m} min", crate::i18n::tr("circa")),
        _ => format!("{} {} h {} min", crate::i18n::tr("circa"), m / 60, m % 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: &[Phase] = &[Phase::Deps, Phase::Configure, Phase::Build, Phase::Package];

    fn appimage() -> Tracker {
        let mut t = Tracker::default();
        t.start(ALL, Some("AppImage"), APPIMAGE_TOTAL);
        t
    }

    fn wait(t: &mut Tracker, secs: f64) {
        for _ in 0..(secs * 10.0) as usize {
            t.tick(0.1);
        }
    }

    #[test]
    fn avanzamento_dei_download() {
        for (l, v) in [
            ("######################                45.2%", Some(0.452)),
            ("Receiving objects:  45% (450/1000), 1.2 MiB", Some(0.45)),
            ("remote: Receiving objects: 100% (3/3)", Some(1.0)),
            ("    50K .......... .......... .......... 12% 1,2M 3s", Some(0.12)),
            (" 45 32.1M   45 14.5M    0     0  5123k      0  0:00:06  0:00:02  0:00:04 5123k", Some(0.45)),
            // Le righe di compilazione non sono download.
            ("[ 45%] Building CXX object a.o", None),
            ("gcc -O2 -c x.c", None),
        ] {
            assert_eq!(download_percent(l), v, "{l}");
        }
        assert_eq!(apt_total("2 upgraded, 3 newly installed, 0 to remove and 7 not upgraded."), Some(5));

        let frac = |t: &Tracker| t.sub.as_ref().map(|s| s.frac);
        let mut t = appimage();
        t.line("▶ Installazione delle dipendenze del progetto");
        assert_eq!(frac(&t), None);
        t.line("0 upgraded, 4 newly installed, 0 to remove and 0 not upgraded.");
        for p in ["a", "b", "c", "d"] {
            t.line(&format!("Get:1 http://x {p}"));
        }
        for p in ["a", "b"] {
            t.line(&format!("Unpacking {p} (1.0) ..."));
        }
        assert_eq!(frac(&t), Some(0.5));
        t.line("✔ Installazione delle dipendenze del progetto");
        assert_eq!(frac(&t), None);
        // Barra di curl riscritta con «\r», anche dal contenitore («│»).
        t.line("▶ Download di linuxdeploy (solo la prima volta)");
        assert!(t.partial("│ ####                10.0%"));
        assert!(t.partial("│ ##########          50.0%"));
        assert_eq!(frac(&t), Some(0.5));
    }

    #[test]
    fn contatori() {
        assert_eq!(counter("[45/90] Compiling C object foo.o"), Some((0.5, 90.0)));
        assert_eq!(counter("[ 67%] Building CXX object x"), Some((0.67, 100.0)));
        assert_eq!(counter("[ 12/300] Compiling libs/ardour/session.cc"), Some((0.04, 300.0)));
        assert_eq!(counter("[info] ciao"), None);
        assert_eq!(counter("gcc -c x.c"), None);
    }

    /// La barra della fase è quella del contatore; il totale avanza e non torna indietro.
    #[test]
    fn fase_fedele_al_contatore() {
        let mut t = appimage();
        t.line("│ ▶ Compilazione (cmake)");
        t.line("│ [1/1] Re-running CMake");
        t.line("│ [10/200] Building");
        assert!((t.phase_value() - 0.05).abs() < 1e-9);
        wait(&mut t, 30.0);
        // Senza notizie nuove non supera il file dopo.
        assert!(t.phase_value() <= 0.0551, "{}", t.phase_value());
        t.line("│ [100/200] Building");
        assert_eq!(percent(t.phase_value()), 50);
        t.line("│ [90/200] Building");
        assert_eq!(percent(t.phase_value()), 50);
        let total = t.value();
        assert!(total > 0.0);
        // Fallisce e si rifà: la fase riparte, il totale no.
        t.line("│ ✘ Compilazione (cmake) — terminato con codice 1");
        t.line("│ ▶ Compilazione (cmake)");
        assert_eq!(t.phase_value(), 0.0);
        assert_eq!(t.value(), total);
        t.finish();
        assert_eq!((t.value(), t.phase_value()), (1.0, 1.0));
    }

    /// Un passo che non scrive niente non ferma la barra, nemmeno se dura più del previsto.
    #[test]
    fn mai_ferma_nei_passi_muti() {
        let mut t = appimage();
        t.line("│ ▶ Installazione nella cartella di staging (meson)");
        let mut prev = t.value();
        for i in 0..60 {
            wait(&mut t, 5.0);
            assert!(t.value() > prev && percent(t.value()) < 100, "{i}: {}", t.value());
            prev = t.value();
        }
    }

    #[test]
    fn fasi_e_titoli() {
        let mut t = appimage();
        assert_eq!(t.phase_text().as_deref(), Some("Fase 1 di 4: Dipendenze"));
        // Una libreria compilata dalle sorgenti non è la compilazione del programma.
        t.line("│ ▶ Compilazione di kpmcore 26.08.3 (regole della distro)");
        t.line("│ [ 50%] Building CXX object x");
        assert_eq!(t.phase_text().as_deref(), Some("Fase 1 di 4: Dipendenze"));
        t.line("│ ▶ Compilazione (cmake)");
        assert_eq!(t.phase_text().as_deref(), Some("Fase 3 di 4: Compilazione"));
        t.line("│ ▶ Creazione dell'AppImage (linuxdeploy)");
        t.line("│ ▶ Installazione degli strumenti di GLib");
        t.line("│ ▶ Download di xapp-symbolic-icons 1.0");
        assert_eq!(t.phase_text().as_deref(), Some("Fase 4 di 4: AppImage"));
        // Altro contenitore: si ricomincia dalle dipendenze.
        t.line(&format!("│ {} Ubuntu 26.04 LTS", crate::container::SWITCH_LINE));
        assert_eq!(t.phase_text().as_deref(), Some("Fase 1 di 4: Dipendenze"));
        // Lavoro con una fase sola: basta il totale.
        t.start(&[Phase::Prepare], None, 1.0);
        t.line("▶ Estrazione dell'archivio");
        assert_eq!(t.phase_text(), None);
        // Fase non prevista: si aggiunge al suo posto.
        t.start(&[Phase::Package], Some("AppImage"), APPIMAGE_TOTAL);
        t.line("▶ Compilazione (meson)");
        assert_eq!(t.phase_text().as_deref(), Some("Fase 1 di 2: Compilazione"));
    }

    #[test]
    fn programma_piccolo() {
        let mut t = appimage();
        t.line("│ ▶ Installazione nella cartella di staging (make)");
        wait(&mut t, 5.0);
        t.line("│ ✔ Creazione dell'AppImage (linuxdeploy)");
        assert!(t.phase_left() < 25.0, "{}", t.phase_left());
    }

    #[test]
    fn stima_dal_log() {
        for (time, secs) in [("pochi minuti", 60.0), ("tra 2 e 8 minuti", 240.0), ("tra 36 minuti e 1,6 ore", (2160.0f64 * 5760.0).sqrt())] {
            let l = format!("⏱ Stima: 1804 file da compilare, {time} con 4 lavori insieme (meno se già compilati in passato), più");
            let v = estimate_secs(&l).unwrap();
            assert!((v - secs).abs() < 0.01, "{time}: {v}");
        }
        // Il testo vero di `estimate::guess`.
        let (time, _) = crate::estimate::guess(crate::estimate::Work { files: 4000, cpu: 9000.0 }, 4);
        assert!(estimate_secs(&format!("⏱ Stima: 4000 file da compilare, {time} con 4 lavori")).is_some(), "{time}");
        assert_eq!(estimate_secs("altro"), None);
    }

    #[test]
    fn tempo_che_manca() {
        use std::time::Duration;
        let mut t = appimage();
        t.line("▶ Compilazione (meson)");
        t.line("[1/100] x");
        wait(&mut t, 60.0);
        assert_eq!(t.remaining(), None);
        t.line("[25/100] x");
        assert!((t.remaining().unwrap().as_secs_f64() - 180.0).abs() < 1.0);
        // PC sospeso per ore: non conta.
        t.tick(10_000.0);
        assert!(t.remaining().unwrap().as_secs() < 200);
        assert_eq!(human_eta(Duration::from_secs(20)), "meno di 1 min");
        assert_eq!(human_eta(Duration::from_secs(12 * 60)), "circa 12 min");
        assert_eq!(human_eta(Duration::from_secs(80 * 60)), "circa 1 h 20 min");
    }

    #[test]
    fn senza_contatori() {
        let mut t = appimage();
        t.set_sources(4, 0);
        t.line("▶ Compilazione (make)");
        t.line("  CC       htop.o");
        t.line("gcc -DHAVE_CONFIG_H -I. -O2 -c -o Action.o Action.c");
        t.line("make[1]: Entering directory");
        assert!((t.phase_value() - 0.5).abs() < 1e-9);
        assert!(!is_compile_line("gcc -o htop htop.o"));
        let mut t = appimage();
        t.set_sources(0, 8);
        t.line("▶ Compilazione (cargo)");
        for c in ["libc", "gtk", "app"] {
            t.line(&format!("   Compiling {c} v1.0"));
        }
        assert!((t.phase_value() - 0.5).abs() < 1e-9);
    }

    /// Prova manuale su log con i secondi in testa a ogni riga (banco di prova):
    /// CI_LOGS="a.log b.log" cargo test -- --ignored --nocapture rigioca_i_log
    #[test]
    #[ignore]
    fn rigioca_i_log() {
        let (mut stalls, mut errors) = (Vec::new(), Vec::new());
        for f in std::env::var("CI_LOGS").unwrap().split_whitespace() {
            let bytes = std::fs::read(f).unwrap();
            let lines: Vec<(f64, String)> = String::from_utf8_lossy(&bytes)
                .lines()
                .filter_map(|l| {
                    let (t, x) = l.trim_start().split_once(' ')?;
                    Some((t.parse().ok()?, x.to_string()))
                })
                .collect();
            let end = lines.last().map_or(0.0, |l| l.0);
            if end < 20.0 {
                continue;
            }
            let mut t = appimage();
            if lines.iter().any(|l| l.1.contains("Creazione del pacchetto .")) {
                t.start(ALL, Some("Pacchetto .deb"), 22.0);
            }
            let (mut i, mut now) = (0, 0.0);
            // Barra di 300 punti: «ferma» finché non si sposta di uno.
            let (mut shown, mut since, mut stall, mut err, mut n) = (0, 0.0, 0.0f64, 0.0, 0);
            while now < end {
                while i < lines.len() && lines[i].0 <= now {
                    t.line(&lines[i].1);
                    i += 1;
                }
                now += 0.2;
                t.tick(0.2);
                let px = ((t.value() * 300.0) as i32, (t.phase_value() * 300.0) as i32, t.phase);
                let px = px.0 * 1000 + px.1 + px.2.map_or(0, |p| p as i32 * 1_000_000);
                if px != shown {
                    stall = stall.max(now - since);
                    (shown, since) = (px, now);
                }
                err += (t.value() - now / end).abs();
                n += 1;
            }
            println!("{f}: durata {end:.0} s, più lunga sosta {:.0} s, scarto medio dal tempo vero {:.0} punti, alla fine {:.0}%", stall.max(now - since), err / n as f64 * 100.0, t.value() * 100.0);
            stalls.push(stall.max(now - since));
            errors.push(err / n as f64 * 100.0);
        }
        for v in [&mut stalls, &mut errors] {
            v.sort_by(f64::total_cmp);
            println!("mediana {:.1}, 90° percentile {:.1}, massimo {:.1}", v[v.len() / 2], v[v.len() * 9 / 10], v[v.len() - 1]);
        }
    }
}
