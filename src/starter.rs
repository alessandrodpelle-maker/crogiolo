//! Lo script di avvio che la distro scrive per un programma («Exec=din-wrapper» nel suo
//! .desktop): prepara la cartella personale con i dati iniziali e poi avvia il programma vero.
//! Il progetto non ce l'ha, e senza il programma si chiude subito. Si usa solo se l'avvio
//! normale non riesce; i percorsi della distro diventano quelli del programma impacchettato.

use std::path::{Path, PathBuf};

const PREFIX: &str = "usr/local";

/// Nomi degli script che i .desktop della distro avviano e che stanno nella cartella «debian».
fn scripts(deb: &Path) -> Vec<(String, String)> {
    let files: Vec<PathBuf> = std::fs::read_dir(deb).into_iter().flatten().flatten().map(|e| e.path()).collect();
    let mut out = Vec::new();
    for d in files.iter().filter(|p| p.extension().is_some_and(|x| x == "desktop")) {
        let text = std::fs::read_to_string(d).unwrap_or_default();
        let Some(exec) = text.lines().find_map(|l| l.strip_prefix("Exec=")) else { continue };
        let name = exec.split_whitespace().next().unwrap_or("").rsplit('/').next().unwrap_or("").to_string();
        if name.is_empty() || out.iter().any(|(n, _)| *n == name) {
            continue;
        }
        let Ok(script) = std::fs::read_to_string(deb.join(&name)) else { continue };
        let first = script.lines().next().unwrap_or("");
        if first.starts_with("#!") && first.ends_with("sh") {
            out.push((name, script));
        }
    }
    out
}

fn is_path_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "._+-".contains(c)
}

/// Il comando di dpkg che comincia in `cmd` finisce qui.
fn command_end(cmd: &str) -> usize {
    let mut quote = None;
    for (i, c) in cmd.char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '\'' || c == '"' => quote = Some(c),
            None if "|;&)`\n".contains(c) || c == '>' || c == '2' && cmd[i..].starts_with("2>") => return i,
            None => {}
        }
    }
    cmd.len()
}

/// Lo script adattato, con il programma vero che avvia. `have` dice se un file c'è nel pacchetto
/// (percorso relativo al prefisso). None se non avvia un programma del pacchetto.
fn adapt(script: &str, version: &str, have: &dyn Fn(&str) -> bool) -> Option<(String, String)> {
    let mut program = None;
    let mut text = String::new();
    let mut rest = script;
    while let Some(i) = rest.find("/usr/") {
        let inside_word = rest[..i].chars().next_back().is_some_and(|c| is_path_char(c) || c == '/');
        text.push_str(&rest[..i]);
        rest = &rest[i + "/usr/".len()..];
        let name = |r: &str, dir: &str| r.strip_prefix(dir).map(|r| r.chars().take_while(|c| is_path_char(*c)).collect::<String>()).filter(|n| !n.is_empty());
        let mut ours = false;
        for dir in ["bin/", "games/", "share/", "lib/"] {
            let Some(n) = name(rest, dir) else { continue };
            ours = !inside_word && have(&format!("{dir}{n}"));
            if ours && matches!(dir, "bin/" | "games/") {
                program = Some(n);
            }
        }
        text.push_str(if ours { "$_ci_usr/" } else { "/usr/" });
    }
    text.push_str(rest);
    let program = program?;
    // «dpkg -s programma»: su un altro PC il pacchetto non è installato, o non c'è dpkg.
    let mut out = String::new();
    let mut rest = text.as_str();
    while let Some(i) = rest.find("dpkg") {
        let word = !rest[..i].chars().next_back().is_some_and(|c| is_path_char(c) || c == '/' || c == '$');
        let len = command_end(&rest[i..]);
        let cmd = &rest[i..i + len];
        let args: Vec<&str> = cmd.split_whitespace().collect();
        let answer = match args.first() {
            _ if !word => None,
            Some(&"dpkg") if args.iter().any(|a| matches!(*a, "-s" | "--status")) => {
                Some(format!("printf 'Package: {program}\\nStatus: install ok installed\\nVersion: {version}\\n' "))
            }
            Some(&"dpkg-query") if cmd.contains("Version") => Some(format!("echo '{version}' ")),
            _ => None,
        };
        out.push_str(&rest[..i]);
        match answer {
            Some(a) => {
                out.push_str(&a);
                rest = &rest[i + len..];
            }
            None => {
                out.push_str("dpkg");
                rest = &rest[i + 4..];
            }
        }
    }
    out.push_str(rest);
    let (first, body) = out.split_once('\n')?;
    Some((
        format!("{first}\n# Script di avvio della distro, adattato da Crogiolo.\n_ci_usr=\"$(dirname \"$(dirname \"$(readlink -f \"$0\")\")\")\"\n{body}"),
        program,
    ))
}

