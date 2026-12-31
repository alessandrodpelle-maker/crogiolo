//! Che cosa fa chi usa l'app: pulsanti, scelte, campi, risposte alle finestre. Finisce nel log
//! con l'orario, per rifare un errore passo per passo.
//!
//! Si ascoltano i segnali di tutti i componenti di GTK in un punto solo: un pulsante nuovo entra
//! nel log senza scrivere altro. L'app cambia da sola molte scelte (per esempio il contenitore
//! adatto a un formato): quelle non sono azioni, e si riconoscono perché l'evento di mouse o
//! tastiera in corso riguarda un altro componente.

use gtk::glib::translate::{ToGlibPtr, from_glib_none};
use gtk::glib::{self, gobject_ffi};
use gtk::prelude::*;
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};

/// Azioni ricordate prima di un lavoro: di più non aiutano a capirlo.
const PAST: usize = 100;
/// Un testo scritto o scelto più lungo si accorcia.
const MAX_TEXT: usize = 300;

/// Nel file, durante il lavoro: azioni fatte prima di avviarlo e dopo.
const BEFORE: &str = "◇ ";
const DURING: &str = "◆ ";

#[derive(Default)]
struct Diary {
    /// (giorno, orario, testo).
    past: VecDeque<(String, String, String)>,
    /// Righe non ancora scritte nel log del lavoro in corso.
    pending: Vec<String>,
    live: bool,
}

thread_local! {
    /// GTK usa un thread solo, e anche il log del lavoro si scrive da lì.
    static DIARY: RefCell<Diary> = RefCell::default();
}

fn now(fmt: &str) -> String {
    glib::DateTime::now_local().ok().and_then(|d| d.format(fmt).ok()).map(|s| s.to_string()).unwrap_or_default()
}

/// La parte uguale di due azioni sullo stesso comando («Scritto in «Nome»: »): di una parola
/// scritta lettera per lettera, o di un numero alzato a piccoli passi, conta solo l'ultima.
fn same_control(a: &str, b: &str) -> bool {
    let key = |s: &str| s.find("»: ").map(|i| i + "»: ".len());
    key(a).is_some_and(|i| key(b) == Some(i) && a[..i] == b[..i])
}

/// Aggiunge un'azione. Il testo è una riga in italiano, come nel resto del log.
pub fn record(text: &str) {
    let text = no_emails(&text.split_whitespace().collect::<Vec<_>>().join(" "));
    DIARY.with_borrow_mut(|d| {
        let (day, time) = (now("%d/%m"), now("%H:%M:%S"));
        if d.live {
            d.pending.push(format!("{DURING}{time} {text}"));
        }
        if d.past.back().is_some_and(|(_, _, last)| same_control(last, &text)) {
            d.past.pop_back();
        }
        d.past.push_back((day, time, text));
        if d.past.len() > PAST {
            d.past.pop_front();
        }
    });
}

/// Comincia un lavoro: le righe con ciò che è stato fatto prima.
pub fn job_started() -> Vec<String> {
    DIARY.with_borrow_mut(|d| {
        d.live = true;
        d.pending.clear();
        let today = now("%d/%m");
        d.past.iter().map(|(day, time, t)| if *day == today { format!("{BEFORE}{time} {t}") } else { format!("{BEFORE}{day} {time} {t}") }).collect()
    })
}

/// Azioni nuove da scrivere nel log del lavoro in corso.
pub fn pending() -> Vec<String> {
    DIARY.with_borrow_mut(|d| std::mem::take(&mut d.pending))
}

pub fn job_ended() {
    DIARY.with_borrow_mut(|d| d.live = false);
}

/// Divide le righe del file in azioni e righe del lavoro.
pub fn take_out(lines: Vec<String>) -> (Vec<String>, Vec<String>) {
    lines.into_iter().partition(|l| l.starts_with(BEFORE) || l.starts_with(DURING))
}

