//! Invio di un log su GitHub: il testo da incollare e l'indirizzo della segnalazione già
//! compilata. L'app non spedisce niente e non ha credenziali: copia il log, apre il browser, e
//! chi usa l'app decide lì se inviare. Il log va incollato come testo perché GitHub non accetta
//! file da un indirizzo, e perché così si legge senza scaricare allegati.

use crate::browser;
use crate::i18n::tr;
use gtk::prelude::*;
use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

/// Repository che riceve le segnalazioni: l'unico punto da cambiare se cambia nome.
pub const REPO: &str = "alessandrodpelle-maker/crogiolo";
/// Spiegazione dei pulsanti che inviano un log.
pub const HELP: &str = "Segnala un problema su GitHub con questo log. Prima vedi il testo e puoi correggerlo; l'app non invia niente da sola.";
/// Modulo in .github/ISSUE_TEMPLATE: i campi compilati qui sono «versione» e «diagnosi».
const TEMPLATE: &str = "log.yml";

/// Una segnalazione può avere 65536 caratteri in tutto: resta posto per gli altri campi.
const MAX_LOG: usize = 55_000;
/// Oltre circa 8000 caratteri GitHub rifiuta l'indirizzo, e chi non ha ancora fatto l'accesso
/// passa da una pagina che lo codifica una seconda volta.
const MAX_URL: usize = 4_500;

/// Inizio dell'avviso sul file completo (vedi [`copy`]).
const LONG: &str = "Il log è lungo:";

/// Titoli del log nelle due lingue in cui può essere scritto (vedi i18n.rs).
const DETAILS: [&str; 2] = ["\nDETTAGLI TECNICI, FASE PER FASE\n", "\nTECHNICAL DETAILS, STEP BY STEP\n"];

/// Invia un log salvato. Ritorna le righe da mostrare a chi usa l'app.
pub fn send_file(window: &gtk::ApplicationWindow, project: &str, log: &Path) -> Vec<String> {
    match std::fs::read(log) {
        // I log delle versioni vecchie possono avere dati che oggi si tolgono.
        Ok(b) => {
            let text = crate::privacy::anonymize(&crate::actions::clean_old_log(&String::from_utf8_lossy(&b)));
            let file = log.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            send(window, project, &file, &text)
        }
        Err(e) => vec![format!("✘ Non riesco ad aprire il log: {e}")],
    }
}

