//! Finestre aperte su uno schermo X: la prova di avvio guarda se il programma ha aperto una
//! finestra di dialogo. Un programma che mostra solo un errore resta aperto come uno che funziona.
//! libX11 si apre durante l'uso: non diventa una dipendenza dell'app.

use std::ffi::{CStr, c_char, c_int, c_long, c_uint, c_ulong, c_void};

/// Opzione con cui l'app elenca le finestre di $DISPLAY in un file.
pub const FLAG: &str = "--finestre";

#[derive(Debug, PartialEq)]
pub struct Window {
    pub dialog: bool,
    pub size: String,
    pub title: String,
}

impl Window {
    /// Finestra di dialogo che dal titolo è un errore (le prove si fanno con i messaggi in inglese).
    pub fn is_error(&self) -> bool {
        let t = self.title.to_lowercase();
        self.dialog && ["error", "warning", "fail", "critical", "problem", "jack", "audio"].iter().any(|k| t.contains(k))
    }
}

/// Testa di XWindowAttributes: si usano solo larghezza, altezza, stato e override_redirect.
#[repr(C)]
struct Attributes {
    x: c_int,
    y: c_int,
    width: c_int,
    height: c_int,
    border_width: c_int,
    depth: c_int,
    visual: *mut c_void,
    root: c_ulong,
    class: c_int,
    bit_gravity: c_int,
    win_gravity: c_int,
    backing_store: c_int,
    backing_planes: c_ulong,
    backing_pixel: c_ulong,
    save_under: c_int,
    colormap: c_ulong,
    map_installed: c_int,
    map_state: c_int,
    all_event_masks: c_long,
    your_event_mask: c_long,
    do_not_propagate_mask: c_long,
    override_redirect: c_int,
    screen: *mut c_void,
}

type Display = *mut c_void;

/// Finestre principali visibili. None se X non risponde.
fn list() -> Option<Vec<Window>> {
    // SAFETY: firme e strutture sono quelle di Xlib; i puntatori restituiti si controllano prima
    // di leggerli e si liberano con XFree.
    unsafe {
        let lib = libc::dlopen(c"libX11.so.6".as_ptr(), libc::RTLD_NOW);
        if lib.is_null() {
            return None;
        }
        macro_rules! sym {
            ($name:literal, $t:ty) => {{
                let p = libc::dlsym(lib, $name.as_ptr());
                if p.is_null() {
                    return None;
                }
                std::mem::transmute::<*mut c_void, $t>(p)
            }};
        }
        type Handler = unsafe extern "C" fn(Display, *mut c_void) -> c_int;
        unsafe extern "C" fn ignore(_: Display, _: *mut c_void) -> c_int {
            0
        }
        let open = sym!(c"XOpenDisplay", unsafe extern "C" fn(*const c_char) -> Display);
        let on_error = sym!(c"XSetErrorHandler", unsafe extern "C" fn(Option<Handler>) -> *mut c_void);
        let root_of = sym!(c"XDefaultRootWindow", unsafe extern "C" fn(Display) -> c_ulong);
        let tree = sym!(
            c"XQueryTree",
            unsafe extern "C" fn(Display, c_ulong, *mut c_ulong, *mut c_ulong, *mut *mut c_ulong, *mut c_uint) -> c_int
        );
        let attributes = sym!(c"XGetWindowAttributes", unsafe extern "C" fn(Display, c_ulong, *mut Attributes) -> c_int);
        let atom = sym!(c"XInternAtom", unsafe extern "C" fn(Display, *const c_char, c_int) -> c_ulong);
        let property = sym!(
            c"XGetWindowProperty",
            unsafe extern "C" fn(
                Display, c_ulong, c_ulong, c_long, c_long, c_int, c_ulong,
                *mut c_ulong, *mut c_int, *mut c_ulong, *mut c_ulong, *mut *mut u8,
            ) -> c_int
        );
        let free = sym!(c"XFree", unsafe extern "C" fn(*mut c_void) -> c_int);
        let d = open(std::ptr::null());
        if d.is_null() {
            return None;
        }
        // Una finestra può chiudersi mentre la si guarda: non è un errore che ferma l'app.
        on_error(Some(ignore));
        let kind = atom(d, c"_NET_WM_WINDOW_TYPE".as_ptr(), 0);
        let dialog = atom(d, c"_NET_WM_WINDOW_TYPE_DIALOG".as_ptr(), 0);
        let names = [atom(d, c"_NET_WM_NAME".as_ptr(), 0), atom(d, c"WM_NAME".as_ptr(), 0)];
        let read = |w: c_ulong, p: c_ulong| -> Option<(c_int, Vec<u8>, c_ulong)> {
            let (mut t, mut f, mut n, mut rest, mut data) = (0, 0, 0, 0, std::ptr::null_mut());
            if property(d, w, p, 0, 256, 0, 0, &mut t, &mut f, &mut n, &mut rest, &mut data) != 0 || data.is_null() {
                return None;
            }
            let first = if f == 32 && n > 0 { *(data as *const c_ulong) } else { 0 };
            let text = if f == 8 { CStr::from_ptr(data as *const c_char).to_bytes().to_vec() } else { vec![] };
            free(data as *mut c_void);
            Some((f, text, first))
        };
        let (mut a, mut b, mut kids, mut n) = (0, 0, std::ptr::null_mut(), 0);
        if tree(d, root_of(d), &mut a, &mut b, &mut kids, &mut n) == 0 {
            return None;
        }
        let ids = if kids.is_null() { vec![] } else { std::slice::from_raw_parts(kids, n as usize).to_vec() };
        let mut out = Vec::new();
        for w in ids {
            let mut at: Attributes = std::mem::zeroed();
            if attributes(d, w, &mut at) == 0 || at.map_state != 2 || at.override_redirect != 0 || at.width < 10 || at.height < 10 {
                continue;
            }
            let title = names
                .iter()
                .find_map(|p| read(w, *p).filter(|(f, t, _)| *f == 8 && !t.is_empty()))
                .map(|(_, t, _)| String::from_utf8_lossy(&t).replace(['\t', '\n'], " "))
                .unwrap_or_default();
            out.push(Window {
                dialog: read(w, kind).is_some_and(|(_, _, first)| first == dialog),
                size: format!("{}x{}", at.width, at.height),
                title,
            });
        }
        Some(out)
    }
}