/// La parte del log con le azioni, in ordine.
pub fn section(actions: &[String]) -> String {
    let list = |mark: &str| {
        let mut v: Vec<&str> = Vec::new();
        for l in actions.iter().filter_map(|l| l.strip_prefix(mark)) {
            // L'orario è lungo sempre uguale, il testo può averne uno suo.
            if v.last().is_some_and(|last| after_time(last).is_some_and(|a| after_time(l).is_some_and(|b| same_control(a, b)))) {
                v.pop();
            }
            v.push(l);
        }
        v.iter().map(|l| match after_time(l) {
            Some(t) => format!("  [{}] {t}\n", l[..l.len() - t.len()].trim_end()),
            None => format!("  {l}\n"),
        }).collect::<String>()
    };
    let or_none = |s: String| if s.is_empty() { "  nessuna\n".to_string() } else { s };
    let line = "=".repeat(70);
    format!("{line}\nAZIONI DI CHI USA L'APP\n{line}\nPrima del lavoro:\n{}Durante il lavoro:\n{}", or_none(list(BEFORE)), or_none(list(DURING)))
}

/// Il testo dopo «19:55:12 » o «29/12 19:55:12 ».
fn after_time(l: &str) -> Option<&str> {
    let (first, rest) = l.split_once(' ')?;
    if first.contains('/') { rest.split_once(' ').map(|(_, t)| t) } else { Some(rest) }
}

/// «mario@posta.it» → «***@***». Restano gli indirizzi di git («git@github.com:…») e degli
/// indirizzi web si occupa `privacy`.
fn no_emails(t: &str) -> String {
    let word = |c: char| c.is_alphanumeric() || "._%+-".contains(c);
    let mut out = String::with_capacity(t.len());
    let mut rest = t;
    while let Some(at) = rest.find('@') {
        let start = rest[..at].char_indices().rev().take_while(|(_, c)| word(*c)).last().map_or(at, |(i, _)| i);
        let end = at + 1 + rest[at + 1..].find(|c: char| !word(c)).unwrap_or(rest.len() - at - 1);
        let (user, host) = (&rest[start..at], &rest[at + 1..end]);
        if user.is_empty() || user == "git" || !host.contains('.') {
            out.push_str(&rest[..end]);
        } else {
            out.push_str(&rest[..start]);
            out.push_str("***@***");
        }
        rest = &rest[end..];
    }
    out + rest
}

/// Nomi dati ai campi in cui non va un link (vedi [`typed`]).
pub const NAME_FIELD: &str = "campo-nome";
pub const VERSION_FIELD: &str = "campo-versione";

/// Che cosa scrivere nel log di un testo scritto, incollato o trascinato. Negli appunti può
/// esserci qualunque cosa, e i log finiscono in segnalazioni pubbliche: si tiene solo ciò che si
/// riconosce (il link di un progetto, un percorso che esiste, un nome di pacchetto o una versione
/// nel loro campo). Del resto si dice quanto è lungo.
fn typed(field: &str, text: &str) -> String {
    let t = text.trim();
    if t.is_empty() {
        return "(vuoto)".into();
    }
    let n = text.chars().count();
    let short = t.len() <= 60;
    match field {
        // Solo un nome già valido: una password di solito ha maiuscole o altri segni.
        NAME_FIELD if short && crate::detect::sanitize_pkgname(t) == t => t.into(),
        NAME_FIELD => format!("testo che non è un nome di pacchetto ({n} caratteri)"),
        VERSION_FIELD if short && crate::detect::sanitize_version(t) == t => t.into(),
        VERSION_FIELD => format!("testo che non è una versione ({n} caratteri)"),
        _ if crate::source::is_link(t) => match crate::source::project_link(t) {
            Some(l) => cut(&l),
            None => format!("link che non sembra di un progetto ({n} caratteri)"),
        },
        _ if !t.contains(char::is_whitespace) && t.starts_with(['/', '~']) || t.starts_with("file://") || Path::new(t).is_absolute() => {
            let p = t.trim_start_matches("file://");
            let full = match p.strip_prefix("~/") {
                Some(r) => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(r),
                None => PathBuf::from(p),
            };
            if full.is_dir() || full.is_file() && crate::source::archive_name(p) {
                cut(p)
            } else if full.exists() {
                format!("file che non è un archivio ({n} caratteri)")
            } else {
                format!("percorso che non esiste ({n} caratteri)")
            }
        }
        _ => format!("testo che non è un link ({n} caratteri)"),
    }
}