/// Mostra ciò che diventerà pubblico (si può correggere). Da lì si copia il log e si apre la
/// segnalazione già compilata nel browser scelto, oppure si copiano indirizzo e log per usarli
/// dove si vuole. `text` non deve avere dati personali; `file` è il nome da dare alla copia
/// completa se il log è lungo. Ritorna le righe da mostrare a chi usa l'app.
pub fn send(window: &gtk::ApplicationWindow, project: &str, file: &str, text: &str) -> Vec<String> {
    let dlg = gtk::Dialog::with_buttons(
        Some(tr("Invia log su GitHub")),
        Some(window),
        gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
        &[(tr("Chiudi"), gtk::ResponseType::Cancel)],
    );
    let go = dlg.add_button(tr("Copia e apri GitHub"), gtk::ResponseType::Accept);
    crate::ui::primary(&go);
    dlg.set_default_size(820, 560);
    let area = dlg.content_area();
    area.set_spacing(8);
    area.set_border_width(10);
    let label = |markup: &str| gtk::Label::builder().label(markup).use_markup(true).wrap(true).xalign(0.0).max_width_chars(100).build();
    let esc = |t: &'static str| gtk::glib::markup_escape_text(tr(t));
    area.pack_start(
        &label(&format!(
            "<b>{}</b> {}",
            esc("Questo testo diventerà pubblico: chiunque potrà leggerlo."),
            esc("Il tuo nome utente, il nome del PC, la cartella home e le password negli indirizzi sono già tolti. Rileggilo: qui puoi cancellare o cambiare quello che non vuoi pubblicare.")
        )),
        false,
        false,
        0,
    );
    let view = gtk::TextView::builder().monospace(true).left_margin(6).right_margin(6).build();
    let buf = view.buffer().unwrap_or_default();
    buf.set_text(text);
    buf.place_cursor(&buf.start_iter());
    let scroll = gtk::ScrolledWindow::builder().shadow_type(gtk::ShadowType::In).build();
    scroll.add(&view);
    area.pack_start(&scroll, true, true, 0);

    let (browsers, has_default) = browser::installed();
    let row = crate::ui::hbox(8);
    let combo = gtk::ComboBoxText::new();
    combo.set_tooltip_text(Some(tr("Scegli quello in cui hai già fatto l'accesso a GitHub: l'app se lo ricorda")));
    for (i, b) in browsers.iter().enumerate() {
        combo.append_text(&if i == 0 && has_default { tr("{} (predefinito)").replace("{}", &b.name) } else { b.name.clone() });
    }
    crate::ellipsize(&combo);
    if browsers.is_empty() {
        go.set_sensitive(false);
    } else {
        combo.set_active(Some(browser::remembered(&browsers) as u32));
        let l = gtk::Label::new(Some(tr("Apri con:")));
        l.set_mnemonic_widget(Some(&combo));
        row.pack_start(&l, false, false, 0);
        row.pack_start(&combo, true, true, 0);
    }
    let copy_url = crate::ui::button("Copia l'indirizzo", None);
    copy_url.set_tooltip_text(Some(tr("Per aprire la segnalazione in un altro browser o su un altro computer")));
    let copy_log = crate::ui::button("Copia il log", None);
    row.pack_end(&copy_log, false, false, 0);
    row.pack_end(&copy_url, false, false, 0);
    area.pack_start(&row, false, false, 0);
    let status = label(&esc(if browsers.is_empty() {
        "Non trovo nessun browser su questo PC. Copia l'indirizzo e aprilo dove vuoi, poi copia il log e incollalo nel campo «Log». Serve un account GitHub gratuito."
    } else {
        "Poi si apre il browser con la segnalazione già compilata: fai clic nel campo «Log», incolla con Ctrl+V e invia. Serve un account GitHub gratuito. Finché non invii la pagina, il log non viene pubblicato."
    }));
    area.pack_start(&status, false, false, 0);
    let show_file = crate::ui::button("Mostra il file completo da trascinare", Some("folder-open-symbolic"));
    show_file.set_no_show_all(true);
    show_file.set_halign(gtk::Align::Start);
    show_file.connect_clicked(|_| {
        let _ = browser::open_uri(&gtk::gio::File::for_path(crate::folders::Folder::ExportedLogs.path()).uri());
    });
    area.pack_start(&show_file, false, false, 0);

    // Ciò che è successo, da ripetere nella finestra principale alla chiusura: solo l'ultimo esito.
    let said: Rc<RefCell<Vec<String>>> = Rc::default();
    let tell = {
        let said = said.clone();
        move |lines: Vec<String>| {
            // Il file da trascinare è l'unica cosa che resta da fare a mano: si deve notare.
            let long = |l: &str| l.starts_with(LONG);
            let shown: Vec<String> = lines
                .iter()
                .map(|l| {
                    let t = gtk::glib::markup_escape_text(&crate::i18n::tr_line(l));
                    if long(l) { format!("<b>{t}</b>") } else { t.to_string() }
                })
                .collect();
            status.set_markup(&shown.join("\n"));
            show_file.set_visible(lines.iter().any(|l| long(l)));
            *said.borrow_mut() = lines;
        }
    };
    // Il testo com'è adesso, con le correzioni di chi usa l'app.
    let now = move || buf.text(&buf.start_iter(), &buf.end_iter(), false).map(|t| t.to_string()).unwrap_or_default();
    {
        let (tell, now, project) = (tell.clone(), now.clone(), project.to_string());
        copy_url.connect_clicked(move |_| {
            clipboard(&prepare(&project, &now()).url);
            tell(vec!["✔ Indirizzo copiato: incollalo nel browser che preferisci, poi torna qui e premi «Copia il log».".into()]);
        });
    }
    {
        let (tell, now, project, file) = (tell.clone(), now.clone(), project.to_string(), file.to_string());
        copy_log.connect_clicked(move |_| tell(copy(&prepare(&project, &now()), &now(), &file)));
    }
    dlg.show_all();
    view.grab_focus();
    // Resta aperta: se in quel browser non c'è l'accesso a GitHub se ne prova subito un altro.
    while dlg.run() == gtk::ResponseType::Accept {
        let Some((i, b)) = combo.active().and_then(|i| Some((i, browsers.get(i as usize)?))) else { continue };
        browser::remember(b, i == 0 && has_default);
        let text = now();
        let r = prepare(project, &text);
        let mut lines = copy(&r, &text, file);
        match b.open(&r.url) {
            Ok(()) => lines.push("Se GitHub dice che la pagina non esiste o chiede di accedere, fai l'accesso o scegli un altro browser.".into()),
            Err(e) => {
                lines.push(format!("✘ Non riesco ad aprire il browser: {e}"));
                lines.push("Scegline un altro, oppure premi «Copia l'indirizzo» e aprilo tu.".into());
            }
        }
        tell(lines);
    }
    dlg.close();
    said.take()
}

