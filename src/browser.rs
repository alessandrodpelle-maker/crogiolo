//! Con quale browser aprire le pagine: quello predefinito o uno degli altri installati, anche
//! Flatpak e Snap. Chi ha fatto l'accesso a GitHub altrove non deve cambiare il predefinito.

use crate::config;
use crate::i18n::tr;
use gtk::gio;
use gtk::gio::prelude::*;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Impostazione con il nome del file .desktop scelto; vuota = il predefinito del sistema.
const CHOSEN: &str = "browser";
const HTTPS: &str = "x-scheme-handler/https";

#[derive(Clone)]
pub struct Browser {
    /// Nome del file .desktop.
    pub id: String,
    pub name: String,
    app: gio::DesktopAppInfo,
}

/// Le cartelle dei programmi. Quelle di Flatpak e Snap mancano dall'ambiente finché non si rientra
/// nella sessione, o se l'app è partita da un terminale particolare.
fn data_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let inside = std::env::var("APPDIR").unwrap_or_default();
    let mut v = vec![std::env::var_os("XDG_DATA_HOME").map_or_else(|| home.join(".local/share"), PathBuf::from)];
    v.extend(
        std::env::var("XDG_DATA_DIRS")
            .unwrap_or_default()
            .split(':')
            .filter(|d| !d.is_empty() && (inside.is_empty() || !d.starts_with(&inside)))
            .map(PathBuf::from),
    );
    v.push(home.join(".local/share/flatpak/exports/share"));
    v.extend(["/usr/local/share", "/usr/share", "/var/lib/flatpak/exports/share", "/var/lib/snapd/desktop"].map(PathBuf::from));
    // Nelle AppImage create da Crogiolo, e lui è una di queste, le cartelle sotto /usr/local sono
    // quelle dell'AppImage (percorsi.c): scritto così il percorso arriva a quelle del PC.
    v.into_iter().map(|d| d.strip_prefix("/usr/local").map(|r| Path::new("/usr/./local").join(r)).unwrap_or(d.clone())).collect()
}

/// Il predefinito scritto in mimeapps.list, quando GLib non lo trova perché sta in una cartella
/// che non guarda (Flatpak, Snap, /usr/local da un'AppImage).
fn default_in(files: &[PathBuf], list: &[Browser]) -> Option<usize> {
    files.iter().filter_map(|f| std::fs::read_to_string(f).ok()).find_map(|t| {
        let t = t.split("[Default Applications]").nth(1)?.split("\n[").next()?.to_string();
        let ids = t.lines().find_map(|l| l.trim().strip_prefix(HTTPS)?.trim_start().strip_prefix('='))?;
        ids.split(';').find_map(|id| list.iter().position(|b| b.id == id.trim()))
    })
}

fn default_files() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let mut dirs = vec![std::env::var_os("XDG_CONFIG_HOME").map_or_else(|| home.join(".config"), PathBuf::from), "/etc/xdg".into()];
    dirs.extend(data_dirs().iter().map(|d| d.join("applications")));
    let desktops = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default().to_lowercase();
    let names: Vec<String> =
        desktops.split(':').filter(|d| !d.is_empty()).map(|d| format!("{d}-mimeapps.list")).chain(["mimeapps.list".to_string()]).collect();
    dirs.iter().flat_map(|d| names.iter().map(|n| d.join(n))).collect()
}

/// Il nome da mostrare: lo stesso browser può esserci sia dalla distro sia da Flatpak o Snap.
fn label(name: &str, file: &Path) -> String {
    let p = file.to_string_lossy();
    if p.contains("/flatpak/") {
        format!("{name} (Flatpak)")
    } else if p.contains("/snapd/") {
        format!("{name} (Snap)")
    } else {
        name.to_string()
    }
}

fn found_in(dirs: &[PathBuf]) -> Vec<Browser> {
    let mut seen = HashSet::new();
    let mut out: Vec<Browser> = Vec::new();
    for d in dirs {
        for e in std::fs::read_dir(d.join("applications")).into_iter().flatten().flatten() {
            let (path, id) = (e.path(), e.file_name().to_string_lossy().to_string());
            // Vale il primo file con quel nome: serve anche a nascondere quello del sistema.
            if !id.ends_with(".desktop") || !seen.insert(id.clone()) {
                continue;
            }
            // GLib risponde solo se il programma c'è davvero.
            let Some(app) = gio::DesktopAppInfo::from_filename(&path) else { continue };
            if app.is_nodisplay() || app.is_hidden() || !app.string("MimeType").is_some_and(|m| m.split(';').any(|m| m == HTTPS)) {
                continue;
            }
            let name = label(&app.name(), &path);
            if !out.iter().any(|b| b.name == name) {
                out.push(Browser { id, name, app });
            }
        }
    }
    out.sort_by_key(|b| b.name.to_lowercase());
    out
}

