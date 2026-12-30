//! AppImage che AppImageLauncher (normale e Lite) sa integrare nel menù.
//!
//! La libreria di AppImageLauncher legge l'AppImage senza avviarla: la versione stabile (2.2.0)
//! conosce solo le compressioni gzip e xz, e tutte le versioni saltano senza dire nulla
//! un'AppImage il cui .desktop principale è nascosto dal menù.

use std::path::Path;

use crate::package::desktop_value;

/// Chiavi del .desktop che fanno saltare l'integrazione (o la rendono invisibile nel menù).
const BLOCKERS: &[(&str, &str)] = &[("NoDisplay", "true"), ("Hidden", "true"), ("X-AppImage-Integrate", "false")];

/// Righe del .desktop che impediscono l'integrazione, con il loro valore.
fn blockers(text: &str) -> Vec<String> {
    BLOCKERS
        .iter()
        .filter(|(k, bad)| desktop_value(text, k).is_some_and(|v| v.eq_ignore_ascii_case(bad)))
        .map(|(k, bad)| format!("{k}={bad}"))
        .collect()
}

/// Il .desktop del programma scelto senza le righe che lo nascondono, e quali erano.
/// None se va già bene. Tocca solo la sezione principale.
pub fn unhide(text: &str) -> Option<(String, Vec<String>)> {
    let found = blockers(text);
    if found.is_empty() {
        return None;
    }
    let mut main = false;
    let mut out = String::with_capacity(text.len());
    for l in text.lines() {
        let t = l.trim();
        if t.starts_with('[') {
            main = t == "[Desktop Entry]";
        }
        let key = t.split('=').next().unwrap_or("").trim_end();
        if main && BLOCKERS.iter().any(|(k, _)| *k == key) {
            continue;
        }
        out.push_str(l);
        out.push('\n');
    }
    Some((out, found))
}

/// StartupWMClass per il .desktop che non lo dichiara: dice al desktop di quale programma è la
/// finestra. AppImageLauncher rinomina il .desktop e il nome del file, con cui di solito il desktop
/// lo ritrova, non vale più: nell'elenco delle finestre resterebbe un'icona generica.
/// Su X11 GTK 3, GTK 4 e Qt usano il nome dell'eseguibile (`program`) se il programma non ne sceglie
/// un altro. Con Wayland può essere invece l'identificatore dell'applicazione. Un valore non giusto
/// non fa danno: il desktop continua la ricerca come se non ci fosse.
/// None se c'è già o se il programma sta nel terminale. Tocca solo la sezione principale.
pub fn window_class(text: &str, program: &str) -> Option<String> {
    if desktop_value(text, "StartupWMClass").is_some_and(|v| !v.is_empty())
        || desktop_value(text, "Terminal").is_some_and(|v| v.eq_ignore_ascii_case("true"))
    {
        return None;
    }
    if program.is_empty() || program.chars().any(char::is_control) {
        return None;
    }
    let mut out = String::with_capacity(text.len() + 32 + program.len());
    let (mut main, mut done) = (false, false);
    for l in text.lines() {
        let t = l.trim();
        if t.starts_with('[') {
            main = t == "[Desktop Entry]";
        }
        // Una chiave vuota si toglie: due volte la stessa chiave non è un .desktop valido.
        if main && t.split('=').next().unwrap_or("").trim_end() == "StartupWMClass" {
            continue;
        }
        out.push_str(l);
        out.push('\n');
        if main && !done {
            out.push_str(&format!("StartupWMClass={program}\n"));
            done = true;
        }
    }
    done.then_some(out)
}

/// Al posto del mksquashfs dentro linuxdeploy, che sa fare solo zstd: per gzip usa quello della
/// distro, per il resto quello originale. Senza LD_LIBRARY_PATH: contiene le librerie
/// dell'AppDir, che non sono per lui.
const MKSQUASHFS: &str = r#"#!/bin/sh
# crogiolo: mksquashfs della distro per la compressione gzip
unset LD_LIBRARY_PATH
case " $* " in
*" -comp gzip "*)
    for m in /usr/bin/mksquashfs /usr/sbin/mksquashfs /sbin/mksquashfs; do
        [ -x "$m" ] && exec "$m" "$@"
    done ;;
esac
exec "$(dirname "$0")/mksquashfs.originale" "$@"
"#;

/// Il mksquashfs della distro, con cui si può creare un'AppImage gzip.
pub fn system_mksquashfs() -> bool {
    ["/usr/bin/mksquashfs", "/usr/sbin/mksquashfs", "/sbin/mksquashfs"].iter().any(|p| Path::new(p).is_file())
}

