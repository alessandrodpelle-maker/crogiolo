//! «Massima compatibilità» per le AppImage: dentro l'AppImage vanno anche la glibc, il suo
//! caricatore (ld-linux) e tutte le librerie di base che linuxdeploy lascia al sistema.
//! All'avvio, se il PC ha una glibc più vecchia di quella con cui il programma è stato
//! compilato (o non ne ha una, es. musl), i programmi partono con quella inclusa; altrimenti
//! con quella del PC, come una AppImage normale.
//!
//! Restano sempre del PC le librerie legate al suo hardware o ai suoi servizi: driver
//! grafici (Mesa, NVIDIA, Vulkan, VA-API/VDPAU) e i client di JACK e PipeWire, che devono
//! essere della stessa versione del servizio in esecuzione.

use std::path::{Path, PathBuf};

/// Nel contenitore la scelta arriva con questa variabile ("1"/"0").
pub const ENV: &str = "COMPILA_INSTALLA_COMPATIBILITA";

/// Cartella dell'AppDir con glibc, caricatore e librerie di base.
pub const DIR: &str = "compat";
/// Errore di [`prepare`]: nell'AppDir ci sono solo script o programmi statici.
pub const NO_PROGRAMS: &str = "nessun programma a collegamento dinamico nell'AppDir";

const HOOK_NAME: &str = "compila-installa-00-compat.sh";
const FALLBACK: &str = "riserva";
const SHIM: &str = "libci-programma.so";
const SHIM_SRC: &str = include_str!("compat.c");
const REAL_SUFFIX: &str = ".ci-real";

/// Le librerie che fanno parte della glibc (oltre a libc.so.6 e al caricatore).
const GLIBC_FAMILY: &[&str] = &[
    "libc.so.6",
    "libm.so.6",
    "libmvec.so.1",
    "libpthread.so.0",
    "libdl.so.2",
    "librt.so.1",
    "libutil.so.1",
    "libanl.so.1",
    "libresolv.so.2",
    "libnsl.so.1",
    "libBrokenLocale.so.1",
    "libc_malloc_debug.so.0",
    "libthread_db.so.1",
    "libnss_files.so.2",
    "libnss_dns.so.2",
    "libnss_compat.so.2",
    "libnss_hesiod.so.2",
];

/// Opzione attiva? Predefinito: sì.
pub fn enabled() -> bool {
    match std::env::var(ENV).as_deref() {
        Ok("1") => true,
        Ok("0") => false,
        _ => crate::config::get_bool("compatibilita_massima", true),
    }
}

/// Librerie che restano sempre del PC: i driver grafici veri e propri (NVIDIA, CUDA, le
/// librerie dei fornitori di OpenGL/EGL come libGLX_mesa e libEGL_nvidia). Devono
/// combaciare con i driver installati.
fn host_only(name: &str) -> bool {
    const PREFIXES: &[&str] = &["libnvidia", "libcuda", "libGLX_", "libEGL_"];
    PREFIXES.iter().any(|p| name.starts_with(p))
}

/// Pezzi di un driver video (NVIDIA, CUDA, moduli VDPAU): un programma multimediale li cerca
/// per capire se la scheda c'è. Li porta il driver del PC, nell'AppImage non servono.
pub fn video_driver(name: &str) -> bool {
    host_only(name) || name.starts_with("libnvcuvid") || name.starts_with("libvdpau_")
}

/// Librerie che si usano del PC se ci sono e dall'AppImage solo se il PC non le ha, così il
/// programma parte comunque: i distributori di OpenGL/EGL/Vulkan (libglvnd, caricatore
/// Vulkan, che poi caricano i driver del PC), libgbm e libdrm (legati a Mesa), VA-API e
/// VDPAU, e i client di JACK e PipeWire (devono combaciare con il servizio in esecuzione).
fn host_preferred(name: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "libGL.",
        "libGLX.",
        "libGLdispatch",
        "libOpenGL",
        "libEGL.",
        "libGLES",
        "libvulkan",
        "libgbm",
        "libdrm",
        "libva.",
        "libva-",
        "libvdpau",
        "libjack",
        "libpipewire",
    ];
    PREFIXES.iter().any(|p| name.starts_with(p))
}

