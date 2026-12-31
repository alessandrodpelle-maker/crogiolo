//! «Uso massimo della CPU»: la percentuale vale per ogni core dedicato, non per la somma.
//!
//! Una quota complessiva (cgroup, `--cpus`) o meno core lascerebbero dei core al 100%. Qui tutto
//! il lavoro si ferma e riparte insieme molte volte al secondo: con 70% gira 70 ms ogni 100, e in
//! quel tempo nessun core può fare di più, nemmeno con un solo processo (linker). Si usano i
//! segnali STOP e CONT, che ci sono su ogni distro (con e senza systemd, con ogni versione dei
//! cgroup) e valgono anche per i processi dei contenitori, che sono dell'utente.
//!
//! I passi da root (gestore dei pacchetti) restano fuori: un utente non può fermarli.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Un giro completo (lavoro + fermo): abbastanza corto da non vedersi nei monitor di sistema.
const PERIOD: Duration = Duration::from_millis(100);
/// Ogni quanto si rilegge l'impostazione, che si può cambiare a lavoro avviato.
const REREAD: Duration = Duration::from_millis(400);

/// Percentuale scelta: nel contenitore arriva con questa variabile (serve solo per i tempi delle
/// prove di avvio, il limite lo applica l'app sul PC).
pub const ENV: &str = "COMPILA_INSTALLA_CPU_MASSIMA";

pub fn percent() -> u32 {
    std::env::var(ENV)
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
        .map(|n| n.clamp(10, 100))
        .unwrap_or_else(crate::cleanup::cpu_max)
}

/// Secondi da concedere a una prova di avvio: con la CPU limitata un programma ci mette di più.
pub fn patience(secs: u32) -> u32 {
    scaled(secs, percent())
}

fn scaled(secs: u32, pct: u32) -> u32 {
    (secs * 100).div_ceil(pct.clamp(10, 100))
}

/// Cosa si sta limitando. Il lucchetto resta chiuso finché i processi sono fermi: chi lo prende
/// li trova sempre in marcia.
struct State {
    on_hold: bool,
}

/// Limite applicato a un passo in corso. Finisce (e fa ripartire tutto) quando si elimina.
pub struct Limiter {
    state: Arc<Mutex<State>>,
    done: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    pidfile: Option<PathBuf>,
}

/// Limiti attivi, per fermarli quando si chiude la finestra.
static ACTIVE: Mutex<Vec<Arc<Mutex<State>>>> = Mutex::new(Vec::new());

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Limiter {
    /// `pid` è il processo del passo; `pidfile` è il file in cui podman scrive il processo
    /// principale del contenitore, che non discende dall'app.
    pub fn start(pid: u32, pidfile: Option<PathBuf>) -> Self {
        let state = Arc::new(Mutex::new(State { on_hold: false }));
        let done: Arc<AtomicBool> = Arc::default();
        lock(&ACTIVE).push(state.clone());
        let thread = {
            let (state, done, file) = (state.clone(), done.clone(), pidfile.clone());
            std::thread::spawn(move || run(pid, file.as_deref(), &state, &done))
        };
        Limiter { state, done, thread: Some(thread), pidfile }
    }

    /// Sospende il limite (pausa, annullamento) o lo riprende. Al ritorno i processi sono in marcia.
    pub fn hold(&self, on: bool) {
        lock(&self.state).on_hold = on;
    }
}

impl Drop for Limiter {
    fn drop(&mut self) {
        self.done.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        lock(&ACTIVE).retain(|s| !Arc::ptr_eq(s, &self.state));
        if let Some(f) = &self.pidfile {
            let _ = std::fs::remove_file(f);
        }
    }
}

/// L'app si chiude: nessun processo deve restare fermo.
pub fn release_all() {
    for s in lock(&ACTIVE).iter() {
        lock(s).on_hold = true;
    }
}

