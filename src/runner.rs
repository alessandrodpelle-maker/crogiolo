//! Esecuzione dei comandi in un thread separato, con log in tempo reale.

use std::io::{BufReader, Read};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::Duration;

/// Priorità bassa per i comandi: nel contenitore arriva con COMPILA_INSTALLA_PRIORITA_BASSA,
/// sul sistema dalle impostazioni. Serve che nice e ionice ci siano (coreutils, util-linux).
pub fn low_priority() -> bool {
    let on = match std::env::var("COMPILA_INSTALLA_PRIORITA_BASSA") {
        Ok(v) => v == "1",
        Err(_) => crate::cleanup::low_priority(),
    };
    on && crate::detect::which("nice").is_some() && crate::detect::which("ionice").is_some()
}

/// CPU del PC su cui l'app può far girare il lavoro (quelle permesse all'app stessa).
fn allowed_cpus() -> Vec<usize> {
    let text = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let list = text
        .lines()
        .find_map(|l| l.strip_prefix("Cpus_allowed_list:"))
        .unwrap_or("")
        .trim()
        .to_string();
    let mut out = Vec::new();
    for part in list.split(',').filter(|p| !p.is_empty()) {
        match part.split_once('-') {
            Some((a, b)) => {
                if let (Ok(a), Ok(b)) = (a.parse::<usize>(), b.parse::<usize>()) {
                    out.extend(a..=b);
                }
            }
            None => out.extend(part.parse::<usize>()),
        }
    }
    if out.is_empty() {
        out = (0..std::thread::available_parallelism().map_or(1, |n| n.get())).collect();
    }
    out
}

/// Insieme di CPU per il lavoro secondo «Core per compilare». None se si usano tutte.
/// «Uso massimo della CPU» non toglie core: vale su ognuno di questi (vedi `cpulimit`).
pub fn cpu_set() -> Option<libc::cpu_set_t> {
    let cpus = allowed_cpus();
    let n = crate::detect::cores_limit(cpus.len());
    if n >= cpus.len() {
        return None;
    }
    // SAFETY: cpu_set_t è una maschera di bit: tutto a zero è un insieme vuoto valido.
    let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
    for c in cpus.iter().take(n) {
        unsafe { libc::CPU_SET(*c, &mut set) };
    }
    Some(set)
}

/// Applica subito i limiti di CPU ai processi del lavoro in corso: quelli lanciati dall'app
/// e quelli del contenitore (podman li fa partire da conmon, fuori dall'albero dell'app).
/// Ritorna quanti processi ha aggiornato.
pub fn limit_cpus_now() -> usize {
    let set = cpu_set().unwrap_or_else(|| {
        // Nessun limite: tutte le CPU permesse all'app.
        let mut s: libc::cpu_set_t = unsafe { std::mem::zeroed() };
        for c in allowed_cpus() {
            unsafe { libc::CPU_SET(c, &mut s) };
        }
        s
    });
    // Radici: l'app stessa (solo i figli) e i processi dei contenitori del lavoro.
    let mut roots: Vec<u32> = vec![std::process::id()];
    if let Some(ids) = capture(
        "podman",
        &["ps", "-q", "--filter", "label=io.github.compila_installa=1"],
    ) {
        for id in ids.split_whitespace() {
            if let Some(p) = capture("podman", &["inspect", "-f", "{{.State.ConmonPid}} {{.State.Pid}}", id]) {
                roots.extend(p.split_whitespace().filter_map(|x| x.parse::<u32>().ok()).filter(|x| *x > 0));
            }
        }
    }
    let mut parent: Vec<(u32, u32)> = Vec::new();
    if let Ok(rd) = std::fs::read_dir("/proc") {
        for e in rd.flatten() {
            let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else { continue };
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
            // «pid (nome) S ppid …»: il nome può contenere spazi, si parte dall'ultima «)».
            if let Some(ppid) = stat
                .rsplit_once(')')
                .and_then(|(_, r)| r.split_whitespace().nth(1))
                .and_then(|x| x.parse::<u32>().ok())
            {
                parent.push((pid, ppid));
            }
        }
    }
    let me = std::process::id();
    let mut todo = roots.clone();
    let mut seen: std::collections::HashSet<u32> = std::collections::HashSet::new();
    while let Some(p) = todo.pop() {
        if !seen.insert(p) {
            continue;
        }
        todo.extend(parent.iter().filter(|(_, pp)| *pp == p).map(|(c, _)| *c));
    }
    let mut n = 0;
    for pid in seen.into_iter().filter(|p| *p != me) {
        // Tutti i thread del processo.
        let tasks: Vec<i32> = std::fs::read_dir(format!("/proc/{pid}/task"))
            .map(|rd| rd.flatten().filter_map(|e| e.file_name().to_string_lossy().parse().ok()).collect())
            .unwrap_or_default();
        let mut ok = false;
        for t in tasks {
            // SAFETY: chiamata di sistema con un insieme valido; fallisce senza danni sui processi
            // di altri utenti (per esempio quelli degli id secondari nel contenitore).
            ok |= unsafe { libc::sched_setaffinity(t, std::mem::size_of::<libc::cpu_set_t>(), &set) } == 0;
        }
        n += usize::from(ok);
    }
    n
}