/// Informazioni minime da un file ELF a 64 o 32 bit: è un ELF, ha un interprete (cioè è
/// un programma a collegamento dinamico) e quale.
pub struct ElfInfo {
    pub interp: Option<String>,
    /// È per il processore di questo PC: i progetti possono contenere anche programmi già pronti
    /// a 32 bit (UNetbootin), che con questa glibc non partirebbero.
    pub native: bool,
}

pub fn elf_info(path: &Path) -> Option<ElfInfo> {
    let data = std::fs::read(path).ok()?;
    if data.len() < 0x34 || &data[..4] != b"\x7fELF" {
        return None;
    }
    let is64 = data[4] == 2;
    let le = data[5] == 1;
    let rd = |off: usize, n: usize| -> Option<u64> {
        let b = data.get(off..off + n)?;
        let mut v: u64 = 0;
        for i in 0..n {
            let byte = if le { b[n - 1 - i] } else { b[i] } as u64;
            v = (v << 8) | byte;
        }
        Some(v)
    };
    let (phoff, phentsize, phnum) = if is64 {
        (rd(0x20, 8)? as usize, rd(0x36, 2)? as usize, rd(0x38, 2)? as usize)
    } else {
        (rd(0x1c, 4)? as usize, rd(0x2a, 2)? as usize, rd(0x2c, 2)? as usize)
    };
    let mut interp = None;
    for i in 0..phnum {
        let ph = phoff + i * phentsize;
        if rd(ph, 4)? == 3 {
            let (off, size) = if is64 {
                (rd(ph + 8, 8)? as usize, rd(ph + 0x20, 8)? as usize)
            } else {
                (rd(ph + 4, 4)? as usize, rd(ph + 0x10, 4)? as usize)
            };
            let raw = data.get(off..off + size)?;
            let s = String::from_utf8_lossy(raw)
                .trim_end_matches('\0')
                .to_string();
            interp = Some(s);
        }
    }
    let native = is64 && rd(0x12, 2)? == if cfg!(target_arch = "aarch64") { 183 } else { 62 };
    Some(ElfInfo { interp, native })
}

/// Un programma (non una libreria) a collegamento dinamico.
fn is_program(rel: &Path, info: &ElfInfo) -> bool {
    let name = rel.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
    info.native && info.interp.is_some() && !name.contains(".so")
}

/// Versione della glibc in uso (es. "2.39").
pub fn glibc_version() -> Option<String> {
    let o = std::process::Command::new("getconf")
        .arg("GNU_LIBC_VERSION")
        .output()
        .ok()?;
    String::from_utf8_lossy(&o.stdout)
        .split_whitespace()
        .nth(1)
        .map(str::to_string)
}

/// Librerie (nome → percorso) che i file ELF dell'AppDir prendono fuori dall'AppDir.
fn outside_libs(appdir: &Path, ld_path: &str) -> Vec<(String, PathBuf)> {
    let compat = appdir.join(DIR);
    let files: Vec<PathBuf> = crate::slim::elf_files(appdir).into_iter().filter(|p| !p.starts_with(&compat)).collect();
    crate::slim::outside(&files, appdir, ld_path)
}

/// Cosa è stato preparato.
pub struct Prepared {
    pub glibc: String,
    pub libs: usize,
    pub fallback: usize,
    pub programs: usize,
    pub shim: bool,
}