fn clipboard(text: &str) {
    let clip = gtk::Clipboard::get(&gtk::gdk::SELECTION_CLIPBOARD);
    clip.set_text(text);
    // Resta da incollare anche se l'app si chiude prima.
    clip.store();
}

/// Copia il log; se è troppo lungo salva anche quello completo (`text`), da trascinare.
fn copy(r: &Report, text: &str, file: &str) -> Vec<String> {
    clipboard(&r.log);
    let mut said = vec!["✔ Log copiato: nella pagina di GitHub fai clic nel campo «Log» e incolla con Ctrl+V.".to_string()];
    if r.cut {
        // Il file ha il testo rivisto, non quello della cronologia.
        let d = crate::folders::Folder::ExportedLogs.path();
        let _ = std::fs::create_dir_all(&d);
        let path = d.join(format!("github-{file}"));
        said.push(match std::fs::write(&path, text) {
            Ok(()) => format!(
                "{LONG} ho copiato le parti che contano. Quello completo è in {}: trascinalo nel campo «File completo».",
                path.display()
            ),
            Err(e) => format!("✘ Log non salvato: {e}"),
        });
    }
    said
}

pub struct Report {
    /// Testo da incollare nel campo «log».
    pub log: String,
    /// Il log è più lungo del massimo: quello completo è nel file.
    pub cut: bool,
    pub url: String,
}

/// `log`: il testo già senza dati personali, come lo ha visto e lasciato chi usa l'app.
pub fn prepare(project: &str, log: &str) -> Report {
    let short = shorten(log, MAX_LOG);
    Report {
        cut: short.is_some(),
        log: fenced(short.as_deref().unwrap_or(log)),
        url: url(project, log),
    }
}

/// Nel modulo il log sta in un riquadro di codice, che tre accenti gravi chiuderebbero.
fn fenced(t: &str) -> String {
    t.replace("```", "'''")
}

fn first(t: &str, n: usize) -> &str {
    t.char_indices().nth(n).map_or(t, |(i, _)| &t[..i])
}

fn last(t: &str, n: usize) -> &str {
    let skip = t.chars().count().saturating_sub(n);
    t.char_indices().nth(skip).map_or("", |(i, _)| &t[i..])
}

/// I primi `head` e gli ultimi `tail` caratteri, a righe intere quando si può.
fn ends(t: &str, head: usize, tail: usize) -> String {
    if t.chars().count() <= head + tail {
        return t.to_string();
    }
    let a = first(t, head);
    let a = a.rfind('\n').map_or(a, |i| &a[..i]);
    let b = last(t, tail);
    let b = b.find('\n').map_or(b, |i| &b[i + 1..]);
    let gone = t.lines().count().saturating_sub(a.lines().count() + b.lines().count());
    let note = crate::i18n::log_line(&format!("[… {gone} righe tolte per la lunghezza: sono nel file completo …]"));
    format!("{a}\n\n{note}\n\n{b}")
}

/// Righe con cui apt, dnf e zypper raccontano un'installazione riuscita: le prime da togliere. Gli
/// errori («E: …», «Err: …») restano.
fn is_install_chatter(l: &str) -> bool {
    const START: [&str; 14] = [
        "Get:", "Hit:", "Ign:", "Selecting previously unselected", "Preparing to unpack", "Unpacking ", "Setting up ", "Processing triggers for ",
        "(Reading database", "Reading package lists", "Reading state information", "Building dependency tree", "Adding debian:", "Retrieving:",
    ];
    let l = l.trim_start();
    // «[12/345] Installing foo-1.0» di dnf.
    let dnf = l.strip_prefix('[').and_then(|r| r.split_once("] ")).is_some_and(|(n, r)| {
        n.contains('/') && n.bytes().all(|b| b.is_ascii_digit() || b == b'/' || b == b' ') && ["Installing ", "Upgrading ", "Verify package files"].iter().any(|w| r.starts_with(w)) && r.contains("100%")
    });
    dnf || START.iter().any(|p| l.starts_with(p))
}