/// Tutti i browser installati, con il predefinito per primo quando si conosce.
pub fn installed() -> (Vec<Browser>, bool) {
    let mut v = found_in(&data_dirs());
    let default = gio::AppInfo::default_for_type(HTTPS, false).and_then(|a| a.downcast::<gio::DesktopAppInfo>().ok());
    let Some(app) = default else {
        let Some(i) = default_in(&default_files(), &v) else { return (v, false) };
        let b = v.remove(i);
        v.insert(0, b);
        return (v, true);
    };
    let file = app.filename().unwrap_or_default();
    let id = file.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let name = label(&app.name(), &file);
    v.retain(|b| b.id != id && b.name != name);
    v.insert(0, Browser { id, name, app });
    (v, true)
}

/// La posizione, nell'elenco, di quello scelto l'ultima volta (se c'è ancora).
pub fn remembered(list: &[Browser]) -> usize {
    let id = config::get_str(CHOSEN).unwrap_or_default();
    list.iter().position(|b| b.id == id).unwrap_or(0)
}

/// Il predefinito non si scrive: se cambia nel sistema, cambia anche qui.
pub fn remember(b: &Browser, is_default: bool) {
    config::set_str(CHOSEN, if is_default { "" } else { &b.id });
}

/// L'ambiente per i programmi del PC: dentro un'AppImage le sue cartelle non sono per loro.
pub fn context() -> gio::AppLaunchContext {
    let c = gtk::gdk::Display::default()
        .and_then(|d| d.app_launch_context())
        .map_or_else(gio::AppLaunchContext::new, |c| c.upcast());
    for (k, v) in crate::selfupdate::outside_env() {
        match v {
            Some(v) => c.setenv(k, v),
            None => c.unsetenv(k),
        }
    }
    c
}

impl Browser {
    pub fn open(&self, url: &str) -> Result<(), String> {
        self.app.launch_uris(&[url], Some(&context())).map_err(|e| e.to_string())
    }
}

/// Apre un file o una cartella con il programma del sistema.
pub fn open_uri(uri: &str) -> Result<(), gtk::glib::Error> {
    gio::AppInfo::launch_default_for_uri(uri, Some(&context()))
}

/// Apre una pagina con il browser scelto.
pub fn open_page(url: &str) -> Result<(), String> {
    let (list, _) = installed();
    match list.get(remembered(&list)) {
        Some(b) => b.open(url),
        None => Err(tr("nessun browser trovato").to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_installati() {
        let d = std::env::temp_dir().join(format!("ci-browser-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let dirs = [d.join("casa"), d.join("sistema"), d.join("flatpak/exports/share"), d.join("snapd/desktop")];
        let put = |i: usize, file: &str, name: &str, exec: &str, more: &str| {
            let a = dirs[i].join("applications");
            std::fs::create_dir_all(&a).unwrap();
            std::fs::write(a.join(file), format!("[Desktop Entry]\nType=Application\nName={name}\nExec={exec} %u\n{more}\n")).unwrap();
        };
        let web = "MimeType=text/html;x-scheme-handler/http;x-scheme-handler/https;";
        put(0, "nascosto.desktop", "Nascosto", "sh", &format!("{web}\nHidden=true"));
        put(1, "nascosto.desktop", "Nascosto", "sh", web);
        put(1, "firefox.desktop", "Firefox", "sh", web);
        put(1, "brave-browser.desktop", "Brave", "sh", web);
        put(1, "com.brave.Browser.desktop", "Brave", "sh", &format!("{web}\nNoDisplay=true"));
        put(1, "editor.desktop", "Editor", "sh", "MimeType=text/plain;");
        put(1, "tolto.desktop", "Tolto", "/non/esiste/browser", web);
        put(2, "org.mozilla.firefox.desktop", "Firefox", "sh", web);
        put(3, "firefox_firefox.desktop", "Firefox", "sh", web);
        let v = found_in(&dirs);
        let names: Vec<&str> = v.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, ["Brave", "Firefox", "Firefox (Flatpak)", "Firefox (Snap)"]);
        assert_eq!(v[0].id, "brave-browser.desktop");
        let list = d.join("mimeapps.list");
        let set = |t: &str| std::fs::write(&list, t).unwrap();
        set("[Added Associations]\nx-scheme-handler/https=brave-browser.desktop;\n\n[Default Applications]\nx-scheme-handler/http=brave-browser.desktop\nx-scheme-handler/https=manca.desktop;firefox.desktop;\n");
        assert_eq!(default_in(&[d.join("non-c-e"), list.clone()], &v), Some(1));
        set("[Default Applications]\ntext/html=firefox.desktop\n[Added Associations]\nx-scheme-handler/https=firefox.desktop;\n");
        assert_eq!(default_in(&[list], &v), None);
        let _ = std::fs::remove_dir_all(&d);
    }
}