/// Prepara l'AppDir (dopo che linuxdeploy ha messo le librerie): copia glibc, caricatore e
/// librerie di base in compat/, mette uno script d'avvio davanti a ogni programma e scrive
/// lo script che sceglie quale glibc usare. `nested` = sottocartelle con librerie.
pub fn prepare(appdir: &Path, ld_path: &str, nested: &[PathBuf]) -> Result<Prepared, String> {
    let compat = appdir.join(DIR);
    let _ = std::fs::remove_dir_all(&compat);
    std::fs::create_dir_all(&compat).map_err(|e| format!("cartella {DIR}: {e}"))?;
    let glibc = glibc_version().ok_or("versione della glibc sconosciuta (getconf)")?;
    // Programmi dell'AppDir (già avvolti da un giro precedente: si riparte dall'originale).
    let mut programs: Vec<(PathBuf, String)> = Vec::new();
    for rel in crate::package::list_files(appdir) {
        let p = appdir.join(&rel);
        if p.starts_with(&compat) || p.is_symlink() {
            continue;
        }
        let name = rel.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if name.ends_with(REAL_SUFFIX) {
            continue;
        }
        if let Some(info) = elf_info(&p)
            && is_program(&rel, &info)
        {
            programs.push((rel.clone(), info.interp.unwrap_or_default()));
        }
    }
    let Some(interp) = programs.iter().map(|(_, i)| i.clone()).find(|i| !i.is_empty()) else {
        return Err(NO_PROGRAMS.into());
    };
    let loader_name = Path::new(&interp)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or("caricatore senza nome")?;
    let loader_src = std::fs::canonicalize(&interp).map_err(|e| format!("{interp}: {e}"))?;
    std::fs::copy(&loader_src, compat.join(&loader_name))
        .map_err(|e| format!("copia di {interp}: {e}"))?;
    let mut libs = 0;
    let mut fallback = 0;
    // Tutta la famiglia della glibc, anche le parti che il programma non usa: le librerie
    // del PC caricate dal programma (driver grafici, moduli NSS) chiedono spesso libpthread,
    // libdl o librt, e quelle del PC non vanno con la glibc inclusa.
    let outside = outside_libs(appdir, ld_path);
    if let Some(dir) = outside
        .iter()
        .find(|(n, _)| n == "libc.so.6")
        .and_then(|(_, p)| std::fs::canonicalize(p).ok())
        .and_then(|p| p.parent().map(Path::to_path_buf))
    {
        for name in GLIBC_FAMILY {
            let src = dir.join(name);
            if let Ok(real) = std::fs::canonicalize(&src)
                && std::fs::copy(&real, compat.join(name)).is_ok()
            {
                libs += 1;
            }
        }
    }
    for (name, path) in outside {
        if host_only(&name) || name == loader_name || compat.join(&name).exists() {
            continue;
        }
        let real = std::fs::canonicalize(&path).unwrap_or(path);
        if host_preferred(&name) {
            let dir = compat.join(FALLBACK);
            if std::fs::create_dir_all(&dir).is_ok() && std::fs::copy(&real, dir.join(&name)).is_ok() {
                fallback += 1;
            }
        } else if std::fs::copy(&real, compat.join(&name)).is_ok() {
            libs += 1;
        }
    }
    // Librerie di riserva dell'AppImage normale (usr/lib/compila-installa-riserva): con la
    // glibc inclusa quelle di base si usano sempre, quelle video/audio solo se il PC non le ha.
    if let Ok(rd) = std::fs::read_dir(appdir.join(crate::package::FALLBACK_DIR)) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if host_only(&name) || compat.join(&name).exists() {
                continue;
            }
            if host_preferred(&name) {
                let dir = compat.join(FALLBACK);
                if std::fs::create_dir_all(&dir).is_ok() && std::fs::copy(e.path(), dir.join(&name)).is_ok() {
                    fallback += 1;
                }
            } else if std::fs::copy(e.path(), compat.join(&name)).is_ok() {
                libs += 1;
            }
        }
    }
    let apprun = appdir.join("AppRun");
    if let Ok(text) = std::fs::read_to_string(&apprun)
        && let Some(text) = linuxdeploy_apprun(&text)
    {
        let _ = std::fs::write(&apprun, text);
    }
    std::fs::write(compat.join("glibc-versione"), format!("{glibc}\n"))
        .map_err(|e| format!("glibc-versione: {e}"))?;
    let shim = build_shim(&compat);
    write_symbol_lists(appdir, &compat.join(FALLBACK));
    // Programmi da controllare all'avvio (percorso del programma vero, relativo all'AppDir).
    let list: String = programs
        .iter()
        .map(|(rel, _)| {
            let name = rel.file_name().unwrap().to_string_lossy();
            format!("{}\n", rel.with_file_name(format!(".{name}{REAL_SUFFIX}")).display())
        })
        .collect();
    let _ = std::fs::write(compat.join("programmi"), list);
    // Script d'avvio davanti a ogni programma.
    use std::os::unix::fs::PermissionsExt;
    for (rel, _) in &programs {
        let p = appdir.join(rel);
        let name = rel.file_name().unwrap().to_string_lossy().into_owned();
        let real_name = format!(".{name}{REAL_SUFFIX}");
        let real = p.with_file_name(&real_name);
        std::fs::rename(&p, &real).map_err(|e| format!("{}: {e}", p.display()))?;
        let depth = rel.components().count() - 1;
        let up = if depth == 0 {
            ".".to_string()
        } else {
            vec![".."; depth].join("/")
        };
        let text = wrapper_text(&real_name, &up, &loader_name);
        std::fs::write(&p, text).map_err(|e| format!("{}: {e}", p.display()))?;
        let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755));
    }
    let hooks = appdir.join("apprun-hooks");
    std::fs::create_dir_all(&hooks).map_err(|e| format!("apprun-hooks: {e}"))?;
    crate::package::write_hook(&hooks.join(HOOK_NAME), &hook_text(nested, &loader_name))
        .map_err(|e| format!("{HOOK_NAME}: {e}"))?;
    Ok(Prepared {
        glibc,
        libs,
        fallback,
        programs: programs.len(),
        shim,
    })
}