/// Scrive l'elenco nel file, una finestra per riga.
pub fn save(file: &std::path::Path) -> bool {
    let Some(v) = list() else { return false };
    let text: String = v
        .iter()
        .map(|w| format!("{}\t{}\t{}\n", if w.dialog { "dialogo" } else { "finestra" }, w.size, w.title))
        .collect();
    std::fs::write(file, text).is_ok()
}

pub fn parse(text: &str) -> Vec<Window> {
    text.lines()
        .filter_map(|l| {
            let mut p = l.splitn(3, '\t');
            Some(Window { dialog: p.next()? == "dialogo", size: p.next()?.into(), title: p.next()?.into() })
        })
        .collect()
}

/// Righe per il log: quante finestre e, se c'è un dialogo, l'avviso.
pub fn describe(v: &[Window]) -> Option<String> {
    let show = |w: &Window| if w.title.is_empty() { format!("senza titolo, {}", w.size) } else { format!("«{}», {}", w.title, w.size) };
    let dialogs: Vec<String> = v.iter().filter(|w| w.dialog).map(show).collect();
    if dialogs.is_empty() {
        return None;
    }
    let others = v.iter().filter(|w| !w.dialog).count();
    Some(format!(
        "  ⚠ All'avvio si apre una finestra di dialogo ({}){}: può essere un errore, controllala.",
        dialogs.join("; "),
        if others == 0 { " e nessun'altra finestra" } else { "" }
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elenco_delle_finestre() {
        let v = parse("finestra\t800x600\tProg\ndialogo\t300x100\tErrore\n");
        assert_eq!(v.len(), 2);
        assert!(describe(&v).unwrap().contains("(«Errore», 300x100): può"));
        assert!(describe(&v[..1]).is_none());
        let w = parse("dialogo\t392x128\tError — Qtractor\ndialogo\t300x100\tWelcome\nfinestra\t800x600\tError log\n");
        assert_eq!(w.iter().map(Window::is_error).collect::<Vec<_>>(), [true, false, false]);
        assert!(describe(&v[1..]).unwrap().contains("nessun'altra finestra"));
    }
}