/// Prepara la parte di linuxdeploy già estratta a usare gzip. `plugin` è
/// …/linuxdeploy-plugin-appimage/usr/bin/linuxdeploy-plugin-appimage.
pub fn enable_gzip(plugin: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    if !system_mksquashfs() {
        return false;
    }
    let Some(base) = plugin.ancestors().nth(3) else { return false };
    let bin = base.join("appimagetool-prefix/usr/bin");
    let (tool, orig) = (bin.join("mksquashfs"), bin.join("mksquashfs.originale"));
    if std::fs::read(&tool).is_ok_and(|b| b == MKSQUASHFS.as_bytes()) {
        return orig.is_file();
    }
    // La cartella è condivisa fra i contenitori: ogni file arriva al suo posto già completo.
    let part = |n: &str| bin.join(format!("{n}.{}-{:?}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos()));
    let (a, b) = (part("orig"), part("script"));
    // Solo un vero programma è l'originale: un altro contenitore può aver già messo lo script.
    let elf = std::fs::read(&tool).is_ok_and(|d| d.starts_with(b"\x7fELF"));
    let ok = (!elf || (std::fs::copy(&tool, &a).is_ok() && std::fs::rename(&a, &orig).is_ok()))
        && orig.is_file()
        && std::fs::write(&b, MKSQUASHFS).is_ok()
        && std::fs::set_permissions(&b, std::fs::Permissions::from_mode(0o755)).is_ok()
        && std::fs::rename(&b, &tool).is_ok();
    let _ = std::fs::remove_file(&a);
    let _ = std::fs::remove_file(&b);
    ok
}

/// Dove finisce il runtime (un ELF a 64 bit) e comincia il file system dell'AppImage.
fn payload_offset(head: &[u8]) -> Option<u64> {
    if !head.starts_with(b"\x7fELF\x02\x01") {
        return None;
    }
    let u16_at = |i: usize| Some(u16::from_le_bytes(head.get(i..i + 2)?.try_into().ok()?) as u64);
    let table = u64::from_le_bytes(head.get(0x28..0x30)?.try_into().ok()?);
    table.checked_add(u16_at(0x3a)? * u16_at(0x3c)?)
}

/// Compressione dell'AppImage, letta dal file.
fn compression(appimage: &Path) -> Option<&'static str> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(appimage).ok()?;
    let mut head = [0u8; 64];
    f.read_exact(&mut head).ok()?;
    f.seek(SeekFrom::Start(payload_offset(&head)?)).ok()?;
    let mut sb = [0u8; 22];
    f.read_exact(&mut sb).ok()?;
    if !sb.starts_with(b"hsqs") {
        return None;
    }
    Some(match u16::from_le_bytes([sb[20], sb[21]]) {
        1 => "gzip",
        2 => "lzma",
        3 => "lzo",
        4 => "xz",
        5 => "lz4",
        6 => "zstd",
        _ => "sconosciuta",
    })
}

/// C'è un'icona con questo nome (senza estensione) sotto `dir`?
fn icon_named(dir: &Path, name: &str) -> bool {
    std::fs::read_dir(dir).is_ok_and(|r| {
        r.flatten().any(|e| {
            let p = e.path();
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                icon_named(&p, name)
            } else {
                p.file_stem().is_some_and(|s| s == name)
            }
        })
    })
}