/// L'AppRun che linuxdeploy scrive con i plugin, corretto; `None` se è di altri.
/// Chiede bash: con «.» al posto di «source» basta /bin/sh (anche sulle distro senza bash, es.
/// Alpine). Elenca gli script uno per uno e quello della glibc non c'è, perché nasce dopo: deve
/// girare per primo, altrimenti gli altri impostano LD_PRELOAD e LD_LIBRARY_PATH con librerie
/// che la glibc del PC non sa caricare, e non parte più nemmeno /bin/sh.
fn linuxdeploy_apprun(text: &str) -> Option<String> {
    if !text.contains("autogenerated by linuxdeploy") || !text.starts_with("#!") {
        return None;
    }
    let mut out = String::from("#!/bin/sh\n");
    let mut first = !text.contains(HOOK_NAME);
    for l in text.lines().skip(1) {
        let script = l.strip_prefix("source ").or_else(|| l.strip_prefix(". "));
        if script.is_some() && std::mem::take(&mut first) {
            out.push_str(&format!(". \"$this_dir\"/apprun-hooks/\"{HOOK_NAME}\"\n"));
        }
        match script {
            Some(rest) => out.push_str(&format!(". {rest}\n")),
            None => out.push_str(&format!("{l}\n")),
        }
    }
    Some(out)
}

/// Nomi dei simboli in un elenco di `nm -D`, senza la versione.
fn symbol_names(text: &str) -> Vec<String> {
    text.lines().filter_map(|l| l.split_whitespace().last()).map(|s| s.split('@').next().unwrap_or(s).to_string()).collect()
}

/// Simboli dinamici che un file ELF definisce.
fn defined_symbols(path: &Path) -> Vec<String> {
    let Ok(o) = std::process::Command::new("nm").args(["-D", "--defined-only"]).arg(path).output() else {
        return vec![];
    };
    symbol_names(&String::from_utf8_lossy(&o.stdout))
}

/// Per ogni libreria di riserva, i simboli che i file dell'AppImage usano da lei
/// (riserva/<nome>.simboli): all'avvio dicono quale libreria del PC è troppo vecchia.
fn write_symbol_lists(appdir: &Path, fallback_dir: &Path) {
    let Ok(rd) = std::fs::read_dir(fallback_dir) else { return };
    let libs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.to_string_lossy().contains(".so")).collect();
    if libs.is_empty() {
        return;
    }
    let mut wanted: std::collections::HashSet<String> = std::collections::HashSet::new();
    let files: Vec<PathBuf> = crate::slim::elf_files(appdir).into_iter().filter(|p| !p.starts_with(fallback_dir)).collect();
    for text in crate::slim::undefined_symbols(&files) {
        wanted.extend(symbol_names(&text));
    }
    for lib in libs {
        let mut used: Vec<String> = defined_symbols(&lib).into_iter().filter(|s| wanted.contains(s)).collect();
        used.sort();
        used.dedup();
        let name = lib.file_name().unwrap().to_string_lossy().into_owned();
        let _ = std::fs::write(fallback_dir.join(format!("{name}.simboli")), used.join("\n") + "\n");
    }
}