/// Siamo già root (per esempio nel contenitore rootless)? Allora niente pkexec.
fn running_as_root() -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata("/proc/self").is_ok_and(|m| m.uid() == 0)
}

const ROOT_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

#[derive(Clone, Debug)]
pub struct Step {
    pub title: String,
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub root: bool,
    pub env: Vec<(String, String)>,
    /// Cartelle da mettere in testa al PATH (per esempio quella di ccache).
    pub path_front: Vec<PathBuf>,
    /// Nome del contenitore podman avviato da questo passo (per la pausa).
    pub container: Option<String>,
    /// Passo di chiusura: si esegue anche se un passo precedente è fallito o è stato
    /// annullato (per esempio salvare e togliere il contenitore di lavoro).
    pub finally: bool,
}

impl Step {
    pub fn user(title: &str, program: &str, args: Vec<String>, cwd: Option<PathBuf>) -> Self {
        Step {
            title: title.into(),
            program: program.into(),
            args,
            cwd,
            root: false,
            env: vec![],
            path_front: vec![],
            container: None,
            finally: false,
        }
    }

    /// Comando eseguito come root tramite pkexec (finestra della password del sistema).
    pub fn root(title: &str, cmd: Vec<String>, cwd: Option<PathBuf>) -> Self {
        let mut it = cmd.into_iter();
        let program = it.next().unwrap_or_default();
        Step {
            title: title.into(),
            program,
            args: it.collect(),
            cwd,
            root: true,
            env: vec![],
            path_front: vec![],
            container: None,
            finally: false,
        }
    }

    pub fn env(mut self, k: &str, v: &str) -> Self {
        self.env.push((k.into(), v.into()));
        self
    }

    pub fn envs(mut self, vars: Vec<(String, String)>) -> Self {
        self.env.extend(vars);
        self
    }

    pub fn prepend_path(mut self, p: PathBuf) -> Self {
        self.path_front.push(p);
        self
    }

    pub fn display(&self) -> String {
        let mut s = String::new();
        if self.root {
            s.push_str("[root] ");
        }
        s.push_str(&self.program);
        for a in &self.args {
            s.push(' ');
            if crate::longnames::is_script(a) {
                s.push_str("'(salta i nomi troppo lunghi)'");
            } else if a == crate::selfupdate::INSTALL {
                s.push_str("'(ricontrolla il file e lo installa)'");
            } else if a == crate::pkgmgr::INSTALL_KNOWN {
                s.push_str("'(salta i pacchetti che la distro non ha)'");
            } else if a.contains(crate::pkgmgr::INSTALL_KNOWN) {
                // Comando intero in una sola scritta (strumenti di compilazione).
                s.push_str(&format!("'{}'", a.replace(crate::pkgmgr::INSTALL_KNOWN, "(salta i pacchetti che la distro non ha)")));
            } else if a.contains(' ') || a.is_empty() {
                s.push_str(&format!("'{a}'"));
            } else {
                s.push_str(a);
            }
        }
        s
    }