/// Un file, una cartella o un link lasciato sulla finestra.
pub fn dropped(what: &str) {
    record(&format!("Trascinato nella finestra: {}", typed("", what)));
}

/// I log della 0.3.1 hanno per intero il testo scritto nei campi: prima di mandarli o di
/// esportarli si riduce come nei log nuovi.
pub fn clean_old_log(log: &str) -> Cow<'_, str> {
    if !log.contains("App: Crogiolo 0.3.1 ") {
        return Cow::Borrowed(log);
    }
    let line = |l: &str| -> Option<String> {
        // «  [18:03:16] Scritto in «Nome»: testo»; con un altro giorno c'è anche la data.
        let (time, rest) = l.strip_prefix("  [")?.split_once("] ")?;
        let (head, text, field) = if let Some(text) = rest.strip_prefix("Trascinato nella finestra: ").or_else(|| rest.strip_prefix("Dropped on the window: ")) {
            (&rest[..rest.len() - text.len()], text, "")
        } else {
            let name = rest.strip_prefix("Scritto in «").or_else(|| rest.strip_prefix("Typed in “"))?;
            let (name, text) = name.split_once("»: ").or_else(|| name.split_once("”: "))?;
            let field = match name {
                "Nome pacchetto" | "Package name" => NAME_FIELD,
                "Versione" | "Version" => VERSION_FIELD,
                _ => "",
            };
            (&rest[..rest.len() - text.len()], text, field)
        };
        if time.len() > 14 || ["(vuoto)", "(empty)"].contains(&text) {
            return None;
        }
        let new = typed(field, text);
        let new = if head.starts_with(['T', 'D']) && head.contains(['“', 'w']) { crate::i18n::english_line(&new) } else { new };
        Some(format!("  [{time}] {head}{new}"))
    };
    Cow::Owned(log.split('\n').map(|l| line(l).unwrap_or_else(|| l.to_string())).collect::<Vec<_>>().join("\n"))
}

fn cut(t: &str) -> String {
    let mut s: String = t.chars().take(MAX_TEXT).collect();
    if s.len() < t.len() {
        s.push('…');
    }
    s
}

/// Prima scritta dentro un componente.
fn label_in(w: &gtk::Widget) -> Option<String> {
    if let Some(l) = w.downcast_ref::<gtk::Label>() {
        let t = l.text();
        return (!t.trim().is_empty()).then(|| t.trim().to_string());
    }
    w.downcast_ref::<gtk::Container>()?.children().iter().find_map(label_in)
}

/// Come [`label_in`], senza le scritte dei pulsanti e dei menù vicini, che non sono un titolo.
fn caption_in(w: &gtk::Widget) -> Option<String> {
    if w.is::<gtk::Button>() || w.is::<gtk::ComboBox>() || w.is::<gtk::FileChooserButton>() {
        return None;
    }
    match w.downcast_ref::<gtk::Container>() {
        Some(c) => c.children().iter().find_map(caption_in),
        None => label_in(w),
    }
}

/// Come si chiama un componente per chi lo vede: la sua scritta, o la spiegazione.
fn own_name(w: &gtk::Widget) -> Option<String> {
    label_in(w)
        .or_else(|| w.tooltip_text().and_then(|t| t.lines().next().map(str::to_string)))
        .or_else(|| w.accessible().and_then(|a| a.name()).map(|n| n.to_string()))
        .filter(|n| !n.trim().is_empty())
        .map(|n| cut(n.trim()))
}