/// Compila la libreria che mostra ai programmi il loro percorso vero (vedi compat.c).
fn build_shim(compat: &Path) -> bool {
    let Some(cc) = ["cc", "gcc", "clang"]
        .into_iter()
        .find(|c| crate::detect::which(c).is_some())
    else {
        return false;
    };
    let tmp = std::env::temp_dir().join(format!("compila-installa-compat-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp);
    let src = tmp.join("compat.c");
    let ok = std::fs::write(&src, SHIM_SRC).is_ok()
        && std::process::Command::new(cc)
            .args(["-shared", "-fPIC", "-O2", "-o"])
            .arg(compat.join(SHIM))
            .arg(&src)
            .arg("-ldl")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
    let _ = std::fs::remove_dir_all(&tmp);
    ok
}

/// Script al posto di ogni programma. Il programma vero ha un altro nome di file, ma deve ricevere
/// il suo come argv[0]: da lì GTK e Qt prendono la classe della finestra, con cui il desktop
/// ritrova l'icona. Il caricatore ha --argv0; `exec -a` c'è in bash e non nella sh di Debian.
fn wrapper_text(real_name: &str, up: &str, loader: &str) -> String {
    format!(
        r#"#!/bin/sh
# crogiolo: avvio con la glibc giusta («Massima compatibilità»)
_ci_d="$(dirname "$(readlink -f "$0")")"
_ci_root="$(cd "$_ci_d/{up}" && pwd -P)"
if [ "${{CI_COMPAT_DECISO:-}}" != "$_ci_root" ] && [ -f "$_ci_root/apprun-hooks/{HOOK_NAME}" ]; then
    APPDIR="$_ci_root"; export APPDIR
    . "$_ci_root/apprun-hooks/{HOOK_NAME}"
fi
if [ -n "${{CI_GLIBC_INCLUSA:-}}" ]; then
    CI_PROGRAMMA="$_ci_d/{real_name}"; CI_AVVIO="$_ci_d/$(basename "$0")"
    export CI_PROGRAMMA CI_AVVIO
    if [ -n "${{CI_PRELOAD:-}}" ]; then
        exec "$CI_COMPAT_DIR/{loader}" --library-path "$CI_LIBRERIE_INCLUSE" --preload "$CI_PRELOAD" --argv0 "$0" "$CI_PROGRAMMA" "$@"
    fi
    exec "$CI_COMPAT_DIR/{loader}" --library-path "$CI_LIBRERIE_INCLUSE" --argv0 "$0" "$CI_PROGRAMMA" "$@"
fi
if [ -n "${{BASH_VERSION:-}}" ]; then
    exec -a "$0" "$_ci_d/{real_name}" "$@"
elif [ -x /bin/bash ]; then
    exec /bin/bash -c 'exec -a "$0" "$@"' "$0" "$_ci_d/{real_name}" "$@"
fi
exec "$_ci_d/{real_name}" "$@"
"#
    )
}

fn hook_text(nested: &[PathBuf], loader: &str) -> String {
    let nested: String = nested
        .iter()
        .map(|d| format!(":$APPDIR/{}", d.display()))
        .collect();
    let clean = crate::package::RESERVE_CLEANUP;
    format!(
        r#"# crogiolo: «Massima compatibilità». Se la glibc del PC è più vecchia di quella
# inclusa nell'AppImage (o manca), i programmi partono con quella inclusa, attraverso il suo
# caricatore. Gira per primo: gli altri script, se la glibc inclusa è in uso, non toccano
# LD_LIBRARY_PATH e LD_PRELOAD (i programmi del PC devono usare le loro librerie).
# COMPILA_INSTALLA_GLIBC=inclusa|sistema forza la scelta.
if [ -d "$APPDIR/{DIR}" ]; then
    if [ "${{CI_COMPAT_DECISO:-}}" != "$APPDIR" ]; then
        CI_COMPAT_DECISO="$APPDIR"; export CI_COMPAT_DECISO
        unset CI_GLIBC_INCLUSA
        _ci_inclusa="$(cat "$APPDIR/{DIR}/glibc-versione" 2>/dev/null || true)"
        _ci_pc="$(getconf GNU_LIBC_VERSION 2>/dev/null | awk '{{print $2}}' || true)"
        _ci_usa=""
        case "${{COMPILA_INSTALLA_GLIBC:-}}" in
            inclusa) _ci_usa=1 ;;
            sistema) ;;
            *)
                if [ -z "$_ci_pc" ]; then
                    _ci_usa=1
                elif [ -n "$_ci_inclusa" ] && awk -v a="$_ci_pc" -v b="$_ci_inclusa" \
                    'BEGIN {{ split(a, x, "."); split(b, y, "."); exit !((x[1] + 0 < y[1] + 0) || (x[1] + 0 == y[1] + 0 && x[2] + 0 < y[2] + 0)) }}'; then
                    _ci_usa=1
                fi
                ;;
        esac
        if [ -n "$_ci_usa" ]; then
            CI_GLIBC_INCLUSA=1
            CI_COMPAT_DIR="$APPDIR/{DIR}"
            # Client JACK di PipeWire scelto dallo script «zz-jack», che può essere già passato.
            CI_LIBRERIE_INCLUSE="${{CI_JACK_CARTELLA:+$CI_JACK_CARTELLA:}}$APPDIR/{DIR}:$APPDIR/usr/lib{nested}"
{clean}
            # Librerie di riserva (video, audio): solo quelle che il PC non ha.
            if [ -d "$APPDIR/{DIR}/{FALLBACK}" ]; then
                _ci_cache="$( (/sbin/ldconfig -p || /usr/sbin/ldconfig -p || ldconfig -p) 2>/dev/null || true)"
                _ci_dir=""
                for _ci_f in "$APPDIR/{DIR}/{FALLBACK}"/*.so*; do
                    [ -e "$_ci_f" ] || continue
                    _ci_n="${{_ci_f##*/}}"
                    if ! printf '%s\n' "$_ci_cache" | grep -q "^[[:space:]]*$_ci_n "; then
                        if [ -z "$_ci_dir" ]; then
                            _ci_dir="$(mktemp -d "${{TMPDIR:-/tmp}}/compila-installa-riserva.XXXXXX" || true)"
                            [ -n "$_ci_dir" ] || break
                        fi
                        ln -sf "$_ci_f" "$_ci_dir/$_ci_n" || true
                    fi
                done
                # Quelle che il PC ha ma più vecchie di quelle usate dal programma (gli mancano
                # funzioni): si controlla con il caricatore incluso e si usano quelle dell'AppImage.
                _ci_giri=0
                while [ "$_ci_giri" -lt 3 ]; do
                    _ci_giri=$((_ci_giri + 1))
                    _ci_mancanti=""
                    while IFS= read -r _ci_p; do
                        [ -n "$_ci_p" ] && [ -f "$APPDIR/$_ci_p" ] || continue
                        _ci_mancanti="$_ci_mancanti $(LD_TRACE_LOADED_OBJECTS=1 LD_WARN=yes LD_BIND_NOW=yes \
                            "$APPDIR/{DIR}/{loader}" --library-path "$CI_LIBRERIE_INCLUSE${{_ci_dir:+:$_ci_dir}}" \
                            "$APPDIR/$_ci_p" 2>&1 | sed -n 's/^.*undefined symbol: \([^[:space:]]*\).*$/\1/p' || true)"
                    done < "$APPDIR/{DIR}/programmi"
                    _ci_nuove=""
                    for _ci_s in $_ci_mancanti; do
                        for _ci_f in "$APPDIR/{DIR}/{FALLBACK}"/*.simboli; do
                            [ -f "$_ci_f" ] && grep -qx "$_ci_s" "$_ci_f" || continue
                            _ci_n="${{_ci_f##*/}}"; _ci_n="${{_ci_n%.simboli}}"
                            if [ -z "$_ci_dir" ]; then
                                _ci_dir="$(mktemp -d "${{TMPDIR:-/tmp}}/compila-installa-riserva.XXXXXX" || true)"
                                [ -n "$_ci_dir" ] || break
                            fi
                            if [ ! -e "$_ci_dir/$_ci_n" ]; then
                                ln -sf "$APPDIR/{DIR}/{FALLBACK}/$_ci_n" "$_ci_dir/$_ci_n" || true
                                _ci_nuove=1
                            fi
                        done
                    done
                    [ -n "$_ci_nuove" ] || break
                done
                [ -n "$_ci_dir" ] && CI_LIBRERIE_INCLUSE="$CI_LIBRERIE_INCLUSE:$_ci_dir"
            fi
            CI_PRELOAD=""
            [ -f "$APPDIR/{DIR}/{SHIM}" ] && CI_PRELOAD="$APPDIR/{DIR}/{SHIM}"
            [ -f "$APPDIR/usr/lib/compila-installa-percorsi.so" ] && \
                CI_PRELOAD="${{CI_PRELOAD:+$CI_PRELOAD:}}$APPDIR/usr/lib/compila-installa-percorsi.so"
            export CI_GLIBC_INCLUSA CI_COMPAT_DIR CI_LIBRERIE_INCLUSE CI_PRELOAD
        fi
    fi
    if [ -n "${{CI_GLIBC_INCLUSA:-}}" ]; then
        unset LD_LIBRARY_PATH LD_PRELOAD
    fi
