//! Preparazione più veloce dell'AppImage: linuxdeploy per ogni libreria lancia «strip» (quelle della
//! distro sono già senza simboli) e chiede a dpkg la licenza. Qui le due cose si fanno in una volta:
//! i simboli si tolgono prima, solo dove ci sono, e le licenze si copiano tutte insieme alla fine.
use std::collections::HashSet;
use std::path::{Path, PathBuf};

fn walk(d: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
        match e.file_type() {
            Ok(t) if t.is_dir() => walk(&e.path(), out),
            Ok(t) if t.is_file() => out.push(e.path()),
            _ => {}
        }
    }
}

/// Programma o libreria con la tabella dei simboli, e niente dati aggiunti in coda (un programma
/// autoestraente li perderebbe).
fn has_symbols(p: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let read = || -> Option<bool> {
        let mut f = std::fs::File::open(p).ok()?;
        let mut h = [0u8; 64];
        f.read_exact(&mut h).ok()?;
        // Solo ELF a 64 bit little endian, eseguibili (2) e librerie (3).
        if h[..6] != *b"\x7fELF\x02\x01" || !matches!(h[16], 2 | 3) {
            return None;
        }
        let at = u64::from_le_bytes(h[40..48].try_into().ok()?);
        let (size, n) = (u16::from_le_bytes([h[58], h[59]]) as u64, u16::from_le_bytes([h[60], h[61]]) as u64);
        if size != 64 || n == 0 {
            return None;
        }
        let end = at.checked_add(size * n)?;
        if f.metadata().ok()?.len() > end.saturating_add(16) {
            return None;
        }
        f.seek(SeekFrom::Start(at)).ok()?;
        let mut t = vec![0u8; (size * n) as usize];
        f.read_exact(&mut t).ok()?;
        // sh_type 2 = SHT_SYMTAB
        Some(t.as_chunks::<64>().0.iter().any(|s| s[4..8] == [2, 0, 0, 0]))
    };
    read().unwrap_or(false)
}

/// Esegue `one` su tutti i file con tanti lavori insieme quanti sono i core; risultati nell'ordine dei file.
pub fn parallel<T: Send>(files: &[PathBuf], one: impl Fn(&Path) -> T + Sync) -> Vec<T> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(files.len().max(1));
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut all: Vec<(usize, T)> = std::thread::scope(|s| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                s.spawn(|| {
                    let mut mine = Vec::new();
                    while let Some((i, f)) = Some(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)).and_then(|i| Some((i, files.get(i)?))) {
                        mine.push((i, one(f)));
                    }
                    mine
                })
            })
            .collect();
        workers.into_iter().flat_map(|w| w.join().unwrap_or_default()).collect()
    });
    all.sort_by_key(|(i, _)| *i);
    all.into_iter().map(|(_, t)| t).collect()
}

fn output_of(program: &str, args: &[&str], file: &Path, env: &[(&str, &str)]) -> String {
    let o = std::process::Command::new(program).args(args).arg(file).envs(env.iter().copied()).stderr(std::process::Stdio::null()).output();
    o.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default()
}

/// «ldd» su ogni file: l'AppDir di un programma grande ne ha centinaia, e uno dopo l'altro servono
/// decine di secondi (darktable: 40).
pub fn ldd(files: &[PathBuf], ld_path: &str) -> Vec<String> {
    parallel(files, |f| output_of("ldd", &[], f, &[("LD_LIBRARY_PATH", ld_path), ("LC_ALL", "C")]))
}

/// Simboli dinamici richiesti da ogni file («nm -D --undefined-only»).
pub fn undefined_symbols(files: &[PathBuf]) -> Vec<String> {
    parallel(files, |f| output_of("nm", &["-D", "--undefined-only"], f, &[]))
}

/// I file ELF di una cartella, senza i collegamenti.
pub fn elf_files(dir: &Path) -> Vec<PathBuf> {
    crate::package::list_files(dir).into_iter().map(|r| dir.join(r)).filter(|p| crate::package::is_elf(p)).collect()
}

/// Librerie (nome → percorso) che questi file prendono fuori dall'AppDir.
pub fn outside(files: &[PathBuf], appdir: &Path, ld_path: &str) -> Vec<(String, PathBuf)> {
    let mut out: std::collections::BTreeMap<String, PathBuf> = std::collections::BTreeMap::new();
    for text in ldd(files, ld_path) {
        for line in text.lines() {
            let Some((name, rest)) = line.trim().split_once(" => ") else { continue };
            let path = rest.split(" (").next().unwrap_or("").trim();
            if !path.is_empty() && path != "not found" && !Path::new(path).starts_with(appdir) {
                out.entry(name.to_string()).or_insert_with(|| PathBuf::from(path));
            }
        }
    }
    out.into_iter().collect()
}

fn strip(files: &[PathBuf]) {
    for c in files.chunks(100) {
        let _ = std::process::Command::new("strip").args(c).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status();
    }
}

