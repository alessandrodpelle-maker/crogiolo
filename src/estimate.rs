//! Stima di tempo e spazio prima di compilare, per i progetti in C e C++: quanti file ci sono e
//! quanto ci mette di solito questo PC. La velocità si corregge dopo ogni compilazione riuscita.

use crate::detect::BuildSystem;
use std::path::{Path, PathBuf};

/// Secondi di processore per un file, sul PC di riferimento.
const C: f64 = 0.5;
const CPP: f64 = 1.6;
/// C++ con Qt o KDE: intestazioni più pesanti e file generati (moc, QML).
const CPP_QT: f64 = 4.0;
/// Spazio per file compilato.
const BYTES: f64 = 600_000.0;

#[derive(Debug, PartialEq, Clone, Copy)]
pub struct Work {
    pub files: usize,
    /// Secondi di processore stimati, prima di contare i core e la velocità di questo PC.
    pub cpu: f64,
}

/// Il lavoro di compilazione di un progetto; None se non è in C o C++, o se è troppo piccolo
/// perché una stima serva.
pub fn work(dir: &Path, sys: BuildSystem) -> Option<Work> {
    use BuildSystem as B;
    if !matches!(sys, B::CMake | B::Meson | B::Autotools | B::Autogen | B::Makefile | B::QMake) {
        return None;
    }
    let (mut c, mut cpp) = (0usize, 0usize);
    let mut stack = vec![(dir.to_path_buf(), 0)];
    while let Some((d, depth)) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().to_lowercase();
            let Ok(t) = e.file_type() else { continue };
            if t.is_dir() {
                let skip = name.starts_with(['.', '_']) || ["test", "tests", "autotests", "unittests", "examples", "benchmarks", "docs", "doc", "debian"].contains(&name.as_str());
                if !skip && depth < 12 {
                    stack.push((e.path(), depth + 1));
                }
            } else if name.ends_with(".c") {
                c += 1;
            } else if [".cpp", ".cc", ".cxx", ".c++"].iter().any(|x| name.ends_with(x)) {
                cpp += 1;
            }
        }
    }
    let qt = crate::prescan::family(dir).starts_with(['k', 'q']);
    let files = c + cpp;
    (files >= 40).then_some(Work { files, cpu: c as f64 * C + cpp as f64 * if qt { CPP_QT } else { CPP } })
}

/// Dove si tiene la velocità di questo PC: nel contenitore, la cartella comune a tutti i lavori.
fn speed_file() -> PathBuf {
    if crate::container::inside() { Path::new(crate::newer::SHARED_LISTS).join(".velocita") } else { crate::source::cache_dir().join("velocita") }
}

/// Quanto è più lento (>1) o più veloce (<1) questo PC di quello di riferimento.
fn speed() -> f64 {
    std::fs::read_to_string(speed_file()).ok().and_then(|t| t.trim().parse().ok()).filter(|v| (0.1..=20.0).contains(v)).unwrap_or(1.0)
}

/// Dopo una compilazione riuscita: metà di quello che si sapeva e metà della misura nuova. Una
/// compilazione molto più breve del previsto viene da ccache e non dice niente del PC.
fn corrected(old: f64, measured: f64) -> Option<f64> {
    (measured > old * 0.35).then(|| ((old + measured) / 2.0).clamp(0.1, 20.0))
}

/// Cronometro del lavoro vero: fermo durante la pausa. Nel contenitore la pausa congela anche
/// questo processo, che non ne sa niente: si vede dal salto tra un controllo e l'altro.
pub struct Stopwatch(std::sync::Arc<std::sync::atomic::AtomicU64>);

impl Stopwatch {
    pub fn start(paused: std::sync::Arc<std::sync::atomic::AtomicBool>) -> Self {
        use std::sync::atomic::Ordering::SeqCst;
        let ms = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let weak = std::sync::Arc::downgrade(&ms);
        std::thread::spawn(move || {
            let mut last = std::time::Instant::now();
            loop {
                std::thread::sleep(std::time::Duration::from_millis(200));
                let Some(ms) = weak.upgrade() else { break };
                let dt = last.elapsed().as_millis() as u64;
                last = std::time::Instant::now();
                if !paused.load(SeqCst) {
                    ms.fetch_add(dt.min(1000), SeqCst);
                }
            }
        });
        Stopwatch(ms)
    }

    pub fn seconds(&self) -> f64 {
        self.0.load(std::sync::atomic::Ordering::SeqCst) as f64 / 1000.0
    }
}

pub fn learn(w: Work, seconds: f64, jobs: usize) {
    if seconds < 20.0 {
        return;
    }
    if let Some(v) = corrected(speed(), seconds * jobs as f64 / w.cpu) {
        let _ = std::fs::write(speed_file(), format!("{v:.3}\n"));
    }
}

fn duration(min: f64) -> String {
    match min.round() as u64 {
        0 | 1 => "1 minuto".into(),
        m @ 2..=90 => format!("{m} minuti"),
        m => format!("{:.1} ore", m as f64 / 60.0).replace('.', ","),
    }
}

/// «tra 25 e 66 minuti», ma «tra 36 minuti e 1,6 ore»: l'unità si omette solo se è la stessa.
fn between(low: f64, high: f64) -> String {
    let (a, b) = (duration(low), duration(high));
    let (n, unit) = a.split_once(' ').unwrap_or((&a, ""));
    if b.split_once(' ').is_some_and(|(_, u)| u == unit) { format!("tra {n} e {b}") } else { format!("tra {a} e {b}") }
}

/// «circa 24 minuti» più lo spazio per i file compilati, in byte.
pub fn guess(w: Work, jobs: usize) -> (String, u64) {
    let min = w.cpu * speed() / jobs.max(1) as f64 / 60.0;
    let text = if min < 2.0 { "pochi minuti".into() } else { between(min * 0.6, min * 1.6) };
    (text, (w.files as f64 * BYTES) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cronometro_fermo_in_pausa() {
        let paused = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let w = Stopwatch::start(paused.clone());
        std::thread::sleep(std::time::Duration::from_millis(1000));
        paused.store(true, std::sync::atomic::Ordering::SeqCst);
        std::thread::sleep(std::time::Duration::from_millis(1500));
        assert!((0.5..1.4).contains(&w.seconds()), "{}", w.seconds());
    }

    #[test]
    fn unita_della_stima() {
        assert_eq!(super::between(25.0, 66.0), "tra 25 e 66 minuti");
        assert_eq!(super::between(36.0, 96.0), "tra 36 minuti e 1,6 ore");
        assert_eq!(super::between(120.0, 240.0), "tra 2,0 e 4,0 ore");
    }

    #[test]
    fn conta_e_stima() {
        let d = std::env::temp_dir().join(format!("ci-stima-{}", std::process::id()));
        for s in ["src", "tests", "_build-ci"] {
            std::fs::create_dir_all(d.join(s)).unwrap();
            for i in 0..50 {
                std::fs::write(d.join(s).join(format!("a{i}.cpp")), "").unwrap();
            }
        }
        std::fs::write(d.join("CMakeLists.txt"), "find_package(Qt6 REQUIRED)\n").unwrap();
        assert_eq!(work(&d, BuildSystem::CMake), Some(Work { files: 50, cpu: 200.0 }));
        assert_eq!(work(&d, BuildSystem::Python), None);
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(duration(24.4), "24 minuti");
        assert_eq!(duration(150.0), "2,5 ore");
        assert_eq!(corrected(1.0, 2.0), Some(1.5));
        assert_eq!(corrected(1.0, 0.1), None);
    }
}