fi
unset _ci_inclusa _ci_pc _ci_usa _ci_cache _ci_dir _ci_f _ci_n _ci_giri _ci_mancanti _ci_p _ci_s _ci_nuove
true
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn librerie_del_pc() {
        assert!(!host_only("libGL.so.1") && host_preferred("libGL.so.1"));
        assert!(host_only("libGLX_mesa.so.0") && host_only("libnvidia-glcore.so.550"));
        assert!(host_preferred("libvulkan.so.1") && host_preferred("libgbm.so.1"));
        assert!(!host_only("libva-drm.so.2") && host_preferred("libva-drm.so.2"));
        assert!(host_preferred("libjack.so.0") && host_preferred("libdrm.so.2"));
        assert!(!host_only("libc.so.6"));
        assert!(video_driver("libvdpau_nvidia.so") && video_driver("libnvcuvid.so.1") && video_driver("libcuda.so.1"));
        assert!(!video_driver("libvdpau.so.1") && !video_driver("libva.so.2"));
        assert!(!host_only("libvalidate.so.1"));
        assert!(!host_only("libX11.so.6"));
    }

    #[test]
    fn cartelle_dei_vecchi_avvii_tolte() {
        let d = std::env::temp_dir().join(format!("ci-riserva-vecchia-{}", std::process::id()));
        let (old, live) = (d.join("compila-installa-riserva.a"), d.join("compila-installa-riserva.b"));
        for x in [&old, &live] {
            std::fs::create_dir_all(x).unwrap();
        }
        std::os::unix::fs::symlink("/non/esiste/libz.so.1", old.join("libz.so.1")).unwrap();
        std::os::unix::fs::symlink("/bin/sh", live.join("libz.so.1")).unwrap();
        let hook = hook_text(&[], "ld.so");
        assert!(hook.contains(crate::package::RESERVE_CLEANUP));
        std::fs::write(d.join("hook.sh"), hook).unwrap();
        let run = |args: &[&str]| std::process::Command::new("sh").args(args).env("TMPDIR", &d).status().unwrap().success();
        assert!(run(&["-n", &d.join("hook.sh").display().to_string()]));
        assert!(run(&["-ec", crate::package::RESERVE_CLEANUP]));
        assert!(!old.exists() && live.exists());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn script_della_glibc_per_primo() {
        let t = "#! /usr/bin/env bash\n\n# autogenerated by linuxdeploy\nset -e\nthis_dir=x\n\nsource \"$this_dir\"/apprun-hooks/\"a.sh\"\nsource \"$this_dir\"/apprun-hooks/\"b.sh\"\n\nexec \"$this_dir\"/AppRun.wrapped \"$@\"\n";
        let new = linuxdeploy_apprun(t).unwrap();
        let scripts: Vec<&str> = new.lines().filter(|l| l.starts_with(". ")).collect();
        assert_eq!(scripts.len(), 3);
        assert!(scripts[0].contains(HOOK_NAME) && scripts[1].contains("a.sh") && new.starts_with("#!/bin/sh\n"));
        // Una seconda volta non cambia niente; quello di altri resta com'è.
        assert_eq!(linuxdeploy_apprun(&new).as_deref(), Some(new.as_str()));
        assert_eq!(linuxdeploy_apprun("#!/bin/sh\nexec x\n"), None);
    }

    #[test]
    fn nome_del_programma_all_avvio() {
        use std::os::unix::fs::PermissionsExt;
        let d = std::env::temp_dir().join(format!("ci-argv0-{}", std::process::id()));
        std::fs::create_dir_all(d.join("usr/bin")).unwrap();
        let run = d.join("usr/bin/prova uno");
        std::fs::copy(std::fs::canonicalize("/bin/cat").unwrap(), d.join("usr/bin/.prova uno.ci-real")).unwrap();
        std::fs::write(&run, wrapper_text(".prova uno.ci-real", "../..", "ld.so")).unwrap();
        std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o755)).unwrap();
        for sh in ["/bin/sh", "/bin/bash"].iter().filter(|s| Path::new(s).exists()) {
            let o = std::process::Command::new(sh)
                .arg(&run)
                .args(["/proc/self/cmdline", "/dev/null"])
                .env_remove("CI_GLIBC_INCLUSA")
                .output()
                .unwrap();
            assert_eq!(
                String::from_utf8_lossy(&o.stdout),
                format!("{}\0/proc/self/cmdline\0/dev/null\0", run.display()),
                "{sh}: {}",
                String::from_utf8_lossy(&o.stderr)
            );
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn interprete_di_un_programma() {
        let sh = Path::new("/bin/sh");
        let info = elf_info(&std::fs::canonicalize(sh).unwrap()).unwrap();
        assert!(info.native && info.interp.unwrap().contains("ld-"));
        // Un programma a 32 bit già pronto nel progetto non si tocca.
        let d = std::env::temp_dir().join(format!("ci-elf32-{}", std::process::id()));
        let mut b = vec![0u8; 0x40];
        b[..6].copy_from_slice(b"\x7fELF\x01\x01");
        b[0x12] = 3;
        std::fs::write(&d, &b).unwrap();
        assert!(!elf_info(&d).unwrap().native);
        std::fs::remove_file(&d).unwrap();
        assert!(elf_info(Path::new("/etc/hostname")).is_none());
    }
}