/// Aggiunge allo staging gli script di avvio della distro e li fa partire dal menù al posto del
/// programma. Ritorna i nomi aggiunti.
pub fn add(deb: &Path, version: &str, root: &Path) -> Vec<String> {
    use std::os::unix::fs::PermissionsExt;
    let usr = root.join(PREFIX);
    let mut added = Vec::new();
    for (name, script) in scripts(deb) {
        let to = usr.join("bin").join(&name);
        if to.symlink_metadata().is_ok() {
            continue;
        }
        let Some((text, program)) = adapt(&script, version, &|p| usr.join(p).exists()) else { continue };
        let apps = usr.join("share/applications");
        let mut menus = 0;
        for d in std::fs::read_dir(&apps).into_iter().flatten().flatten().map(|e| e.path()) {
            let Ok(t) = std::fs::read_to_string(&d) else { continue };
            let new: String = t
                .lines()
                .map(|l| match l.strip_prefix("Exec=").and_then(|v| Some((v.split_whitespace().next()?, v))) {
                    Some((w, v)) if w.rsplit('/').next() == Some(program.as_str()) => format!("Exec={name}{}\n", &v[v.find(w).unwrap_or(0) + w.len()..]),
                    _ => format!("{l}\n"),
                })
                .collect();
            if new.trim_end() != t.trim_end() && std::fs::write(&d, new).is_ok() {
                menus += 1;
            }
        }
        if menus > 0
            && std::fs::create_dir_all(usr.join("bin")).is_ok()
            && std::fs::write(&to, text).is_ok()
            && std::fs::set_permissions(&to, std::fs::Permissions::from_mode(0o755)).is_ok()
        {
            added.push(name);
        }
    }
    added
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_di_avvio_della_distro() {
        let d = std::env::temp_dir().join(format!("ci-starter-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let (deb, usr) = (d.join("debian"), d.join("root/usr/local"));
        for p in [&deb, &usr.join("bin"), &usr.join("share/prog/base"), &usr.join("share/applications")] {
            std::fs::create_dir_all(p).unwrap();
        }
        std::fs::write(usr.join("bin/prog"), "").unwrap();
        std::fs::write(usr.join("share/applications/prog.desktop"), "[Desktop Entry]\nName=P\nExec=prog %f\n").unwrap();
        std::fs::write(deb.join("prog.desktop"), "[Desktop Entry]\nExec=prog-avvio\n").unwrap();
        std::fs::write(
            deb.join("prog-avvio"),
            "#!/bin/sh\nset -e\nV=$(dpkg -s prog 2>/dev/null | grep Version | cut -d' ' -f2 | cut -d- -f1)\nW=`dpkg-query -W -f='${Version}' prog`\necho \"$V\" \"$W\"\nls /usr/share/prog\nls -d /usr/share\nexec /usr/bin/prog \"$@\"\n",
        )
        .unwrap();
        assert_eq!(add(&deb, "1.2-3", &d.join("root")), ["prog-avvio"]);
        assert!(std::fs::read_to_string(usr.join("share/applications/prog.desktop")).unwrap().contains("Exec=prog-avvio %f\n"));
        let t = std::fs::read_to_string(usr.join("bin/prog-avvio")).unwrap();
        assert!(t.contains("ls $_ci_usr/share/prog\nls -d /usr/share\nexec $_ci_usr/bin/prog"), "{t}");
        std::fs::write(usr.join("bin/prog"), "#!/bin/sh\necho parte $1\n").unwrap();
        std::process::Command::new("chmod").arg("+x").arg(usr.join("bin/prog")).status().unwrap();
        let o = std::process::Command::new(usr.join("bin/prog-avvio")).arg("x").output().unwrap();
        assert_eq!(String::from_utf8_lossy(&o.stdout), "1.2 1.2-3\nbase\n/usr/share\nparte x\n", "{t}");
        // La seconda volta non c'è altro da fare.
        assert!(add(&deb, "1.2-3", &d.join("root")).is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }
}