/// Il log entro `max` caratteri, o `None` se ci sta già. Diagnosi, ambiente e fasi (con l'errore
/// per intero) contano più dei dettagli. Di questi si tolgono prima le righe dei pacchetti
/// installati; poi ogni fase ha la stessa parte, così nessuna sparisce per intero.
fn shorten(log: &str, max: usize) -> Option<String> {
    if log.chars().count() <= max {
        return None;
    }
    let max = max - 200; // le righe che avvisano dei tagli
    let (top, details) = DETAILS.iter().find_map(|d| log.find(d)).map_or(("", log), |i| log.split_at(i));
    let top = ends(top, max / 2, max / 4);
    let left = max.saturating_sub(top.chars().count());
    let kept: Vec<&str> = details.split('\n').filter(|l| !is_install_chatter(l)).collect();
    let gone = details.split('\n').count() - kept.len();
    let mut details = kept.join("\n");
    if gone > 0 {
        let note = crate::i18n::log_line(&format!("[… {gone} righe sull'installazione dei pacchetti tolte per la lunghezza: sono nel file completo …]"));
        details = format!("\n{note}{details}");
    }
    if details.chars().count() <= left {
        return Some(format!("{top}{details}"));
    }
    // Ogni fase comincia con «--- Fase N» (in inglese «--- Step N»).
    let mut phases: Vec<String> = vec![String::new()];
    for l in details.split_inclusive('\n') {
        if l.starts_with("--- Fase ") || l.starts_with("--- Step ") {
            phases.push(String::new());
        }
        phases.last_mut().unwrap().push_str(l);
    }
    let sizes: Vec<usize> = phases.iter().map(|p| p.chars().count()).collect();
    // La parte più grande con cui tutto ci sta: le fasi corte restano intere e lasciano posto alle altre.
    const NOTE: usize = 120;
    let total = |cap: usize| sizes.iter().map(|n| if *n <= cap { *n } else { cap + NOTE }).sum::<usize>();
    let (mut low, mut high) = (0, left);
    while low < high {
        let cap = (low + high).div_ceil(2);
        if total(cap) <= left { low = cap } else { high = cap - 1 }
    }
    if low < 300 {
        // Troppe fasi per dare a ognuna qualcosa di utile.
        return Some(format!("{top}{}", ends(&details, left / 3, left - left / 3)));
    }
    let details: String = phases.iter().zip(&sizes).map(|(p, n)| if *n <= low { p.clone() } else { format!("{}\n", ends(p.trim_end(), low / 3, low - low / 3 - 1)) }).collect();
    Some(format!("{top}{details}"))
}

/// Il valore di «Chiave: valore» nella testa del log.
fn field<'a>(log: &'a str, keys: &[&str]) -> Option<&'a str> {
    log.lines().take(400).find_map(|l| keys.iter().find_map(|k| l.strip_prefix(k))).map(str::trim).filter(|v| !v.is_empty())
}

/// Il riquadro «DIAGNOSI», senza titolo.
fn diagnosis(log: &str) -> &str {
    let Some((_, t)) = log.split_once("DIAGNOSI\n").or_else(|| log.split_once("DIAGNOSIS\n")) else { return "" };
    let t = t.trim_start_matches(['=', '\n']);
    t.split("\n=====").next().unwrap_or(t).trim()
}

fn url(project: &str, log: &str) -> String {
    let title = match field(log, &["Passo fallito:", "Failed step:"]) {
        Some(step) => format!("[log] {project}: {step}"),
        None => format!("[log] {project}"),
    };
    let version = [field(log, &["App:"]), field(log, &["Distro:"])].into_iter().flatten().collect::<Vec<_>>().join(", ");
    let mut u = format!(
        "https://github.com/{REPO}/issues/new?template={TEMPLATE}&title={}&versione={}&diagnosi=",
        encode(first(&title, 150)),
        encode(first(&version, 150))
    );
    // Righe intere, finché l'indirizzo resta corto: la diagnosi completa è anche nel log.
    for l in fenced(diagnosis(log)).lines() {
        let l = encode(&format!("{l}\n"));
        if u.len() + l.len() > MAX_URL {
            break;
        }
        u.push_str(&l);
    }
    u
}