/// Toglie i simboli ai file del progetto e, nel contenitore, alle librerie compilate lì (quelle dei
/// pacchetti ne sono già prive). Ritorna quanti file; None se manca «strip»: ci pensa linuxdeploy.
pub fn strip_early(appdir: &Path) -> Option<usize> {
    if !crate::container::inside() {
        return None;
    }
    crate::detect::which("strip")?;
    let mut all = Vec::new();
    for d in [appdir.join("usr/bin"), appdir.join("usr/lib"), appdir.join("usr/libexec"), PathBuf::from("/usr/local/lib")] {
        walk(&d, &mut all);
    }
    for d in std::fs::read_dir("/usr/lib").into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.to_string_lossy().ends_with("-linux-gnu")).chain([PathBuf::from("/usr/lib64")]) {
        all.extend(std::fs::read_dir(&d).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| {
            let n = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
            // glibc e caricatore: valgrind e gdb usano i loro simboli, e non pesano.
            n.contains(".so") && !["ld-linux", "libc.so", "libc-", "libpthread"].iter().any(|x| n.starts_with(x)) && p.symlink_metadata().is_ok_and(|m| m.is_file())
        }));
    }
    all.retain(|p| has_symbols(p));
    strip(&all);
    Some(all.len())
}

/// Le licenze delle librerie copiate dalla distro, come le mette linuxdeploy
/// (usr/share/doc/<pacchetto>/copyright), leggendo una volta sola gli elenchi di dpkg.
pub fn copyrights(appdir: &Path) -> usize {
    copyrights_from(appdir, Path::new("/"))
}

fn copyrights_from(appdir: &Path, system: &Path) -> usize {
    let mut files = Vec::new();
    for d in ["usr/bin", "usr/lib", "usr/plugins", "usr/qml"] {
        walk(&appdir.join(d), &mut files);
    }
    let names: HashSet<String> = files.iter().filter(|p| crate::package::is_elf(p)).filter_map(|p| Some(p.file_name()?.to_string_lossy().into_owned())).collect();
    // Due pacchetti possono avere una libreria con lo stesso nome: la licenza in più non guasta.
    let mut packages: HashSet<String> = HashSet::new();
    for e in std::fs::read_dir(system.join("var/lib/dpkg/info")).into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        let Some(pkg) = n.strip_suffix(".list") else { continue };
        let Ok(list) = std::fs::read_to_string(e.path()) else { continue };
        if list.lines().any(|l| (l.contains("/lib") || l.contains("/bin/")) && l.rsplit('/').next().is_some_and(|b| names.contains(b))) {
            packages.insert(pkg.split(':').next().unwrap_or(pkg).to_string());
        }
    }
    let mut done = 0;
    for pkg in &packages {
        let to = appdir.join("usr/share/doc").join(pkg);
        // Una cartella di documenti può essere un collegamento a quella di un altro pacchetto: copy lo segue.
        if std::fs::create_dir_all(&to).is_ok() && std::fs::copy(system.join("usr/share/doc").join(pkg).join("copyright"), to.join("copyright")).is_ok() {
            done += 1;
        } else {
            let _ = std::fs::remove_dir(&to);
        }
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ldd_su_tanti_file() {
        let files: Vec<PathBuf> = ["/bin/ls", "/bin/sh", "/etc/hostname", "/bin/cat"].iter().map(PathBuf::from).collect();
        let v = ldd(&files, "");
        assert_eq!(v.len(), 4);
        assert!(v[0].contains("libc.so.6") && !v[2].contains("=>"));
        assert_eq!(parallel(&files, |f| f.to_path_buf()), files);
        assert!(ldd(&[], "").is_empty());
        let out = outside(&files, Path::new("/nessuna"), "");
        assert!(out.iter().any(|(n, p)| n == "libc.so.6" && p.is_absolute()));
        assert!(outside(&files, Path::new("/"), "").is_empty());
    }

    #[test]
    fn simboli_e_licenze() {
        let t = std::env::temp_dir().join(format!("slim-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        let (app, sys) = (t.join("app"), t.join("sys"));
        for d in [app.join("usr/lib"), app.join("usr/bin"), sys.join("var/lib/dpkg/info"), sys.join("usr/share/doc/libz1"), sys.join("usr/share/doc/altro")] {
            std::fs::create_dir_all(d).unwrap();
        }
        // Il programma dei test ha i simboli; con dati in coda non si tocca.
        let exe = app.join("usr/bin/prova");
        std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
        assert!(has_symbols(&exe));
        let before = exe.metadata().unwrap().len();
        strip(std::slice::from_ref(&exe));
        assert!(!has_symbols(&exe) && exe.metadata().unwrap().len() < before);
        let tail = app.join("usr/bin/coda");
        let mut b = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        b.extend([7u8; 100]);
        std::fs::write(&tail, b).unwrap();
        assert!(!has_symbols(&tail));
        assert!(!has_symbols(Path::new("/etc/hostname")));

        std::fs::write(app.join("usr/lib/libz.so.1"), b"\x7fELF....").unwrap();
        std::fs::write(sys.join("var/lib/dpkg/info/libz1:amd64.list"), "/.\n/usr\n/usr/lib/x86_64-linux-gnu/libz.so.1\n").unwrap();
        std::fs::write(sys.join("var/lib/dpkg/info/altro.list"), "/usr/lib/libaltro.so.2\n").unwrap();
        std::fs::write(sys.join("usr/share/doc/libz1/copyright"), "zlib").unwrap();
        std::fs::write(sys.join("usr/share/doc/altro/copyright"), "x").unwrap();
        assert_eq!(copyrights_from(&app, &sys), 1);
        assert_eq!(std::fs::read_to_string(app.join("usr/share/doc/libz1/copyright")).unwrap(), "zlib");
        assert!(!app.join("usr/share/doc/altro").exists());
        std::fs::remove_dir_all(&t).unwrap();
    }
}