#[cfg(test)]
mod real {
    use super::*;

    /// Prepara un AppDir di prova in CI_COMPAT_DIR con i programmi di CI_COMPAT_BIN
    /// (separati da «:»), da avviare poi con AppDir/AppRun <programma> su un'altra distro.
    #[test]
    #[ignore]
    fn appdir_di_prova() {
        let dir = PathBuf::from(std::env::var("CI_COMPAT_DIR").unwrap());
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("usr/bin")).unwrap();
        for b in std::env::var("CI_COMPAT_BIN").unwrap().split(':') {
            let p = Path::new(b);
            std::fs::copy(p, dir.join("usr/bin").join(p.file_name().unwrap())).unwrap();
        }
        let p = prepare(&dir, "", &[]).unwrap();
        eprintln!("glibc {} librerie {} programmi {} shim {}", p.glibc, p.libs, p.programs, p.shim);
        let apprun = "#!/bin/sh\nthis_dir=\"$(dirname \"$(readlink -f \"$0\")\")\"\nexport APPDIR=\"$this_dir\"\nfor h in \"$this_dir\"/apprun-hooks/*.sh; do . \"$h\"; done\np=\"$1\"; shift\nexec \"$this_dir/usr/bin/$p\" \"$@\"\n";
        std::fs::write(dir.join("AppRun"), apprun).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.join("AppRun"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}