    fn command(&self) -> Command {
        let mut c = self.command_inner();
        // Core su cui può girare il lavoro (vedi `limit_cpus`): i processi figli lo ereditano,
        // anche dentro il contenitore, e si può cambiare a lavoro avviato.
        if !crate::container::inside()
            && let Some(set) = cpu_set()
        {
            use std::os::unix::process::CommandExt;
            // SAFETY: sched_setaffinity è sicura dopo fork (async-signal-safe, nessuna allocazione).
            unsafe {
                c.pre_exec(move || {
                    libc::sched_setaffinity(0, std::mem::size_of::<libc::cpu_set_t>(), &set);
                    Ok(())
                });
            }
        }
        c
    }

    fn command_inner(&self) -> Command {
        if self.root && !running_as_root() {
            // pkexec azzera ambiente e cartella: li ripristiniamo con env + sh -c "cd".
            let mut c = Command::new("pkexec");
            c.arg("env")
                .arg(format!("PATH={ROOT_PATH}"))
                .arg("LC_ALL=C")
                .arg("DEBIAN_FRONTEND=noninteractive");
            for (k, v) in &self.env {
                c.arg(format!("{k}={v}"));
            }
            let dir = self.cwd.clone().unwrap_or_else(|| PathBuf::from("/"));
            c.args(["sh", "-c", "cd \"$0\" && exec \"$@\""])
                .arg(dir)
                .arg(&self.program)
                .args(&self.args);
            c
        } else {
            // Priorità bassa (CPU e disco): il PC resta usabile mentre compila.
            // Prefissi: quota di CPU (systemd) e priorità bassa (nice/ionice).
            let mut prefix: Vec<String> = Vec::new();
            if low_priority() {
                prefix.extend(
                    ["nice", "-n", "10", "ionice", "-c", "2", "-n", "7"]
                        .iter()
                        .map(|x| x.to_string()),
                );
            }
            let mut c = match prefix.split_first() {
                Some((first, rest)) => {
                    let mut c = Command::new(first);
                    c.args(rest).arg(&self.program);
                    c
                }
                None => Command::new(&self.program),
            };
            c.args(&self.args);
            if let Some(d) = &self.cwd {
                c.current_dir(d);
            }
            // Messaggi in inglese: servono per riconoscere le dipendenze mancanti.
            c.env("LC_ALL", "C");
            // git non deve chiedere nome e password (repository privato o che non c'è più): il
            // passo gira in sottofondo e resterebbe fermo per sempre.
            c.env("GIT_TERMINAL_PROMPT", "0");
            let mut paths = self.path_front.clone();
            if let Some(home) = std::env::var_os("HOME") {
                let home = PathBuf::from(home);
                paths.extend([home.join(".cargo/bin"), home.join(".local/bin")]);
            }
            if let Some(p) = std::env::var_os("PATH") {
                paths.extend(std::env::split_paths(&p));
            }
            if let Ok(joined) = std::env::join_paths(paths) {
                c.env("PATH", joined);
            }
            for (k, v) in &self.env {
                c.env(k, v);
            }
            c
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Job {
    Prepare,
    Tools,
    Build,
    Install,
    BuildInstall,
    Deps,
    Resolve,
    Remove,
    /// Aggiornamento di Crogiolo stesso.
    SelfUpdate,
}

pub enum Msg {
    Line(String),
    /// Pezzo di riga riscritto con «\r» (barre di avanzamento): solo per la barra, non per il log.
    Partial(String),
    SelfUpdate(crate::selfupdate::Event),
    StepStart(String),
    Finished {
        job: Job,
        ok: bool,
    },
    Prepared(PathBuf),
    Suggestions(Vec<crate::deps::Suggestion>),
    /// Nuove versioni trovate per le app installate.
    Updates(Vec<crate::updates::Available>),
    /// Spazio occupato per categoria (scheda «Spazio e pulizia»).
    Sizes(Vec<(crate::cleanup::Category, u64)>),
    /// Strumenti mancanti per un elenco di strumenti (controllo fatto fuori dalla grafica).
    ToolsChecked {
        tools: Vec<String>,
        missing: Vec<String>,
    },
    /// Pacchetti installati con l'app (scheda «Pacchetti installati»).
    Packages(Vec<crate::installed::InstalledPkg>),
    /// File sorgente C/C++ di una cartella e librerie Rust (per la barra di avanzamento).
    SourceCount(PathBuf, usize, usize),
    /// Icona del programma trovata nei suoi sorgenti (cartella del progetto, file).
    ProjectIcon(PathBuf, PathBuf),
}

#[derive(Clone)]
pub struct Ctx {
    pub tx: Sender<Msg>,
    pub cancel: Arc<AtomicBool>,
    /// Righe dei comandi che segnalano dipendenze mancanti, per il ciclo automatico
    /// nel thread di lavoro. Si svuota con [`Ctx::take_output`].
    pub output: Arc<std::sync::Mutex<Vec<String>>>,
    /// Pausa richiesta dall'utente: i processi del passo in corso vengono sospesi.
    pub paused: Arc<AtomicBool>,
}

impl Ctx {
    pub fn new(tx: Sender<Msg>, cancel: Arc<AtomicBool>) -> Self {
        Ctx {
            tx,
            cancel,
            output: Arc::default(),
            paused: Arc::default(),
        }
    }

    pub fn with_pause(mut self, paused: Arc<AtomicBool>) -> Self {
        self.paused = paused;
        self
    }

    /// Righe raccolte finora (e svuota la raccolta).
    pub fn take_output(&self) -> Vec<String> {
        self.output
            .lock()
            .map(|mut v| std::mem::take(&mut *v))
            .unwrap_or_default()
    }

    pub fn send(&self, m: Msg) {
        let _ = self.tx.send(m);
    }
    pub fn line(&self, s: impl Into<String>) {
        self.send(Msg::Line(s.into()));
    }
}

/// Esegue i passi in ordine; si ferma al primo errore. Ritorna true se tutto è andato bene.
pub fn run_steps(steps: &[Step], ctx: &Ctx) -> bool {
    let mut ok = true;
    for step in steps {
        if !ok {
            // Dopo un errore o un annullamento restano solo i passi di chiusura (che dopo un
            // annullamento saltano le parti lente, come il salvataggio del contenitore).
            if step.finally {
                let _ = run_one(&closing(step, ctx), ctx);
            }
            continue;
        }
        // In pausa tra un passo e l'altro: si aspetta.
        while ctx.paused.load(Ordering::SeqCst) && !ctx.cancel.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(200));
        }
        if ctx.cancel.load(Ordering::SeqCst) {
            ctx.line("⛔ Annullato.");
            ok = false;
            if step.finally {
                let _ = run_one(&closing(step, ctx), ctx);
            }
            continue;
        }
        ctx.send(Msg::StepStart(step.title.clone()));
        ctx.line(format!("▶ {}", step.title));
        ctx.line(format!("$ {}", step.display()));
        let net = net_received();
        let result = run_one(step, ctx);
        if let (Some(a), Some(b)) = (net, net_received())
            && b.saturating_sub(a) >= 1_000_000
        {
            ctx.line(format!("  ⬇ Scaricati da internet: {}", crate::cleanup::human(b - a)));
        }
        match result {
            Ok(0) => ctx.line(format!("✔ {}", step.title)),
            Ok(code) => {
                let hint = if step.root && (code == 126 || code == 127) {
                    " (password annullata o pkexec non disponibile)"
                } else {
                    ""
                };
                ctx.line(format!(
                    "✘ {} — terminato con codice {code}{hint}",
                    step.title
                ));
                ok = false;
            }
            Err(e) => {
                // Da amministratore il programma che manca è pkexec, non quello del passo.
                if step.root && !running_as_root() && e.kind() == std::io::ErrorKind::NotFound {
                    ctx.line("✘ Manca «pkexec», che chiede la password di amministratore: installa il pacchetto pkexec (policykit-1 sulle distro più vecchie, polkit su Fedora, openSUSE e Arch) e riprova.");
                } else {
                    ctx.line(format!("✘ Impossibile avviare «{}»: {e}", step.program));
                }
                ok = false;
            }
        }
    }
    ok
}

/// Byte ricevuti dalla rete da quando esiste questo contenitore (la sua rete è separata da quella
/// del PC): si leggono solo lì, sul PC conterebbero anche gli altri programmi.
pub fn net_received() -> Option<u64> {
    crate::container::inside().then(|| std::fs::read_to_string("/proc/net/dev").ok().map(|t| received_in(&t)))?
}

fn received_in(dev: &str) -> u64 {
    dev.lines()
        .filter_map(|l| l.split_once(':'))
        .filter(|(name, _)| name.trim() != "lo")
        .filter_map(|(_, v)| v.split_whitespace().next()?.parse::<u64>().ok())
        .sum()
}

/// Solo i passi di chiusura, senza annunciarli: dopo un errore, o insieme ad altro lavoro.
pub fn run_closing(steps: &[Step], ctx: &Ctx) {
    for s in steps.iter().filter(|s| s.finally) {
        let _ = run_one(&closing(s, ctx), ctx);
    }
}

/// Passo di chiusura: dopo un annullamento sa che deve fare in fretta.
fn closing(step: &Step, ctx: &Ctx) -> Step {
    let mut s = step.clone();
    if ctx.cancel.load(Ordering::SeqCst) {
        s.env.push(("COMPILA_INSTALLA_ANNULLATO".into(), "1".into()));
    }
    s
}

/// Aspetta i lettori dell'output al massimo `max`: un processo rimasto in vita in
/// sottofondo (demone, nipote) può tenere aperta la pipe per sempre.
fn join_readers(readers: Vec<std::thread::JoinHandle<()>>, max: Duration) {
    let end = std::time::Instant::now() + max;
    for r in readers {
        while !r.is_finished() && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        if r.is_finished() {
            let _ = r.join();
        }
    }
}

fn run_one(step: &Step, ctx: &Ctx) -> std::io::Result<i32> {
    use std::os::unix::process::CommandExt;
    // «Uso massimo della CPU»: il contenitore non discende dall'app, e podman dice qual è il suo
    // processo. Dentro il contenitore non serve: lo limita l'app sul PC.
    let limited = !crate::container::inside() && (!step.root || running_as_root());
    let mut step = std::borrow::Cow::Borrowed(step);
    let pidfile = (limited && step.program == "podman" && step.args.first().is_some_and(|a| a == "run"))
        .then(crate::cpulimit::new_pidfile)
        .flatten();
    if let Some(f) = &pidfile {
        step.to_mut().args.insert(1, format!("--pidfile={}", f.display()));
    }
    let step = step.as_ref();
    let mut cmd = step.command();
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    let mut child = cmd.spawn()?;
    let pid = child.id();
    let limiter = limited.then(|| crate::cpulimit::Limiter::start(pid, pidfile));

    let readers: Vec<_> = [
        child
            .stdout
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
        child
            .stderr
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
    ]
    .into_iter()
    .flatten()
    .map(|r| {
        let tx = ctx.tx.clone();
        let output = ctx.output.clone();
        std::thread::spawn(move || {
            let mut rd = BufReader::new(r);
            let mut chunk = [0u8; 8192];
            // Pezzo dopo l'ultimo «\r» e pezzo precedente: le barre di avanzamento (curl, git)
            // riscrivono la riga con «\r»; ogni pezzo va alla barra, la riga finale al log.
            let mut seg: Vec<u8> = Vec::new();
            let mut last: Vec<u8> = Vec::new();
            // Le note del compilatore spiegano l'ultimo messaggio: contano solo dopo un errore.
            let mut after_error = false;
            let mut emit_line = |bytes: &[u8]| {
                let line = String::from_utf8_lossy(bytes).trim_end().to_string();
                // Il segnale CONT (pausa, limite della CPU) arrivato a contenitore già finito: podman
                // lo chiama errore, ma non è successo niente.
                if line.contains("forwarding signal 18 to container") {
                    return;
                }
                if line.contains(": error: ") {
                    after_error = true;
                } else if line.contains(": warning: ") {
                    after_error = false;
                }
                // Per il ciclo delle dipendenze servono solo le righe che segnalano qualcosa
                // che manca: le altre non si tengono in memoria.
                if (crate::deps::is_relevant(&line)
                    || line.contains(crate::container::SWITCH_LINE)
                    || crate::detect::linker_failure(&line)
                    || crate::package::is_tool_message(&line)
                    || (after_error && crate::api::library_note(&line).is_some())
                    || crate::versions::is_relevant(&line))
                    && let Ok(mut o) = output.lock()
                {
                    if o.len() >= 5_000 {
                        o.drain(..1_000);
                    }
                    o.push(line.clone());
                }
                if let Some(h) = unreachable_host(&line)
                    && let Ok(mut v) = UNREACHABLE.lock()
                    && !v.contains(&h)
                {
                    v.push(h);
                }
                let _ = tx.send(Msg::Line(line));
            };
            loop {
                let n = match rd.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                for &b in &chunk[..n] {
                    match b {
                        b'\n' => {
                            if seg.is_empty() {
                                emit_line(&last);
                            } else {
                                emit_line(&seg);
                            }
                            seg.clear();
                            last.clear();
                        }
                        b'\r' => {
                            if !seg.is_empty() {
                                let _ = tx.send(Msg::Partial(
                                    String::from_utf8_lossy(&seg).trim_end().to_string(),
                                ));
                                std::mem::swap(&mut last, &mut seg);
                                seg.clear();
                            }
                        }
                        _ => seg.push(b),
                    }
                }
            }
            if !seg.is_empty() || !last.is_empty() {
                emit_line(if seg.is_empty() { &last } else { &seg });
            }
        })
    })
    .collect();

    // Segnale a tutto il gruppo di processi del passo (make -j, compilatori…).
    let signal_group = |sig: i32| {
        // SAFETY: killpg non tocca la memoria; un gruppo inesistente dà solo un errore.
        unsafe {
            libc::killpg(pid as i32, sig);
        }
    };
    // Sospende o riprende il passo: i processi del gruppo (make -j…) con STOP/CONT, il
    // contenitore con podman pause/unpause. I passi da root (apt) non si sospendono.
    let set_paused = |on: bool| {
        if let Some(name) = &step.container {
            let _ = Command::new("podman")
                .args([if on { "pause" } else { "unpause" }, name.as_str()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        } else if !step.root {
            signal_group(if on { libc::SIGSTOP } else { libc::SIGCONT });
        }
    };
    let mut stopped = false;
    let status = loop {
        if let Some(st) = child.try_wait()? {
            break st;
        }
        let want = ctx.paused.load(Ordering::SeqCst)
            && !ctx.cancel.load(Ordering::SeqCst)
            && !step.finally;
        if want != stopped {
            if step.root && want {
                ctx.line(format!("  {}: la pausa parte dal passo successivo.", crate::joblog::NOT_PAUSABLE));
            }
            // Il limite della CPU ferma e fa ripartire i processi: in pausa non deve svegliarli.
            if let Some(l) = limiter.as_ref().filter(|_| want) {
                l.hold(true);
            }
            set_paused(want);
            if let Some(l) = limiter.as_ref().filter(|_| !want) {
                l.hold(false);
            }
            stopped = want;
        }
        // I passi di chiusura non si annullano: sono brevi e rimettono in ordine.
        if ctx.cancel.load(Ordering::SeqCst) && !step.finally {
            // Si chiude alla massima velocità.
            if let Some(l) = &limiter {
                l.hold(true);
            }
            if stopped {
                set_paused(false);
            }
            if step.root && !running_as_root() {
                // Il gestore dei pacchetti gira come root: un utente non può fermarlo, e
                // interromperlo a metà potrebbe lasciare il sistema in disordine. Il lavoro si
                // ferma subito; l'installazione in corso finisce da sola in sottofondo.
                ctx.line("  ⛔ L'installazione dei pacchetti in corso finisce da sola in sottofondo (fermarla a metà potrebbe rovinare il sistema).");
                std::thread::spawn(move || {
                    let _ = child.wait();
                    join_readers(readers, Duration::from_secs(3600));
                });
                return Ok(-1);
            }
            // Contenitore: lo si ferma direttamente (il segnale al solo client podman non
            // basta). Poi l'intero gruppo di processi (make -j, ecc.): prima con garbo, dopo
            // 2 secondi con la forza.
            if let Some(name) = &step.container {
                let name = name.clone();
                std::thread::spawn(move || {
                    let _ = Command::new("podman")
                        .args(["stop", "-t", "2", name.as_str()])
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                });
            }
            signal_group(libc::SIGTERM);
            let end = std::time::Instant::now() + Duration::from_secs(2);
            let st = loop {
                if let Some(st) = child.try_wait()? {
                    break st;
                }
                if std::time::Instant::now() >= end {
                    signal_group(libc::SIGKILL);
                    let _ = child.kill();
                    break child.wait()?;
                }
                std::thread::sleep(Duration::from_millis(50));
            };
            // Anche i processi rimasti nel gruppo dopo l'uscita del capo.
            signal_group(libc::SIGKILL);
            join_readers(readers, Duration::from_secs(1));
            return Ok(st.code().unwrap_or(-1));
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    if stopped {
        set_paused(false);
    }
    drop(limiter);
    // Normalmente i lettori finiscono subito; un demone rimasto aperto non deve bloccare.
    join_readers(readers, Duration::from_secs(5));
    Ok(status.code().unwrap_or(-1))
}

/// Siti che i comandi del progetto hanno provato a usare e che non rispondono.
pub static UNREACHABLE: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// «curl: (6) Could not resolve host: X», «wget: unable to resolve host address 'X'»,
/// «Failed to connect to X port 443».
pub fn unreachable_host(line: &str) -> Option<String> {
    let rest = [
        "Could not resolve host: ",
        "unable to resolve host address ",
        "Could not resolve hostname ",
        "Failed to connect to ",
        "Failed to resolve '",
    ]
    .iter()
    .find_map(|k| line.split_once(k).map(|(_, r)| r))?;
    let h = rest.split_whitespace().next()?;
    let h: String = h.trim_matches(|c: char| !c.is_alphanumeric()).split('\'').next()?.to_string();
    (h.contains('.') && h.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')).then_some(h)
}

/// Esegue un comando e ne restituisce l'output (per piccole interrogazioni).
pub fn capture(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).to_string())
}

#[cfg(test)]
mod tests_annulla {
    use super::*;

    /// Annulla ferma subito anche un passo che ignora SIGTERM e lascia in vita un processo
    /// staccato che tiene aperta l'uscita.
    #[test]
    fn sito_che_non_risponde() {
        use super::unreachable_host;
        assert_eq!(unreachable_host("0curl: (6) Could not resolve host: download.fcitx-im.org").as_deref(), Some("download.fcitx-im.org"));
        assert_eq!(unreachable_host("wget: unable to resolve host address 'www.unicode.org'").as_deref(), Some("www.unicode.org"));
        assert_eq!(unreachable_host("Failed to connect to localhost port 80"), None);
        assert_eq!(unreachable_host("Resolving deltas: 100%"), None);
    }

    #[test]
    fn annulla_subito() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let cancel: Arc<AtomicBool> = Arc::default();
        let ctx = Ctx::new(tx, cancel.clone());
        let step = Step::user(
            "Prova",
            "sh",
            vec!["-c".into(), "(setsid sleep 20 &); trap '' TERM; sleep 20; sleep 20".into()],
            None,
        );
        let c2 = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            c2.store(true, Ordering::SeqCst);
        });
        let t = std::time::Instant::now();
        assert!(!run_steps(&[step], &ctx));
        assert!(t.elapsed() < Duration::from_secs(7), "{:?}", t.elapsed());
    }
}

#[cfg(test)]
mod tests_cpu_dal_vivo {
    /// Prova manuale (cambia le impostazioni): XDG_CONFIG_HOME=/tmp/x cargo test -- --ignored cpu_subito
    #[test]
    #[ignore]
    #[allow(clippy::zombie_processes)]
    fn cpu_subito() {
        let allowed = |pid: u32| {
            std::fs::read_to_string(format!("/proc/{pid}/status"))
                .unwrap()
                .lines()
                .find_map(|l| l.strip_prefix("Cpus_allowed_list:").map(|v| v.trim().to_string()))
                .unwrap()
        };
        let mut child = std::process::Command::new("sleep").arg("5").spawn().unwrap();
        let before = allowed(child.id());
        crate::cleanup::set_cores(1);
        assert!(super::limit_cpus_now() >= 1);
        let one = allowed(child.id());
        crate::cleanup::set_cores(0);
        super::limit_cpus_now();
        let back = allowed(child.id());
        let _ = child.kill();
        println!("prima {before} · 1 core {one} · di nuovo tutti {back}");
        assert_eq!(one, "0");
        assert_eq!(back, before);
    }
}

#[cfg(test)]
mod tests_rete {
    #[test]
    fn byte_ricevuti() {
        let t = "Inter-|   Receive  |  Transmit\n face |bytes    packets errs\n    lo: 500 1 0\n  tap0: 1200 3 0 0\n  eth0:300 3 0\n";
        assert_eq!(super::received_in(t), 1500);
    }
}