fn run(pid: u32, pidfile: Option<&Path>, state: &Mutex<State>, done: &AtomicBool) {
    let mut pct = percent();
    let mut read_at = Instant::now();
    // Il giro si misura da una partenza all'altra: il tempo per fermare i processi (con centinaia
    // di compilatori sono alcuni millisecondi) si toglie da quello di lavoro.
    let mut stopping = Duration::ZERO;
    while !done.load(Ordering::SeqCst) {
        if read_at.elapsed() >= REREAD {
            pct = percent();
            read_at = Instant::now();
        }
        if pct >= 100 {
            std::thread::sleep(PERIOD);
            continue;
        }
        let work = PERIOD * pct / 100;
        std::thread::sleep(work.saturating_sub(stopping).max(Duration::from_millis(1)));
        let guard = lock(state);
        if guard.on_hold || done.load(Ordering::SeqCst) {
            continue;
        }
        let t = Instant::now();
        let stopped = stop_trees(&[target(pid, pidfile)]);
        let took = t.elapsed();
        // Media con il giro prima: un singolo ritardo non deve contare troppo.
        stopping = (stopping + took) / 2;
        // Se fermarli ha richiesto più del previsto si resta fermi in proporzione.
        let worked = work.saturating_sub(stopping) + took;
        std::thread::sleep((worked * (100 - pct) / pct).max(PERIOD - work));
        resume(&stopped);
        drop(guard);
    }
}

/// Quale albero fermare. Partito il contenitore, il comando podman resta in marcia: non lavora, e
/// inoltra al contenitore ogni segnale CONT che riceve (dieci volte al secondo, anche quando il
/// contenitore è già finito: «forwarding signal 18 to container …: container has already been removed»).
fn target(pid: u32, pidfile: Option<&Path>) -> u32 {
    pidfile.and_then(container_pid).unwrap_or(pid)
}

fn container_pid(file: &Path) -> Option<u32> {
    std::fs::read_to_string(file).ok()?.trim().parse().ok().filter(|p| *p > 1)
}

/// Ferma i processi e tutti i loro discendenti, dall'alto: un processo già fermo non ne crea altri.
/// Il secondo sguardo trova quelli nati mentre il segnale arrivava.
fn stop_trees(roots: &[u32]) -> Vec<u32> {
    let mut stopped = Vec::new();
    let mut seen: HashSet<u32> = HashSet::new();
    for _ in 0..3 {
        let before = seen.len();
        let mut todo = roots.to_vec();
        let mut visited: HashSet<u32> = HashSet::new();
        while let Some(p) = todo.pop() {
            if !visited.insert(p) {
                continue;
            }
            // SAFETY: kill non tocca la memoria; sui processi di altri utenti dà solo un errore.
            if seen.insert(p) && unsafe { libc::kill(p as i32, libc::SIGSTOP) } == 0 {
                stopped.push(p);
            }
            todo.extend(children(p));
        }
        if seen.len() == before {
            break;
        }
    }
    stopped
}

fn resume(pids: &[u32]) {
    // Prima i figli, poi i padri.
    for p in pids.iter().rev() {
        // SAFETY: come sopra.
        unsafe { libc::kill(*p as i32, libc::SIGCONT) };
    }
}

/// Figli di un processo (di tutti i suoi thread).
fn children(pid: u32) -> Vec<u32> {
    let Ok(rd) = std::fs::read_dir(format!("/proc/{pid}/task")) else { return vec![] };
    rd.flatten()
        .filter_map(|t| std::fs::read_to_string(t.path().join("children")).ok())
        .flat_map(|t| t.split_whitespace().filter_map(|x| x.parse().ok()).collect::<Vec<u32>>())
        .collect()
}

/// Dove podman scrive il processo del contenitore: una cartella solo dell'utente.
fn pid_dir() -> PathBuf {
    crate::container::cache().join("processi")
}