/// Righe per il log: l'AppImage si integra con AppImageLauncher? `root` è il suo contenuto estratto.
pub fn report(appimage: &Path, root: &Path) -> Vec<String> {
    let mut bad: Vec<String> = Vec::new();
    let comp = compression(appimage).unwrap_or("sconosciuta");
    if !["gzip", "xz"].contains(&comp) {
        bad.push(format!("compressione {comp}, che AppImageLauncher 2.2.0 non legge"));
    }
    // Come AppImageLauncher: il primo .desktop nella cartella principale.
    let mut desktops: Vec<_> = std::fs::read_dir(root)
        .map(|r| r.flatten().map(|e| e.path()).filter(|p| p.to_string_lossy().ends_with(".desktop")).collect())
        .unwrap_or_default();
    desktops.sort();
    let mut name = String::new();
    let mut terminal = false;
    match desktops.first() {
        None => bad.push("nessun file .desktop nella cartella principale".into()),
        Some(d) => {
            name = d.file_name().unwrap_or_default().to_string_lossy().to_string();
            let text = std::fs::read_to_string(d).unwrap_or_default();
            let hidden = blockers(&text);
            if !hidden.is_empty() {
                bad.push(format!("{name} è nascosto dal menù ({})", hidden.join(", ")));
            }
            if desktop_value(&text, "Name").is_none_or(|v| v.is_empty()) {
                bad.push(format!("{name} non ha il nome del programma"));
            }
            terminal = desktop_value(&text, "Terminal").is_some_and(|v| v.eq_ignore_ascii_case("true"));
            match desktop_value(&text, "Icon").filter(|i| !i.is_empty()) {
                None => bad.push(format!("{name} non indica un'icona")),
                Some(i) if i.contains('/') => bad.push(format!("{name} indica l'icona con un percorso ({i})")),
                Some(i) if !icon_named(&root.join("usr/share/icons"), &i) && !root.join(".DirIcon").is_file() => {
                    bad.push(format!("manca l'icona «{i}»"));
                }
                Some(_) => {}
            }
        }
    }
    let mut out = Vec::new();
    if bad.is_empty() {
        out.push(format!("  ✔ AppImageLauncher (anche Lite) può integrarla nel menù: {name}, compressione {comp}"));
    } else {
        out.push(format!("  ⚠ AppImageLauncher potrebbe non integrarla nel menù: {}", bad.join("; ")));
    }
    if terminal {
        out.push("  Programma da terminale: AppImageLauncher non propone di integrarlo all'avvio, lo integra solo se si trova nella sua cartella.".into());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classe_della_finestra() {
        let t = "[Desktop Entry]\nName=A\nExec=foo %U\n[Desktop Action x]\nName=B\n";
        let new = window_class(t, "foo").unwrap();
        assert_eq!(new, "[Desktop Entry]\nStartupWMClass=foo\nName=A\nExec=foo %U\n[Desktop Action x]\nName=B\n");
        // Già dichiarato, o programma da terminale: niente.
        assert!(window_class("[Desktop Entry]\nStartupWMClass=Bar\n", "foo").is_none());
        assert!(window_class("[Desktop Entry]\nTerminal=true\n", "foo").is_none());
        // Vuoto: sostituito, senza doppioni. In un'altra sezione non conta.
        let new = window_class("[Desktop Entry]\nStartupWMClass=\n", "foo").unwrap();
        assert_eq!(new, "[Desktop Entry]\nStartupWMClass=foo\n");
        assert!(window_class("[Desktop Entry]\n[Desktop Action x]\nStartupWMClass=z\n", "foo").is_some());
    }

    #[test]
    fn desktop_nascosto() {
        let t = "[Desktop Entry]\nName=Okular\nNoDisplay=true\nIcon=okular\n[Desktop Action x]\nNoDisplay=true\n";
        let (new, found) = unhide(t).unwrap();
        assert_eq!(found, ["NoDisplay=true"]);
        assert_eq!(new, "[Desktop Entry]\nName=Okular\nIcon=okular\n[Desktop Action x]\nNoDisplay=true\n");
        assert!(unhide(&new).is_none());
        assert!(unhide("[Desktop Entry]\nNoDisplay=false\nX-AppImage-Integrate=true\n").is_none());
        assert_eq!(unhide("[Desktop Entry]\nX-AppImage-Integrate=False\n").unwrap().1, ["X-AppImage-Integrate=false"]);
    }

    #[test]
    fn resoconto() {
        let t = std::env::temp_dir().join(format!("ci-launcher-{}", std::process::id()));
        let root = t.join("squashfs-root");
        std::fs::create_dir_all(root.join("usr/share/icons/hicolor/64x64/apps")).unwrap();
        std::fs::write(root.join("usr/share/icons/hicolor/64x64/apps/okular.png"), "x").unwrap();
        // Finto runtime di 64 byte: la tabella delle sezioni (vuota) finisce lì.
        let image = |comp: u8| {
            let mut b = vec![0u8; 64];
            b[..6].copy_from_slice(b"\x7fELF\x02\x01");
            b[0x28] = 64;
            let mut sb = vec![0u8; 96];
            sb[..4].copy_from_slice(b"hsqs");
            sb[20] = comp;
            b.extend(sb);
            b
        };
        let f = t.join("a.AppImage");
        std::fs::write(&f, image(1)).unwrap();
        std::fs::write(root.join("okular.desktop"), "[Desktop Entry]\nName=Okular\nIcon=okular\n").unwrap();
        assert!(report(&f, &root)[0].contains("✔") && report(&f, &root)[0].contains("gzip"));
        std::fs::write(&f, image(6)).unwrap();
        assert!(report(&f, &root)[0].contains("compressione zstd"));
        std::fs::write(&f, image(1)).unwrap();
        std::fs::write(root.join("okular.desktop"), "[Desktop Entry]\nName=Okular\nIcon=altro\nNoDisplay=true\nTerminal=true\n").unwrap();
        let r = report(&f, &root);
        assert!(r[0].contains("NoDisplay=true") && r[0].contains("«altro»") && r.len() == 2);
        std::fs::remove_dir_all(&t).unwrap();
    }
}
