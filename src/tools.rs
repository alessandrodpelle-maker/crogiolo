//! Strumenti di compilazione troppo vecchi (meson, cmake, ninja): nel contenitore si
//! installa una versione più nuova da PyPI in un ambiente Python a parte, e si mette in
//! /usr/local/bin (che nel PATH viene prima di /usr/bin). La distro non viene toccata.
//! Sul PC dell'utente non si fa: lì si spiega soltanto.

use crate::runner::{Ctx, Step, run_steps};

const VENV: &str = "/opt/compila-installa-strumenti";

/// Strumento troppo vecchio riconosciuto nell'uscita della configurazione: nome del
/// pacchetto PyPI e versione minima chiesta.
pub fn too_old(output: &[String]) -> Option<(&'static str, String)> {
    for l in output {
        let t = l.trim_start_matches(['│', ' ']);
        // meson: «Meson version is 0.61.2 but project requires >=1.3.0»
        if let Some(r) = t.split("Meson version is ").nth(1)
            && let Some(need) = r.split("requires").nth(1)
        {
            let v = clean_version(need);
            if !v.is_empty() {
                return Some(("meson", v));
            }
        }
        // cmake: «CMake 3.25 or higher is required.  You are running version 3.22.1»
        if t.starts_with("CMake ") && t.contains("or higher is required") {
            let v = clean_version(t.trim_start_matches("CMake "));
            if !v.is_empty() {
                return Some(("cmake", v));
            }
        }
        // ninja: «ninja: error: ... requires ninja 1.10» / meson: «Ninja version is too old»
        if (t.contains("ninja version") && t.contains("too old")) || t.contains("Could not detect Ninja v1.") {
            let v = t.split("v1.").nth(1).map(|r| format!("1.{}", clean_version(r))).unwrap_or_else(|| "1.10".into());
            return Some(("ninja", v));
        }
    }
    None
}

fn clean_version(s: &str) -> String {
    s.trim_start_matches(['>', '=', ' ', '\''])
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect::<String>()
        .trim_end_matches('.')
        .to_string()
}

/// Installa lo strumento più nuovo (solo nel contenitore). Vero se ora c'è.
pub fn install_newer(tool: &str, need: &str, ctx: &Ctx) -> bool {
    if !crate::container::inside() {
        return false;
    }
    let pm = crate::pkgmgr::current();
    let base: Vec<String> = ["python3", "python3-venv", "python3-pip"].iter().map(|s| s.to_string()).collect();
    let missing = pm.missing(&pm.available(&base));
    let mut steps = Vec::new();
    if !missing.is_empty() {
        steps.push(Step::root("Python per gli strumenti di compilazione", pm.install_cmd(&missing), None));
    }
    let venv_python = format!("{VENV}/bin/python3");
    if !std::path::Path::new(&venv_python).exists() {
        steps.push(Step::root(
            "Ambiente per gli strumenti di compilazione",
            // Con i moduli Python della distro: i progetti meson li usano nei loro script
            // (jinja2, mako…) e meson gira con l'interprete di questo ambiente.
            vec!["python3".into(), "-m".into(), "venv".into(), "--system-site-packages".into(), VENV.into()],
            None,
        ));
    }
    steps.push(Step::root(
        &format!("Installazione di {tool} {need} o più recente (da PyPI)"),
        vec![
            venv_python,
            "-m".into(),
            "pip".into(),
            "install".into(),
            "--disable-pip-version-check".into(),
            "--upgrade".into(),
            format!("{tool}>={need}"),
        ],
        None,
    ));
    // /usr/local/bin viene prima di /usr/bin: lo usano sia il progetto sia le librerie
    // ricompilate con le regole della distro.
    steps.push(Step::root(
        &format!("{tool} più recente nel PATH"),
        vec!["ln".into(), "-sf".into(), format!("{VENV}/bin/{tool}"), format!("/usr/local/bin/{tool}")],
        None,
    ));
    run_steps(&steps, ctx)
}

/// Riconosce uno strumento troppo vecchio e, nel contenitore, lo aggiorna. `tried` evita
/// di riprovare lo stesso strumento. Vero se conviene riprovare.
pub fn fix(output: &[String], tried: &mut Vec<String>, ctx: &Ctx) -> bool {
    let Some((tool, need)) = too_old(output) else { return false };
    if tried.iter().any(|t| t == tool) {
        return false;
    }
    tried.push(tool.to_string());
    ctx.line("");
    ctx.line(format!(
        "▶ {tool} di {} è troppo vecchio (serve almeno la {need}): installo la versione più recente \
         da PyPI solo nel contenitore, e riprovo.",
        crate::versions::distro_name()
    ));
    if install_newer(tool, &need, ctx) {
        return true;
    }
    if !crate::container::inside() {
        ctx.line(format!(
            "  Sul PC non installo strumenti fuori dalla distro: per questo progetto serve {tool} {need} o più recente \
             (es. «pipx install {tool}»), oppure crea un'AppImage nel contenitore con una base più nuova."
        ));
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn l(s: &str) -> Vec<String> {
        vec![s.to_string()]
    }

    #[test]
    fn strumenti_troppo_vecchi() {
        assert_eq!(
            too_old(&l("│ ../meson.build:1:0: ERROR: Meson version is 0.61.2 but project requires >=1.3.0")),
            Some(("meson", "1.3.0".to_string()))
        );
        assert_eq!(
            too_old(&l("  CMake 3.25 or higher is required.  You are running version 3.22.1")),
            Some(("cmake", "3.25".to_string()))
        );
        assert_eq!(too_old(&l("error: something else")), None);
        assert!(crate::deps::is_relevant("│ ../meson.build:1:0: ERROR: Meson version is 0.61.2 but project requires >=1.3.0"));
        assert!(crate::deps::is_relevant("  CMake 3.25 or higher is required.  You are running version 3.22.1"));
    }
}