/// Un campo, un menù a tendina o un numero hanno il nome accanto, a sinistra o sopra.
fn name_beside(w: &gtk::Widget) -> Option<String> {
    let mut cur = w.clone();
    for _ in 0..5 {
        let parent = cur.parent()?;
        if let Some(c) = parent.downcast_ref::<gtk::Container>() {
            let children = c.children();
            let found = if let Some(g) = c.downcast_ref::<gtk::Grid>() {
                let place = |x: &gtk::Widget| (g.cell_top_attach(x), g.cell_left_attach(x));
                let (top, left) = place(&cur);
                children.iter().filter(|x| place(x).0 == top && place(x).1 < left).max_by_key(|x| place(x).1).and_then(caption_in)
            } else {
                let i = children.iter().position(|x| *x == cur).unwrap_or(0);
                children[..i].iter().rev().find_map(caption_in)
            };
            if found.is_some() {
                return found.map(|t| cut(t.trim_end_matches(':')));
            }
        }
        if parent.style_context().has_class("ci-row") || parent.is::<gtk::ListBoxRow>() {
            break;
        }
        cur = parent;
    }
    None
}

fn field_name(w: &gtk::Widget) -> String {
    let hint = || w.downcast_ref::<gtk::Entry>().and_then(|e| e.placeholder_text()).filter(|t| !t.is_empty());
    name_beside(w).or_else(|| hint().or_else(|| w.tooltip_text()).map(|t| cut(&t))).unwrap_or_else(|| "senza nome".into())
}

/// La riga di un elenco in cui sta un pulsante («Elimina» di quale log?).
fn row_of(w: &gtk::Widget) -> Option<String> {
    let mut p = w.parent();
    while let Some(x) = p {
        if x.is::<gtk::ListBoxRow>() || x.style_context().has_class("ci-row") {
            return name_beside(w);
        }
        p = x.parent();
    }
    None
}

/// Testo della finestra di dialogo in cui sta un componente: il titolo o la domanda.
fn dialog_of(w: &gtk::Widget) -> Option<String> {
    let d = w.toplevel()?.downcast::<gtk::Dialog>().ok()?;
    let title = d.title().map(|t| t.to_string()).filter(|t| !t.trim().is_empty());
    let question = || d.is::<gtk::MessageDialog>().then(|| d.property::<Option<String>>("text")).flatten();
    title.or_else(question).map(|t| cut(t.lines().next().unwrap_or("")))
}

fn within(w: &gtk::Widget, t: glib::Type) -> bool {
    w.ancestor(t).is_some()
}

/// L'evento in corso è di chi usa l'app e riguarda proprio questo componente.
fn by_user(w: &gtk::Widget) -> bool {
    use gtk::gdk::EventType as E;
    let Some(mut ev) = gtk::current_event() else { return false };
    let key = matches!(ev.event_type(), E::KeyPress | E::KeyRelease);
    if !key && !matches!(ev.event_type(), E::ButtonPress | E::ButtonRelease | E::DoubleButtonPress | E::TouchBegin | E::TouchEnd | E::Scroll) {
        return false;
    }
    let focused = |x: &gtk::Widget| {
        let f = x.toplevel().and_then(|t| t.downcast::<gtk::Window>().ok()).and_then(|t| t.focused_widget());
        f.is_some_and(|f| f == *x || f.is_ancestor(x))
    };
    if key && focused(w) {
        return true;
    }
    let mut at = gtk::event_widget(&mut ev);
    while let Some(x) = at {
        if x == *w {
            return true;
        }
        // Le voci di un menù a tendina stanno in una finestra a parte.
        at = x.downcast_ref::<gtk::Menu>().and_then(|m| m.attach_widget()).or_else(|| x.parent());
    }
    false
}

#[derive(Clone, Copy)]
enum Kind {
    Clicked,
    Toggled,
    Combo,
    Number,
    Text,
    Enter,
    MenuItem,
    Response,
    FileSet,
    Close,
}

const KINDS: [Kind; 10] =
    [Kind::Clicked, Kind::Toggled, Kind::Combo, Kind::Number, Kind::Text, Kind::Enter, Kind::MenuItem, Kind::Response, Kind::FileSet, Kind::Close];

