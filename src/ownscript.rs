//! Lo script di compilazione che certi progetti portano con sé («build.sh --auto»). Sa quali
//! opzioni di CMake servono davvero e scarica le librerie, nella versione giusta, che nessuna
//! distro ha (la Skia di Aseprite). Si esegue con un finto cmake che annota le opzioni e si
//! ferma lì: la compilazione la fa l'app, come sempre.

use std::path::Path;

use crate::runner::{Ctx, Step, run_steps};

/// Opzioni con cui questi script lavorano senza fare domande.
const UNATTENDED: [&str; 5] = ["--auto", "--unattended", "--non-interactive", "--noninteractive", "--batch"];
/// Opzioni per non avviare il programma alla fine.
const NO_RUN: [&str; 3] = ["--norun", "--no-run", "--build-only"];

/// Cartella di lavoro, tra quelle dell'app che si tolgono con la pulizia: ciò che lo script
/// scarica resta lì e non si riscarica.
const FOLDER: &str = "_build-ci-altro/opzioni";

/// $CI_CMAKE: quello vero. $CI_OPZIONI: il file dove scrivere una riga per argomento.
const FAKE_CMAKE: &str = r#"#!/bin/sh
for a in "$@"; do
    case "$a" in
        --version|-version|--help*|-E|-P) exec "$CI_CMAKE" "$@" ;;
        --build|--install|--open) exit 1 ;;
    esac
done
[ -s "$CI_OPZIONI" ] || printf '%s\n' "$@" > "$CI_OPZIONI"
exit 1
"#;

/// Argomenti per lanciare lo script, se è uno di quelli che si possono usare.
fn arguments(text: &str) -> Option<Vec<&'static str>> {
    let accepts = |o: &&&str| [format!("\"{o}\""), format!("'{o}'"), format!("{o})")].iter().any(|k| text.contains(k.as_str()));
    let configures = text.lines().filter(|l| !l.trim_start().starts_with('#')).any(|l| l.contains("cmake ")) && text.contains("-D");
    if !configures || text.contains("sudo ") {
        return None;
    }
    let auto = UNATTENDED.iter().find(accepts)?;
    Some(std::iter::once(auto).chain(NO_RUN.iter().find(accepts)).copied().collect())
}

/// Le definizioni da passare a CMake: tipo di compilazione, cartelle e compilatori li sceglie l'app.
fn definitions(recorded: &str) -> Vec<String> {
    const OURS: [&str; 5] = ["CMAKE_BUILD_TYPE", "CMAKE_INSTALL_PREFIX", "CMAKE_C_COMPILER", "CMAKE_CXX_COMPILER", "CMAKE_OSX"];
    let mut out: Vec<String> = Vec::new();
    let mut lines = recorded.lines();
    while let Some(l) = lines.next() {
        let Some(d) = l.strip_prefix("-D") else { continue };
        let d = if d.is_empty() { lines.next().unwrap_or("") } else { d };
        if d.contains('=') && !OURS.iter().any(|o| d.starts_with(o)) {
            out.push(format!("-D{d}"));
        }
    }
    out
}

/// Opzioni di CMake volute dallo script del progetto. Vuoto se non ne ha uno adatto.
pub fn cmake_options(dir: &Path, ctx: &Ctx) -> Vec<String> {
    let Some(cmake) = crate::detect::which("cmake") else { return vec![] };
    let mut scripts: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "sh") && p.is_file())
        .collect();
    scripts.sort();
    let found = scripts.iter().find_map(|p| {
        let text = std::fs::read_to_string(p).ok()?;
        Some((p.file_name()?.to_string_lossy().to_string(), arguments(&text)?))
    });
    let Some((script, args)) = found else { return vec![] };
    let work = dir.join(FOLDER);
    let bin = work.join(".ci-bin");
    let list = work.join(".ci-opzioni");
    let _ = std::fs::remove_file(&list);
    // Lo script lavora in una cartella di collegamenti ai sorgenti: quello che crea resta lì.
    let ready = std::fs::create_dir_all(&bin).is_ok() && {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let n = e.file_name();
            if !n.to_string_lossy().starts_with("_build-ci") && !n.to_string_lossy().starts_with("_pkg-ci") {
                let _ = std::os::unix::fs::symlink(e.path(), work.join(n));
            }
        }
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(bin.join("cmake"), FAKE_CMAKE).is_ok()
            && std::fs::set_permissions(bin.join("cmake"), std::fs::Permissions::from_mode(0o755)).is_ok()
    };
    if !ready {
        return vec![];
    }
    ctx.line("");
    ctx.line(format!("▶ Il progetto ha un suo script di compilazione ({script}): gli chiedo le opzioni giuste e le librerie che scarica da sé."));
    let command = format!("timeout 1200 bash ./{script} {} </dev/null; true", args.join(" "));
    let step = Step::user("Opzioni dallo script del progetto", "sh", vec!["-c".into(), command], Some(work.clone()))
        .env("CI_CMAKE", &cmake.display().to_string())
        .env("CI_OPZIONI", &list.display().to_string())
        .prepend_path(bin);
    if !run_steps(&[step], ctx) {
        return vec![];
    }
    let options = definitions(&std::fs::read_to_string(&list).unwrap_or_default());
    if options.is_empty() {
        ctx.line("  Lo script non ne ha date: vado avanti con quelle normali.");
    } else {
        ctx.line(format!("  Opzioni del progetto: {}", options.join(" ")));
    }
    options
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_che_si_possono_usare() {
        let t = "if [ \"$1\" == \"--auto\" ] ; then\n shift\nfi\nif [ \"$1\" == \"--norun\" ] ; then\nfi\ncmake -B b -S . \\\n -DLAF_BACKEND=skia\n";
        assert_eq!(arguments(t), Some(vec!["--auto", "--norun"]));
        // Fa domande, o chiede la password: no.
        assert_eq!(arguments("read x\ncmake -DX=1 ..\n"), None);
        assert_eq!(arguments(&format!("{t}sudo make install\n")), None);
        assert_eq!(arguments("case $1 in --auto) a=1;; esac\nmake\n"), None);
    }

    #[test]
    fn definizioni_annotate() {
        let t = "-B\n/x/build\n-S\n/x\n-G\nNinja\n-DCMAKE_BUILD_TYPE=RelWithDebInfo\n-DLAF_BACKEND=skia\n-D\nSKIA_DIR=/x/con spazi/skia\n-DSENZA\n";
        assert_eq!(definitions(t), ["-DLAF_BACKEND=skia", "-DSKIA_DIR=/x/con spazi/skia"]);
    }

    #[test]
    fn script_eseguito_con_il_finto_cmake() {
        if crate::detect::which("cmake").is_none() || crate::detect::which("bash").is_none() {
            return;
        }
        let d = std::env::temp_dir().join(format!("ci-script-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            d.join("build.sh"),
            "[ \"$1\" == \"--auto\" ] || exit 1\nmkdir -p .deps/lib\ncmake --version >/dev/null || exit 1\ncmake -B b -DLIB_DIR=\"$PWD/.deps/lib\" .. | tee log\ncmake --build b\n",
        )
        .unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let ctx = Ctx::new(tx, std::sync::Arc::default());
        let o = cmake_options(&d, &ctx);
        assert_eq!(o.len(), 1, "{o:?}");
        assert!(Path::new(o[0].strip_prefix("-DLIB_DIR=").unwrap()).is_dir());
        assert!(!d.join(".deps").exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