/// File per un nuovo contenitore. Il nome contiene il processo dell'app.
pub fn new_pidfile() -> Option<PathBuf> {
    static TURN: AtomicUsize = AtomicUsize::new(0);
    let d = pid_dir();
    std::fs::create_dir_all(&d).ok()?;
    let f = d.join(format!("{}-{}", std::process::id(), TURN.fetch_add(1, Ordering::SeqCst)));
    let _ = std::fs::remove_file(&f);
    Some(f)
}

/// All'avvio: se l'app è stata chiusa di forza mentre un contenitore era fermo, lo fa ripartire.
pub fn wake_leftovers() {
    let Ok(rd) = std::fs::read_dir(pid_dir()) else { return };
    for f in rd.flatten() {
        let owner = f.file_name().to_string_lossy().split('-').next().unwrap_or("").to_string();
        if owner.is_empty() || Path::new("/proc").join(&owner).exists() {
            continue;
        }
        if let Some(p) = container_pid(&f.path()) {
            let mut all = vec![p];
            let mut i = 0;
            while i < all.len() {
                let more = children(all[i]);
                all.extend(more.into_iter().filter(|c| *c != p));
                i += 1;
            }
            resume(&all);
        }
        let _ = std::fs::remove_file(f.path());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tempi_delle_prove() {
        assert_eq!(scaled(20, 100), 20);
        assert_eq!(scaled(20, 70), 29);
        assert_eq!(scaled(8, 10), 80);
    }

    #[test]
    fn partito_il_contenitore_podman_resta_in_marcia() {
        let f = std::env::temp_dir().join(format!("ci-pidfile-{}", std::process::id()));
        let _ = std::fs::remove_file(&f);
        assert_eq!(target(500, None), 500);
        assert_eq!(target(500, Some(&f)), 500);
        std::fs::write(&f, "").unwrap();
        assert_eq!(target(500, Some(&f)), 500);
        std::fs::write(&f, "777\n").unwrap();
        assert_eq!(target(500, Some(&f)), 777);
        let _ = std::fs::remove_file(&f);
    }

    /// Tempo di CPU (utente + sistema) di un processo, in secondi.
    fn cpu_time(pid: u32) -> f64 {
        let t = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
        let f: Vec<&str> = t.rsplit_once(')').unwrap().1.split_whitespace().collect();
        let ticks: f64 = f[11].parse::<f64>().unwrap() + f[12].parse::<f64>().unwrap();
        ticks / unsafe { libc::sysconf(libc::_SC_CLK_TCK) } as f64
    }

    /// Ferma anche i nipoti, li fa ripartire tutti e non ne lascia nessuno fermo.
    #[test]
    fn ferma_e_riparte_tutto_l_albero() {
        let mut c = std::process::Command::new("sh")
            .args(["-c", "sh -c 'sleep 30 & wait' & wait"])
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let all = stop_trees(&[c.id()]);
        std::thread::sleep(Duration::from_millis(50));
        let state = |p: &u32| {
            let t = std::fs::read_to_string(format!("/proc/{p}/stat")).unwrap();
            t.rsplit_once(')').unwrap().1.trim().chars().next().unwrap()
        };
        assert_eq!(all.len(), 3);
        assert!(all.iter().all(|p| state(p) == 'T'));
        resume(&all);
        std::thread::sleep(Duration::from_millis(50));
        assert!(all.iter().all(|p| state(p) != 'T'));
        for p in &all {
            unsafe { libc::kill(*p as i32, libc::SIGKILL) };
        }
        let _ = c.wait();
    }

    /// Prova manuale (cambia le impostazioni e misura la CPU):
    /// XDG_CONFIG_HOME=/tmp/x cargo test -- --ignored limite_misurato
    #[test]
    #[ignore]
    fn limite_misurato() {
        for pct in [70, 30, 100] {
            crate::cleanup::set_cpu_max(pct);
            // Un solo processo occupato: con una quota complessiva starebbe al 100%.
            let mut c = std::process::Command::new("sh").args(["-c", "while :; do :; done"]).spawn().unwrap();
            let l = Limiter::start(c.id(), None);
            std::thread::sleep(Duration::from_millis(500));
            let (a, t) = (cpu_time(c.id()), Instant::now());
            std::thread::sleep(Duration::from_secs(4));
            let used = (cpu_time(c.id()) - a) / t.elapsed().as_secs_f64() * 100.0;
            drop(l);
            let _ = c.kill();
            let _ = c.wait();
            println!("limite {pct}% · misurato {used:.1}%");
            assert!(used <= pct as f64 + 2.0 && used >= pct as f64 * 0.8);
        }
    }

    /// Uso di ogni core del PC (0-100) in `secs` secondi.
    fn cores_busy(secs: u64) -> Vec<f64> {
        let read = || -> Vec<(f64, f64)> {
            std::fs::read_to_string("/proc/stat")
                .unwrap()
                .lines()
                .filter(|l| l.starts_with("cpu") && !l.starts_with("cpu "))
                .map(|l| {
                    let v: Vec<f64> = l.split_whitespace().skip(1).take(8).map(|x| x.parse().unwrap()).collect();
                    (v.iter().sum::<f64>(), v[3] + v[4])
                })
                .collect()
        };
        let a = read();
        std::thread::sleep(Duration::from_secs(secs));
        a.iter().zip(read()).map(|(a, b)| 100.0 * (1.0 - (b.1 - a.1) / (b.0 - a.0))).collect()
    }

    /// Prova manuale su un passo vero, core per core, con pausa e annullamento:
    /// CI_CMD='make -j8' (o CI_CMD='podman run …') CI_CTR=nome CI_CPU=70,100 CI_CORE=0
    #[test]
    #[ignore]
    fn core_per_core() {
        use crate::runner::{Ctx, Step, run_steps};
        let cmd = std::env::var("CI_CMD").unwrap();
        let words: Vec<String> = cmd.split_whitespace().map(String::from).collect();
        let mut step = Step::user("Prova", &words[0], words[1..].to_vec(), None);
        step.container = std::env::var("CI_CTR").ok();
        crate::cleanup::set_cores(std::env::var("CI_CORE").ok().and_then(|v| v.parse().ok()).unwrap_or(0));
        let pcts: Vec<u32> = std::env::var("CI_CPU").unwrap().split(',').map(|x| x.parse().unwrap()).collect();
        crate::cleanup::set_cpu_max(pcts[0]);
        let (tx, rx) = std::sync::mpsc::channel();
        let (cancel, paused): (Arc<AtomicBool>, Arc<AtomicBool>) = Default::default();
        let ctx = Ctx::new(tx, cancel.clone()).with_pause(paused.clone());
        let job = std::thread::spawn(move || run_steps(&[step], &ctx));
        let show = |v: &[f64]| v.iter().map(|x| format!("{x:.0}%")).collect::<Vec<_>>().join(" ");
        std::thread::sleep(Duration::from_secs(3));
        for p in &pcts {
            crate::cleanup::set_cpu_max(*p);
            std::thread::sleep(Duration::from_secs(1));
            println!("limite {p}%: {}", show(&cores_busy(5)));
        }
        paused.store(true, Ordering::SeqCst);
        std::thread::sleep(Duration::from_secs(1));
        println!("in pausa: {}", show(&cores_busy(3)));
        paused.store(false, Ordering::SeqCst);
        std::thread::sleep(Duration::from_secs(1));
        println!("ripreso: {}", show(&cores_busy(3)));
        cancel.store(true, Ordering::SeqCst);
        let t = Instant::now();
        let _ = job.join();
        println!("annullato in {:.1} s", t.elapsed().as_secs_f64());
        std::thread::sleep(Duration::from_secs(1));
        println!("dopo: {}", show(&cores_busy(2)));
        println!("{}", rx.try_iter().filter_map(|m| if let crate::runner::Msg::Line(l) = m { Some(l) } else { None }).take(12).collect::<Vec<_>>().join("\n"));
    }
}