/// La riga per un segnale, se è un'azione di chi usa l'app.
fn describe(kind: Kind, w: &gtk::Widget, response: Option<i32>) -> Option<String> {
    // Dentro la finestra di scelta dei file ci sono i nomi delle cartelle personali: conta solo
    // che cosa si sceglie alla fine.
    if within(w, gtk::FileChooserWidget::static_type()) || within(w, gtk::FileChooserButton::static_type()) {
        return None;
    }
    let place = || match row_of(w).or_else(|| dialog_of(w)) {
        Some(p) => format!(" ({p})"),
        None => String::new(),
    };
    match kind {
        Kind::Clicked => {
            if w.is::<gtk::ToggleButton>() {
                return None; // lo dice «toggled», con lo stato
            }
            Some(format!("Premuto «{}»{}", own_name(w)?, place()))
        }
        Kind::Toggled => {
            let b = w.downcast_ref::<gtk::ToggleButton>()?;
            if within(w, gtk::ComboBox::static_type()) || !by_user(w) {
                return None;
            }
            let name = own_name(w)?;
            if b.is::<gtk::RadioButton>() {
                return b.is_active().then(|| format!("Scelto «{name}»{}", dialog_of(w).map(|d| format!(" ({d})")).unwrap_or_default()));
            }
            if !b.is::<gtk::CheckButton>() {
                return b.is_active().then(|| format!("Premuto «{name}»{}", place()));
            }
            Some(format!("{} «{name}»", if b.is_active() { "Attivato" } else { "Disattivato" }))
        }
        Kind::Combo => {
            let c = w.downcast_ref::<gtk::ComboBoxText>()?;
            by_user(w).then(|| format!("Scelto in «{}»: {}", field_name(w), c.active_text().unwrap_or_default()))
        }
        Kind::Number => {
            let s = w.downcast_ref::<gtk::SpinButton>()?;
            (by_user(w) || w.has_focus()).then(|| format!("Impostato «{}»: {}", field_name(w), s.value()))
        }
        Kind::Text => {
            let e = w.downcast_ref::<gtk::Entry>()?;
            // Un testo nascosto è una password.
            (e.has_focus() && e.property::<bool>("visibility") && !e.is::<gtk::SpinButton>())
                .then(|| format!("Scritto in «{}»: {}", field_name(w), typed(&e.widget_name(), &e.text())))
        }
        Kind::Enter => Some(format!("Premuto Invio in «{}»", field_name(w))),
        Kind::MenuItem => {
            let in_combo = w.ancestor(gtk::Menu::static_type()).and_then(|m| m.downcast::<gtk::Menu>().ok()).and_then(|m| m.attach_widget()).is_some_and(|a| a.is::<gtk::ComboBox>());
            if in_combo { None } else { Some(format!("Scelto dal menù «{}»", own_name(w)?)) }
        }
        Kind::Response => {
            let name = dialog_of(w).unwrap_or_else(|| "senza nome".into());
            let r = response?;
            // Dopo la risposta l'app chiude la finestra, e GTK lo dice come se l'avesse chiusa
            // l'utente.
            const ANSWERED: &str = "ci-risposto";
            if w.widget_name() == ANSWERED {
                return None;
            }
            w.set_widget_name(ANSWERED);
            if let Some(c) = w.downcast_ref::<gtk::FileChooserDialog>()
                && r == -3
            {
                let p = c.filename()?;
                return Some(format!("Scelto in «{name}»: {}", p.display()));
            }
            // Gli altri pulsanti sono già scritti quando si premono.
            (r == -4).then(|| format!("Chiusa la finestra «{name}» senza rispondere"))
        }
        Kind::FileSet => {
            let c = w.downcast_ref::<gtk::FileChooserButton>()?;
            Some(format!("Scelto in «{}»: {}", field_name(w), c.filename()?.display()))
        }
        Kind::Close => (w.is::<gtk::Window>() && !w.is::<gtk::Dialog>()).then(|| "Chiusa la finestra dell'app".to_string()),
    }
}