fn encode(t: &str) -> String {
    let mut out = String::with_capacity(t.len() * 2);
    for b in t.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(details: usize) -> String {
        let r = "=".repeat(70);
        format!(
            "{r}\nDIAGNOSI\n{r}\nEsito: NON riuscito (durata 2 s)\nPasso fallito: Configurazione (meson)\nCausa: a & b #1 è\n\n\
             {r}\nAMBIENTE\n{r}\nApp: Crogiolo 0.2.19\nDistro: MX 25\n{r}\nFASI, IN ORDINE\n{r}\n1. ✘ errore\n\
             {r}{}{r}\n{}ultima riga\n",
            DETAILS[0],
            (0..details).map(|i| format!("riga è {i}\n")).collect::<String>()
        )
    }

    #[test]
    fn indirizzo_compilato() {
        let r = prepare("htop", &sample(3));
        assert!(!r.cut && r.log == sample(3));
        assert!(r.url.starts_with(&format!("https://github.com/{REPO}/issues/new?template=log.yml&title=%5Blog%5D%20htop%3A%20Configurazione%20%28meson%29&versione=Crogiolo%200.2.19%2C%20MX%2025&diagnosi=Esito%3A")), "{}", r.url);
        assert!(r.url.ends_with("Causa%3A%20a%20%26%20b%20%231%20%C3%A8%0A"), "{}", r.url);
    }

    #[test]
    fn log_lungo_accorciato() {
        let r = prepare("htop", &sample(20_000));
        assert!(r.cut && r.log.chars().count() <= MAX_LOG);
        for t in ["Passo fallito: Configurazione", "1. ✘ errore", "riga è 0\n", "righe tolte", "riga è 19999\nultima riga\n"] {
            assert!(r.log.contains(t), "{t}");
        }
        // Una sola riga enorme, senza sezioni.
        let one = shorten(&"è".repeat(200_000), MAX_LOG).unwrap();
        assert!(one.chars().count() <= MAX_LOG);
    }

    /// Ogni fase tiene la sua parte e le righe di apt si tolgono per prime.
    #[test]
    fn log_lungo_con_tutte_le_fasi() {
        let mut log = format!("DIAGNOSI\n{}\n--- Fase 1: Dipendenze (9 righe) ---\nE: errore di apt\n", DETAILS[0]);
        (0..900).for_each(|i| log.push_str(&format!("Get:{i} http://deb.debian.org/debian testing/main amd64 pacchetto-{i}\nSetting up pacchetto-{i} ...\n")));
        let light = shorten(&log, 20_000).unwrap();
        assert!(!light.contains("Get:") && light.contains("E: errore di apt") && light.contains("1800 righe sull'installazione"), "{light}");
        for f in 2..12 {
            log.push_str(&format!("\n--- Fase {f}: passo {f} (900 righe) ---\n$ comando {f}\n"));
            (0..900).for_each(|i| log.push_str(&format!("riga {i} della fase {f}\n")));
        }
        log.push_str("\n--- Fase 12: corta (1 righe) ---\ntutta intera\n");
        let t = shorten(&log, 20_000).unwrap();
        assert!(t.chars().count() <= 20_000, "{}", t.chars().count());
        assert!(t.chars().count() > 17_000, "{}", t.chars().count());
        for f in 2..12 {
            assert!(t.contains(&format!("$ comando {f}\n")) && t.contains(&format!("riga 899 della fase {f}\n")), "fase {f}");
        }
        assert!(t.contains("tutta intera"));
    }

    #[test]
    fn diagnosi_lunga_e_riquadro() {
        let long = sample(1).replace("Causa: ", &format!("Causa: {}", "  | errore ```x```\n".repeat(900)));
        let r = prepare(&"n".repeat(500), &long);
        assert!(r.url.len() <= MAX_URL && !r.log.contains("```") && !r.url.contains("%60"));
        assert!(prepare("x", "").url.ends_with("&title=%5Blog%5D%20x&versione=&diagnosi="));
    }

    /// `CI_LOG=file cargo test segnalazione_vera -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn segnalazione_vera() {
        let t = std::fs::read_to_string(std::env::var("CI_LOG").unwrap()).unwrap();
        let r = prepare("prova", &t);
        println!("{} → {} caratteri, indirizzo {}\n{}", t.chars().count(), r.log.chars().count(), r.url.len(), r.url);
        std::fs::write("/tmp/segnalazione.txt", &r.log).unwrap();
        assert!(r.log.chars().count() <= MAX_LOG && r.url.len() <= MAX_URL);
    }
}
