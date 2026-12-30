//! Invio di un log su GitHub: il testo da incollare e l'indirizzo della segnalazione già
//! compilata. L'app non spedisce niente e non ha credenziali: copia il log, apre il browser, e
//! chi usa l'app decide lì se inviare. Il log va incollato come testo perché GitHub non accetta
//! file da un indirizzo, e perché così si legge senza scaricare allegati.

use crate::i18n::tr;
use gtk::prelude::*;
use std::path::Path;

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

/// Titoli del log nelle due lingue in cui può essere scritto (vedi i18n.rs).
const DETAILS: [&str; 2] = ["\nDETTAGLI TECNICI, FASE PER FASE\n", "\nTECHNICAL DETAILS, STEP BY STEP\n"];

/// Invia un log salvato. Ritorna le righe da mostrare a chi usa l'app.
pub fn send_file(window: &gtk::ApplicationWindow, project: &str, log: &Path) -> Vec<String> {
    match std::fs::read(log) {
        // I log delle versioni vecchie possono avere dati che oggi si tolgono.
        Ok(b) => {
            let text = crate::privacy::anonymize(&String::from_utf8_lossy(&b));
            let file = log.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            send(window, project, &file, &text)
        }
        Err(e) => vec![format!("✘ Non riesco ad aprire il log: {e}")],
    }
}

/// Mostra ciò che diventerà pubblico (si può correggere), poi copia il log e apre nel browser
/// la segnalazione già compilata. `text` non deve avere dati personali; `file` è il nome da dare
/// alla copia completa se il log è lungo. Ritorna le righe da mostrare a chi usa l'app.
pub fn send(window: &gtk::ApplicationWindow, project: &str, file: &str, text: &str) -> Vec<String> {
    let Some(text) = review(window, text) else { return Vec::new() };
    let r = prepare(project, &text);
    let clip = gtk::Clipboard::get(&gtk::gdk::SELECTION_CLIPBOARD);
    clip.set_text(&r.log);
    // Resta da incollare anche se l'app si chiude prima.
    clip.store();
    let mut said = vec!["✔ Log copiato: nella pagina di GitHub fai clic nel campo «Log» e incolla con Ctrl+V.".to_string()];
    if r.cut {
        // Il file ha il testo rivisto, non quello della cronologia.
        let d = crate::folders::Folder::ExportedLogs.path();
        let _ = std::fs::create_dir_all(&d);
        let path = d.join(format!("github-{file}"));
        said.push(match std::fs::write(&path, &text) {
            Ok(()) => format!(
                "Il log è lungo: ho copiato le parti che contano. Quello completo è in {}: trascinalo nel campo «File completo».",
                path.display()
            ),
            Err(e) => format!("✘ Log non salvato: {e}"),
        });
    }
    if let Err(e) = gtk::gio::AppInfo::launch_default_for_uri(&r.url, None::<&gtk::gio::AppLaunchContext>) {
        said.push(format!("✘ Non riesco ad aprire il browser: {e}"));
        said.push(format!("Apri questa pagina e incolla lì il log: https://github.com/{REPO}/issues/new?template={TEMPLATE}"));
    }
    said
}

/// La finestra con il testo: quello lasciato da chi usa l'app, o `None` se annulla.
fn review(window: &gtk::ApplicationWindow, text: &str) -> Option<String> {
    let dlg = gtk::Dialog::with_buttons(
        Some(tr("Invia log su GitHub")),
        Some(window),
        gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
        &[(tr("Annulla"), gtk::ResponseType::Cancel)],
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
    let buf = view.buffer()?;
    buf.set_text(text);
    buf.place_cursor(&buf.start_iter());
    let scroll = gtk::ScrolledWindow::builder().shadow_type(gtk::ShadowType::In).build();
    scroll.add(&view);
    area.pack_start(&scroll, true, true, 0);
    area.pack_start(
        &label(&esc("Poi si apre il browser con la segnalazione già compilata: fai clic nel campo «Log», incolla con Ctrl+V e invia. Serve un account GitHub gratuito. Finché non invii la pagina, il log non viene pubblicato.")),
        false,
        false,
        0,
    );
    dlg.show_all();
    view.grab_focus();
    let ok = dlg.run() == gtk::ResponseType::Accept;
    let text = buf.text(&buf.start_iter(), &buf.end_iter(), false).map(|t| t.to_string()).unwrap_or_default();
    dlg.close();
    ok.then_some(text)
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

/// Il log entro `max` caratteri, o `None` se ci sta già. Diagnosi, ambiente e fasi (con l'errore
/// per intero) contano più dei dettagli, dei quali serve soprattutto la fine.
fn shorten(log: &str, max: usize) -> Option<String> {
    if log.chars().count() <= max {
        return None;
    }
    let max = max - 200; // le righe che avvisano dei tagli
    let (top, details) = DETAILS.iter().find_map(|d| log.find(d)).map_or(("", log), |i| log.split_at(i));
    let top = ends(top, max / 2, max / 4);
    let left = max.saturating_sub(top.chars().count());
    Some(format!("{top}{}", ends(details, left / 3, left - left / 3)))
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