unsafe extern "C" fn hook(_: *mut gobject_ffi::GSignalInvocationHint, n: u32, params: *const gobject_ffi::GValue, data: glib::ffi::gpointer) -> glib::ffi::gboolean {
    // Un difetto qui non deve toccare il lavoro: un panic non può attraversare GTK.
    let _ = std::panic::catch_unwind(|| {
        // SAFETY: il primo valore di ogni segnale è l'oggetto che lo emette, e i segnali scelti
        // sotto sono tutti di componenti (GtkWidget); «response» ha un intero come secondo.
        let (obj, response): (Option<glib::Object>, Option<i32>) = unsafe {
            let o = gobject_ffi::g_value_get_object(params);
            let kind = KINDS.get(data as usize);
            let r = (n > 1 && matches!(kind, Some(Kind::Response))).then(|| gobject_ffi::g_value_get_int(params.add(1)));
            // Un componente appena creato non è ancora di nessuno («floating»): prenderlo e lasciarlo
            // qui lo distruggerebbe.
            (if o.is_null() || gobject_ffi::g_object_is_floating(o) != 0 { None } else { Some(from_glib_none(o)) }, r)
        };
        let w = obj.and_then(|o| o.downcast::<gtk::Widget>().ok());
        // Ciò che non si vede non lo ha toccato nessuno. Un menù invece si chiude prima di avvisare.
        if let (Some(w), Some(kind)) = (w, KINDS.get(data as usize))
            && (w.is_mapped() || matches!(kind, Kind::MenuItem))
            && let Some(t) = describe(*kind, &w, response)
        {
            record(&t);
        }
    });
    glib::ffi::GTRUE
}

/// Comincia ad ascoltare. Va chiamata una volta, con GTK già avviato.
pub fn listen() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        for (i, k) in KINDS.iter().enumerate() {
            let (class, signal) = match k {
                Kind::Clicked => (gtk::Button::static_type(), "clicked"),
                Kind::Toggled => (gtk::ToggleButton::static_type(), "toggled"),
                Kind::Combo => (gtk::ComboBox::static_type(), "changed"),
                Kind::Number => (gtk::SpinButton::static_type(), "value-changed"),
                Kind::Text => (gtk::Entry::static_type(), "changed"),
                Kind::Enter => (gtk::Entry::static_type(), "activate"),
                Kind::MenuItem => (gtk::MenuItem::static_type(), "activate"),
                Kind::Response => (gtk::Dialog::static_type(), "response"),
                Kind::FileSet => (gtk::FileChooserButton::static_type(), "file-set"),
                Kind::Close => (gtk::Widget::static_type(), "delete-event"),
            };
            use glib::translate::IntoGlib;
            // SAFETY: i segnali esistono solo dopo aver caricato la classe, che resta caricata;
            // `hook` vive quanto il programma e `data` è solo un numero.
            unsafe {
                gobject_ffi::g_type_class_ref(class.into_glib());
                let id = gobject_ffi::g_signal_lookup(signal.to_glib_none().0, class.into_glib());
                if id != 0 {
                    gobject_ffi::g_signal_add_emission_hook(id, 0, Some(hook), i as glib::ffi::gpointer, None);
                }
            }
        }
        record("Aperto Crogiolo");
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn azioni_prima_e_durante() {
        record("Scritto in «Nome»: g");
        record("Scritto in «Nome»: galculator di mario@posta.it");
        record("Premuto «Compila»");
        let mut lines = job_started();
        lines.push("▶ Compilazione".into());
        record("Impostato «Core»: 4");
        record("Impostato «Core»: 3");
        record("Premuto «Pausa»");
        lines.extend(pending());
        job_ended();
        record("Premuto «Altro»");
        assert!(pending().is_empty());
        let (a, rest) = take_out(lines);
        assert_eq!(rest, ["▶ Compilazione"]);
        let t = section(&a);
        println!("{t}");
        let (before, during) = t.split_once("Durante il lavoro:").unwrap();
        assert!(before.contains("] Scritto in «Nome»: galculator di ***@***\n") && !before.contains(": g\n") && before.contains("] Premuto «Compila»\n"));
        assert!(during.contains("] Impostato «Core»: 3\n") && !during.contains(": 4\n") && during.contains("] Premuto «Pausa»\n"));
        let en = crate::i18n::log_text_en(&t);
        for s in ["USER ACTIONS", "Before the job:", "During the job:", "] Typed in “Nome”: galculator", "] Pressed “Build”", "] Pressed “Pause”", "] Set “Core”: 3"] {
            assert!(en.contains(s), "{s}\n{en}");
        }
    }

    #[test]
    fn email_e_git() {
        assert_eq!(no_emails("a git@github.com:x/y.git b"), "a git@github.com:x/y.git b");
        assert_eq!(no_emails("Mario <mario.rossi@posta.it>, fine"), "Mario <***@***>, fine");
        assert_eq!(no_emails("https://u:t@sito.it/x @ y@"), "https://u:***@***/x @ y@");
    }

    #[test]
    fn solo_testo_riconosciuto() {
        let chat = "Ottimo! Ora crea il pacchetto da https://github.com/flameshot-org/flameshot, installalo e dimmi";
        let n = chat.chars().count();
        assert_eq!(typed("", chat), format!("testo che non è un link ({n} caratteri)"));
        assert_eq!(typed("", "https://github.com/a/b poi segreto"), "testo che non è un link (34 caratteri)");
        assert_eq!(typed("", "hunter2"), "testo che non è un link (7 caratteri)");
        assert_eq!(typed("", "  "), "(vuoto)");
        for ok in ["https://github.com/flameshot-org/flameshot", "https://github.com/a/b#v1.2", "git@github.com:a/b.git", "https://sito.it/x-1.2.tar.gz"] {
            assert_eq!(typed("", ok), ok);
        }
        assert_eq!(typed("", "https://mario:segreto@github.com/a/b?private=1"), "https://github.com/a/b");
        assert_eq!(typed("", "https://sito.it/x.zip?firma=abc#chiave"), "https://sito.it/x.zip");
        for no in ["https://docs.google.com/document/d/1AbC/edit", "https://gist.github.com/a/123", "https://github.com/settings", "https://claude.ai/code/1"] {
            assert_eq!(typed("", no), format!("link che non sembra di un progetto ({} caratteri)", no.len()));
        }
        assert_eq!(typed("", "/usr"), "/usr");
        assert_eq!(typed("", "file:///etc/passwd"), "file che non è un archivio (18 caratteri)");
        assert_eq!(typed("", "/non/esiste/diario segreto.txt"), "percorso che non esiste (30 caratteri)");
        assert_eq!(typed(NAME_FIELD, "gtk-app2"), "gtk-app2");
        assert_eq!(typed(NAME_FIELD, "Passw0rd!"), "testo che non è un nome di pacchetto (9 caratteri)");
        assert_eq!(typed(VERSION_FIELD, "1.2.3+git1"), "1.2.3+git1");
        assert_eq!(typed(VERSION_FIELD, "ciao a tutti"), "testo che non è una versione (12 caratteri)");
        let en = crate::i18n::log_text_en("  [18:03:16] Scritto in «Versione»: testo che non è una versione (12 caratteri)");
        assert!(en.contains("text that is not a version (12 characters)"), "{en}");
    }

    #[test]
    fn log_della_0_3_1() {
        let old = "App: Crogiolo 0.3.1 (installato)\n  [18:03:16] Scritto in «Oppure incolla un link»: Ottimo: il «coso» segreto\n  [18:03:45] Scritto in «Oppure incolla un link»: https://github.com/a/b\n  [30/12 18:03:46] Scritto in «Versione»: 1.2\n  [18:03:47] Scritto in «Nome pacchetto»: (vuoto)\n  [18:03:48] Typed in “Or paste a link”: Great secret\n  [18:03:49] Trascinato nella finestra: /non/esiste\nfine\n";
        let new = clean_old_log(old);
        println!("{new}");
        assert!(!new.contains("segreto") && !new.contains("secret") && new.contains("“Or paste a link”: text that is not a link (12 characters)\n"));
        assert!(new.contains("finestra: percorso che non esiste (11 caratteri)\nfine\n"));
        for same in [": https://github.com/a/b\n", "[30/12 18:03:46] Scritto in «Versione»: 1.2\n", "pacchetto»: (vuoto)\n"] {
            assert!(new.contains(same), "{same}");
        }
        assert_eq!(clean_old_log("App: Crogiolo 0.3.0 (x)\n  [1] Scritto in «a»: b"), "App: Crogiolo 0.3.0 (x)\n  [1] Scritto in «a»: b");
    }
}
