//! Crogiolo — interfaccia GTK3 per compilare e installare programmi da sorgente.

mod actions;
mod api;
mod beside;
mod browser;
mod builddep;
mod bundled;
mod cleanup;
mod companions;
mod compat;
mod config;
mod container;
mod cpulimit;
mod estimate;
mod folders;
mod foreign;
mod culprit;
mod deps;
mod detect;
mod distro_data;
mod embedded;
mod i18n;
mod gitversion;
mod glibdata;
mod index;
mod installed;
mod jack;
mod joblog;
mod logview;
mod known;
mod longnames;
mod launcher;
mod newer;
mod ownscript;
mod package;
mod perl;
mod parts;
mod pkgmgr;
mod prescan;
mod privacy;
mod progress;
mod readme;
mod recipe;
mod report;
mod resume;
mod runner;
mod runtime;
mod scripts;
mod selfupdate;
mod services;
mod slim;
mod source;
mod starter;
mod tools;
mod translations;
mod ui;
mod updates;
mod versions;
mod windows;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, glib};

use detect::BuildSystem;
use i18n::{tr, tr_line};
use package::Format;
use runner::{Ctx, Job, Msg, Step, run_steps};

const MAX_LOG_LINES: i32 = 30_000;

struct State {
    dir: Option<PathBuf>,
    /// Sistema usato davvero: quello rilevato se il menù è su «Automatico».
    sys: BuildSystem,
    /// Sistema rilevato automaticamente nell'ultima «Prepara».
    detected: BuildSystem,
    running: Option<Job>,
    /// Segnalazione del linker veloce da ripetere in fondo al log.
    linker_note: Option<String>,
    /// Ultime dimensioni calcolate in «Spazio e pulizia».
    sizes: Vec<(cleanup::Category, u64)>,
    cancel: Arc<AtomicBool>,
    /// Righe del lavoro in corso che segnalano dipendenze mancanti (solo quelle: il log
    /// completo sta nel riquadro, che ne tiene le ultime righe).
    job_dep_lines: Vec<String>,
    /// Il lavoro in corso è passato dal contenitore (righe «│»).
    job_from_container: bool,
    /// Ultimo controllo degli strumenti: elenco controllato e strumenti mancanti.
    tools_checked: Option<(Vec<String>, Vec<String>)>,
    suggestion_rows: Vec<(gtk::CheckButton, gtk::ComboBoxText)>,
    /// Nuove versioni trovate dall'ultimo controllo.
    updates: Vec<updates::Available>,
    /// Aggiornamento in corso: dopo «Prepara» parte da solo «Compila e installa».
    pending_update: Option<updates::Available>,
    /// Avanzamento del lavoro in corso.
    tracker: progress::Tracker,
    /// Pausa del lavoro in corso.
    paused: Arc<AtomicBool>,
    /// Il prossimo lavoro riprende una compilazione interrotta.
    resume_next: bool,
    /// Progetti in coda: si compilano uno dopo l'altro.
    queue: VecDeque<Queued>,
    /// La coda sta lavorando (si ferma con «Annulla»).
    queue_running: bool,
    /// Progetto della coda in preparazione: dopo «Prepara» parte da solo.
    pending_queue: Option<Queued>,
    /// Lavoro da far partire appena i sorgenti spariti sono stati preparati di nuovo.
    pending_job: Option<Job>,
    /// Riusciti e non riusciti in questo giro di coda.
    queue_stats: (u32, u32),
    /// Il lavoro che sta per partire crea un pacchetto? Con il suo nome per la barra.
    job_package: Option<&'static str>,
    /// … e in quanti secondi, di solito.
    job_package_secs: f64,
    /// L'orologio delle barre è già in moto.
    ticking: bool,
    /// Sorgente dell'ultima «Prepara» (per gli aggiornamenti e la ripresa).
    prepared_source: String,
    /// Pacchetto creato dall'ultimo lavoro (per l'avviso di fine).
    last_package: Option<PathBuf>,
    /// Formato e contenitore dell'ultimo lavoro.
    last_format: Format,
    last_container: bool,
    /// Log del lavoro in corso (cronologia) e quello dell'ultimo lavoro finito.
    job_log: Option<joblog::JobLog>,
    last_job_log: Option<PathBuf>,
    /// Si guarda la schermata di fine lavoro (finché non si sceglie cosa fare dopo).
    done: bool,
    /// C'è stato almeno un lavoro: i dettagli hanno qualcosa da mostrare.
    had_job: bool,
    /// Il controllo degli aggiornamenti l'ha chiesto chi usa l'app (non l'avvio).
    updates_asked: bool,
    /// Numero dell'ultimo avviso breve, per nascondere solo quello.
    notice_id: u32,
    /// Righe del riquadro del log prima della traduzione (solo con l'app in inglese).
    raw_log: std::collections::VecDeque<String>,
}

/// Un progetto in coda, con le scelte fatte quando è stato aggiunto.
#[derive(Clone)]
struct Queued {
    source: String,
    label: String,
    format: u32,
    install_after: bool,
    in_container: bool,
    auto_deps: bool,
    out_dir: Option<PathBuf>,
}

/// Posizione delle schede nel notebook (devono seguire l'ordine di append_page).
const PAGE_PACCHETTI: u32 = 1;
const PAGE_CRONOLOGIA: u32 = 2;
const PAGE_PULIZIA: u32 = 3;
const PAGE_INFO: u32 = 5;

/// Schermate di «Compila»: una alla volta, secondo a che punto è il lavoro.
const VIEW_INIZIO: &str = "inizio";
const VIEW_OPZIONI: &str = "opzioni";
const VIEW_LAVORO: &str = "lavoro";
const VIEW_FINE: &str = "fine";

/// «.tar.gz» → «*.[tT][aA][rR].[gG][zZ]»: modello per i filtri di GTK3, che distinguono
/// maiuscole e minuscole.
fn any_case_glob(ext: &str) -> String {
    let mut out = String::from("*");
    for c in ext.chars() {
        if c.is_ascii_alphabetic() {
            out.push_str(&format!("[{}{}]", c.to_ascii_lowercase(), c.to_ascii_uppercase()));
        } else {
            out.push(c);
        }
    }
    out
}

/// Nome breve di un sorgente per l'elenco della coda.
fn queue_label(source: &str) -> String {
    let t = source.trim().trim_end_matches('/');
    let t = t.split('#').next().unwrap_or(t);
    let last = t.rsplit('/').next().unwrap_or(t);
    let last = last.strip_suffix(".git").unwrap_or(last);
    if last.is_empty() {
        source.to_string()
    } else {
        last.to_string()
    }
}

#[derive(Clone)]
struct Ui {
    window: gtk::ApplicationWindow,
    source: gtk::Entry,
    /// Avviso sotto la zona del sorgente (schermata iniziale).
    start_note: gtk::Label,
    /// Le schermate di «Compila» (VIEW_*).
    view: gtk::Stack,
    /// Icone del programma nelle varie schermate, con la loro misura.
    app_icons: Vec<(gtk::Image, i32)>,
    project_title: gtk::Label,
    found_label: gtk::Label,
    dir_label: gtk::Label,
    sys_combo: gtk::ComboBoxText,
    advanced: gtk::Expander,
    name: gtk::Entry,
    version: gtk::Entry,
    format: gtk::ComboBoxText,
    install_after: gtk::CheckButton,
    /// «Dove compilare»: 0 = nel contenitore, 1 = su questo PC.
    in_container: gtk::ComboBoxText,
    /// «Per quale distro» (.deb/.rpm nel contenitore): id = chiave della base.
    target_distro: gtk::ComboBoxText,
    target_box: gtk::Box,
    auto_deps: gtk::CheckButton,
    out_dir: gtk::FileChooserButton,
    project_box: gtk::Box,
    /// Installa strumenti, Compila, Crea pacchetto, e il pulsante principale.
    action_buttons: Vec<gtk::Button>,
    more_btn: gtk::MenuButton,
    prepare_btn: gtk::Button,
    cancel_btn: gtk::Button,
    pause_btn: gtk::Button,
    spinner: gtk::Spinner,
    job_title: gtk::Label,
    status: gtk::Label,
    /// Avanzamento di tutto il lavoro, e sotto le fasi una per riga.
    progress: gtk::ProgressBar,
    total_text: gtk::Label,
    phases_card: gtk::Box,
    phase_rows: Rc<RefCell<Vec<PhaseRow>>>,
    queue_entry: gtk::Entry,
    /// Striscia del lavoro in corso nelle altre pagine.
    strip: gtk::Box,
    strip_label: gtk::Label,
    strip_bar: gtk::ProgressBar,
    strip_total: gtk::Label,
    /// Avviso breve in basso.
    notice: gtk::InfoBar,
    notice_label: gtk::Label,
    details: gtk::Box,
    details_arrow: gtk::Image,
    details_label: gtk::Label,
    log_scroll: gtk::ScrolledWindow,
    log: gtk::TextView,
    deps_frame: gtk::Box,
    deps_list: gtk::ListBox,
    deps_note: gtk::Label,
    index_btn: gtk::Button,
    pkg_list: gtk::Box,
    pkg_title: gtk::Label,
    pkg_note: gtk::Label,
    /// Numero di aggiornamenti accanto a «Installati».
    pkg_badge: gtk::Label,
    notebook: gtk::Notebook,
    clean_sizes: Vec<(cleanup::Category, gtk::Label, gtk::Button)>,
    clean_all: gtk::Button,
    queue_frame: gtk::Box,
    queue_title: gtk::Label,
    queue_start: gtk::Button,
    queue_list: gtk::Box,
    /// Fine lavoro: riuscito (`ok_card`) o con la diagnosi (`ko_card`).
    ok_card: gtk::Box,
    ko_card: gtk::Box,
    ko_title: gtk::Label,
    ko_sub: gtk::Label,
    ko_diag: gtk::Box,
    done_label: gtk::Label,
    done_sub: gtk::Label,
    done_open: gtk::Button,
    done_log: gtk::Button,
    done_run: gtk::Button,
    done_other: gtk::Button,
    done_back: gtk::Button,
    history_list: gtk::Box,
    history_note: gtk::Label,
    /// Aggiornamento di Crogiolo stesso.
    selfupdate: selfupdate::Widgets,
}

/// Riga di una fase nel lavoro in corso.
struct PhaseRow {
    name: &'static str,
    icon: gtk::Image,
    label: gtk::Label,
    bar: gtk::ProgressBar,
    right: gtk::Label,
}

#[derive(Clone)]
struct App {
    ui: Ui,
    st: Rc<RefCell<State>>,
    tx: Sender<Msg>,
}

/// Identificativo dell'app: su Wayland è l'app_id, e deve coincidere con il nome del file
/// .desktop (io.github.alessandrodpelle_maker.crogiolo.desktop) perché icona e barra delle applicazioni funzionino.
const APP_ID: &str = "io.github.alessandrodpelle_maker.crogiolo";

fn main() -> glib::ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == container::HEADLESS_FLAG) {
        return match container::parse_args(&args) {
            Some(h) => headless(h),
            None => {
                eprintln!("Argomenti non validi per {}", container::HEADLESS_FLAG);
                glib::ExitCode::FAILURE
            }
        };
    }
    if let [_, flag, file] = args.as_slice()
        && flag == windows::FLAG
    {
        return if windows::save(Path::new(file)) { glib::ExitCode::SUCCESS } else { glib::ExitCode::FAILURE };
    }
    if let Some(i) = args.iter().position(|a| a == container::CLEAN_FLAG) {
        return match (args.get(i + 1), args.get(i + 2), args.get(i + 3)) {
            (Some(a), Some(r), Some(e)) => clean_mode(Path::new(a), Path::new(r), Path::new(e)),
            _ => {
                eprintln!("Argomenti non validi per {}", container::CLEAN_FLAG);
                glib::ExitCode::FAILURE
            }
        };
    }
    if let Some(code) = selfupdate::command(&args, NEWS) {
        return code;
    }
    config::adopt_old_name();
    // Su Wayland GTK 3 manda come app_id il nome del programma: con «crogiolo» il desktop non trova
    // il .desktop e mostra un'icona generica nella barra del titolo.
    glib::set_prgname(Some(APP_ID));
    let app = gtk::Application::builder().application_id(APP_ID).build();
    app.connect_activate(build_ui);
    cpulimit::wake_leftovers();
    let code = app.run();
    // Finestra chiusa durante un lavoro: nessun processo resta fermo per il limite della CPU.
    cpulimit::release_all();
    selfupdate::restart_if_updated();
    code
}

fn build_ui(application: &gtk::Application) {
    // Su X11/XWayland la classe della finestra (WM_CLASS) è la stessa: StartupWMClass nel .desktop.
    // (Va chiamata dopo l'inizializzazione di GTK e prima di creare la finestra.)
    gdk::set_program_class(APP_ID);
    actions::listen();
    follow_system_color_scheme();
    let window = gtk::ApplicationWindow::builder()
        .application(application)
        .title(format!("Crogiolo {} · {}", env!("CARGO_PKG_VERSION"), tr("Compila e installa programmi da sorgente")))
        .icon_name("crogiolo")
        .build();
    fit_to_screen(&window);
    keep_normal_size(&window);
    ui::install_css(&window);

    let root = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let ready = |b: &gtk::Button| b.set_sensitive(false);

    // --- «Compila», schermata iniziale: il sorgente ---
    let source = gtk::Entry::builder()
        .placeholder_text(tr("https://github.com/… oppure un percorso"))
        .hexpand(true)
        .valign(gtk::Align::Center)
        .build();
    let archive_btn = ui::button("Scegli archivio…", Some("document-open-symbolic"));
    ui::primary(&archive_btn);
    archive_btn.set_tooltip_text(Some(tr("Scegli un archivio di sorgenti: .tar.gz, .tar.xz, .zip… (si vedono solo questi)")));
    let folder_btn = ui::button("Scegli cartella…", Some("folder-symbolic"));
    folder_btn.set_tooltip_text(Some(tr("Scegli la cartella di un progetto (si vedono solo le cartelle)")));
    let prepare_btn = ui::button("Prepara", None);
    let drop = ui::vbox(10);
    ui::class(&drop, &["ci-drop"]);
    let drop_in = ui::vbox(10);
    drop_in.set_valign(gtk::Align::Center);
    drop_in.set_halign(gtk::Align::Center);
    let centered = |t: &str, c: &[&str]| {
        let l = ui::text(t, c);
        l.set_xalign(0.5);
        l.set_justify(gtk::Justification::Center);
        l
    };
    drop_in.pack_start(&ui::logo(88), false, false, 0);
    drop_in.pack_start(&centered(tr("Trascina qui il sorgente del programma"), &["ci-big"]), false, false, 0);
    drop_in.pack_start(&centered(tr("Un archivio (.tar.gz, .tar.xz, .zip…) oppure la cartella del progetto"), &["ci-sub"]), false, false, 0);
    let drop_btns = ui::hbox(10);
    drop_btns.set_halign(gtk::Align::Center);
    drop_btns.set_margin_top(8);
    drop_btns.pack_start(&archive_btn, false, false, 0);
    drop_btns.pack_start(&folder_btn, false, false, 0);
    drop_in.pack_start(&drop_btns, false, false, 0);
    drop.pack_start(&drop_in, true, true, 0);
    // Cosa non va con il sorgente scritto (o cosa fare dopo averlo cambiato).
    let start_note = ui::text("", &["ci-bold"]);
    start_note.set_no_show_all(true);
    let link_row = ui::hbox(10);
    ui::class(&link_row, &["ci-row"]);
    link_row.pack_start(&ui::line(tr("Oppure incolla un link"), &["ci-bold"]), false, false, 0);
    link_row.pack_start(&source, true, true, 0);
    link_row.pack_start(&prepare_btn, false, false, 0);
    let link_card = ui::card();
    link_card.pack_start(&link_row, false, false, 0);
    let start_view = ui::vbox(12);
    start_view.pack_start(&drop, true, true, 0);
    start_view.pack_start(&start_note, false, false, 0);
    start_view.pack_start(&link_card, false, false, 0);

    // --- Schermata delle opzioni: il progetto riconosciuto e cosa creare ---
    let mut app_icons = Vec::new();
    // Testata uguale nelle schermate «opzioni» e «lavoro in corso»: icona, nome, una riga sotto.
    let mut head = |title: &gtk::Label, sub: &gtk::Label| {
        let img = gtk::Image::new();
        ui::set_app_icon(&img, None, 48);
        let h = ui::hbox(14);
        ui::class(&h, &["ci-row"]);
        let words = ui::vbox(2);
        words.set_valign(gtk::Align::Center);
        words.pack_start(title, false, false, 0);
        words.pack_start(sub, false, false, 0);
        h.pack_start(&img, false, false, 0);
        h.pack_start(&words, true, true, 0);
        app_icons.push((img, 48));
        h
    };
    let project_title = ui::line("", &["ci-title"]);
    let found_label = ui::line("", &["ci-sub"]);
    found_label.set_use_markup(true);
    let change_btn = ui::button("Cambia sorgente", None);
    let project_head = head(&project_title, &found_label);
    project_head.pack_start(&change_btn, false, false, 0);
    let project_card = ui::card();
    project_card.pack_start(&project_head, false, false, 0);

    let dir_label = gtk::Label::builder()
        .label(tr("—"))
        .xalign(0.0)
        .selectable(true)
        .hexpand(true)
        .build();
    dir_label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    // Voce 0 = «Automatico» (predefinita); poi i sistemi nell'ordine di BuildSystem::ALL.
    let sys_combo = gtk::ComboBoxText::new();
    sys_combo.append_text(tr("Automatico"));
    for s in BuildSystem::ALL {
        sys_combo.append_text(tr(s.label()));
    }
    sys_combo.set_active(Some(0));
    let name = gtk::Entry::builder().hexpand(true).build();
    let version = gtk::Entry::builder().width_chars(14).build();
    name.set_widget_name(actions::NAME_FIELD);
    version.set_widget_name(actions::VERSION_FIELD);
    let format = gtk::ComboBoxText::new();
    for f in Format::ALL {
        format.append_text(tr(f.label()));
    }
    // Predefinito: AppImage (parte su più distro senza installare niente).
    let appimage_idx = Format::ALL.iter().position(|f| *f == Format::AppImage).unwrap_or(0);
    format.set_active(Some(appimage_idx as u32));
    let install_after = gtk::CheckButton::with_label(tr("Installa subito il pacchetto creato"));
    ui::class(&install_after, &["ci-row"]);
    install_after.set_tooltip_text(Some(tr(
        "Se non è spuntato il pacchetto viene solo salvato nella cartella scelta.",
    )));
    let out_dir = gtk::FileChooserButton::new(
        "Cartella dove salvare il pacchetto",
        gtk::FileChooserAction::SelectFolder,
    );
    out_dir.set_filename(folders::Folder::Packages.path());
    // «Dove compilare»: vale per tutti i formati. Nel contenitore le librerie di sviluppo si
    // installano solo lì; sul PC si installano nel sistema.
    let in_container = gtk::ComboBoxText::new();
    in_container.append(Some("contenitore"), tr("Nel contenitore (il PC resta pulito)"));
    in_container.append(Some("pc"), tr("Su questo PC"));
    in_container.set_active_id(Some(if config::get_str("dove_compilare").as_deref() == Some("pc") { "pc" } else { "contenitore" }));
    in_container.set_tooltip_text(Some(
        tr("Nel contenitore (podman, senza password) dipendenze e compilazione restano lì dentro: \
         sul tuo sistema arriva solo il pacchetto finito. Su questo PC la prima volta è più \
         veloce, ma le librerie di sviluppo si installano nel sistema."),
    ));
    let target_distro = gtk::ComboBoxText::new();
    target_distro.set_tooltip_text(Some(tr(
        "Il pacchetto funziona sulla distro per cui è creato: scegli la tua per installarlo qui, \
         quella di chi lo riceve per darlo ad altri. Il nome del file indica la distro.",
    )));
    let same_width = gtk::SizeGroup::new(gtk::SizeGroupMode::Horizontal);
    for w in [format.upcast_ref::<gtk::Widget>(), out_dir.upcast_ref(), in_container.upcast_ref(), target_distro.upcast_ref()] {
        w.set_size_request(290, -1);
        same_width.add_widget(w);
    }
    let target_box = ui::row(tr("Per quale distro"), tr("Il pacchetto funziona su quella che scegli"), Some(target_distro.upcast_ref()));
    let auto_deps = gtk::CheckButton::with_label(tr(
        "Installa da solo le dipendenze mancanti (legge anche README e INSTALL)",
    ));
    auto_deps.set_active(true);
    auto_deps.set_tooltip_text(Some(
        tr("Prima di configurare cerca tutte le dipendenze dichiarate dal progetto e le installa in \
         un colpo solo; se la configurazione trova altro, installa e riprova da solo (max 5 volte)."),
    ));
    let grid = gtk::Grid::builder().row_spacing(8).column_spacing(10).margin(14).build();
    let lbl = |t: &'static str| gtk::Label::builder().label(tr(t)).xalign(1.0).build();
    grid.attach(&lbl("Sistema di compilazione:"), 0, 0, 1, 1);
    grid.attach(&sys_combo, 1, 0, 3, 1);
    grid.attach(&lbl("Nome pacchetto:"), 0, 1, 1, 1);
    grid.attach(&name, 1, 1, 1, 1);
    grid.attach(&lbl("Versione:"), 2, 1, 1, 1);
    grid.attach(&version, 3, 1, 1, 1);
    grid.attach(&lbl("Cartella:"), 0, 2, 1, 1);
    grid.attach(&dir_label, 1, 2, 3, 1);
    grid.attach(&auto_deps, 1, 3, 3, 1);
    let advanced = gtk::Expander::new(None);
    let adv_words = ui::vbox(1);
    adv_words.set_margin_start(6);
    adv_words.pack_start(&ui::line(tr("Opzioni avanzate"), &["ci-bold"]), false, false, 0);
    adv_words.pack_start(&ui::line(tr("Sistema di compilazione, nome, versione, dipendenze"), &["ci-sub"]), false, false, 0);
    advanced.set_label_widget(Some(&adv_words));
    advanced.add(&grid);
    ui::class(&advanced, &["ci-row"]);
    let options_card = ui::card();
    options_card.pack_start(&ui::row(tr("Risultato"), tr("Il tipo di pacchetto da creare"), Some(format.upcast_ref())), false, false, 0);
    options_card.pack_start(&ui::row(tr("Dove compilare"), tr("Nel contenitore il PC resta pulito"), Some(in_container.upcast_ref())), false, false, 0);
    options_card.pack_start(&target_box, false, false, 0);
    options_card.pack_start(&ui::row(tr("Salva in"), tr("Dove trovi il pacchetto finito"), Some(out_dir.upcast_ref())), false, false, 0);
    options_card.pack_start(&install_after, false, false, 0);
    options_card.pack_start(&advanced, false, false, 0);

    // Pulsanti: un solo passo in evidenza; gli altri nel menù accanto.
    let queue_btn = ui::button("Aggiungi alla coda", Some("list-add-symbolic"));
    queue_btn.set_tooltip_text(Some(tr(
        "Mette il sorgente in coda con le scelte attuali (formato, cartella…). I progetti in \
         coda si compilano uno dopo l'altro, anche mentre ne lavora un altro.",
    )));
    // Si vede solo se manca qualcosa.
    let tools_btn = ui::button("Installa strumenti", Some("system-software-install-symbolic"));
    tools_btn.set_no_show_all(true);
    let build_btn = gtk::Button::with_label(tr("Compila"));
    build_btn.set_tooltip_text(Some(tr("Compila soltanto, senza creare il pacchetto.")));
    let install_btn = gtk::Button::with_label(tr("Crea pacchetto"));
    let all_btn = ui::button("Compila e crea pacchetto", Some("media-playback-start-symbolic"));
    ui::primary(&all_btn);
    let more_btn = ui::menu("pan-down-symbolic", "Altre azioni", &[build_btn.clone(), install_btn.clone()]);
    ui::primary(&more_btn);
    let split = ui::hbox(0);
    ui::class(&split, &["linked"]);
    split.pack_start(&all_btn, false, false, 0);
    split.pack_start(&more_btn, false, false, 0);
    let actions = ui::hbox(10);
    actions.pack_start(&queue_btn, false, false, 0);
    actions.pack_end(&split, false, false, 0);
    actions.pack_end(&tools_btn, false, false, 0);
    for b in [&build_btn, &install_btn, &all_btn] {
        ready(b);
    }
    // Serve a spegnere tutte le scelte insieme durante un lavoro.
    let project_box = ui::vbox(12);
    project_box.pack_start(&project_card, false, false, 0);
    project_box.pack_start(&options_card, false, false, 0);
    let options_view = ui::vbox(12);
    options_view.pack_start(&project_box, false, false, 0);
    options_view.pack_start(&actions, false, false, 0);

    // --- Schermata del lavoro in corso ---
    let cancel_btn = ui::button("Annulla", None);
    ui::class(&cancel_btn, &["ci-danger"]);
    cancel_btn.set_sensitive(false);
    let pause_btn = ui::button("Pausa", Some("media-playback-pause-symbolic"));
    pause_btn.set_sensitive(false);
    pause_btn.set_tooltip_text(Some(tr(
        "Sospende la compilazione senza perdere nulla; «Riprendi» la fa ripartire. Se spegni il \
         PC, al prossimo avvio l'app propone di riprendere da dove era arrivata.",
    )));
    let spinner = gtk::Spinner::new();
    let job_title = ui::line("", &["ci-title"]);
    let status = ui::line(tr("Pronto."), &["ci-sub"]);
    let job_head = head(&job_title, &status);
    job_head.pack_start(&spinner, false, false, 0);
    job_head.pack_start(&pause_btn, false, false, 0);
    job_head.pack_start(&cancel_btn, false, false, 0);
    // Due barre: tutto il lavoro in alto, e quella della fase in corso nella sua riga.
    let progress = gtk::ProgressBar::new();
    let total_text = ui::line("", &["ci-bold"]);
    let total_line = ui::hbox(8);
    total_line.pack_start(&ui::line(tr("Totale"), &["ci-bold"]), true, true, 0);
    total_line.pack_start(&total_text, false, false, 0);
    let total_box = ui::vbox(7);
    total_box.set_margin_start(14);
    total_box.set_margin_end(14);
    total_box.set_margin_bottom(14);
    total_box.pack_start(&total_line, false, false, 0);
    total_box.pack_start(&progress, false, false, 0);
    let job_card = ui::card();
    job_card.pack_start(&job_head, false, false, 0);
    job_card.pack_start(&total_box, false, false, 0);
    let phases_card = ui::card();
    phases_card.set_no_show_all(true);
    // Intanto si possono mettere in coda altri progetti.
    let queue_entry = gtk::Entry::builder()
        .placeholder_text(tr("Link o percorso di un altro progetto"))
        .hexpand(true)
        .valign(gtk::Align::Center)
        .build();
    let queue_archive = ui::button("Archivio…", None);
    let queue_folder = ui::button("Cartella…", None);
    let queue_add = ui::button("Aggiungi alla coda", None);
    let queue_row = ui::hbox(10);
    ui::class(&queue_row, &["ci-row"]);
    queue_row.pack_start(&queue_entry, true, true, 0);
    for b in [&queue_archive, &queue_folder, &queue_add] {
        queue_row.pack_start(b, false, false, 0);
    }
    let queue_card = ui::card();
    queue_card.pack_start(&queue_row, false, false, 0);
    let job_view = ui::vbox(12);
    job_view.pack_start(&job_card, false, false, 0);
    job_view.pack_start(&phases_card, false, false, 0);
    job_view.pack_start(&queue_card, false, false, 0);

    // --- Schermata di fine lavoro: riuscito, oppure la diagnosi ---
    let ok_card = ui::card();
    ok_card.set_no_show_all(true);
    let ok_in = ui::vbox(9);
    ok_in.set_valign(gtk::Align::Center);
    ok_in.set_halign(gtk::Align::Center);
    ok_in.set_border_width(16);
    let ok_icon = gtk::Image::new();
    ui::set_app_icon(&ok_icon, None, 96);
    app_icons.push((ok_icon.clone(), 96));
    let ok_overlay = gtk::Overlay::new();
    ok_overlay.set_halign(gtk::Align::Center);
    ok_overlay.add(&ok_icon);
    let ok_mark = ui::tile("object-select-symbolic", "ci-t-verde", 32);
    ok_mark.set_halign(gtk::Align::End);
    ok_mark.set_valign(gtk::Align::End);
    ok_overlay.add_overlay(&ok_mark);
    let done_label = centered("", &["ci-big"]);
    done_label.set_selectable(true);
    let done_sub = centered("", &["ci-sub"]);
    done_sub.set_selectable(true);
    let done_run = ui::button("Avvia", Some("media-playback-start-symbolic"));
    ui::primary(&done_run);
    let done_open = ui::button("Apri cartella", Some("folder-symbolic"));
    let done_btns = ui::hbox(10);
    done_btns.set_halign(gtk::Align::Center);
    done_btns.set_margin_top(8);
    done_btns.pack_start(&done_run, false, false, 0);
    done_btns.pack_start(&done_open, false, false, 0);
    ok_in.pack_start(&ok_overlay, false, false, 0);
    ok_in.pack_start(&done_label, false, false, 0);
    ok_in.pack_start(&done_sub, false, false, 0);
    ok_in.pack_start(&done_btns, false, false, 0);
    ok_card.pack_start(&ok_in, true, true, 0);
    let ko_card = ui::card();
    ko_card.set_no_show_all(true);
    let ko_head = ui::hbox(14);
    ui::class(&ko_head, &["ci-row"]);
    let ko_title = ui::text("", &["ci-title"]);
    let ko_sub = ui::text("", &["ci-sub"]);
    let ko_words = ui::vbox(2);
    ko_words.set_valign(gtk::Align::Center);
    ko_words.pack_start(&ko_title, false, false, 0);
    ko_words.pack_start(&ko_sub, false, false, 0);
    ko_head.pack_start(&ui::tile("window-close-symbolic", "ci-t-rosso", 46), false, false, 0);
    ko_head.pack_start(&ko_words, true, true, 0);
    let ko_diag = ui::vbox(8);
    ui::class(&ko_diag, &["ci-row"]);
    ko_card.pack_start(&ko_head, false, false, 0);
    ko_card.pack_start(&ko_diag, false, false, 0);
    let ko_send = ui::hbox(12);
    ui::class(&ko_send, &["ci-row"]);
    let send_words = ui::vbox(2);
    send_words.pack_start(&ui::text(tr("Aiuta a correggere il problema"), &["ci-bold"]), false, false, 0);
    send_words.pack_start(&ui::text(tr("Il log diventa una segnalazione pubblica su GitHub. Prima lo rileggi."), &["ci-sub"]), false, false, 0);
    let done_send = ui::button("Invia log su GitHub", None);
    done_send.set_tooltip_text(Some(tr(report::HELP)));
    ko_send.pack_start(&send_words, true, true, 0);
    ko_send.pack_start(&done_send, false, false, 0);
    ko_card.pack_start(&ko_send, false, false, 0);
    let done_other = ui::button("Crea anche in un altro formato", None);
    done_other.set_tooltip_text(Some(tr(
        "Rifà solo il pacchetto in un altro formato, con la compilazione già fatta.",
    )));
    let done_log = ui::button("Apri il log", None);
    let done_new = ui::button("Nuovo progetto", Some("list-add-symbolic"));
    let done_back = ui::button("Torna alle opzioni", None);
    let done_actions = ui::hbox(10);
    done_actions.pack_start(&done_new, false, false, 0);
    done_actions.pack_start(&done_log, false, false, 0);
    done_actions.pack_end(&done_back, false, false, 0);
    done_actions.pack_end(&done_other, false, false, 0);
    let done_view = ui::vbox(12);
    done_view.pack_start(&ok_card, true, true, 0);
    done_view.pack_start(&ko_card, false, false, 0);
    done_view.pack_start(&done_actions, false, false, 0);

    let view = gtk::Stack::new();
    view.set_vhomogeneous(false);
    view.add_named(&start_view, VIEW_INIZIO);
    view.add_named(&options_view, VIEW_OPZIONI);
    view.add_named(&job_view, VIEW_LAVORO);
    view.add_named(&done_view, VIEW_FINE);
    let build_page = ui::vbox(12);
    // Quale dei due riempie la finestra lo decide show_view.
    build_page.pack_start(&view, false, true, 0);

    // --- Coda (visibile solo se c'è qualcosa) ---
    let queue_frame = ui::card();
    let queue_title = ui::line("", &["ci-bold"]);
    // Ferma dopo un annullamento: da qui riparte.
    let queue_start = ui::button("Avvia la coda", None);
    let queue_head = ui::hbox(12);
    ui::class(&queue_head, &["ci-row"]);
    queue_head.pack_start(&queue_title, true, true, 0);
    queue_head.pack_start(&queue_start, false, false, 0);
    let queue_list = ui::vbox(0);
    ui::class(&queue_list, &["ci-row"]);
    queue_frame.pack_start(&queue_head, false, false, 0);
    queue_frame.pack_start(&queue_list, false, false, 0);
    queue_frame.set_no_show_all(true);
    build_page.pack_start(&queue_frame, false, false, 0);

    // --- Dipendenze mancanti ---
    let deps_frame = ui::card();
    let deps_box = ui::vbox(8);
    ui::class(&deps_box, &["ci-row"]);
    let deps_note = gtk::Label::builder().xalign(0.0).wrap(true).build();
    let deps_list = gtk::ListBox::new();
    deps_list.set_selection_mode(gtk::SelectionMode::None);
    let deps_btns = ui::hbox(8);
    let deps_install = ui::button("Installa i pacchetti selezionati", None);
    let index_btn = ui::button("Aggiorna l'indice delle dipendenze", None);
    deps_btns.pack_start(&deps_install, false, false, 0);
    deps_btns.pack_start(&index_btn, false, false, 0);
    deps_box.pack_start(&ui::line(tr("Dipendenze mancanti"), &["ci-bold", "ci-accent"]), false, false, 0);
    deps_box.pack_start(&deps_note, false, false, 0);
    deps_box.pack_start(&deps_list, false, false, 0);
    deps_box.pack_start(&deps_btns, false, false, 0);
    deps_frame.pack_start(&deps_box, false, false, 0);
    build_page.pack_start(&deps_frame, false, false, 0);

    // --- «Installati» ---
    let page_head = |title: &gtk::Label, sub: &gtk::Label| {
        let h = ui::hbox(10);
        let words = ui::vbox(1);
        words.set_valign(gtk::Align::Center);
        words.pack_start(title, false, false, 0);
        words.pack_start(sub, false, false, 0);
        h.pack_start(&words, true, true, 0);
        h
    };
    let pkg_page = ui::vbox(12);
    let pkg_title = ui::line(tr("Programmi installati"), &["ci-title"]);
    let pkg_note = ui::text("", &["ci-sub"]);
    let pkg_head = page_head(&pkg_title, &pkg_note);
    let pkg_refresh = gtk::Button::from_icon_name(Some("view-refresh-symbolic"), gtk::IconSize::Button);
    pkg_refresh.set_tooltip_text(Some(tr("Aggiorna elenco")));
    pkg_refresh.set_valign(gtk::Align::Center);
    let upd_btn = ui::button("Controlla aggiornamenti", None);
    upd_btn.set_tooltip_text(Some(tr(
        "Cerca nuove versioni delle app che hanno un'origine (GitHub, GitLab, git o link \
         all'archivio). Si contatta solo il sito del progetto: nessuna telemetria.",
    )));
    let upd_auto = gtk::CheckButton::with_label(tr("Controlla gli aggiornamenti all'avvio"));
    upd_auto.set_tooltip_text(Some(tr(
        "Aggiornamenti: l'app ricorda da sola da dove arriva un programma (il link usato, il \
         repository git o il link GitHub/GitLab del progetto). Se non lo trova, premi «Origine» \
         e incolla il link, per esempio https://github.com/htop-dev/htop",
    )));
    upd_auto.set_active(updates::auto_check());
    pkg_head.pack_start(&upd_btn, false, false, 0);
    pkg_head.pack_start(&pkg_refresh, false, false, 0);
    let pkg_list = ui::card();
    pkg_list.set_valign(gtk::Align::Start);
    pkg_page.pack_start(&pkg_head, false, false, 0);
    pkg_page.pack_start(&pkg_list, false, false, 0);
    pkg_page.pack_start(&upd_auto, false, false, 0);

    // --- «Spazio e pulizia» ---
    let clean_page = ui::vbox(12);
    let clean_head = page_head(
        &ui::line(tr("Spazio e pulizia"), &["ci-title"]),
        &ui::text(tr("File creati dall'app. I pacchetti salvati e le app installate non vengono mai toccati."), &["ci-sub"]),
    );
    let clean_refresh = gtk::Button::from_icon_name(Some("view-refresh-symbolic"), gtk::IconSize::Button);
    clean_refresh.set_tooltip_text(Some(tr("Ricalcola")));
    clean_refresh.set_valign(gtk::Align::Center);
    let clean_all = ui::button("Svuota tutto", None);
    ui::class(&clean_all, &["ci-danger"]);
    clean_all.set_sensitive(false);
    clean_head.pack_start(&clean_all, false, false, 0);
    clean_head.pack_start(&clean_refresh, false, false, 0);
    let clean_card = ui::card();
    let mut clean_sizes = Vec::new();
    for c in cleanup::Category::ALL {
        let s = gtk::Label::builder().label(tr("…")).xalign(1.0).width_chars(9).build();
        let b = ui::button("Svuota", None);
        let r = ui::hbox(12);
        ui::class(&r, &["ci-row"]);
        r.pack_start(&ui::text(tr(c.label()), &[]), true, true, 0);
        r.pack_start(&s, false, false, 0);
        r.pack_start(&b, false, false, 0);
        clean_card.pack_start(&r, false, false, 0);
        clean_sizes.push((c, s, b));
    }
    let clean_after = gtk::CheckButton::with_label(tr(
        "Dopo un pacchetto creato con successo, cancella sorgente e cartelle di compilazione",
    ));
    clean_after.set_active(cleanup::clean_after_success());
    let clean_old = gtk::CheckButton::with_label(&tr_line(&format!(
        "All'avvio cancella sorgenti e archivi non usati da più di {} giorni",
        cleanup::MAX_AGE_DAYS
    )));
    clean_old.set_active(cleanup::clean_old());
    for c in [&clean_after, &clean_old] {
        ui::class(c, &["ci-row"]);
    }
    let limit_spin = gtk::SpinButton::with_range(0.0, 500.0, 1.0);
    limit_spin.set_value(cleanup::container_limit_gb() as f64);
    limit_spin.set_tooltip_text(Some(tr(
        "Contenitori e pacchetti scaricati restano tra un lavoro e l'altro: non si riscarica nulla. \
         Solo oltre questo spazio, o con il disco quasi pieno, tolgo quello che usi meno di \
         recente (si ricrea da solo). Più spazio dai, meno dati si riscaricano. 0 = nessun limite.",
    )));
    let limit_row = ui::row(
        tr("Spazio massimo per tutti i contenitori"),
        tr("In GB, 0 = nessun limite. Più spazio dai, meno dati si riscaricano"),
        Some(limit_spin.upcast_ref()),
    );
    let clean_opts = ui::card();
    clean_opts.pack_start(&limit_row, false, false, 0);
    clean_opts.pack_start(&clean_after, false, false, 0);
    clean_opts.pack_start(&clean_old, false, false, 0);
    clean_page.pack_start(&clean_head, false, false, 0);
    clean_page.pack_start(&clean_card, false, false, 0);
    clean_page.pack_start(&clean_opts, false, false, 0);
    limit_spin.connect_value_changed(|s| cleanup::set_container_limit_gb(s.value() as u64));

    // --- Scheda «Impostazioni» ---
    let all_cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2);
    let cores_spin = gtk::SpinButton::with_range(0.0, all_cores as f64, 1.0);
    cores_spin.set_value(cleanup::cores().min(all_cores) as f64);
    cores_spin.set_tooltip_text(Some(tr(
        "Meno core = compilazione più lenta ma PC più libero. 0 = tutti.",
    )));
    // Uso massimo di ogni core dedicato, in percentuale.
    let cpu_spin = gtk::SpinButton::with_range(10.0, 100.0, 5.0);
    cpu_spin.set_value(cleanup::cpu_max() as f64);
    cpu_spin.set_tooltip_text(Some(tr(
        "Vale per ogni core dedicato, anche nel contenitore: con 70% nessun core supera il 70% \
         per la compilazione. Si può cambiare anche durante la compilazione: vale subito. \
         L'installazione dei pacchetti con la password non è limitata.",
    )));
    let low_prio =
        gtk::CheckButton::with_label(tr("Priorità bassa: il PC resta usabile mentre compila"));
    low_prio.set_active(cleanup::low_priority());
    low_prio.set_tooltip_text(Some(tr(
        "Compila con nice e ionice: quando usi il PC il compilatore si fa da parte, \
         quando non lo usi va alla massima velocità.",
    )));
    let notify_chk =
        gtk::CheckButton::with_label(tr("Notifica sul desktop quando finisce una compilazione"));
    notify_chk.set_active(cleanup::notify_end());
    notify_chk.set_tooltip_text(Some(tr(
        "Solo se la finestra dell'app non è in primo piano.",
    )));
    let self_chk = gtk::CheckButton::with_label(tr("Avvisami quando esce una nuova versione di Crogiolo"));
    self_chk.set_active(selfupdate::auto_check());
    self_chk.set_no_show_all(true);
    self_chk.set_visible(selfupdate::enabled());
    self_chk.set_tooltip_text(Some(tr(
        "Una volta al giorno, all'avvio, legge la pagina delle versioni su GitHub. Non invia nessun \
         dato e non installa niente senza il tuo clic.",
    )));
    let ccache_chk = gtk::CheckButton::with_label(tr(
        "Riusa i file già compilati (ccache): ricompilazioni e aggiornamenti più veloci",
    ));
    ccache_chk.set_active(config::get_bool("ccache", true));
    ccache_chk.set_tooltip_text(Some(tr(
        "Serve il programma ccache (lo installa «Installa strumenti»). \
         La cache sta in ~/.cache/ccache e non supera 5 GB.",
    )));
    let optional_chk = gtk::CheckButton::with_label(tr(
        "Includi le funzioni facoltative (installa anche le loro librerie, se la distro le ha)",
    ));
    optional_chk.set_active(detect::optional_features());
    optional_chk.set_tooltip_text(Some(tr(
        "Molti programmi hanno funzioni in più (es. accelerazione video, script, formati extra) \
         che si attivano solo se trovano certe librerie. Con questa opzione l'app le installa \
         e riconfigura una volta; senza, il programma esce con le sole funzioni di base.",
    )));
    let compat_chk = gtk::CheckButton::with_label(tr(
        "AppImage: massima compatibilità (parte anche sulle distro più vecchie)",
    ));
    compat_chk.set_active(compat::enabled());
    compat_chk.set_tooltip_text(Some(tr(
        "L'AppImage contiene anche la glibc e le librerie di base con cui è stata compilata. \
         Sui PC con una distro più vecchia il programma usa quelle; sugli altri usa quelle del PC, \
         come un'AppImage normale. Driver grafici (anche NVIDIA) e audio restano sempre quelli del PC. \
         L'AppImage pesa qualche MB in più.",
    )));
    let linker_combo = gtk::ComboBoxText::new();
    for t in [
        "Linker veloce: automatico (consigliato, se il progetto non lo accetta usa quello normale)",
        "Linker veloce: sempre (mold o lld)",
        "Linker veloce: mai",
    ] {
        linker_combo.append_text(tr(t));
    }
    linker_combo.set_active(Some(match detect::linker_mode() {
        detect::LinkerMode::Auto => 0,
        detect::LinkerMode::On => 1,
        detect::LinkerMode::Off => 2,
    }));
    linker_combo.set_tooltip_text(Some(tr(
        "Collega i programmi grandi (es. Ardour) in pochi secondi. Con «automatico» l'app \
         controlla prima che il compilatore lo accetti; se il progetto non lo sopporta, \
         ricompila con il linker normale e lo scrive in fondo al log.",
    )));
    // Profilo di architettura (predefinito: universale).
    let arch_combo = gtk::ComboBoxText::new();
    for p in detect::ArchProfile::ALL {
        arch_combo.append_text(tr(p.label()));
    }
    let current_arch = detect::arch_profile();
    arch_combo.set_active(
        detect::ArchProfile::ALL
            .iter()
            .position(|p| *p == current_arch)
            .map(|i| i as u32),
    );
    let arch_note = gtk::Label::builder()
        .label(tr(current_arch.description()))
        .wrap(true)
        .xalign(0.0)
        .max_width_chars(70)
        .build();
    arch_note.style_context().add_class("ci-sub");
    let arch_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
    arch_box.pack_start(&arch_combo, false, false, 0);
    arch_box.pack_start(&arch_note, false, false, 0);
    // Base del contenitore per le AppImage: solo le distro ancora supportate; predefinita
    // quella con la glibc più vecchia.
    let base_combo = gtk::ComboBoxText::new();
    let today = container::today();
    let all_bases = container::all_bases();
    let bases = container::supported_bases(&all_bases, today);
    let default_key = container::default_base(&all_bases, today).map(|b| b.key);
    // Voce 0: «Automatico»; poi le basi (indice nel menù = indice in `bases` + 1).
    base_combo.append_text(tr("Automatico (consigliato): sceglie l'app per ogni progetto"));
    for b in &bases {
        base_combo.append_text(&b.label(&all_bases, today, Some(&b.key) == default_key.as_ref()));
    }
    let (current_base, base_warning) = container::current_base();
    base_combo.set_active(if container::is_auto() {
        Some(0)
    } else {
        current_base
            .as_ref()
            .and_then(|c| bases.iter().position(|b| b.key == c.key))
            .map(|i| i as u32 + 1)
    });
    let base_text = |b: Option<&container::Base>, w: Option<&String>| {
        if container::is_auto() {
            let names: Vec<String> = container::auto_bases().into_iter().map(|b| b.name).collect();
            return tr_line(&format!(
                "Prima di compilare l'app controlla le versioni minime chieste dal progetto e usa \
                 il contenitore più vecchio che le ha già ({}): l'AppImage parte sul maggior \
                 numero di PC e non si compilano librerie per niente.",
                names.join(", ")
            ));
        }
        let mut t = b.map(|b| b.description()).unwrap_or_default();
        if let Some(w) = w {
            t = format!("{w}\n{t}");
        }
        t
    };
    let base_note = gtk::Label::builder()
        .label(base_text(current_base.as_ref(), base_warning.as_ref()))
        .wrap(true)
        .xalign(0.0)
        .max_width_chars(70)
        .build();
    base_note.style_context().add_class("ci-sub");
    let base_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
    base_box.pack_start(&base_combo, false, false, 0);
    base_box.pack_start(&base_note, false, false, 0);
    let base_change = gtk::Label::builder()
        .label(tr(
            "I contenitori usati negli ultimi 30 giorni restano pronti, ognuno con la sua cache: \
             puoi passare da uno all'altro senza rifarli né riscaricarli. Quelli fermi da più \
             tempo si eliminano da soli.",
        ))
        .wrap(true)
        .xalign(0.0)
        .max_width_chars(70)
        .build();
    base_change.style_context().add_class("ci-sub");
    base_box.pack_start(&base_change, false, false, 0);
    let compat_note = gtk::Label::builder()
        .label(tr(
            "Con questa opzione l'AppImage parte su quasi tutte le distro Linux a 64 bit, \
             anche quelle più vecchie del contenitore scelto. Grafica e audio usano sempre i driver del PC.",
        ))
        .xalign(0.0)
        .wrap(true)
        .max_width_chars(70)
        .build();
    compat_note.style_context().add_class("ci-sub");
    base_box.pack_start(&compat_chk, false, false, 0);
    base_box.pack_start(&compat_note, false, false, 0);
    let lang_combo = gtk::ComboBoxText::new();
    for l in ["Automatica (dal sistema)", "Italiano", "English"] {
        lang_combo.append_text(tr(l));
    }
    lang_combo.set_active(Some(match cleanup::language().as_str() {
        "it" => 1,
        "en" => 2,
        _ => 0,
    }));
    for c in [&low_prio, &ccache_chk, &optional_chk, &notify_chk, &self_chk] {
        ui::class(c, &["ci-row"]);
    }
    // Un'impostazione con il menù sotto il titolo: le voci sono lunghe.
    let field = |title: &'static str, content: &gtk::Widget| {
        let b = ui::vbox(5);
        ui::class(&b, &["ci-row"]);
        b.pack_start(&ui::text(tr(title), &["ci-bold"]), false, false, 0);
        b.pack_start(content, false, false, 0);
        b
    };
    let section = |title: &'static str, rows: &[&gtk::Widget]| {
        let b = ui::vbox(6);
        b.pack_start(&ui::line(tr(title), &["ci-title"]), false, false, 0);
        let c = ui::card();
        for r in rows {
            c.pack_start(*r, false, false, 0);
        }
        b.pack_start(&c, false, false, 0);
        b
    };
    let set_page = ui::vbox(16);
    set_page.pack_start(
        &section("Compilazione", &[
            ui::row(tr("Core per compilare"), &tr_line(&format!("su {all_cores} (0 = tutti)")), Some(cores_spin.upcast_ref())).upcast_ref(),
            ui::row(tr("Uso massimo della CPU"), tr("% su ogni core (100 = nessun limite)"), Some(cpu_spin.upcast_ref())).upcast_ref(),
            low_prio.upcast_ref(),
            ccache_chk.upcast_ref(),
            optional_chk.upcast_ref(),
            field("Linker veloce", linker_combo.upcast_ref()).upcast_ref(),
            field("Architettura di compilazione", arch_box.upcast_ref()).upcast_ref(),
        ]),
        false,
        false,
        0,
    );
    set_page.pack_start(&section("AppImage", &[field("Contenitore per le AppImage", base_box.upcast_ref()).upcast_ref()]), false, false, 0);
    set_page.pack_start(
        &section("App", &[
            ui::row(tr("Lingua"), tr("Vale dal prossimo avvio"), Some(lang_combo.upcast_ref())).upcast_ref(),
            notify_chk.upcast_ref(),
            self_chk.upcast_ref(),
        ]),
        false,
        false,
        0,
    );
    // Cartelle dei file prodotti dall'app.
    let mut folder_rows: Vec<gtk::Box> = Vec::new();
    for f in folders::Folder::ALL.iter().copied() {
        let chooser = gtk::FileChooserButton::new(tr(f.label()), gtk::FileChooserAction::SelectFolder);
        let _ = std::fs::create_dir_all(f.path());
        chooser.set_filename(f.path());
        let reset = gtk::Button::with_label(tr("Predefinita"));
        reset.set_tooltip_text(Some(&f.default_path().display().to_string()));
        let note = gtk::Label::builder()
            .label(tr(f.description()))
            .xalign(0.0)
            .wrap(true)
            .max_width_chars(70)
            .build();
        note.style_context().add_class("ci-sub");
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        line.pack_start(&chooser, true, true, 0);
        line.pack_start(&reset, false, false, 0);
        let cell = gtk::Box::new(gtk::Orientation::Vertical, 2);
        cell.pack_start(&line, false, false, 0);
        cell.pack_start(&note, false, false, 0);
        folder_rows.push(field(f.label(), cell.upcast_ref()));
        {
            let note = note.clone();
            chooser.connect_file_set(move |c| {
                let Some(p) = c.filename() else { return };
                match f.set(Some(&p)) {
                    Ok(()) => note.set_text(tr(f.description())),
                    Err(e) => {
                        note.set_text(&format!("✘ {e}"));
                        c.set_filename(f.path());
                    }
                }
            });
        }
        let chooser2 = chooser.clone();
        reset.connect_clicked(move |_| {
            let _ = f.set(None);
            let _ = std::fs::create_dir_all(f.path());
            chooser2.set_filename(f.path());
            note.set_text(tr(f.description()));
        });
        if f == folders::Folder::Packages {
            let out = out_dir.clone();
            chooser.connect_file_set(move |c| {
                if let Some(p) = c.filename()
                    && folders::Folder::Packages.chosen().as_deref() == Some(p.as_path())
                {
                    out.set_filename(p);
                }
            });
            let out = out_dir.clone();
            reset.connect_clicked(move |_| {
                out.set_filename(folders::Folder::Packages.path());
            });
        }
    }
    let folder_refs: Vec<&gtk::Widget> = folder_rows.iter().map(|r| r.upcast_ref()).collect();
    set_page.pack_start(&section("Cartelle", &folder_refs), false, false, 0);
    arch_combo.connect_changed(move |c| {
        if let Some(p) = c
            .active()
            .and_then(|i| detect::ArchProfile::ALL.get(i as usize))
        {
            detect::set_arch_profile(*p);
            arch_note.set_text(tr(p.description()));
        }
    });
    base_combo.connect_changed(move |c| {
        if c.active() == Some(0) {
            container::set_auto();
            base_note.set_text(&base_text(None, None));
        } else if let Some(b) = c.active().and_then(|i| bases.get(i as usize - 1)) {
            container::set_base(b);
            let (_, w) = container::current_base();
            base_note.set_text(&base_text(Some(b), w.as_ref()));
        }
    });
    ccache_chk.connect_toggled(|c| config::set_bool("ccache", c.is_active()));
    for c in [&linker_combo, &arch_combo, &base_combo, &lang_combo] {
        ellipsize(c);
    }
    linker_combo.connect_changed(|c| {
        detect::set_linker_mode(match c.active() {
            Some(1) => detect::LinkerMode::On,
            Some(2) => detect::LinkerMode::Off,
            _ => detect::LinkerMode::Auto,
        })
    });
    optional_chk.connect_toggled(|c| config::set_bool("funzioni_facoltative", c.is_active()));
    compat_chk.connect_toggled(|c| config::set_bool("compatibilita_massima", c.is_active()));
    low_prio.connect_toggled(|c| cleanup::set_low_priority(c.is_active()));
    notify_chk.connect_toggled(|c| cleanup::set_notify_end(c.is_active()));
    self_chk.connect_toggled(|c| selfupdate::set_auto_check(c.is_active()));
    lang_combo.connect_changed(|c| {
        cleanup::set_language(match c.active() {
            Some(1) => "it",
            Some(2) => "en",
            _ => "auto",
        })
    });

    // --- Cronologia dei lavori ---
    let history_page = ui::vbox(12);
    let history_note = ui::text("", &["ci-sub"]);
    let history_head = page_head(&ui::line(tr("Cronologia"), &["ci-title"]), &history_note);
    let history_folder = ui::button("Apri la cartella dei log", None);
    let history_clear = ui::button("Elimina tutti", None);
    ui::class(&history_clear, &["ci-danger"]);
    history_head.pack_start(&history_folder, false, false, 0);
    history_head.pack_start(&history_clear, false, false, 0);
    let history_list = ui::card();
    history_page.pack_start(&history_head, false, false, 0);
    history_page.pack_start(&history_list, false, false, 0);

    // Ogni pagina scorre da sola: su schermi bassi (1280x768) non spinge fuori niente.
    let scrolled = |w: &gtk::Box| {
        let sw = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        w.set_margin_top(18);
        w.set_margin_bottom(18);
        w.set_margin_start(22);
        w.set_margin_end(22);
        ui::class(w, &["ci-page"]);
        sw.add(w);
        sw
    };
    // Le pagine stanno in un Notebook senza linguette: si scelgono dalla barra laterale.
    // L'ordine è quello delle costanti PAGE_*.
    let selfupdate = selfupdate::Widgets::new();
    let notebook = gtk::Notebook::new();
    notebook.set_show_tabs(false);
    notebook.set_show_border(false);
    let side = ui::vbox(4);
    ui::class(&side, &["ci-side"]);
    let nav_box = ui::vbox(4);
    nav_box.set_border_width(10);
    nav_box.set_size_request(190, -1);
    side.pack_start(&nav_box, true, true, 0);
    let mut nav: Vec<gtk::RadioButton> = Vec::new();
    let mut pkg_badge = gtk::Label::new(None);
    for (i, (w, label, icon, color)) in [
        (&build_page, "Compila", "applications-engineering-symbolic", "ci-t-acqua"),
        (&pkg_page, "Installati", "view-list-symbolic", "ci-t-blu"),
        (&history_page, "Cronologia", "document-open-recent-symbolic", "ci-t-viola"),
        (&clean_page, "Spazio e pulizia", "drive-harddisk-symbolic", "ci-t-arancio"),
        (&set_page, "Impostazioni", "emblem-system-symbolic", "ci-t-grigio"),
        (&info_page(&selfupdate.card), "Informazioni", "help-about-symbolic", "ci-t-verde"),
    ]
    .into_iter()
    .enumerate()
    {
        notebook.append_page(&scrolled(w), None::<&gtk::Widget>);
        let (b, badge) = ui::nav_item(nav.first(), label, icon, color);
        let nb = notebook.clone();
        b.connect_toggled(move |b| {
            if b.is_active() {
                nb.set_current_page(Some(i as u32));
            }
        });
        // «Informazioni» sta in fondo, separata dalle altre.
        if i as u32 == PAGE_INFO {
            nav_box.pack_end(&b, false, false, 0);
        } else {
            nav_box.pack_start(&b, false, false, 0);
        }
        if i as u32 == PAGE_PACCHETTI {
            pkg_badge = badge;
        }
        nav.push(b);
    }
    {
        let nav = nav.clone();
        notebook.connect_switch_page(move |_, _, n| {
            if let Some(b) = nav.get(n as usize) {
                b.set_active(true);
            }
        });
    }

    // --- Log ---
    let log = gtk::TextView::builder()
        .editable(false)
        .monospace(true)
        .left_margin(12)
        .right_margin(8)
        .cursor_visible(false)
        .wrap_mode(gtk::WrapMode::WordChar)
        .build();
    let buf = log.buffer().expect("buffer");
    let tags = buf.tag_table().expect("tag table");
    for (n, bold) in [("ok", true), ("err", true), ("step", true), ("cmd", false)] {
        let t = gtk::TextTag::builder().name(n).build();
        if bold {
            t.set_weight(700);
        }
        tags.add(&t);
    }
    // I colori del log seguono il tema chiaro/scuro, anche quando cambia con l'app aperta.
    update_log_colors(&log);
    log.connect_style_updated(update_log_colors);
    buf.create_mark(Some("end"), &buf.end_iter(), false);
    let scroll = gtk::ScrolledWindow::builder()
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .min_content_height(100)
        .build();
    scroll.add(&log);
    // Il log segue le righe nuove finché sei in fondo; se scorri in su per leggere si ferma,
    // e riparte quando torni in fondo. Si guarda la barra di scorrimento (non un segno nel
    // testo): con i log lunghi GTK calcola l'altezza delle righe dopo, e «scroll_mark_onscreen»
    // a volte restava indietro.
    {
        let follow = Rc::new(std::cell::Cell::new(true));
        let adj = scroll.vadjustment();
        let f = follow.clone();
        adj.connect_changed(move |a| {
            if f.get() {
                a.set_value(a.upper() - a.page_size());
            }
        });
        adj.connect_value_changed(move |a| {
            follow.set(a.value() >= a.upper() - a.page_size() - 4.0);
        });
    }
    scroll.set_min_content_height(200);
    // Gli angoli in basso del riquadro sono arrotondati: il testo non li copre.
    scroll.set_margin_bottom(8);
    // «Mostra dettagli»: il log sta chiuso finché non lo si apre o non serve per capire.
    let details_arrow = ui::icon("pan-end-symbolic", 16);
    let details_label = ui::line(tr("Mostra dettagli"), &["ci-bold"]);
    let details_btn = gtk::Button::new();
    details_btn.set_relief(gtk::ReliefStyle::None);
    let details_in = ui::hbox(8);
    details_in.pack_start(&details_arrow, false, false, 0);
    details_in.pack_start(&details_label, true, true, 0);
    details_btn.add(&details_in);
    let export_btn = ui::button("Esporta log (.txt)", Some("document-save-symbolic"));
    export_btn.set_tooltip_text(Some(tr(
        "Salva tutto il log in un file di testo, con versione dell'app, distro e impostazioni \
         in testa. Il percorso della tua cartella home diventa «~».",
    )));
    let details_head = ui::hbox(8);
    ui::class(&details_head, &["ci-row"]);
    details_head.pack_start(&details_btn, true, true, 0);
    let send_btn = ui::button("Invia log…", None);
    send_btn.set_tooltip_text(Some(tr(report::HELP)));
    details_head.pack_start(&send_btn, false, false, 0);
    details_head.pack_start(&export_btn, false, false, 0);
    // Nella schermata dell'errore c'è già il pulsante grande.
    let b = send_btn.clone();
    done_send.connect_map(move |_| b.hide());
    let b = send_btn.clone();
    done_send.connect_unmap(move |_| b.show());
    let details = ui::card();
    details.pack_start(&details_head, false, false, 0);
    scroll.set_no_show_all(true);
    log.show();
    details.pack_start(&scroll, true, true, 0);
    build_page.pack_start(&details, false, true, 0);

    // Striscia in basso, nelle altre pagine, mentre un lavoro va avanti.
    let strip = ui::hbox(14);
    ui::class(&strip, &["ci-strip", "ci-page"]);
    let strip_label = ui::line("", &[]);
    strip_label.set_max_width_chars(44);
    let strip_bar = gtk::ProgressBar::new();
    strip_bar.set_valign(gtk::Align::Center);
    ui::class(&strip_bar, &["ci-thin"]);
    let strip_total = ui::line("", &["ci-bold"]);
    let strip_btn = ui::button("Mostra", None);
    strip.pack_start(&strip_label, false, false, 0);
    strip.pack_start(&strip_bar, true, true, 0);
    strip.pack_start(&strip_total, false, false, 0);
    strip.pack_start(&strip_btn, false, false, 0);
    strip.show_all();
    strip.set_no_show_all(true);
    strip.hide();
    // Avviso breve in basso, visibile da ogni pagina: sparisce da solo.
    let notice = gtk::InfoBar::new();
    notice.set_show_close_button(true);
    let notice_label = ui::text("", &[]);
    notice.content_area().pack_start(&notice_label, true, true, 0);
    notice.show_all();
    notice.set_no_show_all(true);
    notice.hide();
    notice.connect_response(|b, _| b.hide());

    let main_box = ui::vbox(0);
    main_box.pack_start(&selfupdate.bar, false, false, 0);
    main_box.pack_start(&notebook, true, true, 0);
    main_box.pack_start(&notice, false, false, 0);
    main_box.pack_start(&strip, false, false, 0);
    root.pack_start(&side, false, false, 0);
    root.pack_start(&main_box, true, true, 0);
    window.add(&root);

    let (tx, rx) = channel::<Msg>();
    let app = App {
        ui: Ui {
            window: window.clone(),
            source,
            start_note,
            view,
            app_icons,
            project_title,
            found_label,
            dir_label,
            sys_combo,
            advanced,
            name,
            version,
            format,
            install_after,
            in_container,
            target_distro,
            target_box,
            out_dir,
            auto_deps,
            project_box,
            action_buttons: vec![
                tools_btn.clone(),
                build_btn.clone(),
                install_btn.clone(),
                all_btn.clone(),
            ],
            more_btn,
            prepare_btn: prepare_btn.clone(),
            cancel_btn: cancel_btn.clone(),
            pause_btn: pause_btn.clone(),
            spinner,
            job_title,
            status,
            progress,
            total_text,
            phases_card,
            phase_rows: Rc::default(),
            queue_entry: queue_entry.clone(),
            strip,
            strip_label,
            strip_bar,
            strip_total,
            notice,
            notice_label,
            details,
            details_arrow,
            details_label,
            log_scroll: scroll,
            log,
            deps_frame,
            deps_list,
            deps_note,
            index_btn: index_btn.clone(),
            pkg_list,
            pkg_title,
            pkg_note,
            pkg_badge,
            notebook: notebook.clone(),
            clean_sizes,
            clean_all,
            queue_frame,
            queue_title,
            queue_start: queue_start.clone(),
            queue_list,
            ok_card,
            ko_card,
            ko_title,
            ko_sub,
            ko_diag,
            done_label,
            done_sub,
            done_open: done_open.clone(),
            done_log: done_log.clone(),
            done_run: done_run.clone(),
            done_other: done_other.clone(),
            done_back: done_back.clone(),
            history_list,
            history_note,
            selfupdate: selfupdate.clone(),
        },
        st: Rc::new(RefCell::new(State {
            dir: None,
            sys: BuildSystem::Unknown,
            detected: BuildSystem::Unknown,
            running: None,
            linker_note: None,
            sizes: vec![],
            cancel: Arc::new(AtomicBool::new(false)),
            job_dep_lines: vec![],
            job_from_container: false,
            tools_checked: None,
            suggestion_rows: vec![],
            updates: vec![],
            pending_update: None,
            tracker: progress::Tracker::default(),
            paused: Arc::new(AtomicBool::new(false)),
            resume_next: false,
            queue: VecDeque::new(),
            queue_running: false,
            pending_queue: None,
            pending_job: None,
            queue_stats: (0, 0),
            job_package: None,
            job_package_secs: 1.0,
            ticking: false,
            prepared_source: String::new(),
            last_package: None,
            last_format: Format::Deb,
            last_container: false,
            job_log: None,
            last_job_log: None,
            done: false,
            had_job: false,
            updates_asked: false,
            notice_id: 0,
            raw_log: Default::default(),
        })),
        tx,
    };

    // Segnali
    {
        let a = app.clone();
        folder_btn.connect_clicked(move |_| a.pick(gtk::FileChooserAction::SelectFolder));
    }
    {
        let a = app.clone();
        archive_btn.connect_clicked(move |_| a.pick(gtk::FileChooserAction::Open));
    }
    {
        let a = app.clone();
        prepare_btn.connect_clicked(move |_| a.prepare());
    }
    {
        let a = app.clone();
        queue_btn.connect_clicked(move |_| {
            let src = a.ui.source.text().to_string();
            if a.add_to_queue(&src) {
                a.ui.source.set_text("");
            }
        });
        let a = app.clone();
        queue_add.connect_clicked(move |_| a.queue_from_entry());
        let a = app.clone();
        queue_entry.connect_activate(move |_| a.queue_from_entry());
        for (b, action) in [(&queue_archive, gtk::FileChooserAction::Open), (&queue_folder, gtk::FileChooserAction::SelectFolder)] {
            let a = app.clone();
            b.connect_clicked(move |_| {
                if let Some(p) = a.choose_source(action, &a.ui.queue_entry.text()) {
                    a.add_to_queue(&p.display().to_string());
                }
            });
        }
    }
    {
        let a = app.clone();
        app.ui.source.connect_activate(move |_| a.prepare());
    }
    {
        let a = app.clone();
        app.ui.source.connect_changed(move |_| a.source_changed());
    }
    {
        let a = app.clone();
        app.ui.sys_combo.connect_changed(move |_| a.sync_choices());
    }
    {
        let a = app.clone();
        app.ui.format.connect_changed(move |_| a.sync_choices());
    }
    {
        let a = app.clone();
        app.ui.in_container.connect_changed(move |c| {
            config::set_str("dove_compilare", c.active_id().as_deref().unwrap_or("contenitore"));
            a.sync_choices();
        });
    }
    {
        let a = app.clone();
        app.ui.target_distro.connect_changed(move |c| {
            if let Some(id) = c.active_id() {
                let key = if a.format() == Format::Rpm { "distro_rpm" } else { "distro_deb" };
                config::set_str(key, &id);
                a.sync_choices();
            }
        });
    }
    {
        let a = app.clone();
        app.ui
            .install_after
            .connect_toggled(move |_| a.sync_choices());
    }
    {
        let a = app.clone();
        tools_btn.connect_clicked(move |_| a.start(Job::Tools));
    }
    {
        let a = app.clone();
        build_btn.connect_clicked(move |_| a.start(Job::Build));
    }
    {
        let a = app.clone();
        install_btn.connect_clicked(move |_| a.start(Job::Install));
    }
    {
        let a = app.clone();
        all_btn.connect_clicked(move |_| a.start(Job::BuildInstall));
    }
    {
        let a = app.clone();
        deps_install.connect_clicked(move |_| a.start(Job::Deps));
    }
    {
        let a = app.clone();
        index_btn.connect_clicked(move |_| a.start(Job::Resolve));
    }
    {
        let a = app.clone();
        cancel_btn.connect_clicked(move |_| {
            a.st.borrow().cancel.store(true, Ordering::SeqCst);
            a.ui.status.set_text(tr("Annullamento in corso…"));
        });
    }
    {
        let a = app.clone();
        pause_btn.connect_clicked(move |b| {
            let paused = a.st.borrow().paused.clone();
            let now = !paused.load(Ordering::SeqCst);
            paused.store(now, Ordering::SeqCst);
            b.set_label(tr(if now { "Riprendi" } else { "Pausa" }));
            a.ui.status.set_text(tr(if now {
                "In pausa: premi «Riprendi» per continuare."
            } else {
                "Ripresa…"
            }));
            // Nel file la pausa va con l'orario e la durata.
            if let Some(jl) = a.st.borrow_mut().job_log.as_mut() {
                jl.pause(now);
            }
            a.append_log(if now { "⏸ In pausa." } else { "▶ Ripresa." });
        });
    }

    {
        let a = app.clone();
        pkg_refresh.connect_clicked(move |_| a.refresh_packages());
    }
    {
        let a = app.clone();
        upd_btn.connect_clicked(move |_| a.check_updates(true));
    }
    upd_auto.connect_toggled(|c| updates::set_auto_check(c.is_active()));
    clean_after.connect_toggled(|c| cleanup::set_clean_after_success(c.is_active()));
    clean_old.connect_toggled(|c| cleanup::set_clean_old(c.is_active()));
    {
        let a = app.clone();
        clean_refresh.connect_clicked(move |_| a.refresh_sizes());
    }
    {
        let a = app.clone();
        app.ui.clean_all.connect_clicked(move |_| a.clean_all());
    }
    {
        let a = app.clone();
        export_btn.connect_clicked(move |_| a.export_log());
    }
    {
        let a = app.clone();
        queue_start.connect_clicked(move |_| a.start_queue());
    }
    for b in [&send_btn, &done_send] {
        let a = app.clone();
        b.connect_clicked(move |_| a.send_current_log());
    }
    {
        let a = app.clone();
        done_open.connect_clicked(move |_| a.done_open_folder());
        let a = app.clone();
        done_log.connect_clicked(move |_| {
            let log = a.st.borrow().last_job_log.clone();
            if let Some(p) = log {
                let uri = gtk::gio::File::for_path(&p).uri();
                if let Err(e) = browser::open_uri(&uri) {
                    a.tell(&format!("✘ Non riesco ad aprire il log: {e}"));
                }
            }
        });
    }
    {
        let a = app.clone();
        done_run.connect_clicked(move |_| a.done_launch());
    }
    {
        let a = app.clone();
        done_other.connect_clicked(move |b| a.done_other_menu(b));
    }
    {
        let a = app.clone();
        done_new.connect_clicked(move |_| a.new_project());
        let a = app.clone();
        done_back.connect_clicked(move |_| a.leave_done());
        // Si torna al sorgente, con il testo ancora lì da correggere.
        let a = app.clone();
        change_btn.connect_clicked(move |_| {
            a.st.borrow_mut().dir = None;
            a.start_note("", false);
            a.show_view();
        });
        let a = app.clone();
        details_btn.connect_clicked(move |_| a.open_details(!a.ui.log_scroll.is_visible()));
        let a = app.clone();
        strip_btn.connect_clicked(move |_| a.ui.notebook.set_current_page(Some(0)));
        for e in [&app.ui.name, &app.ui.version] {
            let a = app.clone();
            e.connect_changed(move |_| a.update_title());
        }
    }
    history_folder.connect_clicked(|_| {
        let d = joblog::dir();
        let _ = std::fs::create_dir_all(&d);
        let _ = browser::open_uri(&gtk::gio::File::for_path(&d).uri());
    });
    {
        let a = app.clone();
        history_clear.connect_clicked(move |_| {
            for e in joblog::list() {
                // Il log del lavoro in corso serve ancora.
                if !a.is_running_log(&e.path) {
                    let _ = std::fs::remove_file(&e.path);
                }
            }
            a.refresh_history();
        });
    }
    {
        let a = app.clone();
        cores_spin.connect_value_changed(move |s| {
            cleanup::set_cores(s.value() as usize);
            a.apply_cpu_limits();
        });
        let a = app.clone();
        cpu_spin.connect_value_changed(move |s| {
            cleanup::set_cpu_max(s.value() as u32);
            a.apply_cpu_limits();
        });
    }
    app.refresh_history();
    {
        // La cronologia si aggiorna quando la si apre (anche dopo «Svuota» in «Spazio e pulizia»).
        let a = app.clone();
        app.ui.notebook.connect_switch_page(move |_, _, n| {
            if n == PAGE_CRONOLOGIA {
                a.refresh_history();
            }
        });
    }
    for (c, _, b) in &app.ui.clean_sizes {
        let a = app.clone();
        let c = *c;
        b.connect_clicked(move |_| a.clean_category(c));
    }
    if let Some(p) = resume::load() {
        let a = app.clone();
        glib::idle_add_local_once(move || a.offer_resume(p));
    }
    if cleanup::clean_old() {
        let ctx = app.ctx();
        std::thread::spawn(move || {
            let log = cleanup::remove_old();
            if !log.is_empty() {
                ctx.line(format!(
                    "▶ Pulizia dei file non usati da più di {} giorni",
                    cleanup::MAX_AGE_DAYS
                ));
                for l in log {
                    ctx.line(l);
                }
            }
        });
    }
    if updates::auto_check() {
        let a = app.clone();
        glib::idle_add_local_once(move || a.check_updates(false));
    }
    {
        let a = app.clone();
        glib::idle_add_local_once(move || a.selfupdate_start());
    }
    {
        let a = app.clone();
        notebook.connect_switch_page(move |_, _, n| {
            a.update_strip(n);
            if n == PAGE_PACCHETTI {
                a.refresh_packages();
            } else if n == PAGE_PULIZIA {
                a.refresh_sizes();
            }
        });
    }

    // I thread di lavoro mandano messaggi; li leggiamo qui nel thread della GUI.
    // Ogni 60 ms mentre arrivano, ogni 500 ms quando l'app è ferma (meno risvegli a riposo).
    pump_messages(app.clone(), std::rc::Rc::new(rx), 0);

    app.ui.deps_frame.hide();
    guard_wheel(window.upcast_ref());
    window.show_all();
    app.sync_choices();
    app.ui.deps_frame.hide();
    app.show_view();
    app.refresh_packages();
    if let Some(p) = joblog::problem() {
        app.append_log(&p);
    }

    {
        // Chiudere la finestra chiude l'app: è l'ultima occasione per scriverlo nel log.
        let a = app.clone();
        window.connect_delete_event(move |_, _| {
            if let Some(jl) = a.st.borrow_mut().job_log.as_mut() {
                jl.actions();
            }
            glib::Propagation::Proceed
        });
    }

    // Trascinamento di file o cartelle sulla finestra
    {
        let a = app.clone();
        window.drag_dest_set(
            gtk::DestDefaults::ALL,
            &[gtk::TargetEntry::new(
                "text/uri-list",
                gtk::TargetFlags::OTHER_APP,
                0,
            )],
            gdk::DragAction::COPY,
        );
        window.connect_drag_data_received(move |_, _, _, _, data, _, _| {
            if let Some(uri) = data.uris().first() {
                let path = glib::filename_from_uri(uri)
                    .map(|(p, _)| p.display().to_string())
                    .unwrap_or_else(|_| uri.to_string());
                actions::dropped(&path);
                // Fuori dal segnale: può aprirsi una finestra di scelta.
                let a = a.clone();
                glib::idle_add_local_once(move || {
                    if a.st.borrow().running.is_some() {
                        a.add_to_queue(&path);
                    } else {
                        a.leave_done();
                        a.ui.notebook.set_current_page(Some(0));
                        a.ui.source.set_text(&path);
                        a.prepare();
                    }
                });
            }
        });
    }
}

/// Novità mostrate in «Informazioni»: si aggiornano a ogni versione.
const NEWS: &[&str] = &[
    "Aggiornamento di Crogiolo con un clic, solo con pacchetti firmati; il controllo si può spegnere",
    "«Invia log»: scegli con quale browser aprire GitHub, oppure copia l'indirizzo",
    "Nel log ci sono anche le pause e ciò che hai fatto nell'app, passo per passo e senza dati personali",
    "I progetti presi da git hanno la loro versione vera nel nome del pacchetto",
    "La finestra si apre più piccola e, dopo averla massimizzata, torna alla misura di prima",
    "In «Informazioni» e nel log si legge se Crogiolo è installato come .deb, .rpm o AppImage",
    "AppImage: la scrittura con IBus e Fcitx non dipende più dalle librerie del PC",
];

/// Pagina «Informazioni»: versione, novità, licenza e dove segnalare un problema.
fn info_page(updates: &gtk::Box) -> gtk::Box {
    let page = ui::vbox(16);
    let head = ui::hbox(18);
    head.pack_start(&ui::logo(96), false, false, 0);
    let words = ui::vbox(4);
    words.set_valign(gtk::Align::Center);
    words.pack_start(&ui::line("Crogiolo", &["ci-big"]), false, false, 0);
    words.pack_start(&ui::text(tr("Compila e installa programmi da sorgente"), &[]), false, false, 0);
    let version = ui::line(&tr_line(&format!("Versione {}", env!("CARGO_PKG_VERSION"))), &["ci-sub"]);
    version.set_selectable(true);
    version.set_can_focus(false);
    // Chi l'ha installata si chiede al gestore dei pacchetti: solo quando la pagina si apre.
    version.connect_map(|l| {
        let t = tr_line(&format!("Versione {}", env!("CARGO_PKG_VERSION")));
        l.set_text(&format!("{t} · {}", tr(selfupdate::installed_label())));
    });
    words.pack_start(&version, false, false, 0);
    head.pack_start(&words, true, true, 0);
    page.pack_start(&head, false, false, 0);
    page.pack_start(updates, false, false, 0);

    let news = ui::vbox(6);
    news.pack_start(&ui::line(tr("Novità di questa versione"), &["ci-title"]), false, false, 0);
    let card = ui::card();
    for n in NEWS {
        let r = ui::hbox(10);
        ui::class(&r, &["ci-row"]);
        let i = ui::icon("object-select-symbolic", 16);
        i.set_valign(gtk::Align::Start);
        ui::class(&i, &["ci-accent"]);
        r.pack_start(&i, false, false, 0);
        r.pack_start(&ui::text(tr(n), &[]), true, true, 0);
        card.pack_start(&r, false, false, 0);
    }
    news.pack_start(&card, false, false, 0);
    page.pack_start(&news, false, false, 0);

    let link = |label: &'static str, url: String| {
        let b = ui::button(label, None);
        b.set_tooltip_text(Some(&url));
        b.connect_clicked(move |_| {
            let _ = browser::open_page(&url);
        });
        b
    };
    let about = ui::card();
    for (title, sub, control) in [
        ("Pagina del progetto", "Codice sorgente e nuove versioni, su GitHub", Some(link("Apri", format!("https://github.com/{}", report::REPO)))),
        ("Segnala un problema", "Si apre GitHub nel browser: la segnalazione è pubblica", Some(link("Segnala", format!("https://github.com/{}/issues/new/choose", report::REPO)))),
        (
            "Licenza AGPL 3.0 o successiva",
            "Software libero: puoi usarlo, studiarlo, modificarlo e condividerlo",
            Some(link("Leggi", "https://www.gnu.org/licenses/agpl-3.0.html".to_string())),
        ),
        ("Autore", "alessandrodpelle-maker", None),
        ("Privacy", "Nessuna telemetria: l'app si collega solo per scaricare ciò che serve e cercare aggiornamenti", None),
    ] {
        let r = ui::row(tr(title), tr(sub), control.as_ref().map(|b| b.upcast_ref()));
        about.pack_start(&r, false, false, 0);
    }
    page.pack_start(&about, false, false, 0);
    page
}

impl App {
    fn pick(&self, action: gtk::FileChooserAction) {
        if let Some(p) = self.choose_source(action, &self.ui.source.text()) {
            self.ui.source.set_text(&p.display().to_string());
            // Scelto dalla finestra: si prepara subito, così si vede quale progetto è.
            if self.st.borrow().running.is_none() {
                self.prepare();
            }
        }
    }

    /// Finestra per scegliere un archivio o una cartella, partendo da dove punta `current`.
    fn choose_source(&self, action: gtk::FileChooserAction, current: &str) -> Option<PathBuf> {
        let title = if action == gtk::FileChooserAction::SelectFolder {
            "Scegli la cartella del sorgente"
        } else {
            "Scegli l'archivio del sorgente"
        };
        let dlg = gtk::FileChooserDialog::with_buttons(
            Some(tr(title)),
            Some(&self.ui.window),
            action,
            &[
                (tr("Annulla"), gtk::ResponseType::Cancel),
                (tr("Scegli"), gtk::ResponseType::Accept),
            ],
        );
        // Si riparte da dove era il sorgente scritto (la sua cartella, o quella che lo contiene).
        let current = PathBuf::from(current.trim().trim_start_matches("file://"));
        if current.is_dir() {
            if action == gtk::FileChooserAction::SelectFolder {
                dlg.set_filename(&current);
            } else {
                dlg.set_current_folder(&current);
            }
        } else if let Some(parent) = current.parent().filter(|p| p.is_dir() && !p.as_os_str().is_empty()) {
            dlg.set_current_folder(parent);
        }
        // Solo cartelle o solo archivi: un filtro unico che non si può togliere. Le cartelle
        // restano sempre visibili per navigare; il nome si confronta senza maiuscole
        // (any_case_glob).
        let f = gtk::FileFilter::new();
        if action == gtk::FileChooserAction::SelectFolder {
            f.set_name(Some(tr("Cartelle")));
            f.add_mime_type("inode/directory");
        } else {
            f.set_name(Some(tr("Archivi di sorgenti")));
            for ext in source::ARCHIVE_EXT {
                f.add_pattern(&any_case_glob(ext));
            }
        }
        dlg.add_filter(f);
        let picked = if dlg.run() == gtk::ResponseType::Accept { dlg.filename() } else { None };
        dlg.close();
        picked
    }

    fn ctx(&self) -> Ctx {
        let st = self.st.borrow();
        Ctx::new(self.tx.clone(), st.cancel.clone()).with_pause(st.paused.clone())
    }

    /// Pacchetti degli strumenti necessari per il progetto attuale (o per tutti, senza progetto).
    fn tool_list(&self) -> Vec<String> {
        let (has_dir, sys) = {
            let st = self.st.borrow();
            (st.dir.is_some(), st.sys)
        };
        // Nessun sorgente ancora: solo gli strumenti di base e del formato. Quelli di un
        // sistema di compilazione si chiedono quando un progetto lo usa davvero (prima si
        // chiedevano tutti, e a ogni avvio mancava sempre qualcosa che non serviva).
        let systems: Vec<BuildSystem> = if !has_dir || sys == BuildSystem::Unknown {
            vec![]
        } else {
            vec![sys]
        };
        let fmt = (!has_dir || sys.supports_package()).then(|| self.format());
        if fmt.is_some_and(|f| self.container_mode(f, true)) {
            // Il resto si installa solo nel contenitore.
            let mut v: Vec<String> = vec!["podman".into(), "curl".into()];
            v.extend(container::rootless_check(pkgmgr::current()).packages);
            return v;
        }
        pkgmgr::current().tools(&systems, fmt)
    }

    fn format(&self) -> Format {
        self.ui
            .format
            .active()
            .and_then(|i| Format::ALL.get(i as usize).copied())
            .unwrap_or(Format::Deb)
    }

    /// Allinea stato e interfaccia a menù e opzioni: sistema (Automatico o scelto), formato,
    /// testo dei pulsanti e strumenti mancanti.
    fn sync_choices(&self) {
        let sys = {
            let mut st = self.st.borrow_mut();
            st.sys = match self.ui.sys_combo.active() {
                Some(0) | None => st.detected,
                Some(i) => BuildSystem::ALL[i as usize - 1],
            };
            st.sys
        };
        let fmt = self.format();
        let can_pkg = sys.supports_package() || sys == BuildSystem::Unknown;
        self.ui.format.set_sensitive(can_pkg);
        self.ui
            .install_after
            .set_visible(pkgmgr::current().native_format() == Some(fmt) && can_pkg);
        self.ui.in_container.set_sensitive(can_pkg && fmt != Format::Direct);
        self.fill_target_distro(fmt);
        // Nel contenitore «Installa subito» vale solo per un pacchetto creato per questo PC.
        if self.container_on() && matches!(fmt, Format::Deb | Format::Rpm) {
            let here = self.ui.target_distro.active_id().map(|k| k.to_string()) == container::host_base_key();
            self.ui.install_after.set_visible(self.ui.install_after.is_visible() && here);
        }
        self.ui
            .target_box
            .set_visible(can_pkg && matches!(fmt, Format::Deb | Format::Rpm) && self.container_on());
        self.ui
            .out_dir
            .set_sensitive(can_pkg && fmt != Format::Direct);
        let installs = !can_pkg
            || fmt == Format::Direct
            || (pkgmgr::current().native_format() == Some(fmt)
                && self.ui.install_after.is_active());
        let (one, both) = match fmt {
            _ if installs => ("Installa", "Compila e installa"),
            Format::AppImage => ("Crea pacchetto", "Crea AppImage"),
            Format::Deb => ("Crea pacchetto", "Crea pacchetto .deb"),
            Format::Rpm => ("Crea pacchetto", "Crea pacchetto .rpm"),
            Format::Direct => ("Installa", "Compila e installa"),
        };
        self.ui.action_buttons[2].set_label(tr(one));
        self.ui.action_buttons[3].set_label(tr(both));
        // AppImage nel contenitore: compilazione e pacchetto avvengono solo lì, in un'unica
        // passata. «Compila» e «Crea pacchetto» da soli compilerebbero sul sistema.
        let container_mode = self.container_mode(fmt, can_pkg);
        self.ui.action_buttons[1].set_visible(!container_mode);
        // «Crea pacchetto» resta: nel contenitore rifà solo il pacchetto con la compilazione
        // già fatta (per esempio dopo un errore di linuxdeploy).
        self.ui.action_buttons[2].set_tooltip_text(Some(tr(if container_mode {
            "Rifà solo il pacchetto usando la compilazione già fatta nel contenitore."
        } else {
            "Crea il pacchetto dalla compilazione già fatta."
        })));
        self.update_tools_button();
    }

    fn container_mode(&self, fmt: Format, can_pkg: bool) -> bool {
        can_pkg
            && self.container_on()
            && match fmt {
                Format::AppImage => true,
                Format::Deb | Format::Rpm => self.ui.target_distro.active_id().is_some(),
                Format::Direct => false,
            }
    }

    /// «Dove compilare» = nel contenitore.
    fn container_on(&self) -> bool {
        self.ui.in_container.active_id().as_deref() != Some("pc")
    }

    /// Riempie «Per quale distro» con le basi adatte al formato (apt per .deb, dnf/zypper per
    /// .rpm). Scelta: l'ultima fatta per questo formato, altrimenti la distro del PC, altrimenti
    /// la prima.
    fn fill_target_distro(&self, fmt: Format) {
        let kind = match fmt {
            Format::Deb => "deb",
            Format::Rpm => "rpm",
            _ => return,
        };
        let combo = &self.ui.target_distro;
        let bases = container::package_bases(kind);
        let ids: Vec<String> = bases.iter().map(|b| b.key.clone()).collect();
        let current: Vec<String> = combo
            .model()
            .and_then(|m| m.downcast::<gtk::ListStore>().ok())
            .map(|m| {
                let mut v = vec![];
                if let Some(it) = m.iter_first() {
                    loop {
                        if let Ok(s) = m.value(&it, 1).get::<String>() {
                            v.push(s);
                        }
                        if !m.iter_next(&it) {
                            break;
                        }
                    }
                }
                v
            })
            .unwrap_or_default();
        if current == ids {
            return;
        }
        combo.remove_all();
        let host = container::host_base_key();
        let all = container::all_bases();
        let today = container::today();
        for b in &bases {
            let mut label = b.display_name(&all, today);
            if host.as_deref() == Some(b.key.as_str()) {
                label = format!("{label} {}", tr("(questo PC)"));
            }
            combo.append(Some(&b.key), &label);
        }
        let saved = config::get_str(&format!("distro_{kind}")).filter(|k| ids.contains(k));
        let pick = saved.or(host.filter(|k| ids.contains(k))).or(ids.first().cloned());
        combo.set_active_id(pick.as_deref());
    }

    /// «Installa strumenti» si attenua quando è già tutto installato: non serve ripeterlo.
    fn update_tools_button(&self) {
        if self.st.borrow().running.is_some() {
            return;
        }
        let btn = &self.ui.action_buttons[0];
        // Il controllo lancia il gestore dei pacchetti (su dnf/zypper un comando per
        // strumento): si fa in un thread e si ricorda il risultato.
        let tools = self.tool_list();
        let cached = match &self.st.borrow().tools_checked {
            Some((t, m)) if *t == tools => Some(m.clone()),
            _ => None,
        };
        let Some(missing) = cached else {
            let ctx = self.ctx();
            std::thread::spawn(move || {
                let pm = pkgmgr::current();
                let mut missing = pm.missing(&tools);
                // Un nome che la distro non ha non si può installare: non deve chiedere
                // «Installa strumenti» per sempre.
                if matches!(pm, pkgmgr::Pm::Apt | pkgmgr::Pm::Pacman) && !missing.is_empty() {
                    let ok = pm.available(&missing);
                    missing.retain(|p| ok.contains(p));
                }
                ctx.send(Msg::ToolsChecked { tools, missing });
            });
            return;
        };
        // Mancano gli strumenti: installarli è il passo successivo, e si colora quello.
        let need = !missing.is_empty();
        btn.set_visible(need);
        btn.set_sensitive(need);
        if need {
            btn.set_tooltip_text(Some(&tr_line(&format!("Mancano: {}", missing.join(", ")))));
        }
        let main: [&gtk::Widget; 2] = [self.ui.action_buttons[3].upcast_ref(), self.ui.more_btn.upcast_ref()];
        for (w, on) in [(btn.upcast_ref::<gtk::Widget>(), need), (main[0], !need), (main[1], !need)] {
            if on {
                ui::primary(w);
            } else {
                w.style_context().remove_class("ci-primary");
            }
        }
    }

    fn set_running(&self, job: Option<Job>, label: &str) {
        let running = job.is_some();
        self.st.borrow_mut().running = job;
        let has_dir = self.st.borrow().dir.is_some();
        for (i, b) in self.ui.action_buttons.iter().enumerate() {
            // «Installa strumenti» (il primo) funziona anche senza sorgente.
            b.set_sensitive(!running && (i == 0 || has_dir));
        }
        self.ui.more_btn.set_sensitive(!running && has_dir);
        self.ui.prepare_btn.set_sensitive(!running);
        self.ui.project_box.set_sensitive(!running && has_dir);
        self.ui.deps_frame.set_sensitive(!running);
        self.ui.cancel_btn.set_sensitive(running);
        self.ui.pause_btn.set_sensitive(running);
        if !running {
            self.st.borrow().paused.store(false, Ordering::SeqCst);
            self.ui.pause_btn.set_label(tr("Pausa"));
        }
        if running {
            self.ui.spinner.start();
            {
                let mut st = self.st.borrow_mut();
                let package = st.job_package.take();
                let phases = job.map_or(&[][..], |j| job_phases(j, package.is_some()));
                let secs = st.job_package_secs;
                st.tracker.start(phases, package, secs);
            }
            {
                let mut st = self.st.borrow_mut();
                st.done = false;
                st.had_job = true;
            }
            self.update_bar();
            self.start_ticking();
        } else {
            self.ui.spinner.stop();
        }
        self.ui.status.set_text(&tr_line(label));
        self.update_title();
        self.show_view();
        if !running {
            self.update_tools_button();
        }
        self.selfupdate_show();
    }

    /// Mostra la schermata di «Compila» adatta a questo momento.
    fn show_view(&self) {
        let (running, done, has_dir, had_job) = {
            let st = self.st.borrow();
            (st.running, st.done, st.dir.is_some(), st.had_job)
        };
        let view = match running {
            Some(j) if !matches!(j, Job::Remove | Job::SelfUpdate) => VIEW_LAVORO,
            _ if done => VIEW_FINE,
            _ if has_dir => VIEW_OPZIONI,
            _ => VIEW_INIZIO,
        };
        self.ui.view.set_visible_child_name(view);
        // Solo queste due riempiono la finestra; le altre lasciano il posto ai dettagli.
        let open = self.ui.log_scroll.is_visible();
        let fills = view == VIEW_INIZIO || (view == VIEW_FINE && self.ui.ok_card.is_visible());
        self.ui.view.set_vexpand(!open && fills);
        self.ui.details.set_visible(view != VIEW_INIZIO || had_job);
        self.ui.details.set_vexpand(open);
        self.update_strip(self.ui.notebook.current_page().unwrap_or(0));
    }

    fn update_strip(&self, page: u32) {
        // L'aggiornamento dell'app ha il suo avviso in alto.
        self.ui.strip.set_visible(page != 0 && self.st.borrow().running.is_some_and(|j| j != Job::SelfUpdate));
    }

    /// Nome e versione del programma nelle testate.
    fn update_title(&self) {
        let (preparing, tools, src) = {
            let st = self.st.borrow();
            (
                st.running == Some(Job::Prepare),
                matches!(st.running, Some(Job::Tools | Job::Resolve | Job::Deps)),
                queue_label(&st.prepared_source),
            )
        };
        let name = format!("{} {}", self.ui.name.text(), self.ui.version.text());
        self.ui.project_title.set_text(name.trim());
        self.ui.job_title.set_text(if preparing {
            &src
        } else if tools {
            tr("Preparazione del PC")
        } else {
            name.trim()
        });
    }

    /// Avviso sotto la zona del sorgente; vuoto = nessuno.
    fn start_note(&self, text: &str, error: bool) {
        let l = &self.ui.start_note;
        l.set_text(&tr_line(text));
        if error {
            ui::class(l, &["ci-danger"]);
        } else {
            l.style_context().remove_class("ci-danger");
        }
        l.set_visible(!text.is_empty());
    }

    /// Apre o chiude il log («Mostra dettagli»).
    fn open_details(&self, open: bool) {
        self.ui.log_scroll.set_visible(open);
        self.ui.details_arrow.set_from_icon_name(
            Some(if open { "pan-down-symbolic" } else { "pan-end-symbolic" }),
            gtk::IconSize::Button,
        );
        self.ui.details_label.set_text(tr(if open { "Nascondi dettagli" } else { "Mostra dettagli" }));
        self.show_view();
    }

    /// Si lascia la schermata di fine lavoro.
    fn leave_done(&self) {
        self.st.borrow_mut().done = false;
        self.show_view();
    }

    /// Riga del log che va vista anche con il log chiuso: per qualche secondo appare in basso.
    fn tell(&self, line: &str) {
        self.tell_lines(&[line.to_string()], 6);
    }

    fn tell_lines(&self, lines: &[String], secs: u64) {
        if lines.is_empty() {
            return;
        }
        self.append_lines(lines);
        let error = lines.iter().any(|l| l.starts_with(['✘', '⚠']));
        self.ui.notice.set_message_type(if error { gtk::MessageType::Warning } else { gtk::MessageType::Info });
        let shown: Vec<String> = lines.iter().map(|l| tr_line(l).to_string()).collect();
        self.ui.notice_label.set_text(&shown.join("\n"));
        self.ui.notice.show();
        let id = {
            let mut st = self.st.borrow_mut();
            st.notice_id += 1;
            st.notice_id
        };
        let a = self.clone();
        glib::timeout_add_local_once(Duration::from_secs(if error { secs.max(15) } else { secs }), move || {
            if a.st.borrow().notice_id == id {
                a.ui.notice.hide();
            }
        });
    }


    fn prepare(&self) {
        let raw = self.ui.source.text().to_string();
        let input = source::clean_input(&raw);
        if input != raw {
            self.ui.source.set_text(&input);
        }
        if !input.is_empty() && !source::usable(&input) {
            self.tell(source::NOT_A_SOURCE);
            return;
        }
        let Some(chosen) = self.resolve_source(&input) else { return };
        if chosen != input {
            self.ui.source.set_text(&chosen);
        }
        self.prepare_from(chosen);
    }

    /// Una cartella che non è un progetto ma ne contiene altri (o contiene archivi): si
    /// chiede quale, invece di prenderne uno da soli. None = l'utente ha annullato.
    fn resolve_source(&self, input: &str) -> Option<String> {
        let path = std::path::Path::new(input.trim().trim_start_matches("file://"));
        if !path.is_dir() {
            return Some(input.to_string());
        }
        let Some((list, preferred)) = detect::source_choices(path) else {
            return Some(input.to_string());
        };
        self.choose_project(path, &list, preferred).map(|p| p.display().to_string())
    }

    fn choose_project(&self, dir: &std::path::Path, list: &[(PathBuf, String)], preferred: usize) -> Option<PathBuf> {
        let dlg = gtk::Dialog::with_buttons(
            Some(tr("Quale progetto?")),
            Some(&self.ui.window),
            gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
            &[(tr("Annulla"), gtk::ResponseType::Cancel), (tr("Prepara"), gtk::ResponseType::Accept)],
        );
        dlg.set_default_response(gtk::ResponseType::Accept);
        let area = dlg.content_area();
        area.set_spacing(8);
        area.set_border_width(12);
        let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let intro = gtk::Label::new(Some(&tr_line(&format!(
            "La cartella «{name}» non è un progetto, ma contiene questi progetti o archivi. \
             Scegli quale preparare:"
        ))));
        intro.set_xalign(0.0);
        intro.set_line_wrap(true);
        intro.set_max_width_chars(60);
        area.pack_start(&intro, false, false, 0);
        let col = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let mut radios: Vec<gtk::RadioButton> = Vec::new();
        for (i, (_, label)) in list.iter().enumerate() {
            let r = match radios.first() {
                Some(first) => gtk::RadioButton::with_label_from_widget(first, label),
                None => gtk::RadioButton::with_label(label),
            };
            r.set_active(i == preferred);
            col.pack_start(&r, false, false, 0);
            radios.push(r);
        }
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(360)
            .build();
        scroll.add(&col);
        area.pack_start(&scroll, true, true, 0);
        dlg.show_all();
        let ok = dlg.run() == gtk::ResponseType::Accept;
        let chosen = radios.iter().position(|r| r.is_active());
        dlg.close();
        if !ok {
            return None;
        }
        chosen.and_then(|i| list.get(i)).map(|(p, _)| p.clone())
    }

    /// Il Sorgente è cambiato dopo «Prepara»: il progetto preparato non vale più, così non
    /// si può compilare per sbaglio quello di prima.
    fn source_changed(&self) {
        {
            let st = self.st.borrow();
            if st.running.is_some()
                || st.queue_running
                || st.dir.is_none()
                || self.ui.source.text().trim() == st.prepared_source.trim()
            {
                return;
            }
        }
        self.st.borrow_mut().dir = None;
        self.ui.dir_label.set_text(tr("—"));
        self.set_running(None, "Sorgente cambiato: premi «Prepara»");
    }

    /// Prepara un sorgente. La coda lo usa senza toccare il campo «Sorgente», dove intanto
    /// si può scrivere il prossimo progetto da mettere in coda.
    fn prepare_from(&self, input: String) {
        if self.st.borrow().running.is_some() {
            return;
        }
        {
            let mut st = self.st.borrow_mut();
            st.cancel.store(false, Ordering::SeqCst);
            st.dir = None;
            st.prepared_source = input.clone();
        }
        self.clear_suggestions();
        self.set_running(Some(Job::Prepare), "Preparazione del sorgente…");
        let ctx = self.ctx();
        std::thread::spawn(move || {
            let res = source::prepare(&input, &ctx);
            let ok = res.is_some();
            if let Some(d) = res {
                ctx.send(Msg::Prepared(d));
            }
            ctx.send(Msg::Finished {
                job: Job::Prepare,
                ok,
            });
        });
    }

    fn start(&self, job: Job) {
        if self.st.borrow().running.is_some() {
            return;
        }
        self.leave_done();
        self.st.borrow_mut().last_package = None;
        let (dir, sys) = {
            let st = self.st.borrow();
            (st.dir.clone(), st.sys)
        };
        let fmt = if sys.supports_package() {
            self.format()
        } else {
            Format::Direct
        };
        let install_after =
            pkgmgr::current().native_format() == Some(fmt) && self.ui.install_after.is_active();
        let source_text = self.st.borrow().prepared_source.clone();
        // I sorgenti possono essere spariti (pulizia, cache svuotata, riavvio): da un archivio,
        // un link o un repository si preparano di nuovo da soli e il lavoro riparte.
        if let Some(d) = &dir
            && !d.is_dir()
            && !matches!(job, Job::Tools | Job::Resolve)
        {
            let src = source_text.trim().to_string();
            // Archivio, link o repository: si rifà; una cartella locale sparita no.
            if !src.is_empty() && std::path::Path::new(&src) != d.as_path() {
                self.append_log(&format!(
                    "⚠ La cartella dei sorgenti non c'è più ({}): la preparo di nuovo da {src} e poi continuo.",
                    d.display()
                ));
                self.st.borrow_mut().pending_job = Some(job);
                self.prepare_from(src);
                return;
            }
            self.tell(&format!(
                "✘ La cartella dei sorgenti non c'è più: {}. Indica di nuovo il sorgente e premi «Prepara».",
                d.display()
            ));
            return;
        }
        let resume = std::mem::take(&mut self.st.borrow_mut().resume_next);
        let out_dir = self.ui.out_dir.filename();
        let name = detect::sanitize_pkgname(&self.ui.name.text());
        let version = detect::sanitize_version(&self.ui.version.text());
        self.ui.name.set_text(&name);
        self.ui.version.set_text(&version);

        let mut steps: Vec<Step> = Vec::new();
        let mut after_install = None;
        // Creazione del pacchetto (dopo i passi di compilazione): formato, dati, cartella, installa?
        let mut packaging: Option<(Format, package::Meta, PathBuf, bool)> = None;
        // Compilazione da fare? Some(true) = con installazione automatica delle dipendenze.
        let mut compile: Option<bool> = None;
        // AppImage creata nel contenitore (il pacchetto lo fa il contenitore).
        let mut container_job = false;
        let mut container_args: Option<(String, String, PathBuf, bool)> = None;

        let label: String = match job {
            Job::Tools => {
                let pm = pkgmgr::current();
                let mut pkgs = self.tool_list();
                // Un nome che la distro non ha farebbe fallire tutta l'installazione.
                if matches!(pm, pkgmgr::Pm::Apt | pkgmgr::Pm::Pacman) {
                    let ok = pm.available(&pkgs);
                    for p in pkgs.iter().filter(|p| !ok.contains(p)) {
                        self.append_log(&format!("  ⚠ «{p}» non esiste nei repository di questa distro: lo salto"));
                    }
                    pkgs = ok;
                }
                let mut cmd = pm.refresh_install_cmd(&pkgs);
                // Con la stessa password scarica anche gli elenchi dei file dei pacchetti,
                // da cui l'app crea l'indice per trovare all'istante le dipendenze.
                // Con il lavoro nel contenitore sul PC non servono: sono decine di MB in meno.
                if let Some(setup) = index::setup_cmd(pm).filter(|_| !self.container_on() && index::wants_download(pm)) {
                    let tools = cmd.pop().unwrap_or_default();
                    cmd.push(format!(
                        "{tools} && ({} || true)",
                        pkgmgr::shell_join(&setup)
                    ));
                }
                steps.push(Step::root(
                    "Installazione degli strumenti di compilazione",
                    cmd,
                    None,
                ));
                "Installazione strumenti…".into()
            }
            Job::Build | Job::Install | Job::BuildInstall => {
                let Some(dir) = dir.clone() else { return };
                if sys == BuildSystem::Unknown {
                    self.tell(
                        "✘ Sistema di compilazione non riconosciuto: sceglilo dall'elenco.",
                    );
                    return;
                }
                // Nel contenitore ogni pulsante fa tutto lì dentro: niente compilazione sul sistema.
                let in_container = self.container_mode(fmt, sys.supports_package());
                container_job = in_container;
                {
                    let mut st = self.st.borrow_mut();
                    st.last_format = fmt;
                    st.last_container = in_container;
                }
                // .deb/.rpm nel contenitore: la base è la distro scelta, mai «Automatico».
                let target = (in_container && matches!(fmt, Format::Deb | Format::Rpm))
                    .then(|| self.ui.target_distro.active_id().map(|k| k.to_string()))
                    .flatten();
                container::set_package_target(
                    target.clone().map(|k| (k, if fmt == Format::Deb { "deb" } else { "rpm" })),
                );
                if let Ok(mut e) = EXPECTED_PACKAGE.lock() {
                    *e = None;
                }
                if in_container {
                    // Tutto nel contenitore: dipendenze, compilazione e pacchetto.
                    if !container::available() {
                        self.tell(
                            "✘ Per compilare nel contenitore serve podman: premi «Installa strumenti», oppure scegli «Dove compilare: Su questo PC».",
                        );
                        return;
                    }
                    let Some(out) = out_dir.clone() else {
                        self.tell("✘ Scegli la cartella dove salvare il pacchetto.");
                        return;
                    };
                    if fmt == Format::AppImage && !package::linuxdeploy_cached() {
                        if !self.confirm_linuxdeploy_download() {
                            return;
                        }
                        steps.extend(package::linuxdeploy_download_steps());
                    }
                    let package_only = job == Job::Install;
                    if package_only {
                        self.append_log(
                            "Rifaccio solo il pacchetto, con la compilazione già fatta.",
                        );
                    }
                    // podman senza root ha bisogno di newuidmap/newgidmap e di id secondari
                    // per l'utente: se mancano si sistemano prima, invece di fallire.
                    let rootless = container::rootless_check(pkgmgr::current());
                    if !rootless.is_ok() {
                        self.append_log(&format!(
                            "⚠ Il contenitore non può ancora partire: {}. Lo sistemo adesso (serve la password una volta).",
                            rootless.reasons.join("; ")
                        ));
                        steps.extend(container::rootless_fix_steps(pkgmgr::current(), &rootless));
                    }
                    // «Automatico»: si riparte dalla base con cui il progetto è già stato
                    // compilato (riprendere, rifare solo il pacchetto), altrimenti dalla predefinita.
                    container::set_auto_choice(
                        resume::build_base_key(&dir, sys)
                            .filter(|k| container::auto_bases().iter().any(|b| &b.key == k)),
                    );
                    container_args = Some((name.clone(), version.clone(), out.clone(), package_only));
                    match container::steps(&dir, sys, &name, &version, &out, resume, package_only) {
                        Ok((s, notes)) => {
                            for n in notes {
                                self.append_log(&n);
                            }
                            steps.extend(s);
                            // .deb/.rpm: dopo il lavoro si prova a installarlo su una distro pulita
                            // e, con «Installa subito» e la distro di questo PC, lo si installa qui.
                            if let Some(t) = &target {
                                let meta = package::Meta { name: name.clone(), version: version.clone(), ..Default::default() };
                                let file = out.join(package::output_name_tagged(fmt, &meta, &container::file_tag(t)));
                                let here = self.ui.install_after.is_active()
                                    && container::host_base_key().as_deref() == Some(t.as_str());
                                if let Ok(mut e) = EXPECTED_PACKAGE.lock() {
                                    *e = Some((file, here));
                                }
                            }
                        }
                        Err(e) => {
                            self.tell(&format!("✘ Contenitore non preparato: {e}"));
                            return;
                        }
                    }
                } else if matches!(job, Job::Build | Job::BuildInstall) {
                    compile = Some(self.ui.auto_deps.is_active());
                }
                if matches!(job, Job::Install | Job::BuildInstall) && !in_container {
                    if fmt == Format::Direct {
                        match direct_install_steps(sys, &dir) {
                            Ok(s) => steps.extend(s),
                            Err(e) => {
                                self.tell(&format!("✘ {e}"));
                                return;
                            }
                        }
                        after_install = Some((sys, dir.clone()));
                    } else {
                        let Some(out) = out_dir else {
                            self.tell("✘ Scegli la cartella dove salvare il pacchetto.");
                            return;
                        };
                        if fmt == Format::AppImage && package::linuxdeploy_path().is_none() {
                            if !self.confirm_linuxdeploy_download() {
                                return;
                            }
                            steps.extend(package::linuxdeploy_download_steps());
                        }
                        packaging = Some((
                            fmt,
                            package::Meta {
                                name: name.clone(),
                                version: version.clone(),
                                ..Default::default()
                            },
                            out,
                            install_after,
                        ));
                    }
                }
                // Se il PC si spegne, al riavvio si riprende da qui.
                resume::save(&resume::Pending {
                    source: source_text.clone(),
                    dir: dir.clone(),
                    sys,
                    name: name.clone(),
                    version: version.clone(),
                    format: self.ui.format.active().unwrap_or(0),
                    job: match job {
                        Job::Build => "build",
                        Job::Install => "install",
                        _ => "all",
                    }
                    .into(),
                    install_after: self.ui.install_after.is_active(),
                    in_container,
                    auto_deps: self.ui.auto_deps.is_active(),
                });
                match (job, packaging.is_some()) {
                    _ if in_container && fmt == Format::AppImage => "AppImage nel contenitore…",
                    _ if in_container => "Pacchetto nel contenitore…",
                    (Job::Build, _) => "Compilazione…",
                    (Job::Install, false) => "Installazione…",
                    (Job::Install, true) => "Creazione del pacchetto…",
                    (_, false) => "Compilazione e installazione…",
                    (_, true) => "Compilazione e creazione del pacchetto…",
                }
                .into()
            }
            Job::Deps => {
                let pkgs: Vec<String> = self
                    .st
                    .borrow()
                    .suggestion_rows
                    .iter()
                    .filter(|(c, _)| c.is_active())
                    .filter_map(|(_, combo)| combo.active_text().map(|t| t.to_string()))
                    .collect();
                if pkgs.is_empty() {
                    self.tell("Nessun pacchetto selezionato.");
                    return;
                }
                steps.push(Step::root(
                    "Installazione delle dipendenze",
                    pkgmgr::current().install_known_cmd(&pkgs, true),
                    None,
                ));
                "Installazione dipendenze…".into()
            }
            Job::Resolve => {
                let Some(setup) = index::setup_cmd(pkgmgr::current()) else {
                    return;
                };
                steps.push(Step::root("Elenco dei file dei pacchetti", setup, None));
                "Aggiornamento dell'indice delle dipendenze…".into()
            }
            Job::Prepare | Job::Remove | Job::SelfUpdate => return,
        };

        {
            let mut st = self.st.borrow_mut();
            st.cancel.store(false, Ordering::SeqCst);
            st.job_dep_lines.clear();
            st.job_from_container = false;
        }
        // Cronologia: il lavoro si salva da solo, con ambiente e impostazioni in testa.
        {
            let job_name = match job {
                Job::Build => "compila",
                Job::Install => "pacchetto",
                Job::BuildInstall => "compila-e-pacchetto",
                Job::Tools => "strumenti",
                Job::Deps => "dipendenze",
                Job::Resolve => "indice",
                Job::Prepare | Job::Remove | Job::SelfUpdate => "altro",
            };
            let mut extra = vec![
                ("Lavoro".to_string(), tr_line(&label)),
                ("Sistema di compilazione".to_string(), match &dir {
                    Some(d) if sys == BuildSystem::Unknown => format!("{} (la cartella contiene: {})", sys.label(), detect::top_contents(d)),
                    _ => sys.label().to_string(),
                }),
                ("Risultato".to_string(), fmt.label().to_string()),
            ];
            if container_job {
                let how = if container::is_auto() {
                    "scelta da «Automatico»"
                } else {
                    "scelta a mano nelle Impostazioni"
                };
                extra.push(("Contenitore".into(), format!("{} ({how})", container::current_dist().label)));
            }
            if let Some(d) = &dir {
                extra.push(("Progetto".into(), d.display().to_string()));
                if !source_text.is_empty() {
                    extra.push(("Sorgente".into(), source_text.clone()));
                }
            }
            let shown = if name.is_empty() { "crogiolo" } else { name.as_str() };
            let header = joblog::environment(&extra);
            let jl = joblog::JobLog::start(shown, job_name, header, dir.clone());
            if jl.is_none() {
                self.append_log(&joblog::problem().unwrap_or_else(|| {
                    format!("⚠ Non riesco a creare il log in {}.", joblog::dir().display())
                }));
            }
            let mut st = self.st.borrow_mut();
            st.job_log = jl;
            st.last_job_log = None;
        }
        let package = (packaging.is_some() || container_job).then(|| match self.st.borrow().last_format {
            Format::AppImage => "AppImage",
            Format::Deb => "Pacchetto .deb",
            Format::Rpm => "Pacchetto .rpm",
            Format::Direct => "Installazione",
        });
        {
            let mut st = self.st.borrow_mut();
            st.job_package = package;
            st.job_package_secs = progress::package_secs(package == Some("AppImage"), container_job);
        }
        self.set_running(Some(job), &label);
        let ctx = self.ctx();
        // Per riprovare la ricerca dopo aver aggiornato l'indice delle dipendenze
        let dir_for_pkg = dir.clone().unwrap_or_default();
        let previous_log: Vec<String> = if job == Job::Resolve {
            self.full_log_lines()
        } else {
            vec![]
        };
        let makes_package = packaging.is_some() || container_job;
        std::thread::spawn(move || {
            if compile.is_some() && resume::claim_build_dir(&dir_for_pkg, sys, false) {
                ctx.line("  La cartella era stata compilata nel contenitore: ricomincio da capo.");
            }
            if resume {
                ctx.line("▶ Riprendo la compilazione interrotta (le parti già fatte si saltano)");
            }
            let mut ok = match compile {
                Some(true) => auto_build(&dir_for_pkg, sys, &ctx, resume),
                Some(false) if resume => run_steps(&detect::resume_steps(sys, &dir_for_pkg), &ctx),
                Some(false) => run_steps(&detect::build_steps(sys, &dir_for_pkg), &ctx),
                None => true,
            };
            ok = ok && if container_job {
                match &container_args {
                    Some(args) => run_container_job(&steps, &dir_for_pkg, sys, args, &ctx, &|s| s),
                    None => run_container_steps(&steps, &ctx),
                }
            } else {
                run_steps(&steps, &ctx)
            };
            if ok && let Some((fmt, meta, out, install)) = packaging {
                ok = create_package(&dir_for_pkg, sys, fmt, &meta, &out, install, &ctx);
                if ok && install {
                    remember_origin(&dir_for_pkg, &meta.name, &meta.version, &source_text, &ctx);
                }
            }
            // Il pacchetto fatto nel contenitore e installato qui.
            if ok
                && let Some((name, version, ..)) = &container_args
                && EXPECTED_PACKAGE.lock().is_ok_and(|e| e.as_ref().is_some_and(|(_, install)| *install))
            {
                remember_origin(&dir_for_pkg, name, version, &source_text, &ctx);
            }
            if container_job {
                let log = cleanup::container_auto();
                if !log.is_empty() {
                    ctx.line("▶ Pulizia automatica del contenitore");
                    for l in log {
                        ctx.line(l);
                    }
                }
            }
            if ok && makes_package && cleanup::clean_after_success() {
                ctx.line("▶ Pulizia di sorgente e cartelle di compilazione (opzione attiva)");
                for l in cleanup::after_success(&dir_for_pkg) {
                    ctx.line(l);
                }
            }
            if ok {
                if let Some((sys, _dir)) = after_install {
                    ctx.line("");
                    if sys == BuildSystem::Python {
                        ctx.line("✔ Installato con pipx nella tua home. Per rimuoverlo: pipx uninstall <nome>");
                    } else {
                        ctx.line(
                            "✔ Installato in /usr/local (senza pacchetto: va rimosso a mano).",
                        );
                    }
                }
                if job == Job::Resolve {
                    prepare_index(pkgmgr::current(), &ctx);
                    let missing = deps::parse_log(&previous_log);
                    if !missing.is_empty() {
                        ctx.send(Msg::Suggestions(deps::resolve(&missing)));
                    }
                }
            }
            ctx.send(Msg::Finished { job, ok });
        });
    }

    fn handle(&self, m: Msg) {
        match m {
            Msg::Line(l) => self.handle_lines(vec![l]),
            Msg::SelfUpdate(e) => self.selfupdate_event(e),
            Msg::Partial(l) => {
                self.st.borrow_mut().tracker.partial(&l);
            }
            Msg::StepStart(t) => self.ui.status.set_text(&format!("{}…", tr_line(&t))),
            Msg::Prepared(dir) => {
                cleanup::remember_project(&dir);
                // Contare i sorgenti può richiedere un po' su alberi grandi: in un thread.
                {
                    let ctx = self.ctx();
                    let d = dir.clone();
                    std::thread::spawn(move || {
                        let (n, crates) = (progress::count_sources(&d), progress::count_crates(&d));
                        ctx.send(Msg::SourceCount(d, n, crates));
                    });
                }
                let sys = detect::detect(&dir);
                let (name, version) = detect::guess_name_version(&dir, sys);
                self.ui.dir_label.set_text(&dir.display().to_string());
                self.ui
                    .dir_label
                    .set_tooltip_text(Some(&dir.display().to_string()));
                self.ui.name.set_text(&name);
                self.ui.version.set_text(&version);
                let what = if sys == BuildSystem::Unknown {
                    tr_line("sistema di compilazione non riconosciuto")
                } else {
                    tr_line(sys.label())
                };
                let (mark, title) = if sys != BuildSystem::Unknown {
                    ("✔", "Progetto pronto")
                } else if readme::without_code(&dir).is_some() {
                    ("✘", "Niente da compilare, manca il codice")
                } else {
                    ("⚠", "Da controllare")
                };
                let source = queue_label(&self.st.borrow().prepared_source);
                self.ui.found_label.set_markup(&format!(
                    "{mark} {} · {} · {}",
                    glib::markup_escape_text(&tr_line(title)),
                    glib::markup_escape_text(&what),
                    glib::markup_escape_text(&source)
                ));
                self.ui.found_label.set_tooltip_text(Some(&dir.display().to_string()));
                // Cosa manca o cosa scegliere lo spiega il log: si apre da solo.
                self.ui.advanced.set_expanded(sys == BuildSystem::Unknown);
                self.open_details(sys == BuildSystem::Unknown);
                for (img, px) in &self.ui.app_icons {
                    ui::set_app_icon(img, None, *px);
                }
                {
                    let ctx = self.ctx();
                    let (d, n) = (dir.clone(), name.clone());
                    std::thread::spawn(move || {
                        if let Some(icon) = ui::find_icon(&d, &n) {
                            ctx.send(Msg::ProjectIcon(d, icon));
                        }
                    });
                }
                {
                    let mut st = self.st.borrow_mut();
                    st.dir = Some(dir);
                    st.detected = sys;
                }
                // Ogni nuovo sorgente riparte da «Automatico», che mostra cosa è stato rilevato.
                let auto = if sys == BuildSystem::Unknown {
                    "Automatico (non riconosciuto: scegli dall'elenco)".to_string()
                } else {
                    format!("Automatico: {}", sys.label())
                };
                gtk::prelude::ComboBoxTextExt::remove(&self.ui.sys_combo, 0);
                self.ui.sys_combo.insert_text(0, &tr_line(&auto));
                self.ui.sys_combo.set_active(Some(0));
                self.sync_choices();
                if sys == BuildSystem::Unknown {
                    let subs = self.st.borrow().dir.as_deref().map(detect::subprojects).unwrap_or_default();
                    let no_code = self.st.borrow().dir.as_deref().and_then(readme::without_code);
                    if let Some(links) = no_code {
                        self.append_log("✘ In questa cartella non c'è codice da compilare: ci sono solo documenti e immagini.");
                        if let Some(d) = self.st.borrow().dir.clone() {
                            self.append_log(&format!("  Nella cartella ho trovato: {}", detect::top_contents(&d)));
                        }
                        if links.is_empty() {
                            self.append_log("  Scarica i sorgenti dal sito del programma (di solito alla voce «Source code») e indica quell'archivio.");
                        } else {
                            self.append_log("  Il README indica questi indirizzi: copia quello dei sorgenti nella casella del link.");
                            for l in &links {
                                self.append_log(&format!("   • {l}"));
                            }
                        }
                    } else if subs.is_empty() {
                        self.append_log("⚠ Non ho riconosciuto il sistema di compilazione: scegli tu dall'elenco, oppure leggi il README del progetto.");
                        if let Some(d) = self.st.borrow().dir.clone() {
                            self.append_log(&format!("  Nella cartella ho trovato: {}", detect::top_contents(&d)));
                        }
                        self.append_log("  In cima a un progetto completo c'è di solito CMakeLists.txt, meson.build, configure, Makefile, Cargo.toml o pyproject.toml. Se manca, la cartella è incompleta: estrai di nuovo l'archivio, oppure indica direttamente l'archivio.");
                    } else {
                        self.append_log("⚠ In cima al progetto non c'è un sistema di compilazione, ma ci sono più programmi in queste sottocartelle:");
                        for (p, s) in &subs {
                            self.append_log(&format!("   • {} ({})", p.display(), s.label()));
                        }
                        self.append_log("  Scegli quella che ti serve con «Cartella» (il README del progetto di solito dice quale).");
                    }
                } else {
                    self.append_log(&format!("✔ Rilevato: {}", sys.label()));
                }
            }
            Msg::Suggestions(s) => self.show_suggestions(s),
            Msg::SourceCount(dir, n, crates) => {
                if self.st.borrow().dir.as_ref() == Some(&dir) {
                    self.st.borrow_mut().tracker.set_sources(n, crates);
                }
            }
            Msg::ProjectIcon(dir, file) => {
                if self.st.borrow().dir.as_ref() == Some(&dir) {
                    for (img, px) in &self.ui.app_icons {
                        ui::set_app_icon(img, Some(&file), *px);
                    }
                }
            }
            Msg::ToolsChecked { tools, missing } => {
                self.st.borrow_mut().tools_checked = Some((tools, missing));
                self.update_tools_button();
            }
            Msg::Packages(pkgs) => self.show_packages(pkgs),
            Msg::Sizes(v) => {
                {
                    let mut st = self.st.borrow_mut();
                    for (c, size) in &v {
                        st.sizes.retain(|(x, _)| x != c);
                        st.sizes.push((*c, *size));
                    }
                    let any = st.sizes.iter().any(|(_, n)| *n > 0);
                    self.ui.clean_all.set_sensitive(any);
                }
                for (c, size) in v {
                    if let Some((_, l, b)) = self.ui.clean_sizes.iter().find(|(x, _, _)| *x == c) {
                        l.set_text(&cleanup::human(size));
                        b.set_sensitive(size > 0);
                    }
                }
            }
            Msg::Updates(u) => {
                let asked = std::mem::take(&mut self.st.borrow_mut().updates_asked);
                if u.is_empty() && asked {
                    self.tell("✔ Nessun aggiornamento disponibile.");
                } else if u.is_empty() {
                    self.append_log("✔ Nessun aggiornamento disponibile.");
                }
                self.st.borrow_mut().updates = u;
                self.refresh_packages();
            }
            Msg::Finished { job, ok } => {
                // Il linker veloce non ha funzionato: lo si ripete in fondo, dove si legge.
                let note = self.st.borrow_mut().linker_note.take();
                if let Some(n) = note {
                    self.append_log("");
                    self.append_log(&n);
                }
                // Un lavoro può aver installato strumenti: il controllo va rifatto.
                self.st.borrow_mut().tools_checked = None;
                let text = if ok {
                    "Completato."
                } else {
                    "Non riuscito: guarda il log."
                };
                self.set_running(None, text);
                let jl = self.st.borrow_mut().job_log.take();
                if let Some(jl) = jl {
                    let cancelled = self.st.borrow().cancel.load(Ordering::SeqCst);
                    let saved = jl.finish(ok, cancelled);
                    // Il lavoro dopo deve sapere com'è andato questo.
                    actions::record(&format!("Lavoro finito: {}", if cancelled { "annullato" } else if ok { "riuscito" } else { "non riuscito" }));
                    give_back_memory();
                    self.st.borrow_mut().last_job_log = saved;
                    self.refresh_history();
                }
                if matches!(job, Job::Build | Job::Install | Job::BuildInstall) {
                    resume::clear();
                    self.show_done(job, ok);
                }
                if ok && let Some(v) = self.st.borrow_mut().tracker.finish() {
                    progress::remember_appimage_secs(v);
                }
                // I lavori brevi non hanno una schermata di fine: basta un avviso.
                if !matches!(job, Job::Build | Job::Install | Job::BuildInstall) {
                    let cancelled = self.st.borrow().cancel.load(Ordering::SeqCst);
                    if cancelled {
                        self.tell("■ Lavoro annullato.");
                    } else if !ok {
                        self.tell("✘ Non riuscito: guarda il log.");
                        self.open_details(true);
                        if job == Job::Prepare {
                            self.start_note("✘ Non riesco a preparare questo sorgente: il motivo è nei dettagli qui sotto.", true);
                        }
                    } else if job != Job::Prepare {
                        self.tell("✔ Completato.");
                    }
                }
                if job == Job::Prepare {
                    let pending = self.st.borrow_mut().pending_update.take();
                    if let Some(av) = pending.filter(|_| ok) {
                        self.continue_update(av);
                    }
                    let queued = self.st.borrow_mut().pending_queue.take();
                    if let Some(q) = queued {
                        self.continue_queue(q, ok);
                    }
                    let again = self.st.borrow_mut().pending_job.take();
                    if let Some(j) = again.filter(|_| ok) {
                        self.start(j);
                    }
                }
                let long_job = matches!(job, Job::Build | Job::Install | Job::BuildInstall);
                // Un progetto aggiunto durante un lavoro avviato a mano parte adesso.
                let queued = { let st = self.st.borrow(); st.queue_running || !st.queue.is_empty() };
                if long_job && queued {
                    let cancelled = self.st.borrow().cancel.load(Ordering::SeqCst);
                    self.queue_done(ok, cancelled);
                } else if long_job {
                    let name = self.ui.name.text().to_string();
                    self.notify(
                        &if ok {
                            format!("{name}: completato")
                        } else {
                            format!("{name}: non riuscito")
                        },
                        if ok {
                            "Il lavoro è finito."
                        } else {
                            "Guarda il log per capire cosa è andato storto."
                        },
                    );
                }
                // Nel contenitore le dipendenze le gestisce il contenitore stesso: non si
                // propongono pacchetti da installare sul sistema.
                let from_container = self.st.borrow().job_from_container;
                if !ok
                    && !from_container
                    && matches!(job, Job::Build | Job::BuildInstall | Job::Install)
                {
                    let lines = std::mem::take(&mut self.st.borrow_mut().job_dep_lines);
                    // Librerie troppo vecchie: la spiegazione c'è già, nessun pacchetto aiuta.
                    let too_old = versions::fatal_from_log(&lines).len()
                        + lines.iter().filter(|l| versions::is_explanation(l)).count();
                    let missing = if too_old == 0 {
                        deps::parse_log(&lines)
                    } else {
                        Vec::new()
                    };
                    if !missing.is_empty() {
                        self.append_log(&format!(
                            "Cerco i pacchetti per {} dipendenze mancanti…",
                            missing.len()
                        ));
                        let ctx = self.ctx();
                        std::thread::spawn(move || {
                            ctx.send(Msg::Suggestions(deps::resolve(&missing)))
                        });
                    } else if job != Job::Install && too_old == 0 {
                        self.append_log("Non ho trovato dipendenze mancanti riconoscibili: leggi le ultime righe del log o il README del progetto.");
                    }
                }
                if ok && matches!(job, Job::Install | Job::BuildInstall | Job::Remove) {
                    self.refresh_packages();
                }
                if ok && job == Job::Deps {
                    self.clear_suggestions();
                    self.leave_done();
                    self.tell("Ora puoi riprovare.");
                }
            }
        }
    }

    fn is_running_log(&self, p: &std::path::Path) -> bool {
        self.st.borrow().job_log.as_ref().is_some_and(|j| j.path() == p)
    }

    /// Ricarica la scheda «Cronologia» (file piccoli: si legge solo l'elenco).
    fn refresh_history(&self) {
        let list = &self.ui.history_list;
        for c in list.children() {
            list.remove(&c);
        }
        let entries = joblog::list();
        let total: u64 = entries.iter().map(|e| e.size).sum();
        self.ui.history_note.set_text(&if entries.is_empty() {
            tr("Ancora nessun lavoro salvato. Ogni compilazione o pacchetto si salva qui da solo, con la diagnosi in cima.").to_string()
        } else {
            let n = entries.len();
            let count = match (i18n::english(), n) {
                (true, 1) => "1 saved job".to_string(),
                (true, _) => format!("{n} saved jobs"),
                (false, 1) => "1 lavoro salvato".to_string(),
                (false, _) => format!("{n} lavori salvati"),
            };
            format!(
                "{count} ({}). {}",
                cleanup::human(total),
                tr("Ogni log ha in cima la «Diagnosi»: cosa è successo e cosa fare.")
            )
        });
        for e in entries {
            let row = ui::hbox(12);
            ui::class(&row, &["ci-row"]);
            let (icon, color) = match e.outcome.as_str() {
                "ok" => ("object-select-symbolic", "ci-accent"),
                "errore" => ("window-close-symbolic", "ci-danger"),
                "annullato" => ("media-playback-stop-symbolic", "ci-faint"),
                _ => ("content-loading-symbolic", "ci-faint"),
            };
            let icon = ui::icon(icon, 16);
            ui::class(&icon, &[color]);
            let what = match e.job.as_str() {
                "compila" => tr("compilazione"),
                "pacchetto" => tr("pacchetto"),
                "compila-e-pacchetto" => tr("compilazione e pacchetto"),
                "strumenti" => tr("strumenti"),
                "dipendenze" => tr("dipendenze"),
                "indice" => tr("indice dei file"),
                _ => tr("altro"),
            };
            let words = ui::vbox(1);
            words.set_valign(gtk::Align::Center);
            words.pack_start(&ui::line(&e.project, &["ci-bold"]), false, false, 0);
            words.pack_start(&ui::line(&format!("{} · {what}", e.when), &["ci-sub"]), false, false, 0);
            row.pack_start(&icon, false, false, 0);
            row.pack_start(&words, true, true, 0);
            let open = ui::button("Apri", None);
            let export = gtk::Button::with_label(tr("Esporta"));
            let send = gtk::Button::with_label(tr("Invia log…"));
            send.set_tooltip_text(Some(tr(report::HELP)));
            {
                let (p, project) = (e.path.clone(), e.project.clone());
                let a = self.clone();
                send.connect_clicked(move |_| a.send_file(&project, &p));
            }
            let del = gtk::Button::with_label(tr("Elimina"));
            ui::class(&del, &["ci-danger"]);
            del.set_sensitive(!self.is_running_log(&e.path));
            {
                let p = e.path.clone();
                let a = self.clone();
                open.connect_clicked(move |_| {
                    if let Err(err) = browser::open_uri(&gtk::gio::File::for_path(&p).uri()) {
                        a.tell(&format!("✘ Non riesco ad aprire il log: {err}"));
                    }
                });
            }
            {
                let p = e.path.clone();
                let a = self.clone();
                export.connect_clicked(move |_| a.export_file(&p));
            }
            {
                let p = e.path.clone();
                let a = self.clone();
                del.connect_clicked(move |_| {
                    let _ = std::fs::remove_file(&p);
                    a.refresh_history();
                });
            }
            row.pack_start(&open, false, false, 0);
            row.pack_start(&ui::menu("view-more-symbolic", "Altro", &[export, send, del]), false, false, 0);
            list.pack_start(&row, false, false, 0);
        }
        list.show_all();
        list.set_visible(!list.children().is_empty());
    }

    /// Salva una copia di un log della cronologia dove sceglie l'utente.
    fn export_file(&self, src: &std::path::Path) {
        let dlg = gtk::FileChooserDialog::with_buttons(
            Some(tr("Esporta il log")),
            Some(&self.ui.window),
            gtk::FileChooserAction::Save,
            &[
                (tr("Annulla"), gtk::ResponseType::Cancel),
                (tr("Salva"), gtk::ResponseType::Accept),
            ],
        );
        dlg.set_do_overwrite_confirmation(true);
        if let Some(n) = src.file_name() {
            dlg.set_current_name(&n.to_string_lossy());
        }
        let d = folders::Folder::ExportedLogs.path();
        let _ = std::fs::create_dir_all(&d);
        dlg.set_current_folder(d);
        let path = (dlg.run() == gtk::ResponseType::Accept)
            .then(|| dlg.filename())
            .flatten();
        dlg.close();
        let Some(path) = path else { return };
        // Un log della 0.3.1 può avere un testo incollato per sbaglio.
        let copy = std::fs::read(src).and_then(|b| std::fs::write(&path, actions::clean_old_log(&String::from_utf8_lossy(&b)).as_bytes()));
        match copy {
            Ok(_) => self.tell(&format!("✔ Log salvato in {}", path.display())),
            Err(e) => self.tell(&format!("✘ Log non salvato: {e}")),
        }
    }

    /// Ricarica la pagina «Installati».
    fn refresh_packages(&self) {
        // dpkg-query/rpm sull'elenco completo dei pacchetti: in un thread.
        let ctx = self.ctx();
        std::thread::spawn(move || ctx.send(Msg::Packages(installed::list())));
    }

    fn show_packages(&self, pkgs: Vec<installed::InstalledPkg>) {
        for c in self.ui.pkg_list.children() {
            self.ui.pkg_list.remove(&c);
        }
        let n = pkgs.len();
        self.ui.pkg_title.set_text(&match n {
            0 => tr("Nessun programma installato").to_string(),
            1 => tr("1 programma installato").to_string(),
            _ => tr_line(&format!("{n} programmi installati")),
        });
        let mut new_versions = 0;
        let mut icons_reread = false;
        for p in pkgs {
            let row = ui::hbox(10);
            ui::class(&row, &["ci-row"]);
            let words = ui::vbox(1);
            words.set_valign(gtk::Align::Center);
            words.pack_start(&ui::line(&p.name, &["ci-bold"]), false, false, 0);
            let size = installed::human_size(p.size_kib);
            let info = if size.is_empty() { p.version.clone() } else { format!("{} · {size}", p.version) };
            words.pack_start(&ui::line(&info, &["ci-sub"]), false, false, 0);
            let launch = installed_launcher(&p.name);
            let icon = gtk::Image::new();
            // L'icona del .desktop; i programmi da terminale hanno quella del terminale.
            let gicon = match &launch {
                Some(Launcher::Desktop(d)) => gtk::gio::DesktopAppInfo::from_filename(d).and_then(|i| i.icon()),
                Some(Launcher::Terminal(_)) => Some(gtk::gio::ThemedIcon::new("utilities-terminal").upcast()),
                None => None,
            }
            // Un'icona che il tema non ha apparirebbe come immagine rotta.
            .filter(|i| {
                // Un programma appena installato: GTK non si accorge da solo dell'icona nuova.
                ui::theme_has(i) || !std::mem::replace(&mut icons_reread, true) && {
                    ui::reread_icons();
                    ui::theme_has(i)
                }
            })
            // Il tema può non averla comunque (indice delle icone vecchio, misura insolita).
            .or_else(|| match &launch {
                Some(Launcher::Desktop(d)) => installed_icon(&p.name, d),
                _ => None,
            })
            .unwrap_or_else(|| gtk::gio::ThemedIcon::new("application-x-executable").upcast());
            icon.set_from_gicon(&gicon, gtk::IconSize::Dnd);
            icon.set_pixel_size(36);
            row.pack_start(&icon, false, false, 0);
            row.pack_start(&words, true, true, 0);
            let available = self
                .st
                .borrow()
                .updates
                .iter()
                .find(|u| u.name == p.name && u.needed(&p.version))
                .cloned();
            if let Some(av) = available {
                new_versions += 1;
                let b = gtk::Button::with_label(&tr_line(&format!("Aggiorna a {}", av.version)));
                b.set_valign(gtk::Align::Center);
                ui::primary(&b);
                let a = self.clone();
                b.connect_clicked(move |_| a.start_update(av.clone()));
                row.pack_start(&b, false, false, 0);
            }
            let run_btn = ui::button("Avvia", None);
            ui::class(&run_btn, &["ci-soft"]);
            run_btn.set_sensitive(launch.is_some());
            if launch.is_none() {
                run_btn.set_tooltip_text(Some(tr("Non trovo un programma da avviare")));
            }
            {
                let a = self.clone();
                run_btn.connect_clicked(move |_| {
                    if let Some(l) = &launch {
                        a.launch_installed(l);
                    }
                });
            }
            let origin_btn = gtk::Button::with_label(tr("Origine degli aggiornamenti…"));
            origin_btn.set_tooltip_text(Some(&tr_line(&match updates::origin(&p.name) {
                Some(o) => format!("Aggiornamenti da: {}", o.source),
                None => "Indica da dove arriva (GitHub, GitLab, git o link all'archivio) per \
                         poterla aggiornare"
                    .to_string(),
            })));
            let files_btn = gtk::Button::with_label(tr("Mostra i file installati"));
            let remove_btn = gtk::Button::with_label(tr("Rimuovi…"));
            ui::class(&remove_btn, &["ci-danger"]);
            {
                let a = self.clone();
                let (n, v) = (p.name.clone(), p.version.clone());
                origin_btn.connect_clicked(move |_| a.edit_origin(&n, &v));
                let a = self.clone();
                let n = p.name.clone();
                files_btn.connect_clicked(move |_| a.show_files(&n));
                let a = self.clone();
                let n = p.name.clone();
                remove_btn.connect_clicked(move |_| a.remove_package(&n));
            }
            row.pack_start(&run_btn, false, false, 0);
            row.pack_start(&ui::menu("view-more-symbolic", "Altro", &[origin_btn, files_btn, remove_btn]), false, false, 0);
            self.ui.pkg_list.pack_start(&row, false, false, 0);
        }
        self.ui.pkg_note.set_text(&match (n, new_versions) {
            (0, _) => tr("Qui compaiono i pacchetti creati e installati con l'app.").to_string(),
            (_, 0) => tr("Creati con l'app o con checkinstall. Per rimuoverli serve la password.").to_string(),
            (_, 1) => tr("1 aggiornamento disponibile").to_string(),
            _ => tr_line(&format!("{new_versions} aggiornamenti disponibili")),
        });
        self.ui.pkg_badge.set_text(&if new_versions > 0 { new_versions.to_string() } else { String::new() });
        self.ui.pkg_list.show_all();
        self.ui.pkg_list.set_visible(n > 0);
    }

    /// Al riavvio dopo uno spegnimento: proponi di riprendere la compilazione interrotta.
    fn offer_resume(&self, p: resume::Pending) {
        let what = if p.name.is_empty() {
            p.dir.display().to_string()
        } else {
            p.name.clone()
        };
        let dlg = gtk::MessageDialog::new(
            Some(&self.ui.window),
            gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
            gtk::MessageType::Question,
            gtk::ButtonsType::None,
            &tr_line(&format!("La compilazione di «{what}» si è interrotta.")),
        );
        dlg.set_secondary_text(Some(tr(
            "Forse il PC si è spento o l'app è stata chiusa. Vuoi riprenderla da dove era \
             arrivata? Le parti già compilate non si rifanno.",
        )));
        dlg.add_button(tr("No, lascia perdere"), gtk::ResponseType::Reject);
        dlg.add_button(tr("Riprendi"), gtk::ResponseType::Accept);
        dlg.set_default_response(gtk::ResponseType::Accept);
        let yes = dlg.run() == gtk::ResponseType::Accept;
        dlg.close();
        if !yes {
            resume::clear();
            return;
        }
        self.ui.source.set_text(&p.source);
        self.st.borrow_mut().prepared_source = p.source.clone();
        self.handle(Msg::Prepared(p.dir.clone()));
        if let Some(i) = BuildSystem::ALL.iter().position(|s| *s == p.sys) {
            self.ui.sys_combo.set_active(Some(i as u32 + 1));
        }
        self.ui.name.set_text(&p.name);
        self.ui.version.set_text(&p.version);
        self.ui.format.set_active(Some(p.format));
        self.ui.install_after.set_active(p.install_after);
        self.ui.in_container.set_active_id(Some(if p.in_container { "contenitore" } else { "pc" }));
        self.ui.auto_deps.set_active(p.auto_deps);
        self.sync_choices();
        self.set_running(None, "Pronto.");
        self.st.borrow_mut().resume_next = true;
        self.start(match p.job.as_str() {
            "build" => Job::Build,
            "install" => Job::Install,
            _ => Job::BuildInstall,
        });
    }

    /// Core o uso massimo della CPU cambiati durante un lavoro: valgono subito (in un thread,
    /// perché chiede a podman i processi del contenitore). Più cambi di fila: uno solo.
    fn apply_cpu_limits(&self) {
        if self.st.borrow().running.is_none() {
            return;
        }
        static BUSY: AtomicBool = AtomicBool::new(false);
        static AGAIN: AtomicBool = AtomicBool::new(false);
        if BUSY.swap(true, Ordering::SeqCst) {
            AGAIN.store(true, Ordering::SeqCst);
            return;
        }
        let ctx = self.ctx();
        std::thread::spawn(move || {
            loop {
                AGAIN.store(false, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(400));
                if AGAIN.load(Ordering::SeqCst) {
                    continue;
                }
                let n = runner::limit_cpus_now();
                let all = detect::all_cores();
                let c = detect::cores_limit(all);
                if n > 0 {
                    ctx.line(format!("  {}{c} core su {all}, ognuno al massimo al {}%, da subito.", joblog::CPU_CHANGED, cleanup::cpu_max()));
                }
                if !AGAIN.load(Ordering::SeqCst) {
                    break;
                }
            }
            BUSY.store(false, Ordering::SeqCst);
        });
    }

    /// Ricalcola lo spazio occupato (in un thread: le cartelle possono essere grandi).
    fn refresh_sizes(&self) {
        for (_, l, _) in &self.ui.clean_sizes {
            l.set_text(tr("…"));
        }
        let ctx = self.ctx();
        std::thread::spawn(move || {
            let v = cleanup::Category::ALL
                .into_iter()
                .map(|c| (c, cleanup::size(c)))
                .collect();
            ctx.send(Msg::Sizes(v));
        });
    }

    fn clean_category(&self, c: cleanup::Category) {
        let q = tr_line(&format!("Svuotare «{}»?", c.label()));
        self.clean_categories(vec![c], &q, tr("I file verranno cancellati. Non serve la password."));
    }

    /// «Svuota tutto»: tutte le voci della scheda in un colpo solo.
    fn clean_all(&self) {
        let cats: Vec<_> = {
            let st = self.st.borrow();
            cleanup::Category::ALL
                .into_iter()
                .filter(|c| st.sizes.iter().any(|(x, n)| x == c && *n > 0))
                .collect()
        };
        if cats.is_empty() {
            return;
        }
        let total: u64 = {
            let st = self.st.borrow();
            st.sizes.iter().filter(|(c, _)| cats.contains(c)).map(|(_, n)| n).sum()
        };
        let mut detail = tr_line(&format!(
            "Si liberano circa {}. Verranno cancellati:",
            cleanup::human(total)
        ));
        for c in &cats {
            detail.push_str("\n• ");
            detail.push_str(tr(c.label()));
        }
        detail.push_str("\n\n");
        detail.push_str(tr(
            "Il contenitore, l'indice e linuxdeploy si riscaricano alla prossima compilazione che li usa. \
             I pacchetti creati, i programmi installati, le tue cartelle dei sorgenti e le impostazioni \
             non vengono toccati.",
        ));
        self.clean_categories(cats, tr("Svuotare tutto?"), &detail);
    }

    fn clean_categories(&self, cats: Vec<cleanup::Category>, question: &str, detail: &str) {
        if self.st.borrow().running.is_some() {
            self.append_log("Aspetta la fine del lavoro in corso prima di pulire.");
            return;
        }
        let dlg = gtk::MessageDialog::new(
            Some(&self.ui.window),
            gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
            gtk::MessageType::Question,
            gtk::ButtonsType::None,
            question,
        );
        dlg.set_secondary_text(Some(detail));
        dlg.add_button(tr("Annulla"), gtk::ResponseType::Cancel);
        dlg.add_button(tr("Svuota"), gtk::ResponseType::Accept);
        let yes = dlg.run() == gtk::ResponseType::Accept;
        dlg.close();
        if !yes {
            return;
        }
        if cats
            .iter()
            .any(|c| matches!(c, cleanup::Category::Sources | cleanup::Category::BuildDirs))
        {
            // Il progetto aperto potrebbe sparire: si riparte da «Prepara».
            self.st.borrow_mut().dir = None;
            self.ui.project_box.set_sensitive(false);
            self.ui.dir_label.set_text(tr("—"));
            self.show_view();
        }
        for c in &cats {
            self.append_log(&format!("▶ Pulizia: {}", c.label()));
        }
        let ctx = self.ctx();
        std::thread::spawn(move || {
            let mut sizes = vec![];
            for c in cats {
                for l in cleanup::clean(c) {
                    ctx.line(l);
                }
                sizes.push((c, cleanup::size(c)));
            }
            ctx.send(Msg::Sizes(sizes));
        });
    }

    /// Cerca nuove versioni (in un thread: la finestra resta libera).
    fn check_updates(&self, asked: bool) {
        let installed: Vec<(String, String)> = installed::list()
            .into_iter()
            .map(|p| (p.name, p.version))
            .collect();
        let with_origin = installed
            .iter()
            .filter(|(n, _)| updates::origin(n).is_some())
            .count();
        if with_origin == 0 {
            if asked {
                self.tell(
                    "Nessuna app con un'origine: in «Installati» apri il menù di un programma, scegli «Origine» e \
                     incolla la pagina GitHub/GitLab, il repository git o il link all'archivio.",
                );
            }
            return;
        }
        self.st.borrow_mut().updates_asked = asked;
        let checking = format!("▶ Controllo aggiornamenti di {with_origin} app…");
        if asked {
            self.tell(&checking);
        } else {
            self.append_log(&checking);
        }
        let ctx = self.ctx();
        std::thread::spawn(move || {
            let (found, log) = updates::check_all(&installed);
            for l in log {
                ctx.line(l);
            }
            ctx.send(Msg::Updates(found));
        });
    }

    fn edit_origin(&self, name: &str, version: &str) {
        let dlg = gtk::Dialog::with_buttons(
            Some(&tr_line(&format!("Origine di «{name}»"))),
            Some(&self.ui.window),
            gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
            &[
                (tr("Annulla"), gtk::ResponseType::Cancel),
                (tr("Salva"), gtk::ResponseType::Accept),
            ],
        );
        let area = dlg.content_area();
        area.set_spacing(6);
        area.set_border_width(10);
        let lbl = gtk::Label::new(Some(tr("Incolla il link del progetto, per esempio:\n\
             • pagina GitHub: https://github.com/htop-dev/htop\n\
             • pagina GitLab: https://gitlab.com/proprietario/progetto\n\
             • repository git: https://esempio.org/progetto.git\n\
             • archivio: https://esempio.org/download/progetto-1.2.tar.xz\n\
             Lascia vuoto per non controllare gli aggiornamenti di questa app.")));
        lbl.set_xalign(0.0);
        let entry = gtk::Entry::builder()
            .width_chars(50)
            .activates_default(true)
            .build();
        let current = updates::origin(name);
        if let Some(o) = &current {
            entry.set_text(&o.source);
        }
        entry.set_placeholder_text(Some("https://github.com/autore/progetto"));
        area.add(&lbl);
        area.add(&entry);
        dlg.set_default_response(gtk::ResponseType::Accept);
        dlg.show_all();
        if dlg.run() == gtk::ResponseType::Accept {
            let src = entry.text().to_string();
            let v = current
                .map(|o| o.version)
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| version.to_string());
            if src.trim().is_empty() || updates::is_remote(&src) {
                updates::remember(name, &src, &v);
                self.refresh_packages();
            } else {
                self.tell("✘ L'origine deve essere un link (https://…, git@… o git://…).");
            }
        }
        dlg.close();
    }

    /// Notifica sul desktop, solo se attivata e se la finestra non è in primo piano.
    fn notify(&self, title: &str, body: &str) {
        if !cleanup::notify_end() || self.ui.window.is_active() {
            return;
        }
        if let Some(app) = self.ui.window.application() {
            let n = gtk::gio::Notification::new(&tr_line(title));
            n.set_body(Some(&tr_line(body)));
            n.set_icon(&gtk::gio::ThemedIcon::new("crogiolo"));
            app.send_notification(Some("fine-lavoro"), &n);
        }
    }

    /// «Aggiungi alla coda»: memorizza il sorgente con le scelte attuali.
    fn queue_from_entry(&self) {
        let src = self.ui.queue_entry.text().to_string();
        if self.add_to_queue(&src) {
            self.ui.queue_entry.set_text("");
        }
    }

    /// Mette un sorgente in coda con le scelte attuali. Falso se non c'è niente da aggiungere.
    fn add_to_queue(&self, source: &str) -> bool {
        let source = source::clean_input(source);
        if source.is_empty() {
            self.tell("⚠ Scrivi o scegli prima un sorgente da mettere in coda.");
            return false;
        }
        if !source::usable(&source) {
            self.tell(source::NOT_A_SOURCE);
            return false;
        }
        let Some(source) = self.resolve_source(&source) else { return false };
        let q = Queued {
            label: queue_label(&source),
            source,
            format: self.ui.format.active().unwrap_or(0),
            install_after: self.ui.install_after.is_active(),
            in_container: self.container_on(),
            auto_deps: self.ui.auto_deps.is_active(),
            out_dir: self.ui.out_dir.filename(),
        };
        self.tell(&format!("✔ In coda: {}", q.label));
        self.st.borrow_mut().queue.push_back(q);
        self.refresh_queue();
        // Durante un lavoro si aspetta: la coda parte quando finisce.
        self.start_queue();
        true
    }

    fn queue_idle(&self) -> bool {
        let st = self.st.borrow();
        st.running.is_none() && !st.queue_running
    }

    fn start_queue(&self) {
        if self.queue_idle() {
            self.st.borrow_mut().queue_running = true;
            self.next_in_queue();
        }
    }

    /// Ridisegna l'elenco della coda (nascosto se vuoto).
    fn refresh_queue(&self) {
        self.selfupdate_show();
        for c in self.ui.queue_list.children() {
            self.ui.queue_list.remove(&c);
        }
        let items: Vec<Queued> = self.st.borrow().queue.iter().cloned().collect();
        for (i, q) in items.iter().enumerate() {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            let fmt = Format::ALL
                .get(q.format as usize)
                .map(|f| tr(f.label()))
                .unwrap_or("");
            let l = gtk::Label::builder()
                .label(format!("{}. {} → {fmt}", i + 1, q.label))
                .xalign(0.0)
                .hexpand(true)
                .build();
            l.set_ellipsize(gtk::pango::EllipsizeMode::End);
            l.set_tooltip_text(Some(&q.source));
            let rm = gtk::Button::with_label(tr("Togli"));
            rm.set_relief(gtk::ReliefStyle::None);
            {
                let a = self.clone();
                rm.connect_clicked(move |_| {
                    if i < a.st.borrow().queue.len() {
                        a.st.borrow_mut().queue.remove(i);
                    }
                    a.refresh_queue();
                });
            }
            row.pack_start(&l, true, true, 0);
            row.pack_start(&rm, false, false, 0);
            self.ui.queue_list.pack_start(&row, false, false, 0);
        }
        let n = items.len();
        self.ui.queue_title.set_text(&tr_line(&format!("Coda ({n})")));
        if let Some(head) = self.ui.queue_title.parent() {
            head.show();
        }
        self.ui.queue_title.show();
        self.ui.queue_start.set_visible(self.queue_idle());
        self.ui.queue_list.show_all();
        self.ui.queue_frame.set_visible(n > 0);
    }

    /// Prende il prossimo progetto della coda e lo prepara; alla fine riepiloga.
    fn next_in_queue(&self) {
        let next = self.st.borrow_mut().queue.pop_front();
        self.refresh_queue();
        let Some(q) = next else {
            let (ok, ko) = {
                let mut st = self.st.borrow_mut();
                st.queue_running = false;
                std::mem::take(&mut st.queue_stats)
            };
            if ok + ko > 0 {
                let msg = format!("Coda finita: {ok} riusciti, {ko} non riusciti");
                self.tell(&format!("■ {msg}"));
                self.notify("Coda finita", &msg);
            }
            return;
        };
        self.append_log(&format!("▶ Dalla coda: {}", q.label));
        self.ui.notebook.set_current_page(Some(0));
        let src = q.source.clone();
        self.st.borrow_mut().pending_queue = Some(q);
        self.prepare_from(src);
    }

    /// Dopo «Prepara» di un progetto in coda: rimette le sue scelte e compila.
    fn continue_queue(&self, q: Queued, prepared: bool) {
        if prepared {
            self.ui.format.set_active(Some(q.format));
            self.ui.install_after.set_active(q.install_after);
            self.ui.in_container.set_active_id(Some(if q.in_container { "contenitore" } else { "pc" }));
            self.ui.auto_deps.set_active(q.auto_deps);
            if let Some(d) = &q.out_dir {
                self.ui.out_dir.set_filename(d);
            }
            self.sync_choices();
            self.start(Job::BuildInstall);
        }
        // Non è partito nulla (sorgente non valido, sistema non riconosciuto…): si passa oltre.
        if self.st.borrow().running.is_none() {
            let cancelled = self.st.borrow().cancel.load(Ordering::SeqCst);
            self.queue_done(false, cancelled);
        }
    }

    fn queue_done(&self, ok: bool, cancelled: bool) {
        {
            let mut st = self.st.borrow_mut();
            if ok {
                st.queue_stats.0 += 1;
            } else {
                st.queue_stats.1 += 1;
            }
        }
        if cancelled {
            let left = self.st.borrow().queue.len();
            self.st.borrow_mut().queue_running = false;
            self.st.borrow_mut().queue_stats = (0, 0);
            if left > 0 {
                self.tell(&format!("■ Coda fermata, progetti rimasti: {left}. Per ripartire premi «Avvia la coda»."));
            }
            self.refresh_queue();
            return;
        }
        if !ok {
            self.tell("✘ Questo progetto non è riuscito: passo al successivo della coda.");
        } else if !self.st.borrow().queue.is_empty() {
            self.tell(&format!("✔ {}: completato", self.ui.name.text()));
        }
        // La coda è in corso anche se il primo lavoro era stato avviato a mano.
        self.st.borrow_mut().queue_running = true;
        let a = self.clone();
        glib::idle_add_local_once(move || a.next_in_queue());
    }

    /// Aggiorna un'app: scarica la nuova versione e poi compila e installa da solo.
    fn start_update(&self, av: updates::Available) {
        if self.st.borrow().running.is_some() {
            return;
        }
        self.append_log(&format!(
            "▶ Aggiornamento di «{}» alla versione {}",
            av.name, av.version
        ));
        self.ui.source.set_text(&av.input);
        self.ui.notebook.set_current_page(Some(0));
        self.st.borrow_mut().pending_update = Some(av);
        self.prepare();
    }

    fn continue_update(&self, av: updates::Available) {
        let pm = pkgmgr::current();
        let Some(native) = pm.native_format() else {
            self.tell("✘ Su questa distro l'app non installa pacchetti propri.");
            return;
        };
        if self.st.borrow().sys == BuildSystem::Unknown {
            return; // il log spiega già cosa fare
        }
        self.ui.name.set_text(&av.name);
        self.ui.version.set_text(&av.version);
        if let Some(i) = Format::ALL.iter().position(|f| *f == native) {
            self.ui.format.set_active(Some(i as u32));
        }
        self.ui.install_after.set_active(true);
        self.sync_choices();
        self.start(Job::BuildInstall);
    }

    /// Avviso di fine lavoro: riuscito o no, dov'è il pacchetto e i passi successivi.
    fn show_done(&self, job: Job, ok: bool) {
        let cancelled = self.st.borrow().cancel.load(Ordering::SeqCst);
        let (pkg, fmt, sys, log, phase) = {
            let st = self.st.borrow();
            (st.last_package.clone(), st.last_format, st.sys, st.last_job_log.clone(), st.tracker.phase_text())
        };
        let name = self.ui.name.text().to_string();
        if cancelled {
            self.tell(&format!("{name}: lavoro annullato."));
            self.leave_done();
            return;
        }
        let title = format!("{name} {}", self.ui.version.text());
        let title = title.trim();
        let has_pkg = ok && pkg.is_some();
        if ok {
            let (text, sub) = match &pkg {
                Some(p) => {
                    let size = std::fs::metadata(p).map(|m| installed::human_size(Some(m.len().div_ceil(1024)))).unwrap_or_default();
                    let file = p.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
                    let dir = p.parent().map(|d| privacy::anonymize(&d.display().to_string())).unwrap_or_default();
                    (format!("{title} è pronto"), format!("{file} · {size} · {dir}"))
                }
                None if job == Job::Build => (
                    format!("{title} è compilato"),
                    tr("Ora puoi creare il pacchetto: torna alle opzioni e scegli «Crea pacchetto» dal menù.").to_string(),
                ),
                None => (format!("{title} è installato"), String::new()),
            };
            self.ui.done_label.set_text(&tr_line(&text));
            self.ui.done_sub.set_text(&sub);
        } else {
            self.ui.ko_title.set_text(&tr_line(&format!("{title}: non riuscito")));
            self.ui.ko_sub.set_text(&phase.map(|p| tr_line(&format!("Si è fermato qui: {p}"))).unwrap_or_default());
            for c in self.ui.ko_diag.children() {
                self.ui.ko_diag.remove(&c);
            }
            let (why, what) = log.as_deref().map(|p| joblog::summary(p, 4)).unwrap_or_default();
            // Senza diagnosi resta il log: si apre.
            self.open_details(why.is_empty());
            for (title, items) in [("Diagnosi", &why), ("Cosa fare", &what)] {
                if items.is_empty() {
                    continue;
                }
                self.ui.ko_diag.pack_start(&ui::text(tr(title), &["ci-bold", "ci-accent"]), false, false, 0);
                for i in items {
                    let mut t: String = tr_line(i);
                    if t.chars().count() > 320 {
                        t = t.chars().take(320).chain(['…']).collect();
                    }
                    let l = ui::text(&t, &[]);
                    l.set_line_wrap_mode(gtk::pango::WrapMode::WordChar);
                    l.set_selectable(true);
                    l.set_can_focus(false);
                    self.ui.ko_diag.pack_start(&l, false, false, 0);
                }
            }
        }
        for (card, on) in [(&self.ui.ok_card, ok), (&self.ui.ko_card, !ok)] {
            if on {
                card.set_no_show_all(false);
                card.show_all();
                card.set_no_show_all(true);
            } else {
                card.hide();
            }
        }
        self.ui.done_sub.set_visible(!self.ui.done_sub.text().is_empty());
        self.ui.ko_sub.set_visible(!self.ui.ko_sub.text().is_empty());
        let runnable = has_pkg
            && (fmt == Format::AppImage
                || (self.ui.install_after.is_active() && installed_launcher(&name).is_some()));
        self.ui.done_open.set_visible(has_pkg);
        self.ui.done_log.set_visible(log.is_some());
        self.ui.done_run.set_visible(runnable);
        self.ui
            .done_other
            .set_visible(has_pkg && sys.supports_package() && fmt != Format::Direct);
        // Il passo successivo in evidenza è «Avvia» se c'è, altrimenti «Torna alle opzioni».
        if runnable {
            self.ui.done_back.style_context().remove_class("ci-primary");
        } else {
            ui::primary(&self.ui.done_back);
        }
        self.st.borrow_mut().done = true;
        self.show_view();
    }

    fn done_open_folder(&self) {
        let Some(dir) = self
            .st
            .borrow()
            .last_package
            .as_ref()
            .and_then(|p| p.parent().map(std::path::Path::to_path_buf))
        else {
            return;
        };
        let uri = gtk::gio::File::for_path(&dir).uri();
        if let Err(e) =
            browser::open_uri(&uri)
        {
            self.tell(&format!("✘ Non riesco ad aprire la cartella: {e}"));
        }
    }

    fn done_launch(&self) {
        let pkg = self.st.borrow().last_package.clone();
        let Some(pkg) = pkg else { return };
        if pkg.extension().is_some_and(|e| e == "AppImage") {
            // Programma da terminale (nessun .desktop): si apre nel terminale.
            let gui = self.st.borrow().dir.as_ref().is_some_and(|d| {
                package::staging_dir(d)
                    .join("usr/local/share/applications")
                    .is_dir()
            });
            if !gui {
                self.launch_installed(&Launcher::Terminal(pkg.clone()));
                return;
            }
            if let Err(e) = std::process::Command::new(&pkg)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
            {
                self.tell(&format!("✘ Non riesco ad avviare l'AppImage: {e}"));
            }
            return;
        }
        match installed_launcher(&self.ui.name.text()) {
            Some(l) => self.launch_installed(&l),
            None => self.tell("✘ Non trovo un programma da avviare"),
        }
    }

    /// Menù dei formati diversi da quello appena creato.
    fn done_other_menu(&self, anchor: &gtk::Button) {
        let (last, from_container) = {
            let st = self.st.borrow();
            (st.last_format, st.last_container)
        };
        let menu = gtk::Menu::new();
        for (i, f) in Format::ALL.iter().enumerate() {
            if *f == last || *f == Format::Direct {
                continue;
            }
            let item = gtk::MenuItem::with_label(tr(f.label()));
            let a = self.clone();
            let f = *f;
            item.connect_activate(move |_| {
                a.leave_done();
                a.ui.format.set_active(Some(i as u32));
                a.sync_choices();
                // Un .deb o .rpm dopo un'AppImage fatta nel contenitore: la compilazione sta
                // nel contenitore, sul sistema va fatta (le dipendenze si installano lì).
                // La compilazione sul sistema c'è ancora? (la pulizia automatica la toglie)
                let built = a
                    .st
                    .borrow()
                    .dir
                    .as_ref()
                    .is_some_and(|d| d.join(detect::BUILD_DIR).exists() || d.join("target/release").exists());
                let job = if a.container_mode(f, true) {
                    // Anche questo formato si crea nel contenitore (la sua distro può essere
                    // un'altra): si rifà tutto lì, il sistema non si tocca.
                    Job::BuildInstall
                } else if from_container {
                    a.append_log("La compilazione era nel contenitore: per questo formato compilo sul sistema.");
                    Job::BuildInstall
                } else if !built && !(f == Format::AppImage && a.container_on()) {
                    a.append_log("La cartella di compilazione è stata pulita: ricompilo e creo il pacchetto.");
                    Job::BuildInstall
                } else {
                    a.append_log(&format!(
                        "Creo anche il pacchetto {}, con la compilazione già fatta.",
                        f.label()
                    ));
                    Job::Install
                };
                a.start(job);
            });
            menu.append(&item);
        }
        menu.show_all();
        menu.popup_at_widget(
            anchor,
            gtk::gdk::Gravity::SouthWest,
            gtk::gdk::Gravity::NorthWest,
            None,
        );
    }

    /// «Nuovo progetto»: si torna al sorgente vuoto, le impostazioni restano.
    fn new_project(&self) {
        {
            let mut st = self.st.borrow_mut();
            st.done = false;
            st.dir = None;
        }
        self.clear_suggestions();
        self.start_note("", false);
        self.ui.source.set_text("");
        self.ui.name.set_text("");
        self.ui.version.set_text("");
        self.open_details(false);
        self.ui.notebook.set_current_page(Some(0));
        self.show_view();
    }

    fn launch_installed(&self, l: &Launcher) {
        let res = match l {
            Launcher::Desktop(path) => gtk::gio::DesktopAppInfo::from_filename(path)
                .ok_or_else(|| "file .desktop non valido".to_string())
                .and_then(|info| {
                    info.launch(&[], None::<&gtk::gio::AppLaunchContext>)
                        .map_err(|e| e.to_string())
                }),
            Launcher::Terminal(bin) => {
                // Programma da terminale: si apre nel terminale del sistema.
                let term = [
                    "x-terminal-emulator",
                    "gnome-terminal",
                    "konsole",
                    "xfce4-terminal",
                    "mate-terminal",
                    "lxterminal",
                    "xterm",
                ]
                .into_iter()
                .find(|t| detect::which(t).is_some());
                match term {
                    Some(t) => {
                        let mut c = std::process::Command::new(t);
                        if t == "gnome-terminal" {
                            c.arg("--");
                        } else {
                            c.arg("-e");
                        }
                        c.arg(bin).spawn().map(|_| ()).map_err(|e| e.to_string())
                    }
                    None => Err("nessun terminale trovato".into()),
                }
            }
        };
        if let Err(e) = res {
            self.tell(&format!("✘ Non riesco ad avviarlo: {e}"));
        }
    }

    /// Finestra con l'elenco dei file di un programma installato.
    fn show_files(&self, name: &str) {
        let files = installed::files(name);
        let dlg = gtk::Dialog::with_buttons(
            Some(&tr_line(&format!("File installati da «{name}» ({})", files.len()))),
            Some(&self.ui.window),
            gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
            &[(tr("Chiudi"), gtk::ResponseType::Close)],
        );
        dlg.set_default_size(620, 420);
        let text = gtk::TextView::builder()
            .editable(false)
            .cursor_visible(false)
            .monospace(true)
            .left_margin(8)
            .top_margin(8)
            .build();
        if let Some(b) = text.buffer() {
            b.set_text(&files.join("\n"));
        }
        let scroll = gtk::ScrolledWindow::builder().vexpand(true).build();
        scroll.add(&text);
        dlg.content_area().pack_start(&scroll, true, true, 0);
        dlg.show_all();
        dlg.run();
        dlg.close();
    }

    fn remove_package(&self, name: &str) {
        if self.st.borrow().running.is_some() {
            return;
        }
        let Some(cmd) = installed::remove_command(name) else {
            self.tell(&format!("✘ Nome di pacchetto non valido: «{name}»"));
            return;
        };
        let dlg = gtk::MessageDialog::new(
            Some(&self.ui.window),
            gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
            gtk::MessageType::Question,
            gtk::ButtonsType::None,
            &tr_line(&format!("Rimuovere «{name}»?")),
        );
        dlg.set_secondary_text(Some(tr(
            "Il programma e i suoi file verranno tolti dal sistema. Ti verrà chiesta la password.",
        )));
        dlg.add_button(tr("Annulla"), gtk::ResponseType::Cancel);
        let ok = dlg.add_button(tr("Rimuovi"), gtk::ResponseType::Accept);
        ui::class(&ok, &["ci-danger"]);
        let answer = dlg.run();
        dlg.close();
        if answer != gtk::ResponseType::Accept {
            return;
        }
        {
            let mut st = self.st.borrow_mut();
            st.cancel.store(false, Ordering::SeqCst);
            st.job_dep_lines.clear();
            st.job_from_container = false;
        }
        self.set_running(Some(Job::Remove), &format!("Rimozione di {name}…"));
        let steps = vec![Step::root(&format!("Rimozione di «{name}»"), cmd, None)];
        let ctx = self.ctx();
        std::thread::spawn(move || {
            let ok = run_steps(&steps, &ctx);
            ctx.send(Msg::Finished {
                job: Job::Remove,
                ok,
            });
        });
    }

    /// Chiede il permesso di scaricare linuxdeploy (serve una volta sola per le AppImage).
    fn confirm_linuxdeploy_download(&self) -> bool {
        let dlg = gtk::MessageDialog::new(
            Some(&self.ui.window),
            gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
            gtk::MessageType::Question,
            gtk::ButtonsType::None,
            tr("Scaricare linuxdeploy?"),
        );
        dlg.set_secondary_text(Some(tr(
            "Per creare un'AppImage serve linuxdeploy con il suo plugin per i programmi Qt (circa \
             32 MB in tutto), lo strumento ufficiale che include le librerie nel file. Li scarico \
             una volta sola da github.com/linuxdeploy, solo in HTTPS, e li uso solo se la loro \
             impronta SHA-256 è quella attesa.",
        )));
        dlg.add_button(tr("Annulla"), gtk::ResponseType::Cancel);
        let ok = dlg.add_button(tr("Scarica"), gtk::ResponseType::Accept);
        ui::primary(&ok);
        let answer = dlg.run();
        dlg.close();
        answer == gtk::ResponseType::Accept
    }

    /// Salva il log in un file .txt, con in testa le informazioni utili a capire il problema.
    fn export_log(&self) {
        // L'ultimo lavoro finito è già salvato completo, con diagnosi, ambiente e log degli
        // strumenti. Si decide dopo la scelta del file: il lavoro può finire mentre la
        // finestra è aperta, e durante un lavoro non si esporta quello precedente.
        let name = {
            let n = self.ui.name.text().to_string();
            if n.is_empty() {
                "crogiolo".to_string()
            } else {
                n
            }
        };
        let stamp = glib::DateTime::now_local()
            .ok()
            .and_then(|d| d.format("%Y%m%d-%H%M").ok())
            .map(|s| s.to_string())
            .unwrap_or_default();
        let dlg = gtk::FileChooserDialog::with_buttons(
            Some(tr("Esporta il log")),
            Some(&self.ui.window),
            gtk::FileChooserAction::Save,
            &[
                (tr("Annulla"), gtk::ResponseType::Cancel),
                (tr("Salva"), gtk::ResponseType::Accept),
            ],
        );
        dlg.set_do_overwrite_confirmation(true);
        let suggested = self.finished_log()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
            .unwrap_or_else(|| format!("{name}-log-{stamp}.txt"));
        dlg.set_current_name(&suggested);
        let d = folders::Folder::ExportedLogs.path();
        let _ = std::fs::create_dir_all(&d);
        dlg.set_current_folder(d);
        let path = (dlg.run() == gtk::ResponseType::Accept)
            .then(|| dlg.filename())
            .flatten();
        dlg.close();
        let Some(path) = path else { return };
        if let Some(src) = self.finished_log() {
            match std::fs::copy(&src, &path) {
                Ok(_) => self.tell(&format!("✔ Log salvato in {}", path.display())),
                Err(e) => self.tell(&format!("✘ Log non salvato: {e}")),
            }
            return;
        }
        match std::fs::write(&path, self.screen_log(&stamp)) {
            Ok(()) => self.tell(&format!("✔ Log salvato in {}", path.display())),
            Err(e) => self.tell(&format!("✘ Log non salvato: {e}")),
        }
    }

    /// Il file dell'ultimo lavoro finito, se non ce n'è uno in corso.
    fn finished_log(&self) -> Option<PathBuf> {
        let st = self.st.borrow();
        if st.job_log.is_some() {
            None
        } else {
            st.last_job_log.clone().filter(|p| p.exists())
        }
    }

    /// Il log che si vede, con diagnosi e ambiente in testa e senza dati personali.
    fn screen_log(&self, stamp: &str) -> String {
        let (sys, dir) = {
            let st = self.st.borrow();
            (st.sys, st.dir.clone())
        };
        let fmt = self.format();
        // Anche senza il file della cronologia il log esportato ha la diagnosi in cima,
        // ricavata dalle righe a video, e il motivo per cui la cronologia mancava.
        let lines = self.full_log_lines();
        let failed = lines.iter().any(|l| {
            l.trim_start_matches(['│', ' ']).starts_with('✘')
        });
        let mut text = joblog::diagnosis(&lines, !failed, false, 0);
        let running = self.st.borrow().job_log.is_some();
        text.push_str(&format!(
            "Nota: log dallo schermo, non dalla cronologia ({}).\n\n",
            if running {
                "lavoro ancora in corso".to_string()
            } else {
                joblog::problem().unwrap_or_else(|| {
                    format!("nessun file per questo lavoro in {}", joblog::dir().display())
                })
            }
        ));
        text.push_str(&format!(
            "App: Crogiolo {} ({})
",
            env!("CARGO_PKG_VERSION"),
            selfupdate::installed_label()
        ));
        text.push_str(&joblog::machine());
        text.push_str(&format!(
            "Gestore dei pacchetti: {}\n",
            pkgmgr::current().label()
        ));
        text.push_str(&format!("Sistema di compilazione: {}\n", sys.label()));
        text.push_str(&format!("Risultato: {}", fmt.label()));
        if self.container_mode(fmt, sys.supports_package()) {
            text.push_str(&format!(" (contenitore {})", container::base_key()));
        }
        text.push('\n');
        if let Some(d) = dir {
            text.push_str(&format!("Progetto: {}\n", d.display()));
        }
        text.push_str(&format!("Esportato: {stamp}\n"));
        text.push_str(&"-".repeat(60));
        text.push('\n');
        for l in lines {
            text.push_str(&l);
            text.push('\n');
        }
        i18n::log_text(&privacy::anonymize(&text))
    }

    /// «Invia log su GitHub» per il lavoro che si vede.
    fn send_current_log(&self) {
        let name = self.ui.name.text().to_string();
        let name = if name.is_empty() { "crogiolo" } else { &name };
        match self.finished_log() {
            Some(p) => self.send_file(name, &p),
            None => {
                let stamp = glib::DateTime::now_local()
                    .ok()
                    .and_then(|d| d.format("%Y%m%d-%H%M").ok())
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                let text = self.screen_log(&stamp);
                self.send_log(name, &format!("{}-{stamp}.txt", name.replace('/', "-")), &text);
            }
        }
    }

    fn send_file(&self, project: &str, src: &std::path::Path) {
        self.tell_lines(&report::send_file(&self.ui.window, project, src), 30);
    }

    fn send_log(&self, project: &str, file: &str, text: &str) {
        self.tell_lines(&report::send(&self.ui.window, project, file, text), 30);
    }

    fn full_log_lines(&self) -> Vec<String> {
        // La diagnosi riconosce le righe in italiano: in inglese si usano quelle prima di tradurle.
        if i18n::english() {
            return self.st.borrow().raw_log.iter().cloned().collect();
        }
        let buf = self.ui.log.buffer().unwrap();
        let text = buf
            .text(&buf.start_iter(), &buf.end_iter(), false)
            .map(|t| t.to_string())
            .unwrap_or_default();
        text.lines().map(String::from).collect()
    }

    fn append_log(&self, line: &str) {
        self.append_lines(&[line.to_string()]);
    }

    /// Righe arrivate dai comandi: avanzamento, righe utili per le dipendenze e log.
    /// Si lavora a blocchi: una sola scrittura nel riquadro e un solo ridisegno della barra.
    fn handle_lines(&self, lines: Vec<String>) {
        if lines.is_empty() {
            return;
        }
        {
            let mut st = self.st.borrow_mut();
            if let Some(jl) = st.job_log.as_mut() {
                jl.lines(&lines);
            }
            if let Some(n) = lines.iter().find(|l| l.contains(detect::LINKER_NOTE)) {
                st.linker_note = Some(n.trim_start_matches(['│', ' ']).to_string());
            }
            for l in &lines {
                if let Some(p) = l
                    .trim_start_matches(['│', ' '])
                    .strip_prefix("✔ Pacchetto creato: ")
                {
                    st.last_package = Some(PathBuf::from(p.trim()));
                }
            }
            for l in &lines {
                st.tracker.line(l);
                if !st.job_from_container && l.starts_with("│ ") {
                    st.job_from_container = true;
                }
                if deps::is_relevant(l) || versions::is_relevant(l) || versions::is_explanation(l) {
                    if st.job_dep_lines.len() >= 5_000 {
                        st.job_dep_lines.drain(..1_000);
                    }
                    st.job_dep_lines.push(l.clone());
                }
            }
        }
        self.append_lines(&lines);
    }

    /// Ridisegna le barre: il totale, le fasi una per riga e la striscia nelle altre pagine.
    fn update_bar(&self) {
        let st = self.st.borrow();
        let t = &st.tracker;
        let fraction = |bar: &gtk::ProgressBar, v: f64| {
            // Sotto il millesimo la differenza non si vede: niente ridisegno.
            if (bar.fraction() - v).abs() >= 0.001 {
                bar.set_fraction(v);
            }
        };
        let text = |l: &gtk::Label, t: &str| {
            if l.text() != t {
                l.set_text(t);
            }
        };
        let total = format!("{}%", progress::percent(t.value()));
        fraction(&self.ui.progress, t.value());
        fraction(&self.ui.strip_bar, t.value());
        text(&self.ui.total_text, &total);
        text(&self.ui.strip_total, &total);
        text(&self.ui.strip_label, &format!("{}: {}", self.ui.job_title.text(), self.ui.status.text()));

        let list = t.phase_list();
        let mut rows = self.ui.phase_rows.borrow_mut();
        if rows.iter().map(|r| r.name).ne(list.iter().map(|p| p.0)) {
            for c in self.ui.phases_card.children() {
                self.ui.phases_card.remove(&c);
            }
            *rows = list
                .iter()
                .map(|(name, _)| {
                    let row = PhaseRow {
                        name,
                        icon: ui::icon("content-loading-symbolic", 16),
                        label: ui::line(name, &[]),
                        bar: gtk::ProgressBar::new(),
                        right: ui::line("", &[]),
                    };
                    row.bar.set_valign(gtk::Align::Center);
                    row.bar.set_size_request(260, -1);
                    ui::class(&row.bar, &["ci-thin"]);
                    let b = ui::hbox(12);
                    ui::class(&b, &["ci-row"]);
                    b.pack_start(&row.icon, false, false, 0);
                    b.pack_start(&row.label, true, true, 0);
                    b.pack_start(&row.bar, false, false, 0);
                    b.pack_start(&row.right, false, false, 0);
                    b.show_all();
                    self.ui.phases_card.pack_start(&b, false, false, 0);
                    row
                })
                .collect();
        }
        self.ui.phases_card.set_visible(!list.is_empty());
        for (row, (_, state)) in rows.iter().zip(&list) {
            let (icon, right, colors): (_, _, [(&str, bool); 2]) = match state {
                progress::PhaseState::Done(s) => (
                    "object-select-symbolic",
                    if *s >= 1.0 { joblog::human_secs(*s as u64) } else { String::new() },
                    [("ci-bold", false), ("ci-faint", false)],
                ),
                progress::PhaseState::Now => {
                    let mut r = format!("{}%", progress::percent(t.phase_value()));
                    if let Some(d) = t.remaining() {
                        r.push_str(&format!(" · {}", progress::human_eta(d)));
                    }
                    fraction(&row.bar, t.phase_value());
                    ("media-playback-start-symbolic", r, [("ci-bold", true), ("ci-faint", false)])
                }
                progress::PhaseState::Waiting => (
                    "content-loading-symbolic",
                    tr("in attesa").to_string(),
                    [("ci-bold", false), ("ci-faint", true)],
                ),
            };
            if row.icon.icon_name().as_deref() != Some(icon) {
                row.icon.set_from_icon_name(Some(icon), gtk::IconSize::Button);
            }
            let waiting = *state == progress::PhaseState::Waiting;
            for w in [row.icon.upcast_ref::<gtk::Widget>(), row.label.upcast_ref(), row.right.upcast_ref()] {
                let c = w.style_context();
                for (class, on) in colors {
                    if on && !c.has_class(class) {
                        c.add_class(class);
                    } else if !on && c.has_class(class) {
                        c.remove_class(class);
                    }
                }
            }
            if waiting {
                row.icon.style_context().remove_class("ci-accent");
            } else {
                row.icon.style_context().add_class("ci-accent");
            }
            row.bar.set_visible(*state == progress::PhaseState::Now);
            text(&row.right, &right);
        }
    }

    /// Finché c'è un lavoro in corso le barre avanzano cinque volte al secondo, anche quando i
    /// comandi non scrivono niente. In pausa stanno ferme.
    fn start_ticking(&self) {
        if std::mem::replace(&mut self.st.borrow_mut().ticking, true) {
            return;
        }
        let app = self.clone();
        let mut last = std::time::Instant::now();
        glib::timeout_add_local(Duration::from_millis(200), move || {
            let dt = last.elapsed().as_secs_f64();
            last = std::time::Instant::now();
            if !app.ui.cancel_btn.is_sensitive() {
                app.st.borrow_mut().ticking = false;
                return glib::ControlFlow::Break;
            }
            if let Some(jl) = app.st.borrow_mut().job_log.as_mut() {
                jl.actions();
            }
            let paused = app.st.borrow().paused.load(Ordering::SeqCst);
            if !paused {
                app.st.borrow_mut().tracker.tick(dt);
            }
            app.update_bar();
            glib::ControlFlow::Continue
        });
    }

    /// Aggiunge più righe al riquadro del log in una volta sola (colori compresi).
    fn append_lines(&self, lines: &[String]) {
        if lines.is_empty() {
            return;
        }
        if i18n::english() {
            let raw = &mut self.st.borrow_mut().raw_log;
            raw.extend(lines.iter().cloned());
            let extra = raw.len().saturating_sub(MAX_LOG_LINES as usize);
            raw.drain(..extra);
        }
        let buf = self.ui.log.buffer().unwrap();
        let mut text = String::new();
        let mut tags: Vec<(i32, i32, &'static str)> = Vec::new();
        let mut off: i32 = 0;
        for line in lines {
            let translated = tr_line(&on_screen(line));
            let n = translated.chars().count() as i32 + 1;
            if let Some(t) = log_tag(&translated) {
                tags.push((off, off + n, t));
            }
            text.push_str(&translated);
            text.push('\n');
            off += n;
        }
        let base = buf.end_iter().offset();
        let mut end = buf.end_iter();
        buf.insert(&mut end, &text);
        for (a, b, t) in tags {
            buf.apply_tag_by_name(
                t,
                &buf.iter_at_offset(base + a),
                &buf.iter_at_offset(base + b),
            );
        }
        let extra = buf.line_count() - MAX_LOG_LINES;
        if extra > 0 {
            let mut start = buf.start_iter();
            let mut cut = buf.iter_at_line(extra);
            buf.delete(&mut start, &mut cut);
        }
    }

    fn clear_suggestions(&self) {
        for c in self.ui.deps_list.children() {
            self.ui.deps_list.remove(&c);
        }
        self.st.borrow_mut().suggestion_rows.clear();
        self.ui.deps_frame.hide();
    }

    fn show_suggestions(&self, sugg: Vec<deps::Suggestion>) {
        self.clear_suggestions();
        if sugg.is_empty() {
            return;
        }
        let mut rows = Vec::new();
        for s in &sugg {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let check = gtk::CheckButton::with_label(&tr_line(&s.missing.describe()));
            check.set_active(s.selected && !s.packages.is_empty());
            check.set_hexpand(true);
            let combo = gtk::ComboBoxText::with_entry();
            for p in &s.packages {
                combo.append_text(p);
            }
            if !s.packages.is_empty() {
                combo.set_active(Some(0));
            }
            let hint = gtk::Label::new(Some(tr(if s.packages.is_empty() {
                "pacchetto sconosciuto: scrivilo tu"
            } else if s.certain {
                "trovato"
            } else {
                "ipotesi"
            })));
            hint.style_context().add_class("ci-sub");
            row.pack_start(&check, true, true, 0);
            row.pack_start(&combo, false, false, 0);
            row.pack_start(&hint, false, false, 0);
            self.ui.deps_list.add(&row);
            rows.push((check, combo));
        }
        self.st.borrow_mut().suggestion_rows = rows;
        let pm = pkgmgr::current();
        let all_found = sugg.iter().all(|s| s.certain);
        let can_index = index::setup_cmd(pm).is_some();
        self.ui.deps_note.set_text(tr(if all_found {
            "Ho trovato questi pacchetti che forniscono ciò che manca. Controlla e installa:"
        } else if can_index {
            "Alcuni nomi sono ipotesi. Aggiorna l'indice delle dipendenze per una ricerca precisa."
        } else {
            "Alcuni nomi sono ipotesi: controllali prima di installare."
        }));
        self.ui.deps_frame.show_all();
        self.ui.index_btn.set_visible(!all_found && can_index);
    }
}

/// Dimensione iniziale adatta allo schermo: comoda su 1280x768 e su schermi più grandi.
fn fit_to_screen(window: &gtk::ApplicationWindow) {
    let (mut w, mut h) = (900, 600);
    if let Some(display) = gdk::Display::default()
        && let Some(mon) = display.primary_monitor().or_else(|| display.monitor(0))
    {
        // workarea esclude i pannelli su X11; su Wayland coincide con lo schermo intero.
        let area = mon.workarea();
        w = w.min(area.width() - 48).max(640);
        h = h.min(area.height() - 72).max(480);
    }
    window.set_default_size(w, h);
    window.set_size_request(720, 480);
}

/// Misura della finestra seguita nel tempo, per tornare a quella di prima dopo «massimizza».
#[derive(Clone, Copy, Default, Debug, PartialEq)]
struct SizeTrack {
    normal: (i32, i32),
    full: (i32, i32),
    was_full: bool,
}

impl SizeTrack {
    /// La finestra si è fermata su una misura. Risponde con quella da rimettere, se non è più
    /// massimizzata ma il gestore delle finestre l'ha lasciata grande come prima.
    fn settled(&mut self, size: (i32, i32), maximized: bool) -> Option<(i32, i32)> {
        if maximized {
            self.full = size;
            self.was_full = true;
            return None;
        }
        let as_big = |s: (i32, i32)| s.0 * 10 >= self.full.0 * 9 && s.1 * 10 >= self.full.1 * 9;
        let stuck = self.was_full && self.full.0 > 0 && self.normal.0 > 0 && as_big(size) && !as_big(self.normal);
        self.was_full = false;
        if stuck {
            return Some(self.normal);
        }
        self.normal = size;
        None
    }
}

/// Alcuni gestori di finestre a volte non rimettono la misura di prima quando si toglie
/// «massimizza»: ce la ricordiamo noi e, solo in quel caso, la richiediamo.
fn keep_normal_size(window: &gtk::ApplicationWindow) {
    let track = Rc::new(Cell::new(SizeTrack::default()));
    let waiting: Rc<Cell<bool>> = Rc::default();
    let last: Rc<Cell<(i32, i32)>> = Rc::default();
    let check = {
        let window = window.downgrade();
        move || {
            if waiting.replace(true) {
                return;
            }
            let (window, waiting, track, last) = (window.clone(), waiting.clone(), track.clone(), last.clone());
            // Misura e stato arrivano in due avvisi separati: si guarda quando sono fermi.
            glib::timeout_add_local(std::time::Duration::from_millis(250), move || {
                let Some((window, state)) = window.upgrade().and_then(|w| Some((w.clone(), w.window()?.state()))) else {
                    waiting.set(false);
                    return glib::ControlFlow::Break;
                };
                let size = window.size();
                if last.replace(size) != size {
                    return glib::ControlFlow::Continue;
                }
                waiting.set(false);
                use gdk::WindowState as S;
                let maximized = state.contains(S::MAXIMIZED);
                // Una finestra massimizzata risulta anche affiancata (TILED) a tutti i bordi.
                if state.intersects(S::ICONIFIED | S::WITHDRAWN | S::FULLSCREEN) || (!maximized && state.contains(S::TILED)) {
                    return glib::ControlFlow::Break;
                }
                let mut t = track.get();
                let before = t.was_full;
                let back = t.settled(size, maximized);
                track.set(t);
                if let Some((w, h)) = back {
                    window.resize(w, h);
                    actions::record(&format!("Finestra non più massimizzata ma rimasta a {}×{}: rimessa a {w}×{h}", size.0, size.1));
                } else if maximized && !before {
                    actions::record(&format!("Finestra massimizzata: {}×{}", size.0, size.1));
                } else if before && !maximized {
                    actions::record(&format!("Finestra non più massimizzata: {}×{}", size.0, size.1));
                }
                glib::ControlFlow::Break
            });
        }
    };
    let again = check.clone();
    window.connect_window_state_event(move |_, _| {
        again();
        glib::Propagation::Proceed
    });
    window.connect_configure_event(move |_, _| {
        check();
        false
    });
}

#[cfg(test)]
mod size_tests {
    use super::SizeTrack;

    #[test]
    fn dopo_massimizza_torna_la_misura_di_prima() {
        let mut t = SizeTrack::default();
        assert_eq!(t.settled((900, 600), false), None);
        assert_eq!(t.settled((1366, 731), true), None);
        // Il gestore la rimette a posto da solo: non si tocca.
        assert_eq!(t.settled((900, 600), false), None);
        // La lascia grande: si chiede la misura di prima, una volta sola.
        t.settled((1366, 731), true);
        assert_eq!(t.settled((1366, 694), false), Some((900, 600)));
        assert_eq!(t.settled((1366, 694), false), None);
        // Metà schermo scelta da chi usa l'app: resta.
        let mut t = SizeTrack { normal: (900, 600), full: (1366, 731), was_full: true };
        assert_eq!(t.settled((683, 731), false), None);
        assert_eq!(t.normal, (683, 731));
    }
}

/// Segue la preferenza chiaro/scuro del desktop (portale XDG: GNOME, KDE, Cinnamon, Xfce…).
/// Senza portale resta valido il tema GTK scelto nel sistema.
fn follow_system_color_scheme() {
    use gtk::gio;
    fn apply(v: &glib::Variant) {
        // Il valore può arrivare annidato in più variant: li apriamo tutti.
        let mut v = v.clone();
        // `as_variant` su un valore di un altro tipo scrive un avviso nel terminale.
        while v.is_type(glib::VariantTy::VARIANT)
            && let Some(inner) = v.as_variant()
        {
            v = inner;
        }
        if let (Some(scheme), Some(settings)) = (v.get::<u32>(), gtk::Settings::default()) {
            match scheme {
                1 => settings.set_gtk_application_prefer_dark_theme(true),
                2 => settings.set_gtk_application_prefer_dark_theme(false),
                _ => {} // nessuna preferenza: decide il tema del sistema
            }
        }
    }
    let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>) else {
        return;
    };
    const DEST: &str = "org.freedesktop.portal.Desktop";
    const PATH: &str = "/org/freedesktop/portal/desktop";
    const IFACE: &str = "org.freedesktop.portal.Settings";
    bus.call(
        Some(DEST),
        PATH,
        IFACE,
        "Read",
        Some(&("org.freedesktop.appearance", "color-scheme").to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        2000,
        None::<&gio::Cancellable>,
        |res| {
            if let Ok(reply) = res
                && let Some(v) = reply.try_child_value(0)
            {
                apply(&v);
            }
        },
    );
    // Cambio con l'app aperta (es. passaggio automatico giorno/notte).
    let _ = bus.signal_subscribe(
        Some(DEST),
        Some(IFACE),
        Some("SettingChanged"),
        Some(PATH),
        Some("org.freedesktop.appearance"),
        gio::DBusSignalFlags::NONE,
        |_, _, _, _, _, params| {
            if params
                .try_child_value(1)
                .and_then(|k| k.str().map(String::from))
                .as_deref()
                == Some("color-scheme")
                && let Some(v) = params.try_child_value(2)
            {
                apply(&v);
            }
        },
    );
}

/// Colori del log leggibili sia su sfondo chiaro sia su sfondo scuro.
fn update_log_colors(log: &gtk::TextView) {
    #[allow(deprecated)]
    let fg = log.style_context().color(gtk::StateFlags::NORMAL);
    // Testo chiaro = tema scuro.
    let dark = 0.299 * fg.red() + 0.587 * fg.green() + 0.114 * fg.blue() > 0.5;
    let palette: [(&str, &str); 4] = if dark {
        [
            ("ok", "#81c995"),
            ("err", "#ff8a80"),
            ("step", "#8ab4f8"),
            ("cmd", "#a8a8a8"),
        ]
    } else {
        [
            ("ok", "#1b7a32"),
            ("err", "#c62828"),
            ("step", "#1565c0"),
            ("cmd", "#666666"),
        ]
    };
    if let Some(tags) = log.buffer().and_then(|b| b.tag_table()) {
        for (name, color) in palette {
            if let Some(t) = tags.lookup(name) {
                t.set_foreground(Some(color));
            }
        }
    }
}

/// Installazione diretta, senza pacchetto: in /usr/local come root, o con pipx nella home.
fn direct_install_steps(sys: BuildSystem, dir: &std::path::Path) -> Result<Vec<Step>, String> {
    let d = Some(dir.to_path_buf());
    if sys == BuildSystem::Python {
        return Ok(vec![Step::user(
            "Installazione (pipx)",
            "pipx",
            vec!["install".into(), "--force".into(), ".".into()],
            d,
        )]);
    }
    let cmd = detect::install_command(sys, dir)?;
    Ok(vec![Step::root("Installazione in /usr/local", cmd, d)])
}

/// Massimo di giri «configura → installa ciò che manca → riprova».
/// Giri massimi del ciclo «installa e riprova». Il ciclo continua finché ogni giro trova
/// dipendenze nuove (i progetti grandi, come quelli KDE, le rivelano a gruppi); si ferma
/// appena un giro ripete le stesse, perché vuol dire che installarle non basta.
const MAX_DEP_ROUNDS: usize = 30;

/// Primo pacchetto di ogni suggerimento, senza doppioni.
fn chosen_packages(sugg: &[deps::Suggestion]) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for s in sugg {
        if let Some(p) = s.packages.first()
            && !v.contains(p)
            && !REJECTED.lock().is_ok_and(|r| r.contains(p))
        {
            v.push(p.clone());
        }
    }
    v
}

/// Librerie facoltative tolte perché il progetto non si compila con la versione della distro:
/// non si installano di nuovo (vedi [`drop_guilty_optional`]).
static REJECTED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Nel contenitore: le librerie installate solo per le funzioni facoltative. Sta nell'immagine,
/// perché restano installate anche per il lavoro dopo.
const OPTIONAL_LIST: &str = "/var/lib/compila-installa/facoltative";

/// Tra le librerie facoltative, quella nominata negli errori del compilatore («libopentimelineio-dev»
/// per «'OPENTIMELINEIO_VERSION_NS' does not name a type»).
fn guilty_optional(output: &[String], optional: &[String]) -> Option<String> {
    let errors: Vec<String> = output.iter().filter(|l| l.contains(": error: ")).map(|l| l.to_lowercase()).collect();
    optional.iter().find_map(|p| {
        let stem = p.strip_prefix("lib").unwrap_or(p).split('-').next()?.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
        (stem.len() >= 4 && errors.iter().any(|e| e.contains(stem))).then(|| p.clone())
    })
}

/// La funzione facoltativa si ferma con la libreria di questa distro: si toglie la libreria, e il
/// progetto la spegne da sé come farebbe se non ci fosse. Meglio un programma senza una funzione che
/// nessun programma (Blender con OpenTimelineIO).
fn drop_guilty_optional(output: &[String], ctx: &Ctx) -> bool {
    if !container::inside() {
        return false;
    }
    let mut list: Vec<String> = std::fs::read_to_string(OPTIONAL_LIST).unwrap_or_default().lines().map(String::from).collect();
    let Some(p) = guilty_optional(output, &list) else { return false };
    ctx.line("");
    ctx.line(format!(
        "▶ La funzione facoltativa che usa «{p}» non si compila con la versione di {}: la lascio fuori e riprovo.",
        versions::distro_name()
    ));
    list.retain(|x| *x != p);
    let _ = std::fs::write(OPTIONAL_LIST, list.join("\n"));
    if let Ok(mut r) = REJECTED.lock() {
        r.push(p.clone());
    }
    let pm = pkgmgr::current();
    let mut cmd = if pm == pkgmgr::Pm::Apt { pkgmgr::apt_lock_prefix() } else { vec![] };
    cmd.extend(pm.remove_cmd(&p));
    run_steps(&[Step::root("Rimozione della libreria facoltativa", cmd, None)], ctx)
}

/// Pacchetti chiesti dal progetto (debian/control, README) che questa release non ha.
static SKIPPED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Tra i pacchetti saltati, quelli di sviluppo della dipendenza che manca («dtk6core» →
/// «libdtk6core-dev»).
fn skipped_for(name: &str, skipped: &[String]) -> Vec<String> {
    let flat = |s: &str| s.to_lowercase().replace(|c: char| !c.is_ascii_alphanumeric(), "");
    let n = flat(name);
    if n.len() < 3 {
        return vec![];
    }
    skipped
        .iter()
        .filter(|p| p.ends_with("-dev") || !p.starts_with("lib"))
        .filter(|p| {
            let f = flat(p.trim_end_matches("-dev"));
            f == n || f.strip_prefix("lib").is_some_and(|x| x == n) || n.strip_prefix("lib").is_some_and(|x| x == f)
        })
        .cloned()
        .collect()
}

/// Installa (root, una password) i pacchetti che mancano davvero, con quelli che consigliano: per
/// ciò che il programma usa mentre gira. false se fallisce.
fn install_missing(pkgs: Vec<String>, title: &str, ctx: &Ctx) -> Option<bool> {
    install_missing_with(pkgs, title, true, ctx)
}

/// Come [`install_missing`], per compilare: solo i pacchetti necessari (vedi
/// [`pkgmgr::Pm::install_only_cmd`]).
fn install_for_build(pkgs: Vec<String>, title: &str, ctx: &Ctx) -> Option<bool> {
    install_missing_with(pkgs, title, false, ctx)
}

fn install_missing_with(pkgs: Vec<String>, title: &str, recommended: bool, ctx: &Ctx) -> Option<bool> {
    let pm = pkgmgr::current();
    let mut pkgs = pm.missing(&pkgs);
    // Su apt e pacman togliamo i nomi che non esistono: farebbero fallire tutto il comando.
    if matches!(pm, pkgmgr::Pm::Apt | pkgmgr::Pm::Pacman) {
        let ok = pm.available(&pkgs);
        for p in pkgs.iter().filter(|p| !ok.contains(p)) {
            ctx.line(format!("  ⚠ «{p}» non esiste nei repository: lo salto"));
            if let Ok(mut v) = SKIPPED.lock()
                && !v.contains(p)
            {
                v.push(p.clone());
            }
        }
        pkgs = ok;
    }
    if pkgs.is_empty() {
        return None;
    }
    ctx.line(format!("  Da installare: {}", pkgs.join(" ")));
    let step = Step::root(title, pm.install_known_cmd(&pkgs, recommended), None);
    if run_steps(std::slice::from_ref(&step), ctx) {
        return Some(true);
    }
    // Nel contenitore gli elenchi possono avere qualche ora: un pacchetto aggiornato nel
    // frattempo non si scarica più. Si aggiornano gli elenchi e si riprova una volta.
    if pm == pkgmgr::Pm::Apt
        && container::inside()
        && !ctx.cancel.load(Ordering::SeqCst)
        && !APT_REFRESHED.swap(true, Ordering::SeqCst)
    {
        ctx.line("  Riprovo con l'elenco dei pacchetti aggiornato.");
        return Some(run_steps(&[container::apt_update_step(), step], ctx));
    }
    Some(false)
}

/// Lavoro nel contenitore con «Automatico»: se l'app lì dentro trova una base che ha già le
/// versioni richieste, si riparte con quella (al massimo due cambi). `adjust` serve alle prove.
fn run_container_job(
    steps: &[Step],
    dir: &std::path::Path,
    sys: BuildSystem,
    (name, version, out, package_only): &(String, String, PathBuf, bool),
    ctx: &Ctx,
    adjust: &dyn Fn(Vec<Step>) -> Vec<Step>,
) -> bool {
    LONG_NAME.store(false, Ordering::SeqCst);
    // Copia del progetto fuori dalla home cifrata, se serve: nel contenitore sta al posto suo.
    let mut outside: Option<PathBuf> = None;
    let top = source::archive_top(dir);
    let moved = |steps: Vec<Step>, to: &Option<PathBuf>| match to {
        Some(d) => remount(steps, &top, d),
        None => steps,
    };
    let mut r = run_container_steps(steps, ctx);
    // Ogni base si prova una volta sola: due richieste opposte (librerie troppo vecchie qui,
    // pacchetti spariti là) non devono rimbalzare all'infinito.
    let mut tried: Vec<String> = container::current_base().0.map(|b| b.key).into_iter().collect();
    while !r && !ctx.cancel.load(Ordering::SeqCst) {
        if let Some(key) = take_base_switch() {
            if tried.contains(&key) {
                break;
            }
            tried.push(key.clone());
            container::set_auto_choice(Some(key));
        } else if outside.is_none() && LONG_NAME.load(Ordering::SeqCst) {
            outside = leave_encrypted_home(dir, &top, ctx);
            if outside.is_none() {
                break;
            }
        } else {
            break;
        }
        ctx.line("");
        match container::steps(dir, sys, name, version, out, false, *package_only) {
            Ok((s, notes)) => {
                for n in notes {
                    ctx.line(n);
                }
                r = run_container_steps(&moved(adjust(s), &outside), ctx);
            }
            Err(e) => {
                ctx.line(format!("✘ Contenitore non preparato: {e}"));
                break;
            }
        }
    }
    if let Some(d) = outside {
        longnames::remove_outside(&d);
    }
    r
}

/// Nel lavoro appena fallito un nome di file era troppo lungo per la cartella.
static LONG_NAME: AtomicBool = AtomicBool::new(false);

/// Nella home cifrata la compilazione crea file con nomi che lì non si possono scrivere: copia il
/// progetto in una cartella temporanea fuori. Lì i file non sono cifrati, quindi solo per i
/// sorgenti scaricati o estratti dall'app; con una cartella dell'utente si spiega e basta.
fn leave_encrypted_home(dir: &std::path::Path, top: &std::path::Path, ctx: &Ctx) -> Option<PathBuf> {
    let max = longnames::short(dir)?;
    ctx.line("");
    if !source::is_ours(dir) {
        ctx.line(format!(
            "✘ La compilazione crea file con nomi più lunghi di {max} caratteri, che la tua home cifrata non accetta. \
             Fuori dalla home i file non sono cifrati, quindi non copio da solo una tua cartella: spostala su un altro disco e riprova."
        ));
        return None;
    }
    let Some(d) = longnames::outside() else {
        ctx.line("✘ La home cifrata non accetta i nomi lunghi di questo programma, e in /var/tmp non posso lavorare.");
        return None;
    };
    ctx.line(format!(
        "▶ La compilazione crea file con nomi più lunghi di {max} caratteri, che la home cifrata non accetta: \
         riprovo in una cartella temporanea fuori dalla home ({}), non cifrata. La tolgo alla fine.",
        d.display()
    ));
    let copy = Step::user(
        "Copia del progetto fuori dalla home cifrata",
        "sh",
        vec!["-c".into(), longnames::copy_script(&d, "--exclude='_build-ci*' --exclude='_pkg-ci*'"), "sh".into(), top.display().to_string(), d.display().to_string()],
        None,
    );
    if run_steps(&[copy], ctx) {
        return Some(d);
    }
    longnames::remove_outside(&d);
    None
}

/// Gli stessi passi con la cartella `to` del PC al posto di `top`: nel contenitore il percorso
/// non cambia.
fn remount(mut steps: Vec<Step>, top: &std::path::Path, to: &std::path::Path) -> Vec<Step> {
    let old = format!("{0}:{0}", top.display());
    for a in steps.iter_mut().flat_map(|s| s.args.iter_mut()).filter(|a| **a == old) {
        *a = format!("{}:{}", to.display(), top.display());
    }
    steps
}

/// Pacchetto .deb/.rpm che il lavoro nel contenitore deve creare, e se installarlo qui.
static EXPECTED_PACKAGE: std::sync::Mutex<Option<(PathBuf, bool)>> = std::sync::Mutex::new(None);

/// .deb/.rpm creato nel contenitore: prova d'installazione su una distro pulita, poi
/// (con «Installa subito») installazione su questo PC.
fn package_checks(since: std::time::SystemTime, ctx: &Ctx) -> bool {
    let Some((file, install)) = EXPECTED_PACKAGE.lock().ok().and_then(|e| e.clone()) else {
        return true;
    };
    let fresh = |p: &std::path::Path| std::fs::metadata(p).and_then(|m| m.modified()).is_ok_and(|t| t >= since);
    // Il nome può cambiare un poco (versione resa valida per dpkg/rpm): si cerca anche il
    // pacchetto più recente con la stessa distro e la stessa estensione.
    let file = if fresh(&file) {
        file
    } else {
        let ext = file.extension().map(|e| e.to_os_string()).unwrap_or_default();
        let tag = container::file_tag(&container::base_key());
        file.parent()
            .and_then(|d| std::fs::read_dir(d).ok())
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension() == Some(ext.as_os_str()) && fresh(p))
            .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().contains(&tag)))
            .max_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok())
            .unwrap_or(file)
    };
    if !fresh(&file) {
        ctx.line(format!("✘ Il pacchetto {} non è stato creato.", file.display()));
        return false;
    }
    ctx.line("");
    // Un .deb non si installa su Fedora o openSUSE, un .rpm non si installa su Debian o Ubuntu.
    if let Some(why) = container::cannot_check(&file) {
        ctx.line(format!("  Prova d'installazione saltata: {why}"));
    } else if !run_steps(&container::install_check_steps(&file), ctx) {
        ctx.line(
            "✘ Il pacchetto non si installa o gli manca qualcosa su una distro pulita (righe sopra): \
             non darlo ad altri così.",
        );
        return false;
    }
    if install {
        return install_file("Installazione del pacchetto creato", &file, ctx);
    }
    true
}

/// Ricorda da dove arriva un programma appena installato, per gli aggiornamenti automatici:
/// il link usato, altrimenti il repository git o il link GitHub/GitLab del progetto.
/// Un'origine già scelta resta quella.
fn remember_origin(dir: &std::path::Path, name: &str, version: &str, source: &str, ctx: &Ctx) {
    let src = updates::origin(name).map(|o| o.source).or_else(|| {
        if updates::is_remote(source) {
            Some(source.to_string())
        } else {
            updates::guess_origin(dir, name)
        }
    });
    match src {
        Some(src) => {
            ctx.line(format!(
                "✔ Aggiornamenti: controllo le nuove versioni su {src} (lo cambi con «Origine»)."
            ));
            updates::remember(name, &src, version);
        }
        None => ctx.line(
            "⚠ Non so da dove arriva questo programma: per gli aggiornamenti automatici \
             in «Installati» apri il menù del programma, scegli «Origine» e incolla il link del progetto.",
        ),
    }
}

/// Installa un pacchetto creato dall'app, anche da una home cifrata che root non può leggere.
fn install_file(title: &str, file: &std::path::Path, ctx: &Ctx) -> bool {
    let (file, copy) = longnames::for_root(file);
    let ok = run_steps(&[Step::root(title, pkgmgr::current().install_file_cmd(&file.to_string_lossy()), None)], ctx);
    if let Some(d) = copy {
        longnames::remove_outside(&d);
    }
    ok
}

/// Passi del contenitore con correzione automatica: se podman (sul sistema, non dentro il
/// contenitore) si ferma perché manca un suo programma di supporto, lo si installa e si
/// riprova (l'immagine già fatta resta in cache, quindi ripartire costa poco).
fn run_container_steps(steps: &[Step], ctx: &Ctx) -> bool {
    for round in 1..=3 {
        container::restore_job_dirs(steps);
        let since = std::time::SystemTime::now();
        // La chiusura (che salva le dipendenze nell'immagine del progetto) e la prova sul PC
        // pulito non dipendono l'una dall'altra: si fanno insieme.
        let work = steps.iter().take_while(|s| !s.finally).count();
        let (main_steps, closing) = steps.split_at(work);
        if run_steps(main_steps, ctx) {
            return std::thread::scope(|sc| {
                sc.spawn(|| runner::run_closing(closing, ctx));
                clean_pc_checks(since, steps, ctx) && package_checks(since, ctx)
            });
        }
        runner::run_closing(closing, ctx);
        let output = ctx.take_output();
        if output.iter().any(|l| longnames::is_error(l)) {
            LONG_NAME.store(true, Ordering::SeqCst);
        }
        // «Automatico»: l'app nel contenitore chiede un'altra base.
        if let Some(k) = output.iter().find_map(|l| container::switch_request(l)) {
            if let Ok(mut p) = BASE_SWITCH.lock() {
                *p = Some(k);
            }
            return false;
        }
        if ctx.cancel.load(Ordering::SeqCst) || round == 3 {
            return false;
        }
        // Solo le righe del sistema: quelle del contenitore iniziano con «│» e le gestisce
        // l'app che lavora lì dentro.
        let host: Vec<String> = output
            .into_iter()
            .filter(|l| !l.trim_start().starts_with('│'))
            .collect();
        // Spegnimento non pulito: podman ha lasciato il suo stato temporaneo e chiede di
        // cancellarlo. Si cancella (solo cartelle temporanee dell'utente) e si riprova.
        let stale = podman_stale_dirs(&host);
        if !stale.is_empty() {
            ctx.line("");
            ctx.line("▶ Il computer è stato spento senza chiudere podman: tolgo i suoi file temporanei rimasti e riprovo.");
            for d in &stale {
                let _ = cleanup::remove_tree(d);
            }
            continue;
        }
        let mut found: Vec<deps::Missing> = deps::parse_log(&host)
            .into_iter()
            .filter(|m| matches!(m, deps::Missing::Program(_)))
            .collect();
        // Il disco non regge l'overlay senza root: serve fuse-overlayfs.
        if host.iter().any(|l| l.contains("mount_program is required"))
            && detect::which("fuse-overlayfs").is_none()
        {
            found.push(deps::Missing::Program("fuse-overlayfs".into()));
        }
        if found.is_empty() {
            return false;
        }
        ctx.line("");
        ctx.line(format!(
            "▶ Al contenitore manca un programma del sistema: lo installo e riprovo (giro {round} di 2)"
        ));
        let sugg = deps::resolve(&found);
        for sg in &sugg {
            ctx.line(format!(
                "  {} → {}",
                sg.missing.describe(),
                sg.packages.first().map(String::as_str).unwrap_or("?")
            ));
        }
        match install_missing(chosen_packages(&sugg), "Installazione dei programmi per il contenitore", ctx) {
            Some(true) => {}
            _ => {
                ctx.line("✘ Non riesco a installare quello che manca al contenitore: guarda la «Diagnosi».");
                return false;
            }
        }
    }
    false
}

/// Cartelle che podman chiede di cancellare dopo uno spegnimento non pulito («an unhandled
/// reboot has occurred. Please delete directories "…" and "…"»). Solo quelle temporanee.
fn podman_stale_dirs(lines: &[String]) -> Vec<std::path::PathBuf> {
    let runtime = std::env::var("XDG_RUNTIME_DIR").ok().filter(|d| !d.is_empty()).unwrap_or_else(|| "/run/user/".into());
    lines
        .iter()
        .filter(|l| l.contains("unhandled reboot has occurred"))
        .flat_map(|l| l.split('"').skip(1).step_by(2).map(str::to_string).collect::<Vec<_>>())
        .filter(|d| !d.contains("..") && (d.starts_with("/tmp/") || d.starts_with(&runtime)))
        .map(std::path::PathBuf::from)
        .collect()
}

/// Svuota la cartella di compilazione (meson non configurato o da rifare) tenendo il segno
/// di chi l'ha compilata: senza, «Crea pacchetto» non riconoscerebbe la compilazione e
/// ricompilerebbe da capo (e con «Automatico» non saprebbe con quale contenitore). Restano
/// anche le correzioni della distro, che altrimenti si scaricherebbero di nuovo.
fn wipe_keeping_origin(build: &std::path::Path) {
    for e in std::fs::read_dir(build).into_iter().flatten().flatten() {
        let name = e.file_name();
        if name == ".origine" || name == builddep::PATCHES_DIR {
            continue;
        }
        let _ = if e.file_type().is_ok_and(|t| t.is_dir()) { cleanup::remove_tree(&e.path()) } else { std::fs::remove_file(e.path()) };
    }
    let _ = std::fs::remove_dir(build); // solo se è vuota
}

/// Spiegazione delle librerie troppo vecchie; nessuna se si passa a un'altra base.
fn explain_too_old(list: &[versions::TooOld]) -> Vec<String> {
    if SWITCHING.load(Ordering::SeqCst) {
        return vec![];
    }
    versions::explain(list, container::inside())
}

/// Base chiesta dall'app nel contenitore (vedi `switch_base`), letta dall'app sul sistema.
static BASE_SWITCH: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

fn take_base_switch() -> Option<String> {
    BASE_SWITCH.lock().ok().and_then(|mut p| p.take())
}

/// Nel contenitore: è stato chiesto di passare a un'altra base (niente altre spiegazioni).
static SWITCHING: AtomicBool = AtomicBool::new(false);

/// Elenco dei pacchetti già aggiornato in questo lavoro nel contenitore.
static APT_REFRESHED: AtomicBool = AtomicBool::new(false);

/// Come si avvia un pacchetto installato.
enum Launcher {
    Desktop(PathBuf),
    Terminal(PathBuf),
}

/// Il file .desktop installato dal pacchetto, altrimenti il suo programma in bin (da terminale).
fn installed_launcher(name: &str) -> Option<Launcher> {
    let files = installed::files(name);
    if let Some(d) = files
        .iter()
        .find(|f| f.contains("/share/applications/") && f.ends_with(".desktop"))
    {
        return Some(Launcher::Desktop(PathBuf::from(d)));
    }
    let bins: Vec<&String> = files
        .iter()
        .filter(|f| f.contains("/bin/") && std::path::Path::new(f).is_file())
        .collect();
    bins.iter()
        .find(|f| f.rsplit('/').next() == Some(name))
        .or_else(|| bins.first())
        .map(|f| Launcher::Terminal(PathBuf::from(f.as_str())))
}

/// L'icona del .desktop presa dai file del pacchetto: SVG, altrimenti il PNG più grande.
fn installed_icon(name: &str, desktop: &Path) -> Option<gtk::gio::Icon> {
    let text = std::fs::read_to_string(desktop).ok()?;
    let icon = text.lines().find_map(|l| l.strip_prefix("Icon="))?.trim().to_string();
    let of_icon = |f: &String, ext: &str| Path::new(f).file_name().is_some_and(|n| n.to_string_lossy() == format!("{icon}.{ext}"));
    let files = installed::files(name);
    let size = |f: &String| std::fs::metadata(f).map(|m| m.len()).unwrap_or(0);
    let file = files.iter().find(|f| of_icon(f, "svg")).or_else(|| files.iter().filter(|f| of_icon(f, "png")).max_by_key(|f| size(f)))?;
    Some(gtk::gio::FileIcon::new(&gtk::gio::File::for_path(file)).upcast())
}

/// Nel contenitore «PC pulito»: prova l'AppImage e scrive l'esito in `result_dir/esito`
/// («ok», «da-guardare», «non-parte» oppure «mancano» con i moduli, uno per riga).
fn clean_mode(appimage: &Path, reference: &Path, result_dir: &Path) -> glib::ExitCode {
    use std::io::Write;
    let (tx, rx) = channel();
    let ctx = Ctx::new(tx, Arc::new(AtomicBool::new(false)));
    let printer = std::thread::spawn(move || {
        let mut out = std::io::stdout();
        for m in rx {
            if let Msg::Line(l) = m {
                let _ = writeln!(out, "│ {l}");
                let _ = out.flush();
            }
        }
    });
    let (text, code) = match package::read_clean_reference(reference) {
        None => ("errore\n".to_string(), 3u8),
        Some((_, gui, mods)) => match package::clean_check(appimage, gui, &mods, &ctx) {
            package::Clean::Ok if package::UNSEEN.load(Ordering::SeqCst) => ("da-guardare\n".to_string(), 0),
            package::Clean::Ok => ("ok\n".to_string(), 0),
            package::Clean::Fail => ("non-parte\n".to_string(), 1),
            // Si avvia: il passo riesce, l'avviso lo scrive l'app fuori dall'esito.
            package::Clean::Missing(m) => (format!("mancano\n{}\n", m.join("\n")), 0),
        },
    };
    drop(ctx);
    let _ = printer.join();
    let _ = std::fs::write(result_dir.join("esito"), text);
    glib::ExitCode::from(code as i32)
}

/// Dopo un lavoro nel contenitore: ogni AppImage creata (riferimento lasciato dalla prova
/// nel contenitore) si avvia anche su un «PC pulito». Ritorna false se non parte.
fn clean_pc_checks(since: std::time::SystemTime, steps: &[Step], ctx: &Ctx) -> bool {
    let dir = container::base_cache().join("app").join("prova-pulita");
    let Ok(rd) = std::fs::read_dir(&dir) else { return true };
    let refs: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "moduli"))
        .filter(|p| {
            std::fs::metadata(p)
                .and_then(|m| m.modified())
                .is_ok_and(|t| t >= since)
        })
        .collect();
    let mut all_ok = true;
    for r in refs {
        let Some((appimage, _, _)) = package::read_clean_reference(&r) else {
            let _ = std::fs::remove_file(&r);
            continue;
        };
        // AppImage di un altro lavoro in corso nello stesso momento: la prova la fa lui.
        let folder = appimage.parent().map(|p| p.display().to_string()).unwrap_or_default();
        if !steps.iter().any(|s| s.args.iter().any(|a| a.contains(&folder))) {
            continue;
        }
        if !appimage.is_file() {
            let _ = std::fs::remove_file(&r);
            continue;
        }
        let result_dir = container::cache().join("tmp").join(format!(
            "prova-pulita-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&result_dir);
        if std::fs::create_dir_all(&result_dir).is_err() {
            continue;
        }
        // Il riferimento va accanto all'esito (la cartella condivisa può cambiare).
        let reference = result_dir.join("riferimento");
        let copied = std::fs::copy(&r, &reference).is_ok();
        let _ = std::fs::remove_file(&r);
        if !copied {
            continue;
        }
        ctx.line("");
        ctx.line("▶ Prova su un PC pulito: la stessa distro senza strumenti di sviluppo né librerie extra");
        let steps = match container::clean_steps(&appimage, &reference, &result_dir) {
            Ok(s) => s,
            Err(e) => {
                ctx.line(format!("  ⚠ Prova su un PC pulito non possibile: {e}"));
                continue;
            }
        };
        let _ = run_steps(&steps, ctx);
        let esito = std::fs::read_to_string(result_dir.join("esito")).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&result_dir);
        let mut lines = esito.lines();
        let name = appimage
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        match lines.next() {
            Some("ok") => ctx.line(format!(
                "✔ {name}: provata anche su un PC pulito, si avvia e carica tutti i suoi moduli"
            )),
            Some("da-guardare") => ctx.line(format!(
                "⚠ {name}: creata e provata anche su un PC pulito, ma la finestra qui non si è vista (il motivo è scritto sopra): controlla che si apra sul tuo PC."
            )),
            Some("mancano") => {
                let m: Vec<&str> = lines.filter(|l| !l.trim().is_empty()).collect();
                ctx.line(format!(
                    "⚠ {name}: sul PC pulito si avvia, ma non carica {} moduli che nel contenitore \
                     carica ({}). Alcune funzioni potrebbero mancare: guarda la «Diagnosi».",
                    m.len(),
                    m.join(", ")
                ));
            }
            Some("non-parte") => {
                all_ok = false;
                ctx.line(format!(
                    "✘ {name}: sul PC pulito NON si avvia (nel contenitore sì). Le righe sopra \
                     con «│» dicono cosa manca."
                ));
            }
            _ => ctx.line(format!(
                "⚠ {name}: la prova su un PC pulito non è riuscita a partire (righe sopra)."
            )),
        }
    }
    all_ok
}

/// Lavoro senza finestra, dentro il contenitore Debian: strumenti, dipendenze,
/// compilazione e AppImage. Il log va sull'uscita standard, che l'app sul sistema mostra.
fn headless(h: container::Headless) -> glib::ExitCode {
    use std::io::Write;
    let (tx, rx) = channel();
    let ctx = Ctx::new(tx, Arc::new(AtomicBool::new(false)));
    let printer = std::thread::spawn(move || {
        let mut out = std::io::stdout();
        let mut switching = false;
        for m in rx {
            match m {
                // «│» a sinistra: si vede nel log che la riga viene dal contenitore.
                Msg::Line(l) => {
                    switching |= l.starts_with(container::SWITCH_LINE);
                    let _ = writeln!(out, "│ {l}");
                    let _ = out.flush();
                }
                // Barre di avanzamento: riscritte con «\r», l'app fuori le segue.
                Msg::Partial(l) => {
                    let _ = write!(out, "│ {l}\r");
                    let _ = out.flush();
                }
                _ => {}
            }
        }
        switching
    });
    // Pacchetti installati durante il lavoro? Lo si capisce dalla data del database di dpkg
    // e lo si segna in una cartella condivisa: la chiusura non deve confrontare tutto il
    // contenitore (podman diff è lento) per saperlo.
    // /tmp è una cartella del PC montata qui: come ogni /tmp deve essere 1777, altrimenti apt
    // (che lavora anche come utente _apt) non ci può scrivere. Vale anche per le versioni
    // dell'app che la creavano con i permessi della umask.
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions("/tmp", std::fs::Permissions::from_mode(0o1777));
    }
    container::save_space();
    // «/» del contenitore sta nel disco delle immagini di podman, il progetto può stare altrove.
    let free = {
        let dir = h.dir.clone();
        move || [std::path::Path::new("/"), &dir].iter().filter_map(|p| cleanup::free_space(p)).min().unwrap_or(u64::MAX)
    };
    let gb = |b: u64| format!("{:.1} GB", b as f64 / 1e9).replace('.', ",");
    if free() < 4_000_000_000 {
        ctx.line(format!(
            "⚠ Sul disco restano solo {}: per un programma grande ne servono 5 o più. Per liberarne: scheda «Spazio e pulizia».",
            gb(free())
        ));
    }
    let net_start = runner::net_received().unwrap_or(0);
    let packages_start = installed_packages_size();
    let notes = ctx.clone();
    let dpkg_status = || std::fs::metadata("/var/lib/dpkg/status").and_then(|m| m.modified()).ok();
    let status_before = dpkg_status();
    let mut work_dir = h.dir.clone();
    let mut sys = h.sys;
    // Pacchetto chiesto dall'app fuori: AppImage, oppure .deb/.rpm per la distro del contenitore.
    let fmt = match container::requested_format().as_str() {
        "deb" => Format::Deb,
        "rpm" => Format::Rpm,
        _ => Format::AppImage,
    };
    let ok = {
        let ctx = ctx;
        let pm = pkgmgr::current();
        // Una compilazione fatta prima sul sistema userebbe le sue librerie: si riparte da zero.
        // Una fatta qui nel contenitore invece si riprende.
        // «Solo il pacchetto» ha senso solo se qui c'è già una compilazione del contenitore.
        let reusable = resume::is_container_build(&h.dir, h.sys);
        if resume::claim_build_dir(&h.dir, h.sys, true) {
            ctx.line("  La cartella era stata compilata altrove (sul sistema o con un altro contenitore): ricomincio da capo.");
        }
        let package_only = h.package_only && reusable;
        if h.package_only && !reusable {
            ctx.line(
                "⚠ Nel contenitore non c'è una compilazione da riusare (quella nella cartella è \
                 stata fatta sul sistema): compilo qui da capo, con le librerie del contenitore.",
            );
        }
        // Prima l'indice (dagli elenchi già nell'immagine), poi l'aggiornamento dei pacchetti.
        // Elenchi dei pacchetti conservati tra un lavoro e l'altro: si riscaricano solo se
        // vecchi di qualche ora. Poi l'indice delle dipendenze, se gli elenchi sono più nuovi.
        let lists_ok = if pm != pkgmgr::Pm::Apt {
            // dnf e zypper aggiornano da soli i metadati scaduti.
            true
        } else if container::apt_lists_fresh() {
            ctx.line("  Elenco dei pacchetti aggiornato da poco: non lo riscarico.");
            true
        } else {
            ctx.line("▶ Contenitore: aggiorno l'elenco dei pacchetti");
            let ok = run_steps(&[container::apt_update_step()], &ctx);
            APT_REFRESHED.store(true, Ordering::SeqCst);
            ok
        };
        prepare_index(pm, &ctx);
        lists_ok
            && install_for_build(
                // podman serve solo fuori dal contenitore.
                pm.tools(&[h.sys], Some(fmt))
                    .into_iter()
                    .filter(|p| p != "podman")
                    .collect(),
                "Strumenti di compilazione",
                &ctx,
            ) != Some(false)
            && if package_only {
                // Le librerie di sviluppo servono anche per il pacchetto (linuxdeploy):
                // si reinstallano dalla cache, senza ricompilare.
                ctx.line("▶ Solo il pacchetto: installo le dipendenze, senza ricompilare");
                let declared = prescan::declared(&h.dir, h.sys);
                let missing = prescan::missing(&declared, pm);
                install_for_build(
                    chosen_packages(&deps::resolve(&missing)),
                    "Installazione delle dipendenze del progetto",
                    &ctx,
                ) != Some(false)
            } else {
                auto_build(&h.dir, h.sys, &ctx, h.resume) || {
                    let other = OTHER_SYSTEM.lock().unwrap().take();
                    let by_distro = other.is_some();
                    other.or_else(|| second_system(&h.dir, h.sys)).is_some_and(|o| {
                        ctx.line("");
                        ctx.line(if by_distro {
                            format!(
                                "▶ {} compila questa stessa versione con {} invece di {}: riparto così.",
                                versions::distro_name(),
                                o.label(),
                                sys.label()
                            )
                        } else {
                            format!("▶ La configurazione con {} non riesce, ma il progetto ha anche {}: riparto con quello.", sys.label(), o.label())
                        });
                        sys = o;
                        let _ = std::fs::remove_dir_all(h.dir.join(detect::BUILD_DIR));
                        resume::claim_build_dir(&h.dir, sys, true);
                        install_for_build(pm.tools(&[sys], None), "Strumenti di compilazione", &ctx) != Some(false)
                            && auto_build(&h.dir, sys, &ctx, false)
                    })
                } || {
                    PATCHES_WANTED.load(Ordering::SeqCst)
                        && !SWITCHING.load(Ordering::SeqCst)
                        && !newer::NOWHERE.load(Ordering::SeqCst)
                        && source::working_copy(&h.dir, &ctx).is_some_and(|d| {
                            work_dir = d;
                            resume::claim_build_dir(&work_dir, sys, true);
                            auto_build(&work_dir, sys, &ctx, false)
                        })
                } || {
                    switch_after_failure(&ctx);
                    false
                }
            }
            && {
                let meta = package::Meta { name: h.name.clone(), version: h.version.clone(), ..Default::default() };
                let pack = |dir: &std::path::Path| create_package(dir, sys, fmt, &meta, &h.out, false, &ctx);
                pack(&work_dir) || {
                    if package::NEEDS_NEWER.load(Ordering::SeqCst) {
                        switch_after_failure(&ctx);
                    }
                    // Compila ma non parte: la distro gli dice dove cercare i suoi dati, o usa altre
                    // opzioni. Si ricompila come fa lei.
                    !SWITCHING.load(Ordering::SeqCst)
                        && !ctx.cancel.load(Ordering::SeqCst)
                        && package::LAUNCH_FAILED.load(Ordering::SeqCst)
                        && {
                            let mut options = package::suggested_options(sys);
                            if !options.is_empty() {
                                ctx.line("");
                                ctx.line(format!("▶ Il programma stesso dice con quale opzione va compilato: ricompilo con {}", options.join(" ")));
                            }
                            let twice = bundled::system_copies(&work_dir, sys, &package::last_libraries());
                            if !twice.is_empty() {
                                ctx.line("");
                                ctx.line(format!(
                                    "▶ Nel programma ci sono due copie della stessa libreria, la sua e quella della distro: ricompilo usando solo quella della distro ({}).",
                                    twice.join(" ")
                                ));
                                options.extend(twice);
                            }
                            (!options.is_empty()
                                || !OPTIONS_READ.load(Ordering::SeqCst)
                                    && distro_options(builddep::current().as_ref(), &work_dir, sys, &mut options, &ctx)) && {
                                *OTHER_SYSTEM.lock().unwrap() = None;
                                if let Ok(mut o) = START_OPTIONS.lock() {
                                    *o = options;
                                }
                                reset_configuration(&work_dir, sys);
                                if matches!(sys, BuildSystem::Autotools | BuildSystem::Autogen) {
                                    // Le definizioni cambiate non bastano a make per ricompilare.
                                    let _ = run_steps(&[Step::user("Pulizia della compilazione precedente", "make", vec!["clean".into()], Some(work_dir.clone()))], &ctx);
                                }
                                auto_build(&work_dir, sys, &ctx, false) && pack(&work_dir)
                            }
                        }
                } || {
                    !SWITCHING.load(Ordering::SeqCst)
                        && !ctx.cancel.load(Ordering::SeqCst)
                        && package::LAUNCH_FAILED.load(Ordering::SeqCst)
                        && PATCHES_UNUSED.load(Ordering::SeqCst)
                        && {
                            // Compila ma non parte, e la distro ha correzioni per questa stessa
                            // versione: spesso riguardano proprio l'avvio.
                            PATCHES_WANTED.store(true, Ordering::SeqCst);
                            let ready = source::is_ours(&work_dir)
                                || source::working_copy(&h.dir, &ctx).is_some_and(|d| {
                                    work_dir = d;
                                    resume::claim_build_dir(&work_dir, sys, true);
                                    true
                                });
                            ready && auto_build(&work_dir, sys, &ctx, false) && pack(&work_dir)
                        }
                        || {
                            if package::SOURCE_BUG.load(Ordering::SeqCst) {
                                switch_after_failure(&ctx);
                            }
                            false
                        }
                }
            }
    };
    if !ok && !SWITCHING.load(Ordering::SeqCst) && free() < 300_000_000 {
        notes.line("");
        notes.line(format!("✘ Il disco è pieno (restano {}): libera spazio nella scheda «Spazio e pulizia» e riprova.", gb(free())));
    }
    drop(notes);
    remove_fake_git(&h.dir);
    let built = cleanup::size_of(&work_dir);
    if work_dir != h.dir {
        let _ = std::fs::remove_dir_all(&work_dir);
    }
    // Se si passa a un'altra base, le dipendenze di questa non serviranno più: salvarle nella
    // sua immagine costerebbe tempo e spazio per niente.
    if let Some(n) = runner::net_received() {
        println!("│ ⬇ Scaricati da internet in tutto il lavoro nel contenitore: {}", cleanup::human(n.saturating_sub(net_start)));
    }
    println!(
        "│ 💾 Spazio usato dal lavoro: {} tra sorgenti e file compilati, {} di dipendenze installate",
        cleanup::human(built),
        cleanup::human(installed_packages_size().saturating_sub(packages_start))
    );
    let switching = printer.join().unwrap_or(false);
    if !switching && dpkg_status() != status_before {
        container::mark_new_deps(ok);
    }
    if ok {
        glib::ExitCode::SUCCESS
    } else {
        glib::ExitCode::FAILURE
    }
}

/// Spazio dei pacchetti installati, come lo dichiara dpkg. Zero dove dpkg non c'è.
fn installed_packages_size() -> u64 {
    let status = std::fs::read_to_string("/var/lib/dpkg/status").unwrap_or_default();
    status.lines().filter_map(|l| l.strip_prefix("Installed-Size: ")?.trim().parse::<u64>().ok()).sum::<u64>() * 1024
}

/// Indice locale «file → pacchetto»: scarica gli elenchi se mancano (una volta sola, con la
/// password) e ricrea l'indice quando gli elenchi sono più recenti.
fn prepare_index(pm: pkgmgr::Pm, ctx: &Ctx) {
    let Some(setup) = index::setup_cmd(pm) else {
        return; // dnf e zypper risolvono da soli pkgconfig() e cmake()
    };
    if index::wants_download(pm) {
        ctx.line(format!(
            "  Scarico l'elenco dei file dei pacchetti della distribuzione (da 55 a 80 MB circa, \
             solo l'architettura del sistema; poi ogni {} giorni)",
            index::max_age_days()
        ));
        // Nel contenitore in fila con gli altri lavori, che usano gli stessi elenchi.
        let cmd = [pkgmgr::apt_lock_prefix(), setup].concat();
        run_steps(
            &[Step::root("Elenco dei file dei pacchetti", cmd, None)],
            ctx,
        );
        index::confirm(pm);
    }
    if index::has_sources(pm) && !index::is_fresh(pm) {
        ctx.line("  Creo l'indice delle dipendenze… (una volta sola, poi la ricerca è istantanea)");
        let t = std::time::Instant::now();
        match index::build(pm) {
            Ok(n) => ctx.line(format!(
                "  Indice pronto: {n} voci in {:.1} s",
                t.elapsed().as_secs_f32()
            )),
            Err(e) => ctx.line(format!("  ⚠ Indice non creato: {e}")),
        }
    }
    // Indice dei sorgenti della distro (Build-Depends), se gli elenchi sono più nuovi.
    if pm == pkgmgr::Pm::Apt {
        let idx = builddep::index_path();
        let lists = builddep::sources_lists();
        let stale = !lists.is_empty() && !(idx.exists() && index::signature_matches(&idx, &lists));
        if stale {
            match builddep::build_index() {
                Ok(n) => ctx.line(format!("  Elenco dei sorgenti della distro pronto: {n} programmi")),
                Err(e) => ctx.line(format!("  ⚠ Elenco dei sorgenti non creato: {e}")),
            }
        }
    }
}

/// Il programma come lo chiama la distro e la versione che si sta compilando: serve a sapere
/// quale altra base lo compila già (vedi [`switch_after_failure`]).
static PROGRAM: std::sync::Mutex<Option<(String, String)>> = std::sync::Mutex::new(None);

/// Dipendenze dall'elenco ufficiale della distro: se il progetto è pacchettizzato da
/// Debian/Ubuntu (o Fedora/openSUSE) si installa in un colpo tutto ciò che la distro usa per
/// compilarlo. Vale per qualsiasi progetto e sistema di compilazione; quello che manca
/// ancora lo trovano la lettura dei file del progetto e, in ultimo, gli errori.
fn install_distro_builddeps(dir: &std::path::Path, sys: BuildSystem, ctx: &Ctx) -> Option<builddep::SrcPkg> {
    let pm = pkgmgr::current();
    let (name, version) = detect::guess_name_version(dir, sys);
    let folder = dir
        .file_name()
        .map(|f| f.to_string_lossy().to_string())
        .unwrap_or_default();
    let (folder_name, _) = detect::guess_name_version(std::path::Path::new(&folder), BuildSystem::Makefile);
    let mut names = builddep::name_candidates(&name);
    for n in detect::declared_names(dir).iter().chain([&folder_name]).flat_map(|n| builddep::name_candidates(n)) {
        if !names.contains(&n) {
            names.push(n);
        }
    }
    // Archivi scaricati: anche i nomi delle cartelle che contengono il progetto (archivi
    // «tutto in uno», o «nome_versione.orig» delle distro), dopo quelli del progetto.
    let root = source::cache_dir().join("sorgenti");
    for anc in dir.ancestors().skip(1).take_while(|a| a.starts_with(&root) && *a != root) {
        let f = anc.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
        let f = f.trim_end_matches(".orig");
        let f = f.split_once('_').map_or(f, |(n, _)| n);
        if f == "copie" {
            continue;
        }
        let (n, _) = detect::guess_name_version(std::path::Path::new(f), BuildSystem::Makefile);
        for n in builddep::name_candidates(&n) {
            if !names.contains(&n) {
                names.push(n);
            }
        }
    }
    if !detect::optional_features() {
        ctx.line("  Elenco della distro non usato: le funzioni facoltative sono disattivate nelle Impostazioni.");
        return None;
    }
    if matches!(pm, pkgmgr::Pm::Dnf | pkgmgr::Pm::Zypper) {
        if let Some(cmd) = builddep::native_cmd(pm, &names) {
            ctx.line("▶ Dipendenze dall'elenco ufficiale della distro (se il programma è pacchettizzato)");
            let _ = run_steps(&[Step::root("Dipendenze della distro", cmd, None)], ctx);
        }
        return None;
    }
    if pm != pkgmgr::Pm::Apt {
        return None;
    }
    own_debian_builddeps(dir, pm, ctx);
    let mut urls: Vec<String> = Vec::new();
    urls.extend(updates::guess_origin(dir, &name));
    urls.extend(prescan::homepages(dir));
    let names = builddep::best_first(&names, &version);
    let src = builddep::find(&names, &urls);
    builddep::set_current(src.as_ref());
    *PROGRAM.lock().unwrap() = src.as_ref().map(|s| s.name.clone()).or_else(|| names.first().cloned()).map(|n| (n, version.clone()));
    let Some(src) = src else {
        ctx.line(format!(
            "  {} non ha un pacchetto di «{}»: uso le dipendenze scritte nel progetto.",
            versions::distro_name(),
            name
        ));
        return None;
    };
    let arch = dpkg_arch();
    let items = builddep::packages_from(&src.build_depends, &arch);
    let all: Vec<String> = items.iter().flatten().cloned().collect();
    let avail = pm.available(&all);
    let chosen: Vec<String> = items
        .iter()
        .filter_map(|alts| alts.iter().find(|a| avail.contains(a)).cloned())
        .collect();
    let distro_ver = builddep::upstream_version(&src.version);
    ctx.line(format!(
        "▶ Dipendenze dall'elenco ufficiale di {}: il programma «{}» (versione {}) richiede {} pacchetti",
        versions::distro_name(),
        src.name,
        distro_ver,
        chosen.len()
    ));
    let major = |v: &str| v.split('.').next().unwrap_or("").to_string();
    if !version.is_empty() && major(&version) != major(&distro_ver) {
        ctx.line(format!(
            "  Nota: il progetto è la versione {version}, la distro ha la {distro_ver}; quello che serve in più lo cerco dopo."
        ));
    }
    let chosen: Vec<String> = chosen.into_iter().filter(|p| !p.ends_with("-doc")).collect();
    let missing = pm.missing(&chosen);
    if missing.is_empty() {
        ctx.line("  Sono già tutti installati.");
    } else if install_for_build(missing, "Installazione delle dipendenze della distro", ctx) == Some(false) {
        ctx.line("  ⚠ Non tutte si sono installate: proseguo, quello che manca lo cerco dopo.");
    }
    Some(src)
}

/// Architettura dei pacchetti di Debian e Ubuntu («amd64»).
fn dpkg_arch() -> String {
    runner::capture("dpkg", &["--print-architecture"]).map(|s| s.trim().to_string()).unwrap_or_else(|| "amd64".into())
}

/// Build-Depends scritti dal progetto stesso nel suo debian/control (molti progetti, come
/// quelli di MX e Mint, lo tengono nei sorgenti): si installano quelli che la distro ha.
fn own_debian_builddeps(dir: &std::path::Path, pm: pkgmgr::Pm, ctx: &Ctx) {
    let Ok(text) = std::fs::read_to_string(dir.join("debian/control")) else { return };
    // Campi su più righe (le righe di continuazione iniziano con uno spazio).
    let mut deps = String::new();
    let mut inside = false;
    for l in text.lines() {
        if l.starts_with(' ') || l.starts_with('\t') {
            if inside {
                deps.push(' ');
                deps.push_str(l.trim());
            }
            continue;
        }
        inside = ["Build-Depends:", "Build-Depends-Arch:", "Build-Depends-Indep:"].iter().any(|k| l.starts_with(k));
        if inside {
            deps.push_str(", ");
            deps.push_str(l.split_once(':').map_or("", |(_, v)| v).trim());
        }
        if l.trim().is_empty() {
            break;
        }
    }
    let arch = dpkg_arch();
    let items = builddep::packages_from(deps.trim_start_matches(", "), &arch);
    if items.is_empty() {
        return;
    }
    let all: Vec<String> = items.iter().flatten().cloned().collect();
    let avail = pm.available(&all);
    let chosen: Vec<String> = items.iter().filter_map(|alts| alts.iter().find(|a| avail.contains(a)).cloned()).collect();
    let chosen: Vec<String> = chosen.into_iter().filter(|p| !p.ends_with("-doc")).collect();
    let missing = pm.missing(&chosen);
    ctx.line(format!(
        "▶ Dipendenze scritte dal progetto nel suo debian/control: {} pacchetti, {} da installare",
        chosen.len(),
        missing.len()
    ));
    if !missing.is_empty() && install_for_build(missing, "Installazione delle dipendenze del progetto", ctx) == Some(false) {
        ctx.line("  ⚠ Non tutte si sono installate: proseguo, quello che manca lo cerco dopo.");
    }
}

/// Nel contenitore: la distro ha correzioni per questa versione, ma la cartella è dell'utente.
/// Si riparte su una copia (vedi `headless`).
static PATCHES_WANTED: AtomicBool = AtomicBool::new(false);

/// La distro ha correzioni per questa versione del programma, e non sono state usate.
static PATCHES_UNUSED: AtomicBool = AtomicBool::new(false);

fn has_distro_patches(src: Option<&builddep::SrcPkg>, dir: &std::path::Path, sys: BuildSystem) -> bool {
    src.is_some_and(|s| !s.patches_url.is_empty() && builddep::same_upstream(&detect::guess_name_version(dir, sys).1, &s.version))
}

/// La distro compila questo programma con un altro sistema tra quelli del progetto (per esempio
/// qmake invece di CMake): si riparte con quello (vedi `headless`).
static OTHER_SYSTEM: std::sync::Mutex<Option<BuildSystem>> = std::sync::Mutex::new(None);

/// Il progetto ha due sistemi di compilazione e quello scelto non arriva nemmeno alla fine della
/// configurazione (spesso è quello che gli autori hanno abbandonato): l'altro, se c'è.
fn second_system(dir: &std::path::Path, sys: BuildSystem) -> Option<BuildSystem> {
    if !container::inside() || SWITCHING.load(Ordering::SeqCst) || PATCHES_WANTED.load(Ordering::SeqCst) {
        return None;
    }
    let build = dir.join(detect::BUILD_DIR);
    let configured = match sys {
        BuildSystem::CMake | BuildSystem::Meson => build.join("build.ninja").exists() || build.join("Makefile").exists(),
        BuildSystem::Autotools | BuildSystem::Autogen => dir.join("config.status").exists(),
        _ => true,
    };
    if configured {
        return None;
    }
    [BuildSystem::Meson, BuildSystem::CMake, BuildSystem::Autotools]
        .into_iter()
        .filter(|s| *s != sys && !(*s == BuildSystem::Autotools && sys == BuildSystem::Autogen))
        .find_map(|s| recipe::available(s, dir))
}

/// Variabili che la distro esporta mentre compila questo programma, da usare anche qui.
static DISTRO_ENV: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

/// Le opzioni della distro per questo programma sono già state lette.
static OPTIONS_READ: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Opzioni della distro da usare fin dall'inizio: senza, il programma compilava ma non partiva.
static START_OPTIONS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Le opzioni del compilatore sono cambiate: make terrebbe i file già compilati con quelle di prima.
fn clean_objects(dir: &std::path::Path, sys: BuildSystem, ctx: &Ctx) {
    if matches!(sys, BuildSystem::Makefile | BuildSystem::Autotools | BuildSystem::Autogen | BuildSystem::QMake) {
        let clean = "for d in . \"$0\"; do [ ! -f \"$d/Makefile\" ] || make -s -C \"$d\" clean >/dev/null 2>&1; done; true";
        let _ = run_steps(&[Step::user("Pulizia dei file già compilati (make clean)", "sh", vec!["-c".into(), clean.into(), detect::BUILD_DIR.into()], Some(dir.to_path_buf()))], ctx);
    }
}

/// Dopo un errore che le dipendenze non spiegano: opzioni di configurazione che la distro usa
/// per lo stesso programma e che qui non sono ancora state provate. Se la distro usa un altro
/// sistema di compilazione, lo segna in [`OTHER_SYSTEM`].
/// Restano le variabili d'ambiente in [`DISTRO_ENV`]. Vero se c'è qualcosa di nuovo da provare.
fn distro_options(src: Option<&builddep::SrcPkg>, dir: &std::path::Path, sys: BuildSystem, used: &mut Vec<String>, ctx: &Ctx) -> bool {
    OPTIONS_READ.store(true, Ordering::SeqCst);
    let Some(src) = src.filter(|s| !s.patches_url.is_empty()) else { return false };
    let Some(rules) = builddep::distro_rules(src, dir) else { return false };
    let r = recipe::parse(&rules, sys);
    let same_kind = |a: BuildSystem| a == sys || (a == BuildSystem::Autotools && sys == BuildSystem::Autogen);
    if let Some(other) = r.system.filter(|s| !same_kind(*s)) {
        if container::inside()
            && builddep::same_upstream(&detect::guess_name_version(dir, sys).1, &src.version)
            && let Some(other) = recipe::available(other, dir)
        {
            *OTHER_SYSTEM.lock().unwrap() = Some(other);
        }
        return false;
    }
    let mut options = recipe::known_options(r.options, sys, dir);
    let alsa = jack::prefer_alsa(&mut options, dir);
    let new: Vec<String> = options.into_iter().filter(|o| !used.contains(o)).collect();
    let env = recipe::exports(&rules);
    let fresh_env = !env.is_empty() && DISTRO_ENV.lock().is_ok_and(|e| *e != env);
    if !new.is_empty() || fresh_env {
        // Una cartella della distro nelle opzioni: i suoi dati servono anche nell'AppImage.
        if new.iter().any(|o| o.split_once('=').is_some_and(|(_, v)| v.starts_with("/usr/share/") && !v.contains("completion"))) {
            distro_data::WANTED.store(true, Ordering::SeqCst);
        }
        ctx.line("");
        ctx.line(format!(
            "▶ L'errore non dipende dalle dipendenze. {} compila questo programma con altre opzioni: le uso e riprovo ({}).",
            versions::distro_name(),
            new.iter().cloned().chain(env.iter().map(|(k, v)| format!("{k}={v}"))).collect::<Vec<_>>().join(" ")
        ));
    }
    if alsa && !new.is_empty() {
        ctx.line("  La distro sceglie l'audio JACK, che vuole un server acceso: i sorgenti sanno usare anche quello normale del PC (ALSA), uso questo.");
    }
    if let Ok(mut e) = DISTRO_ENV.lock() {
        *e = env;
    }
    let changed = !new.is_empty() || fresh_env;
    used.extend(new);
    changed
}

/// Le correzioni della distro valgono solo per la stessa versione del programma, e si
/// applicano solo a una cartella dell'app (archivio estratto, link, copia), mai a una
/// cartella dell'utente.
fn try_distro_patches(
    src: Option<&builddep::SrcPkg>,
    dir: &std::path::Path,
    sys: BuildSystem,
    ctx: &Ctx,
) -> bool {
    let Some(src) = src else { return false };
    if !has_distro_patches(Some(src), dir, sys) {
        return false;
    }
    if !source::is_ours(dir) {
        if container::inside() {
            PATCHES_WANTED.store(true, Ordering::SeqCst);
        } else {
            ctx.line("");
            ctx.line(format!(
                "  ℹ {} ha delle correzioni per questa versione di «{}», ma non le applico alla tua cartella. \
                 Per usarle, prepara il progetto dall'archivio o dal link: l'app lavorerà su una sua copia.",
                versions::distro_name(),
                src.name
            ));
        }
        return false;
    }
    ctx.line("");
    ctx.line(format!(
        "▶ L'errore non dipende dalle dipendenze. {} compila questa stessa versione con alcune correzioni: le applico e riprovo.",
        versions::distro_name()
    ));
    PATCHES_UNUSED.store(false, Ordering::SeqCst);
    let patched = apply_patches(src, dir, sys, ctx);
    // Script del progetto che la distro esegue prima di compilare (dati da impacchettare,
    // file da generare) e che il sistema di compilazione non lancia da sé.
    let rules = std::fs::read_to_string(dir.join(detect::BUILD_DIR).join(builddep::PATCHES_DIR).join("debian/rules")).unwrap_or_default();
    let scripts = recipe::project_scripts(&rules, dir);
    for s in &scripts {
        let _ = run_steps(&[Step::user("Script del progetto usato dalla distro", "sh", vec!["-c".into(), s.clone()], Some(dir.to_path_buf()))], ctx);
    }
    patched || !scripts.is_empty()
}

/// La distro ha una versione un po' diversa del programma: delle sue correzioni si usano solo
/// quelle che nei file di compilazione riguardano proprio le librerie troppo nuove.
fn try_patches_about(src: Option<&builddep::SrcPkg>, libs: &[versions::TooNew], dir: &std::path::Path, sys: BuildSystem, ctx: &Ctx) -> bool {
    let Some(src) = src.filter(|s| !s.patches_url.is_empty()) else { return false };
    let names: Vec<String> = libs.iter().map(|t| t.what.clone()).collect();
    if !source::is_ours(dir) {
        if container::inside() {
            PATCHES_WANTED.store(true, Ordering::SeqCst);
        }
        return false;
    }
    let found = builddep::apply_patches_about(src, &names, dir);
    let Ok(list) = found else { return false };
    ctx.line(format!(
        "  ✔ {} compila la versione {} con una correzione per {}: vale anche qui, la applico ({}).",
        versions::distro_name(),
        src.version,
        names.join(", "),
        list.join(", ")
    ));
    regenerate_configure(&list, dir, sys, ctx);
    true
}

fn apply_patches(src: &builddep::SrcPkg, dir: &std::path::Path, sys: BuildSystem, ctx: &Ctx) -> bool {
    match builddep::apply_distro_patches(src, dir) {
        Ok(list) => {
            ctx.line(format!("  ✔ Correzioni applicate ({}): {}", list.len(), list.join(", ")));
            regenerate_configure(&list, dir, sys, ctx);
            true
        }
        Err(e) => {
            ctx.line(format!("  ⚠ Correzioni della distro non applicate: {e}."));
            false
        }
    }
}

/// Se le correzioni toccano i file di autoconf/automake, configure va rigenerato.
fn regenerate_configure(list: &[String], dir: &std::path::Path, sys: BuildSystem, ctx: &Ctx) {
    let touched_autotools = list.iter().any(|p| {
        std::fs::read_to_string(dir.join(detect::BUILD_DIR).join(builddep::PATCHES_DIR).join("debian/patches").join(p))
            .is_ok_and(|t| t.contains("configure.ac") || t.contains("Makefile.am") || t.contains(".m4"))
    });
    if touched_autotools && matches!(sys, BuildSystem::Autotools | BuildSystem::Autogen) {
        let _ = run_steps(&[Step::user("Rigenerazione di configure (autoreconf)", "autoreconf", vec!["-fi".into()], Some(dir.to_path_buf()))], ctx);
    }
}

/// Dopo un lavoro la memoria usata per il log e la diagnosi è libera, ma l'allocatore la tiene
/// per sé: la si restituisce al sistema.
fn give_back_memory() {
    #[cfg(target_env = "gnu")]
    // SAFETY: malloc_trim si può chiamare in ogni momento, da qualunque thread.
    unsafe {
        libc::malloc_trim(0);
    }
}

/// Riga da mostrare a schermo: quelle lunghissime (elenchi di file, comandi con centinaia di
/// opzioni) rallentano il riquadro e occupano memoria. Nel log salvato restano intere.
fn on_screen(line: &str) -> std::borrow::Cow<'_, str> {
    const MAX: usize = 4_000;
    if line.len() <= MAX {
        return line.into();
    }
    let mut cut = MAX;
    while !line.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}…", &line[..cut]).into()
}

/// Colore di una riga del log.
fn log_tag(line: &str) -> Option<&'static str> {
    if line.starts_with('✔') {
        Some("ok")
    } else if line.starts_with('✘')
        || line.starts_with('⛔')
        || line.contains("error:")
        || line.starts_with("E: ")
    {
        Some("err")
    } else if line.starts_with('▶') {
        Some("step")
    } else if line.starts_with("$ ") {
        Some("cmd")
    } else {
        None
    }
}

/// Fasi previste per un lavoro, per la barra (le altre si aggiungono se arrivano).
fn job_phases(job: Job, package: bool) -> &'static [progress::Phase] {
    use progress::Phase::*;
    match job {
        Job::Prepare => &[Prepare],
        Job::Tools | Job::Deps | Job::Resolve | Job::Remove | Job::SelfUpdate => &[Deps],
        Job::Install => &[Package],
        Job::Build | Job::BuildInstall if !package => &[Deps, Configure, Build],
        Job::Build | Job::BuildInstall => &[Deps, Configure, Build, Package],
    }
}

/// Legge i messaggi dei thread di lavoro. Le righe consecutive si passano a blocchi; il
/// prossimo giro è tra 60 ms se è arrivato qualcosa da poco, tra 500 ms se l'app è ferma.
fn pump_messages(app: App, rx: std::rc::Rc<Receiver<Msg>>, idle: u32) {
    let mut lines: Vec<String> = Vec::new();
    let mut n = 0;
    while let Ok(m) = rx.try_recv() {
        n += 1;
        match m {
            Msg::Line(l) => lines.push(l),
            other => {
                app.handle_lines(std::mem::take(&mut lines));
                app.handle(other);
            }
        }
        if n >= 20_000 {
            break; // lascia respirare l'interfaccia: il resto al prossimo giro
        }
    }
    app.handle_lines(lines);
    let idle = if n > 0 { 0 } else { idle.saturating_add(1) };
    // Circa 2 secondi senza messaggi: si rallenta.
    let delay = if idle > 30 { 500 } else { 60 };
    glib::timeout_add_local_once(Duration::from_millis(delay), move || {
        pump_messages(app, rx, idle)
    });
}

/// Compilazione con le dipendenze gestite dall'app:
/// 1. legge CMakeLists/meson.build/configure.ac/wscript e README/INSTALL, installa in un colpo
///    solo tutto ciò che manca;
/// 2. configura e compila; se manca altro, lo installa e riprova da sola.
fn auto_build(dir: &std::path::Path, sys: BuildSystem, ctx: &Ctx, resume: bool) -> bool {
    let pm = pkgmgr::current();
    if source::is_ours(dir) {
        let added = source::complete_qml_resources(dir);
        if !added.is_empty() {
            ctx.line(format!("▶ Il progetto usa dei componenti QML che ha dimenticato di includere: li aggiungo ({})", added.join(", ")));
        }
    }
    ctx.line(format!(
        "▶ Analisi delle dipendenze del progetto ({})",
        pm.label()
    ));
    let work = if resume { None } else { estimate::work(dir, sys) };
    if let Some(w) = work {
        let (time, space) = estimate::guess(w, detect::jobs_count());
        ctx.line(format!("⏱ Stima: {} file da compilare, {time} con {} lavori insieme (meno se già compilati in passato), più dipendenze e pacchetto. Spazio per i file compilati: circa {}.", w.files, detect::jobs_count(), cleanup::human(space)));
        if let Some(free) = cleanup::free_space(dir).filter(|f| *f < space + 2_000_000_000) {
            ctx.line(format!("⚠ Sul disco restano {}: potrebbero non bastare. Per liberarne: scheda «Spazio e pulizia».", cleanup::human(free)));
        }
    }
    prepare_index(pm, ctx);
    // Verifica preliminare: con «Automatico» si sceglie la base prima di scaricare le
    // dipendenze, se le versioni minime dichiarate dal progetto qui non ci sono.
    if !resume {
        let too_old = versions::precheck(dir, sys, pm);
        if !too_old.is_empty() && switch_for_old(&too_old, ctx) {
            return false;
        }
        if switch_for_runtime(dir, pm, ctx) {
            return false;
        }
    }
    let distro_src = if resume { None } else { install_distro_builddeps(dir, sys, ctx) };
    // Copia fatta apposta per le correzioni della distro: si applicano subito.
    PATCHES_UNUSED.store(has_distro_patches(distro_src.as_ref(), dir, sys), Ordering::SeqCst);
    let mut patches_tried = PATCHES_WANTED.swap(false, Ordering::SeqCst);
    if patches_tried && !try_distro_patches(distro_src.as_ref(), dir, sys, ctx) {
        // Copia fatta per una correzione che non è quella della distro per questa stessa versione
        // (gettext, librerie troppo nuove): la si applica quando l'errore si ripresenta.
        if has_distro_patches(distro_src.as_ref(), dir, sys) || !source::is_ours(dir) {
            return false;
        }
        patches_tried = false;
    }
    let mut limit_patches_tried = false;
    let mut options_tried = false;
    let mut old_headers_tried: Vec<String> = Vec::new();
    let mut newer_lib = NewerLibrary::default();
    let mut parts_tried = false;
    let mut elsewhere_tried = false;
    let mut cmake_rounds = 0;
    let (mut config_sub_done, mut git_done, mut aux_done) = (false, false, false);
    let mut locale_done = false;
    let mut clang_done = false;
    let declared = prescan::declared(dir, sys);
    // Versioni minime: se la distro offre librerie troppo vecchie nessun pacchetto aiuta,
    // meglio dirlo subito che dopo aver scaricato centinaia di MB.
    let mut too_old = versions::precheck(dir, sys, pm);
    // Nel contenitore le librerie troppo vecchie si aggiornano compilando quelle più nuove.
    let mut newer_tries: Vec<(String, usize)> = Vec::new();
    let mut tool_tries: Vec<String> = Vec::new();
    if !too_old.is_empty() && newer_libs(&too_old, &mut newer_tries, ctx) {
        too_old = versions::precheck(dir, sys, pm);
    }
    if SWITCHING.load(Ordering::SeqCst) {
        return false;
    }
    // Quello scritto nei file CMake può riguardare una parte facoltativa, o una libreria della
    // distro che ha solo lo stesso nome (OSL in Blender): nel contenitore, con le dipendenze già
    // installate, la configurazione lo dice in pochi secondi.
    if !too_old.is_empty() && container::inside() && sys == BuildSystem::CMake {
        ctx.line(format!(
            "  ⚠ Forse troppo vecchie qui: {}. Se servono davvero lo dirà la configurazione.",
            too_old.iter().map(|t| t.what.as_str()).collect::<Vec<_>>().join(", ")
        ));
        too_old.clear();
    }
    if !too_old.is_empty() {
        for l in explain_too_old(&too_old) {
            ctx.line(l);
        }
        return false;
    }
    let missing = prescan::missing(&declared, pm);
    let (mut readme_pkgs, sources) = readme::suggested_packages(dir, pm);
    // Istruzioni rimaste alla versione di Qt precedente: con le due insieme qmake sbaglierebbe.
    if sys == BuildSystem::QMake {
        let other = if detect::qmake_qt(dir) == 6 { "qt5" } else { "qt6" };
        readme_pkgs.retain(|p| !p.contains(other) && !(other == "qt5" && (p.starts_with("qtbase5") || p.starts_with("qttools5"))));
    }
    for src in &sources {
        ctx.line(format!("  dal README → {src}"));
    }
    ctx.line(format!(
        "  {} dipendenze dichiarate, {} mancanti; {} pacchetti consigliati dal README",
        declared.len(),
        missing.len(),
        readme_pkgs.len()
    ));
    let mut pkgs = chosen_packages(&deps::resolve(&missing));
    for p in readme_pkgs {
        if !pkgs.contains(&p) {
            pkgs.push(p);
        }
    }
    if install_for_build(pkgs, "Installazione delle dipendenze del progetto", ctx) == Some(false) {
        return false;
    }
    // Di nuovo con le librerie installate: ora pkg-config dà la versione esatta anche dove il
    // numero del pacchetto non si poteva confrontare (es. le librerie di ffmpeg).
    let too_old = versions::precheck(dir, sys, pm);
    if !too_old.is_empty() {
        for l in explain_too_old(&too_old) {
            ctx.line(l);
        }
        return false;
    }
    for l in detect::speedup_notes(sys) {
        ctx.line(l);
    }

    // Funzioni facoltative: dopo la prima configurazione riuscita si installano le librerie
    // che il progetto ha cercato senza trovarle (se la distro le ha) e si riconfigura una volta.
    let mut optional_pending = detect::optional_features() && !resume;
    let mut round = 0;
    let mut partial = false;
    let mut previous_found: Vec<deps::Missing> = Vec::new();
    // Opzioni di compatibilità per codice scritto per compilatori più vecchi.
    let (mut compat_c, mut compat_cxx): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    // Cartelle di intestazioni aggiunte a compilazione già iniziata (vedi [`more_includes`]).
    let mut late_includes: Vec<String> = Vec::new();
    // Standard C++ alzato con i compilatori di [`cxx_wrappers`]: (standard, cartella nel PATH).
    let mut cxx_std: Option<(u32, std::path::PathBuf)> = None;
    let mut dates_fixed = false;
    let mut qm_done = false;
    // Opzioni «--disable-X» proposte dal progetto per funzioni che questa distro non può avere.
    let mut disables: Vec<String> = bundled::other_release(dir, sys, &newer::os_release("VERSION_CODENAME"));
    if let Ok(o) = START_OPTIONS.lock() {
        disables.extend(o.iter().cloned());
    }
    if !disables.is_empty() && START_OPTIONS.lock().is_ok_and(|o| o.is_empty()) {
        ctx.line(format!("  Opzioni del progetto pensate per un'altra versione della distro, spente: {}", disables.join(" ")));
    }
    if sys == BuildSystem::CMake && !resume {
        for o in ownscript::cmake_options(dir, ctx) {
            if !disables.contains(&o) {
                disables.push(o);
            }
        }
    }
    if sys == BuildSystem::CMake && !resume && builddep::distro_qt() == Some(6) {
        let cmake = std::fs::read_to_string(dir.join("CMakeLists.txt")).unwrap_or_default();
        // Le regole della distro si scaricano solo se il progetto ha davvero quell'opzione.
        if !recipe::qt6_options(&cmake, &[]).is_empty() {
            let theirs = distro_src.as_ref().and_then(|s| builddep::distro_rules(s, dir)).map(|r| recipe::parse(&r, sys).options).unwrap_or_default();
            let new: Vec<String> = recipe::qt6_options(&cmake, &theirs).into_iter().filter(|o| !disables.contains(o)).collect();
            ctx.line(format!("  Il progetto usa Qt 5 se non si chiede altro; la distro lo compila con Qt 6, e qui ci sono quelle librerie: {}", new.join(" ")));
            disables.extend(new);
        }
    }
    // pip senza isolamento, con i moduli Python del sistema.
    let mut pip_system = false;
    // Rust più recente della distro (pacchetti cargo-1.NN), se quello predefinito è vecchio.
    let mut rust_dir: Option<std::path::PathBuf> = None;
    // Go più recente della distro (pacchetti golang-1.NN), se il progetto lo chiede.
    if sys == BuildSystem::Go {
        rust_dir = newer_go(dir, ctx);
    }
    // Progetto qmake: si è già provata l'altra versione di Qt?
    let mut qt_switched = false;
    // Cargo.lock non più valido (correzioni della distro, librerie cambiate): si aggiorna.
    let mut cargo_unlocked = false;
    let mut cargo_updated = false;
    // Progetto Rust con parti che non sono programmi per Linux: si compilano le altre.
    let mut cargo_partial = false;
    let mut go_generated = false;
    // setup.py vecchio senza «packages»: setuptools nuovo prova a indovinarli e si ferma.
    let mut py_no_discovery = false;
    let mut py_loose = false;
    // Librerie Python prese dalla distro invece che da pip.
    let mut py_drop: Vec<String> = Vec::new();
    let mut py_prebuild = false;
    // Librerie da collegare in più (simboli «undefined reference» definiti in librerie presenti).
    let mut link_libs: Vec<String> = Vec::new();
    // Opzioni e librerie aggiunte da un comando davanti al compilatore.
    let mut wrapped = false;
    loop {
        // Meson: una configurazione fallita lascia una cartella non valida. CMake: la cache
        // ricorderebbe le librerie «non trovate».
        let build = dir.join(detect::BUILD_DIR);
        match sys {
            BuildSystem::Meson if !build.join("meson-private/coredata.dat").exists() => {
                wipe_keeping_origin(&build);
            }
            BuildSystem::CMake if round > 0 => {
                let _ = std::fs::remove_file(build.join("CMakeCache.txt"));
            }
            BuildSystem::QMake if round > 0 => resume::clean_qmake(dir, false),
            _ => {}
        }
        ctx.take_output();
        let mut steps = if resume && round == 0 {
            detect::resume_steps(sys, dir)
        } else {
            detect::build_steps(sys, dir)
        };
        if !disables.is_empty() {
            for st in steps.iter_mut().filter(|s| s.title.starts_with("Configurazione")) {
                st.args.extend(disables.iter().cloned());
            }
        }
        if let Ok(e) = DISTRO_ENV.lock() {
            for st in steps.iter_mut() {
                st.env.extend(e.iter().cloned());
            }
        }
        if !compat_cxx.iter().any(|f| f.contains("ci-rtaudio5.h"))
            && let Some(f) = jack::rtaudio5_flag(dir)
        {
            ctx.line("  Il programma è scritto per RtAudio 5, qui c'è la 6 che numera i dispositivi audio in un altro modo: aggiungo un adattamento.");
            compat_cxx.push(f);
        }
        if !compat_c.is_empty() || !compat_cxx.is_empty() {
            add_compat_flags(&mut steps, sys, &compat_c, &gather_includes(dir, &compat_cxx));
        }
        if !link_libs.is_empty() {
            add_link_libs(&mut steps, sys, &link_libs);
        }
        if wrapped && let Some(bin) = wrap_compilers(dir, &compat_c, &compat_cxx, &link_libs) {
            for st in steps.iter_mut() {
                st.path_front.insert(0, bin.clone());
            }
        }
        if let Some((_, d)) = &cxx_std {
            for st in steps.iter_mut() {
                st.path_front.insert(0, d.clone());
            }
        }
        if cargo_unlocked {
            for st in steps.iter_mut() {
                st.args.retain(|a| a != "--locked");
            }
        }
        if let Some(d) = &rust_dir {
            for st in steps.iter_mut() {
                st.path_front.insert(0, d.clone());
            }
        }
        if cargo_partial {
            for st in steps.iter_mut() {
                st.args.push("--keep-going".into());
            }
        }
        if sys == BuildSystem::Python && builddep::known() {
            for st in steps.iter_mut() {
                st.env.push(("CI_PY_DISTRO".into(), "1".into()));
            }
        }
        if pip_system {
            for st in steps.iter_mut() {
                st.env.push(("CI_PIP_SISTEMA".into(), "1".into()));
            }
        }
        if py_no_discovery {
            for st in steps.iter_mut() {
                st.env.push(("CI_PY_SENZA_RICERCA".into(), "1".into()));
            }
        }
        if py_loose {
            for st in steps.iter_mut() {
                st.env.push(("CI_PY_VERSIONI".into(), "1".into()));
            }
        }
        if sys == BuildSystem::Python {
            if round == 0 && let Some(pkg) = distro_pyqt5(dir) {
                let pkgs = pkgmgr::current().missing(&[pkg]);
                if pkgs.is_empty() || install_missing(pkgs, "Installazione di PyQt5 della distro", ctx) != Some(false) {
                    py_drop.push("pyqt5".into());
                    py_drop.push("pyqt5-sip".into());
                }
            }
            for n in distro_python(dir) {
                if !py_drop.iter().any(|p| p.eq_ignore_ascii_case(n)) {
                    py_drop.push(n.to_string());
                }
            }
        }
        if !py_drop.is_empty() {
            for st in steps.iter_mut() {
                st.env.push(("CI_PY_TOGLI".into(), py_drop.join(" ")));
            }
        }
        if py_prebuild {
            for st in steps.iter_mut() {
                st.env.push(("CI_PY_PREPARA".into(), "1".into()));
            }
        }
        if !late_includes.is_empty() {
            let dirs = late_includes.join(":");
            for st in steps.iter_mut() {
                st.env.extend([("C_INCLUDE_PATH".into(), dirs.clone()), ("CPLUS_INCLUDE_PATH".into(), dirs.clone())]);
            }
        }
        let n_conf = steps
            .iter()
            .rposition(|s| s.title.starts_with("Configurazione"))
            .map_or(0, |i| i + 1);
        let started = std::time::SystemTime::now();
        let mut compiling = estimate::Stopwatch::start(ctx.paused.clone());
        let ok = if optional_pending && n_conf > 0 && n_conf < steps.len() {
            if run_steps(&steps[..n_conf], ctx) {
                // Solo dopo una configurazione riuscita: se la prima si ferma su altro (Blender con
                // il Python diverso), le funzioni facoltative restano da guardare.
                optional_pending = false;
                let conf_out = ctx.take_output();
                if install_optional(&conf_out, ctx) {
                    if sys == BuildSystem::CMake {
                        let _ = std::fs::remove_file(build.join("CMakeCache.txt"));
                    }
                    continue;
                }
                compiling = estimate::Stopwatch::start(ctx.paused.clone());
                run_steps(&steps[n_conf..], ctx)
            } else {
                false
            }
        } else {
            run_steps(&steps, ctx)
        };
        if ok {
            // Un giro ripreso a metà non dice quanto ci mette questo PC.
            if let Some(w) = work.filter(|_| !partial) {
                estimate::learn(w, compiling.seconds(), detect::jobs_count());
            }
            return true;
        }
        if cargo_partial && !ctx.cancel.load(Ordering::SeqCst) && package::has_programs(&dir.join("target/release")) {
            ctx.line("  Le parti che non sono per Linux restano fuori; i programmi compilati ci sono: continuo.");
            return true;
        }
        if ctx.cancel.load(Ordering::SeqCst) || round >= MAX_DEP_ROUNDS {
            return false;
        }
        round += 1;
        let output = ctx.take_output();
        partial |= output.iter().any(|l| l.starts_with("▶ Compilazione"));
        remove_empty_outputs(dir, started);
        // Il linker veloce non va con questo progetto: si toglie e si ricomincia la
        // configurazione (CMake e meson ricordano il linker scelto).
        if output.iter().any(|l| detect::linker_failure(l))
            && let Some(note) = detect::give_up_fast_linker()
        {
            ctx.line("");
            ctx.line(note);
            reset_configuration(dir, sys);
            continue;
        }
        // config.sub/config.guess di un vecchio progetto non conoscono questo PC: si mettono
        // quelli aggiornati della distro, come fanno i pacchetti ufficiali.
        if !config_sub_done && old_config_sub(&output) {
            config_sub_done = true;
            if refresh_config_sub(dir, ctx) {
                continue;
            }
        }
        if sys == BuildSystem::CMake && cmake_rounds < 6 {
            let new = old_cmake_options(&output, dir);
            // La seconda volta l'opzione è la stessa, ma il file include un modulo in più.
            let again = new.iter().any(|o| o.contains("PROJECT_INCLUDE"));
            let fresh: Vec<String> = new.into_iter().filter(|o| !disables.contains(o)).collect();
            if again || !fresh.is_empty() {
                cmake_rounds += 1;
                ctx.line("");
                ctx.line("▶ Il progetto è scritto per una versione di CMake più vecchia: riprovo con le opzioni di compatibilità.");
                disables.extend(fresh);
                reset_configuration(dir, sys);
                continue;
            }
        }
        if !aux_done {
            let names = missing_aux_files(&output);
            aux_done = !names.is_empty();
            if aux_done && add_aux_files(dir, &names, ctx) {
                continue;
            }
        }
        // automake pretende file di testo che gli autori creano solo quando pubblicano.
        if add_text_files(dir, &output, ctx) {
            continue;
        }
        if gettext_external(dir, &output, ctx) {
            continue;
        }
        // Uno strumento usa libclang, ma le intestazioni interne di Clang non ci sono.
        if !clang_done && deps::clang_headers_missing(&output) {
            clang_done = true;
            if add_clang_headers(ctx) {
                continue;
            }
        }
        // Un programma della compilazione vuole una lingua che nel contenitore non c'è.
        if !locale_done
            && let Some(l) = deps::wanted_locale(&output)
        {
            locale_done = true;
            if add_locale(&l, ctx) {
                continue;
            }
        }
        // La compilazione chiede la versione a git, ma l'archivio scaricato non ha la storia.
        if !git_done && git_wanted(&output) && !dir.join(".git").exists() {
            git_done = true;
            if fake_git(dir, ctx) {
                reset_configuration(dir, sys);
                continue;
            }
        }
        // Libreria più nuova di quella che il progetto accetta: chi compila questo programma per la
        // distro lo ha già adattato.
        let too_new = versions::too_new_from_log(&output);
        if !too_new.is_empty() {
            let what = |t: &versions::TooNew| format!("{} {} (qui c'è la {})", t.what, t.limit(), t.have);
            ctx.line("");
            ctx.line(format!("▶ Il progetto vuole {}: la libreria di {} è troppo nuova.", too_new.iter().map(what).collect::<Vec<_>>().join(", "), versions::distro_name()));
            // Il nome vecchio dato qui alla libreria nuova: le correzioni cercano quella con il suo
            // nome vero, e il resto (per esempio Vala) la vuole con lo stesso.
            forget_versioned_names(&too_new);
            if !patches_tried {
                patches_tried = true;
                if try_distro_patches(distro_src.as_ref(), dir, sys, ctx) {
                    reset_configuration(dir, sys);
                    continue;
                }
            }
            if !limit_patches_tried && !has_distro_patches(distro_src.as_ref(), dir, sys) {
                limit_patches_tried = true;
                if try_patches_about(distro_src.as_ref(), &too_new, dir, sys, ctx) {
                    reset_configuration(dir, sys);
                    continue;
                }
            }
            // Si riparte su una copia della cartella, dove le correzioni si possono applicare.
            if PATCHES_WANTED.load(Ordering::SeqCst) {
                return false;
            }
            let older = if container::inside() { newer::older_base_fitting(&too_new, ctx) } else { None };
            if let Some(b) = older.as_ref().filter(|_| container::may_switch()) {
                ctx.line(format!(
                    "{} {} [{}]: ha {} nella versione che il progetto accetta.",
                    container::SWITCH_LINE,
                    b.name,
                    b.key,
                    too_new.iter().map(|t| t.what.as_str()).collect::<Vec<_>>().join(", ")
                ));
                SWITCHING.store(true, Ordering::SeqCst);
                return false;
            }
            for l in versions::explain_new(&too_new, older.as_ref().map(|b| b.name.as_str())) {
                ctx.line(l);
            }
            return false;
        }
        // Versione troppo vecchia: con la versione trovata nel log è certo; senza («Package X
        // >= 2.0 not found») la libreria potrebbe solo mancare, quindi prima si prova a
        // installarla e si spiega solo se è già installata.
        let (too_old, maybe_old): (Vec<_>, Vec<_>) = versions::fatal_from_log(&output)
            .into_iter()
            .partition(|t| t.have.is_some());
        if !too_old.is_empty() {
            if newer_libs(&too_old, &mut newer_tries, ctx) {
                reset_configuration(dir, sys);
                continue;
            }
            ctx.line("");
            for l in explain_too_old(&too_old) {
                ctx.line(l);
            }
            return false;
        }
        // Nessuna versione dichiarata, ma il codice usa una libreria come si fa con le versioni nuove.
        if container::inside() {
            let mut headers: Vec<String> = output.iter().filter_map(|l| deps::library_header_note(l)).map(String::from).collect();
            headers.sort();
            headers.dedup();
            let mut old = if headers.is_empty() { vec![] } else { project_date(dir).map(|d| newer::older_than_project(&headers, d, ctx)).unwrap_or_default() };
            old.retain(|t| !old_headers_tried.contains(&t.what));
            if !old.is_empty() {
                old_headers_tried.extend(old.iter().map(|t| t.what.clone()));
                ctx.line("");
                ctx.line(format!(
                    "▶ Il codice del progetto usa {} come nelle versioni più nuove, e quella di {} è di almeno un anno prima: ne cerco una più recente.",
                    old.iter().map(|t| t.what.as_str()).collect::<Vec<_>>().join(", "),
                    versions::distro_name()
                ));
                if newer_libs(&old, &mut newer_tries, ctx) {
                    reset_configuration(dir, sys);
                    continue;
                }
                if SWITCHING.load(Ordering::SeqCst) {
                    return false;
                }
            }
        }
        // Il contrario: una libreria uscita dopo il progetto ha cambiato modo di essere usata.
        // Installare altre dipendenze non serve.
        if container::inside()
            && maybe_old.is_empty()
            && let Some((m, lib)) = api::mismatch(&output)
                .and_then(|m| project_date(dir).and_then(|d| newer::newer_than_project(&m.headers, d)).map(|lib| (m, lib)))
                .or_else(|| gone_header(&output))
        {
            if !patches_tried {
                patches_tried = true;
                if try_distro_patches(distro_src.as_ref(), dir, sys, ctx) {
                    reset_configuration(dir, sys);
                    continue;
                }
            }
            if !PATCHES_WANTED.load(Ordering::SeqCst) && newer_lib.next_patches(&m, &lib, dir, sys, ctx) {
                continue;
            }
            if !PATCHES_WANTED.load(Ordering::SeqCst) {
                newer_lib.other_base(&m, &lib, dir, ctx);
            }
            return false;
        }
        let explain_old = || {
            ctx.line("");
            for l in explain_too_old(&maybe_old) {
                ctx.line(l);
            }
        };
        // Ultima risorsa quando nessun pacchetto aiuta: le opzioni che il progetto stesso
        // propone per fare a meno di una funzione (vale per qualsiasi configure).
        let try_disable = |disables: &mut Vec<String>| -> bool {
            let conf_failed = output.iter().any(|l| {
                let l = l.trim_start_matches(['│', ' ']);
                l.starts_with("configure: error") || l.to_lowercase().contains("configuration failed")
            });
            let new: Vec<String> = deps::suggested_disables(&output)
                .into_iter()
                .filter(|f| !disables.contains(f))
                .collect();
            if !conf_failed || new.is_empty() {
                return false;
            }
            ctx.line("");
            ctx.line(format!(
                "▶ Alcune funzioni facoltative chiedono componenti che {} non ha. Come suggerisce il progetto, \
                 le disattivo ({}) e riconfiguro.",
                versions::distro_name(),
                new.join(" ")
            ));
            disables.extend(new);
            true
        };
        if drop_guilty_optional(&output, ctx) {
            reset_configuration(dir, sys);
            continue;
        }
        // Le librerie della distro vogliono un C++ più recente di quello scritto nel progetto.
        if let Some(n) = deps::wanted_cxx(&output)
            && cxx_std.as_ref().is_none_or(|(o, _)| n > *o)
            && let Some(d) = cxx_wrappers(n)
        {
            ctx.line("");
            ctx.line(format!(
                "▶ Il codice o una libreria usa C++{n}, ma il progetto chiede al compilatore uno standard più vecchio: riprovo con C++{n}."
            ));
            cxx_std = Some((n, d));
            let build = dir.join(detect::BUILD_DIR);
            let _ = std::fs::remove_file(build.join("CMakeCache.txt"));
            // Anche il compilatore trovato la prima volta («CMakeFiles/3.28.3»).
            for e in std::fs::read_dir(build.join("CMakeFiles")).into_iter().flatten().flatten() {
                if e.file_name().to_string_lossy().starts_with(|c: char| c.is_ascii_digit()) {
                    let _ = std::fs::remove_dir_all(e.path());
                }
            }
            if sys == BuildSystem::Meson {
                wipe_keeping_origin(&build);
            }
            continue;
        }
        // Codice per compilatori più vecchi: si riprova con le opzioni che usano le distro.
        let (c, cxx) = deps::compat_flags(&output);
        let new_c: Vec<String> = c.into_iter().filter(|f| !compat_c.contains(f)).collect();
        let new_cxx: Vec<String> = cxx.into_iter().filter(|f| !compat_cxx.contains(f)).collect();
        // Le opzioni ci sono già ma il progetto non le ascolta (Makefile con le sue CFLAGS): le
        // aggiunge un comando con il nome del compilatore, davanti a quello vero.
        let known_flags = !compat_c.is_empty() && {
            let (c, cxx) = deps::compat_flags(&output);
            (!c.is_empty() || !cxx.is_empty()) && new_c.is_empty() && new_cxx.is_empty()
        };
        let known_libs = !link_libs.is_empty() && {
            let syms = undefined_symbols(&output);
            let l = if syms.is_empty() { vec![] } else { libs_defining(&syms) };
            !l.is_empty() && l.iter().all(|l| link_libs.contains(l))
        };
        if !wrapped
            && (known_flags || known_libs)
            && matches!(sys, BuildSystem::Makefile | BuildSystem::Autotools | BuildSystem::Autogen | BuildSystem::QMake)
        {
            wrapped = true;
            ctx.line("");
            ctx.line("▶ Il progetto non usa le opzioni passate dall'esterno: le aggiungo direttamente al compilatore e riprovo.");
            clean_objects(dir, sys, ctx);
            continue;
        }
        if !new_c.is_empty() || !new_cxx.is_empty() {
            let mut all: Vec<String> = new_c.clone();
            all.extend(new_cxx.iter().filter(|f| !new_c.contains(f)).cloned());
            ctx.line("");
            ctx.line(format!(
                "▶ Il codice è scritto per compilatori più vecchi: riprovo con le opzioni di compatibilità ({}), come fanno le distro.",
                all.join(" ")
            ));
            compat_c.extend(new_c);
            compat_cxx.extend(new_cxx);
            clean_objects(dir, sys, ctx);
            // CMake e meson leggono le opzioni solo alla prima configurazione.
            let build = dir.join(detect::BUILD_DIR);
            let _ = std::fs::remove_file(build.join("CMakeCache.txt"));
            if sys == BuildSystem::Meson {
                wipe_keeping_origin(&build);
            }
            continue;
        }
        // pip prepara i progetti in un ambiente isolato, che non vede i moduli Python
        // installati dalla distro: se la preparazione cerca un modulo che non c'è, si riprova
        // senza isolamento (vale per i setup.py che importano strumenti di compilazione).
        let syms = undefined_symbols(&output);
        if !syms.is_empty() {
            let libs: Vec<String> = libs_defining(&syms).into_iter().filter(|l| !link_libs.contains(l)).collect();
            if !libs.is_empty() {
                ctx.line("");
                ctx.line(format!(
                    "▶ Al collegamento mancano funzioni che stanno in librerie già presenti ({}): le collego e riprovo.",
                    libs.iter().map(|l| format!("lib{l}")).collect::<Vec<_>>().join(", ")
                ));
                link_libs.extend(libs);
                let build = dir.join(detect::BUILD_DIR);
                let _ = std::fs::remove_file(build.join("CMakeCache.txt"));
                if sys == BuildSystem::Meson {
                    wipe_keeping_origin(&build);
                }
                continue;
            }
        }
        // File Go creati da un passo a parte (go:generate o Makefile): si esegue e si riprova.
        if sys == BuildSystem::Go
            && !go_generated
            && output.iter().any(|l| l.contains(": undefined: ") || l.contains("no matching files found") || l.contains("is not in std") || l.contains("no required module provides"))
        {
            go_generated = true;
            if go_generate(dir, ctx) {
                continue;
            }
        }
        // Firmware, moduli UEFI o codice per microcontrollori dentro lo stesso progetto: con
        // il compilatore per Linux non si possono compilare («no_std» con un gestore di panic).
        if sys == BuildSystem::Cargo
            && !cargo_partial
            && output.iter().any(|l| l.contains("lang item `panic_impl`") || l.contains("`#[panic_handler]` function required"))
        {
            cargo_partial = true;
            ctx.line("");
            ctx.line("▶ Una parte del progetto non è per Linux (firmware o avvio del PC): compilo le altre parti.");
            continue;
        }
        if sys == BuildSystem::Cargo && !cargo_unlocked && cargo_lock_stale(&output) {
            cargo_unlocked = true;
            ctx.line("");
            ctx.line("▶ Le versioni fissate in Cargo.lock non vanno più bene: lascio che cargo le aggiorni e riprovo.");
            continue;
        }
        // Se non basta, si aggiornano in Cargo.lock le librerie che cargo non riesce a scegliere.
        if sys == BuildSystem::Cargo && cargo_unlocked && !cargo_updated && cargo_lock_stale(&output) {
            cargo_updated = true;
            let crates = stale_crates(&output);
            let mut args = vec!["update".to_string()];
            for c in &crates {
                args.push("-p".into());
                args.push(c.clone());
            }
            ctx.line("");
            ctx.line(format!(
                "▶ Aggiorno in Cargo.lock {} e riprovo.",
                if crates.is_empty() { "tutte le librerie".to_string() } else { crates.join(", ") }
            ));
            if run_steps(&[Step::user("Aggiornamento di Cargo.lock", "cargo", args, Some(dir.to_path_buf()))], ctx) {
                continue;
            }
            // Nome ambiguo (più versioni della stessa libreria) o altro: si aggiorna tutto.
            if !crates.is_empty() {
                ctx.line("  Aggiorno tutte le librerie di Cargo.lock, restando nelle versioni compatibili.");
                if run_steps(&[Step::user("Aggiornamento di Cargo.lock", "cargo", vec!["update".into()], Some(dir.to_path_buf()))], ctx) {
                    continue;
                }
            }
        }
        if tools::fix(&output, &mut tool_tries, ctx) {
            reset_configuration(dir, sys);
            continue;
        }
        // «automake-1.15 is missing on your system»: make vuole rigenerare file che l'archivio ha
        // già, solo perché le date dicono che sono vecchi. Si aggiornano le date.
        if !dates_fixed
            && matches!(sys, BuildSystem::Autotools | BuildSystem::Autogen)
            && output.iter().any(|l| {
                let tool = ["automake", "aclocal", "autoconf", "autoheader"].iter().any(|t| l.contains(&format!("WARNING: '{t}")) || l.contains(&format!(": {t}")));
                tool && (l.contains("is missing") || l.contains("/missing: ") && l.contains("not found"))
            })
        {
            dates_fixed = true;
            touch_generated(dir);
            // Se a make manca uno dei file di partenza (tolto dalla distro) le date non bastano:
            // gli strumenti che rifarebbero file già pronti diventano comandi vuoti.
            if sys == BuildSystem::Autotools && dir.join("configure").exists() {
                disables.extend(["AUTOMAKE=:", "ACLOCAL=:", "AUTOCONF=:", "AUTOHEADER=:"].map(String::from));
                reset_configuration(dir, sys);
            }
            ctx.line("");
            ctx.line("▶ I file di configurazione del progetto sono già pronti ma sembrano vecchi: aggiorno le loro date e riprovo.");
            continue;
        }
        // «No rule to make target 'programma_it.qm'»: il progetto conta che le traduzioni di Qt
        // siano già state preparate a mano con lrelease.
        if !qm_done {
            let folders = untranslated(&output, dir);
            if !folders.is_empty() {
                qm_done = true;
                ctx.line("");
                ctx.line("▶ Mancano i file delle traduzioni di Qt (.qm): li preparo dai .ts del progetto e riprovo.");
                let tool = format!("/usr/lib/qt{}/bin/lrelease", if detect::qmake_qt(dir) == 6 { 6 } else { 5 });
                if !std::path::Path::new(&tool).exists() {
                    let pkgs = chosen_packages(&deps::resolve(&[deps::Missing::File(tool)]));
                    let _ = install_for_build(pkgs, "Installazione degli strumenti di traduzione di Qt", ctx);
                }
                let steps: Vec<Step> = folders
                    .into_iter()
                    .map(|d| {
                        Step::user("Traduzioni di Qt (lrelease)", "sh", vec!["-c".into(), "lrelease -silent *.ts || lrelease *.ts".into()], Some(d))
                            .prepend_path(PathBuf::from("/usr/lib/qt6/bin"))
                            .prepend_path(PathBuf::from("/usr/lib/qt5/bin"))
                    })
                    .collect();
                if run_steps(&steps, ctx) {
                    continue;
                }
            }
        }
        // Una libreria che il progetto compila da sé (ExternalProject) senza dirlo a ninja, che
        // vuole conoscere prima ogni file: make non lo pretende.
        if sys == BuildSystem::CMake
            && output.iter().any(|l| l.contains("ninja: error: ") && l.contains("missing and no known rule to make it"))
            && !detect::NO_NINJA.swap(true, Ordering::SeqCst)
        {
            let build = dir.join(detect::BUILD_DIR);
            for f in ["CMakeCache.txt", "build.ninja"] {
                let _ = std::fs::remove_file(build.join(f));
            }
            let _ = std::fs::remove_dir_all(build.join("CMakeFiles"));
            ctx.line("");
            ctx.line("▶ Ninja non accetta come il progetto prepara una sua parte: riprovo con make.");
            continue;
        }
        if output.iter().any(|l| l.contains("failed to read root of directory source: ")) && source::is_ours(dir) && drop_absent_vendor(dir) {
            ctx.line("");
            ctx.line("▶ Il progetto vuole le librerie Rust da una sua cartella, che in questi sorgenti non c'è: le prendo da crates.io e riprovo.");
            continue;
        }
        if sys == BuildSystem::Cargo && rust_dir.is_none() && rust_too_old(&output) {
            ctx.line("");
            ctx.line("▶ Il progetto (o una sua libreria) chiede un Rust più recente di quello predefinito della distro.");
            if let Some(d) = newer_rust(ctx) {
                rust_dir = Some(d);
                continue;
            }
            ctx.line(format!(
                "✘ {} non ha una versione di Rust più recente. Scegli una base del contenitore più nuova \
                 nelle Impostazioni, oppure installa Rust da rustup.rs.",
                versions::distro_name()
            ));
            return false;
        }
        if sys == BuildSystem::Python
            && !py_no_discovery
            && output.iter().any(|l| l.contains("Multiple top-level packages discovered") || l.contains("Multiple top-level modules discovered"))
        {
            py_no_discovery = true;
            ctx.line("");
            ctx.line("▶ Il setup.py è di un'epoca in cui bastavano gli script: dico a setuptools di non cercare altri moduli e riprovo.");
            continue;
        }
        if sys == BuildSystem::Python && !py_loose && pinned_failure(&output) {
            py_loose = true;
            ctx.line("");
            ctx.line("▶ Il progetto chiede versioni esatte e vecchie di alcune librerie Python, che non esistono per questo Python: accetto anche quelle più recenti e riprovo.");
            continue;
        }
        // Una libreria Python non si compila con pip, ma la distro ce l'ha già pronta.
        if sys == BuildSystem::Python
            && let Some((name, pkg)) = failed_requirement(&output).filter(|n| !py_drop.contains(n)).and_then(|n| {
                let low = n.to_lowercase().replace(['_', '.'], "-");
                let module = DISTRO_PYTHON.iter().find(|(d, _)| *d == low).map_or(low.as_str(), |(_, m)| m);
                let c = [format!("python3-{module}")];
                pkgmgr::current().available(&c).into_iter().next().map(|p| (n, p))
            })
        {
            ctx.line("");
            ctx.line(format!("▶ «{name}» non si compila con pip: uso quella della distro ({pkg}) e riprovo."));
            let pkgs = pkgmgr::current().missing(&[pkg]);
            if pkgs.is_empty() || install_missing(pkgs, "Installazione della libreria Python della distro", ctx) != Some(false) {
                py_drop.push(name);
                continue;
            }
        }
        if sys == BuildSystem::Python
            && !py_prebuild
            && dir.join("setup.py").is_file()
            && output.iter().any(|l| l.contains("error: package directory 'build") && l.contains("does not exist") || l.contains("error: can't copy 'build/"))
        {
            py_prebuild = true;
            ctx.line("");
            ctx.line("▶ Il setup.py prepara da sé una parte dei sorgenti: eseguo prima quella fase e riprovo.");
            continue;
        }
        if sys == BuildSystem::Python && !pip_system && pip_needs_system(&output) {
            pip_system = true;
            ctx.line("");
            ctx.line("▶ La preparazione del progetto Python usa moduli che pip non vede nel suo ambiente isolato: riprovo con quelli installati nel sistema.");
            continue;
        }
        if sys == BuildSystem::Makefile && detect::make_shell(dir).is_empty() && detect::wants_bash(&output) {
            let mark = dir.join(detect::BUILD_DIR);
            if std::fs::create_dir_all(&mark).is_ok() && std::fs::write(mark.join(detect::BASH_MARK), "").is_ok() {
                ctx.line("");
                ctx.line("▶ I comandi del Makefile sono scritti per bash: riprovo con bash al posto di sh.");
                continue;
            }
        }
        if link_old_paths(&output, ctx) || create_missing_includes(&output, ctx) {
            continue;
        }
        let mut found = deps::parse_log(&output);
        // La configurazione è passata e si è fermato il compilatore: le librerie facoltative già
        // cercate senza trovarle non sono la causa.
        if output.iter().any(|l| l.contains(": error: ") && !l.contains("configure: error: ")) {
            found.retain(|m| !matches!(m, deps::Missing::CMake(_) | deps::Missing::PkgConfig(_)) || !previous_found.contains(m));
        }
        // Il messaggio non dice cosa manca in un modo riconoscibile: lo si legge nel controllo.
        if found.is_empty() {
            found = match sys {
                BuildSystem::CMake => culprit::cmake(dir, &output),
                BuildSystem::Autotools | BuildSystem::Autogen if output.iter().any(|l| l.contains("configure: error:")) => culprit::configure(dir),
                _ => vec![],
            };
            found.retain(|m| !deps::satisfied(m));
            // Se la distro non le ha, o ci sono già, la causa è un'altra.
            let packages = chosen_packages(&deps::resolve(&found));
            if packages.is_empty() || pkgmgr::current().missing(&packages).is_empty() {
                found.clear();
            }
        }
        if let Some((os, h)) = found.iter().find_map(|m| foreign_header(m, distro_src.is_some())) {
            ctx.line(format!("✘ Questa parte del progetto è scritta per {os} (usa «{h}»): su Linux non si può compilare. Se il progetto ha una cartella per Linux, scegli quella come Sorgente."));
            return false;
        }
        if found.is_empty() {
            if try_disable(&mut disables) {
                continue;
            }
            // qmake: il codice può essere scritto per l'altra versione di Qt.
            if sys == BuildSystem::QMake && !qt_switched {
                qt_switched = true;
                if switch_qmake_qt(dir, ctx) {
                    previous_found.clear();
                    continue;
                }
            }
            if maybe_old.is_empty() && !options_tried {
                options_tried = true;
                let changed = distro_options(distro_src.as_ref(), dir, sys, &mut disables, ctx);
                if OTHER_SYSTEM.lock().unwrap().is_some() {
                    return false;
                }
                if changed {
                    restart_build(dir, sys);
                    continue;
                }
            }
            if maybe_old.is_empty() && !patches_tried {
                patches_tried = true;
                if try_distro_patches(distro_src.as_ref(), dir, sys, ctx) {
                    let build = dir.join(detect::BUILD_DIR);
                    let _ = std::fs::remove_file(build.join("CMakeCache.txt"));
                    if sys == BuildSystem::Meson {
                        let _ = std::fs::remove_dir_all(build.join("meson-private"));
                    }
                    continue;
                }
            }
            // Le correzioni della distro non bastano o non ci sono: come fanno le altre?
            if maybe_old.is_empty() && foreign_recipe(dir, sys, &mut disables, true, ctx) {
                restart_build(dir, sys);
                continue;
            }
            if !maybe_old.is_empty() {
                if newer_libs(&maybe_old, &mut newer_tries, ctx) {
                    reset_configuration(dir, sys);
                    continue;
                }
                explain_old();
            } else {
                explain_not_deps(&output, ctx);
            }
            return false;
        }
        // Il pacchetto c'è già e a CMake non basta: può mancarne una parte, in un pacchetto a sé.
        if !parts_tried && container::inside() && sys == BuildSystem::CMake && maybe_old.is_empty() {
            let cmake: Vec<deps::Missing> = found.iter().filter(|m| matches!(m, deps::Missing::CMake(_))).cloned().collect();
            let have = chosen_packages(&deps::resolve(&cmake));
            if !have.is_empty() && pkgmgr::current() == pkgmgr::Pm::Apt && pkgmgr::current().missing(&have).is_empty() {
                parts_tried = true;
                let parts: Vec<String> = have.iter().flat_map(|p| newer::sibling_parts(p)).collect();
                if !parts.is_empty() {
                    ctx.line("");
                    ctx.line(format!("▶ {}: il pacchetto c'è, ma CMake non trova una sua parte. Aggiungo le altre parti della stessa libreria e riprovo.", cmake.iter().map(|m| m.describe()).collect::<Vec<_>>().join(", ")));
                    if install_for_build(parts, "Installazione delle altre parti della libreria", ctx) == Some(true) {
                        reset_configuration(dir, sys);
                        continue;
                    }
                }
            }
        }
        if found == previous_found {
            if more_includes(dir, sys, &found, &output, &mut compat_c, &mut compat_cxx, &mut late_includes, ctx) {
                continue;
            }
            if try_disable(&mut disables) {
                continue;
            }
            // Una libreria che la distro non ha più: se compila lo stesso questa versione del
            // programma, è perché l'ha adattato.
            if !patches_tried {
                patches_tried = true;
                if try_distro_patches(distro_src.as_ref(), dir, sys, ctx) {
                    reset_configuration(dir, sys);
                    previous_found.clear();
                    continue;
                }
            }
            ctx.line("");
            ctx.line(format!(
                "✘ Dopo averle installate mancano ancora: {}.",
                found.iter().map(|m| m.describe()).collect::<Vec<_>>().join(", ")
            ));
            ctx.line("  Il pacchetto installato non basta (versione diversa o nome che il progetto cerca in un altro modo).");
            explain_not_deps(&output, ctx);
            return false;
        }
        previous_found = found.clone();
        ctx.line("");
        ctx.line(format!(
            "▶ {} (giro {round})",
            if found.len() == 1 {
                "Manca 1 dipendenza: la installo e riprovo".to_string()
            } else {
                format!("Mancano {} dipendenze: le installo e riprovo", found.len())
            }
        ));
        if name_versioned_modules(&found, ctx) {
            reset_configuration(dir, sys);
            continue;
        }
        let sugg = deps::resolve(&found);
        for s in &sugg {
            ctx.line(format!(
                "  {} → {}",
                s.missing.describe(),
                s.packages.first().map(String::as_str).unwrap_or("?")
            ));
        }
        match install_for_build(
            chosen_packages(&sugg),
            "Installazione delle dipendenze mancanti",
            ctx,
        ) {
            Some(true) => {}
            Some(false) => return false,
            None if !maybe_old.is_empty() => {
                if newer_libs(&maybe_old, &mut newer_tries, ctx) {
                    reset_configuration(dir, sys);
                    continue;
                }
                explain_old();
                return false;
            }
            None if more_includes(dir, sys, &found, &output, &mut compat_c, &mut compat_cxx, &mut late_includes, ctx) => {
                continue;
            }
            None if try_disable(&mut disables) => continue,
            // Il pacchetto c'è, ma il suo file per CMake sta in un posto dove CMake non guarda.
            None if sys == BuildSystem::CMake && {
                let roots = [std::path::Path::new("/usr/share"), std::path::Path::new("/usr/lib"), std::path::Path::new("/usr/lib64")];
                let mut new: Vec<String> = bundled::config_dirs(&found, &roots).into_iter().filter(|o| !disables.contains(o)).collect();
                let mut moved = false;
                if container::inside() {
                    new.retain(|o| match o.split_once('=').and_then(|(_, d)| bundled::back_in_place(std::path::Path::new(d))) {
                        Some(to) => {
                            ctx.line(format!("  {} ha spostato il file per CMake di una libreria: lo rimetto in {}", versions::distro_name(), to.display()));
                            moved = true;
                            false
                        }
                        None => true,
                    });
                }
                if !new.is_empty() {
                    ctx.line("");
                    ctx.line(format!(
                        "▶ La libreria è installata, ma {} la mette dove CMake non la cerca: gli indico il posto ({}) e riprovo.",
                        versions::distro_name(),
                        new.join(" ")
                    ));
                }
                disables.extend(new.iter().cloned());
                moved || !new.is_empty()
            } =>
            {
                previous_found.clear();
                let _ = std::fs::remove_file(dir.join(detect::BUILD_DIR).join("CMakeCache.txt"));
                continue;
            }
            // Vuole un Python preciso, e qui c'è un altro.
            None if sys == BuildSystem::CMake && {
                let here = runner::capture("python3", &["-c", "import sys; print('%d.%d' % sys.version_info[:2])"]).unwrap_or_default();
                let new = bundled::python_version(dir, &found, here.trim()).filter(|(o, _)| !disables.contains(o));
                if let Some((option, wanted)) = &new {
                    ctx.line("");
                    ctx.line(format!(
                        "▶ Il progetto cerca Python {wanted}, qui c'è il {}: lo dico alla configurazione ({option}) e riprovo. Se qualche funzione in Python non va, è per questo.",
                        here.trim()
                    ));
                    disables.push(option.clone());
                }
                new.is_some()
            } =>
            {
                previous_found.clear();
                let _ = std::fs::remove_file(dir.join(detect::BUILD_DIR).join("CMakeCache.txt"));
                continue;
            }
            // Il progetto può compilare la sua copia della libreria che la distro non ha.
            None if {
                let new: Vec<String> =
                    bundled::options(dir, sys, &found).into_iter().filter(|o| !disables.contains(o)).collect();
                if !new.is_empty() {
                    ctx.line("");
                    ctx.line(format!(
                        "▶ {} non ha una libreria che il progetto può portare con sé: uso la sua copia ({}) e riconfiguro.",
                        versions::distro_name(),
                        new.join(" ")
                    ));
                }
                disables.extend(new.iter().cloned());
                !new.is_empty()
            } =>
            {
                let _ = std::fs::remove_file(dir.join(detect::BUILD_DIR).join("CMakeCache.txt"));
                continue;
            }
            // La libreria non esiste in questa distro e il progetto sa farne a meno: meglio senza una
            // funzione che su una base più vecchia, a cui di solito mancano anche altre cose.
            None if sys == BuildSystem::CMake && without_missing(dir, &sugg, &mut disables, ctx) => {
                previous_found.clear();
                reset_configuration(dir, sys);
                continue;
            }
            // qmake: mancano intestazioni di Qt che nessun pacchetto aggiunge, perché con questa
            // versione di Qt il .pro non chiede il modulo giusto.
            None if sys == BuildSystem::QMake
                && !qt_switched
                && found.iter().all(|m| matches!(m, deps::Missing::Header(h) if h.starts_with('Q')))
                && {
                qt_switched = true;
                switch_qmake_qt(dir, ctx)
            } =>
            {
                previous_found.clear();
                continue;
            }
            None if !options_tried && {
                options_tried = true;
                distro_options(distro_src.as_ref(), dir, sys, &mut disables, ctx)
            } =>
            {
                restart_build(dir, sys);
                continue;
            }
            // Una libreria tolta dalla distro: nessuna ricetta la fa tornare.
            None if removed_from_distro(&sugg, ctx) => return false,
            // La distro in uso non ha questo programma, un'altra release sì: i nomi delle librerie
            // stanno nella sua ricetta.
            None if distro_src.is_none() && !elsewhere_tried && {
                elsewhere_tried = true;
                deps_from_other_release(ctx)
            } =>
            {
                previous_found.clear();
                let _ = std::fs::remove_file(dir.join(detect::BUILD_DIR).join("CMakeCache.txt"));
                continue;
            }
            None if OTHER_SYSTEM.lock().unwrap().is_some() => return false,
            // Nessun pacchetto fornisce quello che manca (spesso file del progetto tolti o
            // spostati dalla distro): se la distro ha correzioni per la stessa versione, si provano.
            None if !patches_tried && {
                patches_tried = true;
                try_distro_patches(distro_src.as_ref(), dir, sys, ctx)
            } =>
            {
                let _ = std::fs::remove_file(dir.join(detect::BUILD_DIR).join("CMakeCache.txt"));
                continue;
            }
            // Né Debian né Ubuntu bastano: le ricette delle altre distribuzioni, una per volta.
            None if foreign_recipe(dir, sys, &mut disables, false, ctx) => {
                previous_found.clear();
                let _ = std::fs::remove_file(dir.join(detect::BUILD_DIR).join("CMakeCache.txt"));
                continue;
            }
            None => {
                // Due casi diversi: nessun pacchetto della distro fornisce la dipendenza
                // (nome sconosciuto o libreria assente) oppure è già installata.
                let pm = pkgmgr::current();
                let not_found: Vec<String> = sugg
                    .iter()
                    .filter(|s| {
                        s.packages.first().is_none_or(|p| !pm.missing(std::slice::from_ref(p)).is_empty())
                    })
                    .map(|s| s.missing.describe())
                    .collect();
                // Il progetto nomina i pacchetti giusti ma sono entrati nella distro dopo questa
                // release: si va subito alla base che li ha tutti.
                let later: Vec<String> = {
                    let skipped = SKIPPED.lock().map(|v| v.clone()).unwrap_or_default();
                    found.iter().flat_map(|m| skipped_for(m.name(), &skipped)).collect()
                };
                if container::inside()
                    && container::may_switch()
                    && !later.is_empty()
                    && let Some(b) = newer::base_having(&later, ctx)
                {
                    ctx.line(format!(
                        "{} {} [{}]: ha {}, che in questa base non c'è.",
                        container::SWITCH_LINE,
                        b.name,
                        b.key,
                        later.join(", ")
                    ));
                    SWITCHING.store(true, Ordering::SeqCst);
                    return false;
                }
                ctx.line("");
                if not_found.is_empty() {
                    explain_not_deps(&output, ctx);
                } else {
                    ctx.line(format!(
                        "✘ Nessun pacchetto di {} fornisce: {}.",
                        versions::distro_name(),
                        not_found.join(", ")
                    ));
                    ctx.line("  Di solito vuol dire che il progetto chiede una libreria che questa distro non ha (o che ha con un altro nome),");
                    ctx.line("  oppure che va compilata a parte. Cerca il nome nel gestore dei pacchetti o nelle istruzioni del progetto;");
                    ctx.line("  se la libreria esiste solo in altre versioni della distro, scegli un'altra base del contenitore nelle Impostazioni.");
                }
                return false;
            }
        }
    }
}

/// Spegne le funzioni facoltative le cui librerie non ci sono in questa distro. Con «Automatico», se le
/// ha una base stabile più recente, si preferisce quella. Vero se ha spento qualcosa.
fn without_missing(dir: &std::path::Path, sugg: &[deps::Suggestion], used: &mut Vec<String>, ctx: &Ctx) -> bool {
    let pm = pkgmgr::current();
    if !container::inside() || pm != pkgmgr::Pm::Apt {
        return false;
    }
    let absent = |p: &String| !pm.missing(std::slice::from_ref(p)).is_empty() && pm.available(std::slice::from_ref(p)).is_empty();
    let gone: Vec<&deps::Suggestion> = sugg.iter().filter(|s| s.packages.first().is_none_or(absent)).collect();
    let off: Vec<String> = bundled::optional_off(dir, &gone.iter().map(|s| s.missing.clone()).collect::<Vec<_>>()).into_iter().filter(|o| !used.contains(o)).collect();
    if off.is_empty() {
        return false;
    }
    let packages: Vec<String> = gone.iter().filter_map(|s| s.packages.first().cloned()).collect();
    if newer_base_left() && newer::base_having(&packages, ctx).is_some_and(|b| b.key != container::TESTING_KEY) {
        return false;
    }
    ctx.line("");
    ctx.line(format!(
        "▶ {} non ha {}, che serve solo a una funzione facoltativa: la disattivo ({}) e riconfiguro. Il resto del programma non cambia.",
        versions::distro_name(),
        gone.iter().map(|s| s.missing.describe()).collect::<Vec<_>>().join(", "),
        off.join(" ")
    ));
    used.extend(off);
    true
}

/// Pacchetti che il nome indica ma che questa release non ha più (tolti dalla distro, come le librerie
/// KF5 nelle Ubuntu recenti o wv in Debian Testing): con «Automatico» si passa alla base più recente
/// che li ha ancora, altrimenti la si nomina. Falso se nessuna base li ha.
fn removed_from_distro(sugg: &[deps::Suggestion], ctx: &Ctx) -> bool {
    let pm = pkgmgr::current();
    if !container::inside() || pm != pkgmgr::Pm::Apt {
        return false;
    }
    let absent = |p: &&String| !pm.missing(std::slice::from_ref(*p)).is_empty() && pm.available(std::slice::from_ref(*p)).is_empty();
    let gone: Vec<String> = sugg.iter().filter_map(|s| s.packages.first()).filter(absent).cloned().collect();
    if gone.is_empty() {
        return false;
    }
    let Some(b) = newer::older_base_with(&gone, ctx) else { return false };
    if container::may_switch() {
        ctx.line(format!("{} {} [{}]: ha ancora {}, che in questa base non c'è più.", container::SWITCH_LINE, b.name, b.key, gone.join(", ")));
        SWITCHING.store(true, Ordering::SeqCst);
        return true;
    }
    ctx.line("");
    ctx.line(format!("✘ {} non ha più {}, che il progetto richiede.", versions::distro_name(), gone.join(", ")));
    ctx.line(format!("  ➜ Soluzione più semplice: scegli il contenitore {} (oppure «Automatico») nelle Impostazioni: lì c'è ancora.", b.name));
    // Una base ancora più recente non la farebbe tornare.
    newer::NOWHERE.store(true, Ordering::SeqCst);
    true
}

/// Con «Automatico» resta una base stabile più recente di questa.
fn newer_base_left() -> bool {
    let bases = container::auto_bases();
    let key = format!("{}-{}", newer::os_release("ID"), newer::os_release("VERSION_ID"));
    container::may_switch()
        && bases.iter().position(|b| b.key == key).and_then(|i| bases.get(i + 1)).is_some_and(|b| b.key != container::TESTING_KEY)
}

/// Fonti di altre distribuzioni già lette in questo lavoro.
static FOREIGN_NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Legge la ricetta del programma in un'altra distribuzione (foreign.rs) e ne prende le dipendenze che
/// qui esistono e non ci sono ancora; con `with_options` anche le opzioni che il progetto conosce.
/// Una fonte per volta, finché una aggiunge qualcosa. Falso quando sono finite.
fn foreign_recipe(dir: &std::path::Path, sys: BuildSystem, used: &mut Vec<String>, with_options: bool, ctx: &Ctx) -> bool {
    let pm = pkgmgr::current();
    if !container::inside() || pm != pkgmgr::Pm::Apt || !detect::optional_features() {
        return false;
    }
    // Non manca una dipendenza e c'è una base più recente (compilatore vecchio, FreeCAD su 22.04):
    // prima si prova quella, che risolve più spesso.
    if with_options && newer_base_left() {
        return false;
    }
    let Some((program, _)) = PROGRAM.lock().unwrap().clone() else { return false };
    let mut names = vec![program.clone()];
    names.extend(detect::declared_names(dir).iter().flat_map(|n| builddep::name_candidates(n)).filter(|n| *n != program));
    let ids = foreign::app_ids(dir);
    while let Some(&origin) = foreign::Origin::ALL.get(FOREIGN_NEXT.fetch_add(1, Ordering::SeqCst)) {
        if ctx.cancel.load(Ordering::SeqCst) {
            return false;
        }
        let Some(r) = foreign::fetch(origin, &names, &ids) else {
            ctx.line(format!("  {}: nessuna ricetta per «{program}».", origin.label()));
            continue;
        };
        // «pkgconfig(x)» e «cmake(X)» di Fedora dicono già che cosa cerca il progetto.
        let exact: Vec<deps::Missing> = r
            .names
            .iter()
            .filter_map(|n| {
                let (kind, x) = n.strip_suffix(')')?.split_once('(')?;
                Some(if kind == "cmake" { deps::Missing::CMake(x.into()) } else { deps::Missing::PkgConfig(x.into()) })
            })
            .collect();
        let cands: Vec<Vec<String>> = r.names.iter().filter(|n| !n.contains('(')).map(|n| foreign::debian_names(n)).collect();
        let mut all: Vec<String> = cands.iter().flatten().cloned().collect();
        let resolved = if exact.is_empty() { vec![] } else { chosen_packages(&deps::resolve(&exact)) };
        all.extend(resolved.iter().cloned());
        let avail = pm.available(&all);
        let mut packages: Vec<String> = cands.iter().filter_map(|c| c.iter().find(|x| avail.contains(x)).cloned()).chain(resolved.into_iter().filter(|p| avail.contains(p))).filter(|p| *p != program).collect();
        packages.sort();
        packages.dedup();
        let mut missing = foreign::same_qt(pm.missing(&packages), |p| pm.missing(&[p.to_string()]).is_empty());
        // Le librerie del programma stesso, di un'altra versione, non sono una dipendenza: le loro
        // intestazioni si mescolerebbero con quelle del progetto (libqgis-dev per QGIS).
        missing.retain(|p| newer::source_of(p).is_none_or(|(source, _)| source != program));
        let options: Vec<String> = if with_options { foreign::declared_options(r.options, sys, dir)
                .into_iter()
                // Una funzione spenta perché qui manca la sua libreria resta spenta.
                .filter(|o| !used.contains(o) && !o.split_once('=').is_some_and(|(k, _)| used.contains(&format!("{k}=OFF"))))
                .collect() } else { vec![] };
        if missing.is_empty() && options.is_empty() {
            ctx.line(format!("  {}: ricetta letta, non aggiunge niente.", origin.label()));
            continue;
        }
        ctx.line("");
        ctx.line(format!(
            "▶ Guardo come {} compila «{program}»{}: pacchetti che qui mancano {}{}.",
            origin.label(),
            if r.version.is_empty() { String::new() } else { format!(" ({})", r.version) },
            missing.len(),
            if options.is_empty() { String::new() } else { format!(", opzioni {}", options.join(" ")) }
        ));
        let installed = missing.is_empty() || install_for_build(missing, &format!("Installazione delle dipendenze indicate da {}", origin.label()), ctx) != Some(false);
        if installed || !options.is_empty() {
            used.extend(options);
            return true;
        }
    }
    false
}

/// Il compilatore non trova un'intestazione che il pacchetto già installato non ha più.
fn gone_header(output: &[String]) -> Option<(api::Mismatch, newer::Newer)> {
    if pkgmgr::current() != pkgmgr::Pm::Apt {
        return None;
    }
    let found: Vec<deps::Missing> = deps::parse_log(output).into_iter().filter(|m| matches!(m, deps::Missing::Header(_))).collect();
    deps::resolve(&found).iter().find_map(|s| {
        let m = api::gone_header(output, s.missing.name())?;
        Some((m, newer::without_header(s.packages.first()?, s.missing.name())?))
    })
}

/// Una libreria della base è più recente del progetto e il codice non la sa usare (vedi [`api`]).
#[derive(Default)]
struct NewerLibrary {
    /// Prossima distribuzione di cui provare le correzioni.
    next: usize,
    applied: api::Applied,
    /// Distribuzioni le cui correzioni non sono bastate.
    failed: Vec<String>,
}

impl NewerLibrary {
    /// Applica le correzioni al codice della prossima distribuzione che compila questa
    /// versione del programma o una vicina, tolte quelle della precedente. Falso se non ce ne sono più.
    fn next_patches(&mut self, m: &api::Mismatch, lib: &newer::Newer, dir: &std::path::Path, sys: BuildSystem, ctx: &Ctx) -> bool {
        if self.next == 0 {
            ctx.line("");
            ctx.line(format!(
                "▶ Il codice del progetto è precedente a {} {}, che è cambiata: non manca nessun pacchetto. Cerco le correzioni di chi compila già questa versione.",
                lib.source, lib.version
            ));
        }
        self.applied.undo(dir);
        let (name, version) = detect::guess_name_version(dir, sys);
        let mut names: Vec<String> = PROGRAM.lock().unwrap().iter().map(|(p, _)| p.clone()).collect();
        names.extend(builddep::name_candidates(&name));
        names.dedup();
        // Prima la distro della base, se ha una versione della stessa serie: con la stessa versione
        // le sue correzioni sono già state applicate. Poi le altre.
        while self.next <= foreign::PATCHED.len() {
            let origin = self.next.checked_sub(1).map(|i| foreign::PATCHED[i]);
            self.next += 1;
            if ctx.cancel.load(Ordering::SeqCst) {
                return false;
            }
            let near = |v: &str| builddep::same_upstream(&version, v) || builddep::same_series(&version, v);
            let (label, found) = match origin {
                Some(o) => (o.label().to_string(), foreign::patches(o, &names, near)),
                None => {
                    let src = builddep::current().filter(|s| near(&s.version) && !builddep::same_upstream(&version, &s.version));
                    let Some(src) = src else { continue };
                    (versions::distro_name(), Some((builddep::upstream_version(&src.version), builddep::patch_texts(&src, dir))))
                }
            };
            let (theirs, found) = found.map(|(v, l)| (v, api::useful(l, m))).unwrap_or_default();
            if found.is_empty() {
                ctx.line(format!("  {label}: nessuna correzione per questo codice nella versione {version}."));
                continue;
            }
            // Le correzioni non toccano mai una cartella dell'utente: si riparte su una copia.
            if !source::is_ours(dir) {
                PATCHES_WANTED.store(true, Ordering::SeqCst);
                return false;
            }
            let list = self.applied.apply(&found, dir, &dir.join(detect::BUILD_DIR).join("correzioni-altre").join(label.replace([' ', '/'], "-")));
            if list.is_empty() {
                ctx.line(format!("  {label}: le correzioni non si applicano a questi sorgenti."));
                continue;
            }
            ctx.line(format!("  ✔ {label} compila la versione {theirs} con correzioni al codice per le librerie nuove: ne applico {} e riprovo ({}).", list.len(), list.join(", ")));
            self.failed.push(label);
            return true;
        }
        false
    }

    /// Nessuna correzione basta: con «Automatico» si passa a una base con la libreria di prima,
    /// altrimenti si spiega la causa vera.
    fn other_base(&self, m: &api::Mismatch, lib: &newer::Newer, dir: &std::path::Path, ctx: &Ctx) {
        let auto = container::may_switch();
        let base = newer::older_base_before(lib, ctx);
        if let Some(b) = base.as_ref().filter(|_| auto) {
            ctx.line(format!("{} {} [{}]: ha {} in una versione che il codice del progetto conosce.", container::SWITCH_LINE, b.name, b.key, lib.source));
            SWITCHING.store(true, Ordering::SeqCst);
            return;
        }
        // Un'altra base più recente avrebbe una libreria ancora più nuova.
        newer::NOWHERE.store(true, Ordering::SeqCst);
        let year = project_date(dir).map(day_of).unwrap_or_default();
        ctx.line("");
        ctx.line(format!("✘ {} {} di {} è più nuova del programma{} e ha cambiato il modo in cui va usata: il codice non si compila.", lib.source, lib.version, versions::distro_name(), year));
        ctx.line(format!("  | {}", m.example));
        ctx.line("  Non manca nessun pacchetto, e una base ancora più recente non aiuta.");
        if !self.failed.is_empty() {
            ctx.line(format!("  Ho provato anche le correzioni di {}: non bastano per questa versione della libreria.", self.failed.join(", ")));
        }
        match base {
            Some(b) => ctx.line(format!("  ➜ Soluzione più semplice: scegli il contenitore {} (oppure «Automatico») nelle Impostazioni.", b.name)),
            None if !auto => ctx.line("  ➜ Soluzione più semplice: scegli «Automatico» nelle Impostazioni: parte da una base con librerie meno recenti."),
            None => ctx.line("  ➜ Soluzione più semplice: prova una versione più recente del programma, già adattata a questa libreria."),
        }
    }
}

/// « (del 05/05/2026)».
fn day_of(t: std::time::SystemTime) -> String {
    let secs = t.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    runner::capture("date", &["-u", "-d", &format!("@{secs}"), "+%d/%m/%Y"]).map(|d| format!(" (del {})", d.trim())).unwrap_or_default()
}

/// Installa le dipendenze che la ricetta di un'altra release della distro elenca per questo
/// programma (qui non c'è). Vero se ha aggiunto qualcosa.
fn deps_from_other_release(ctx: &Ctx) -> bool {
    let pm = pkgmgr::current();
    if !container::inside() || pm != pkgmgr::Pm::Apt {
        return false;
    }
    let Some((program, _)) = PROGRAM.lock().unwrap().clone() else { return false };
    let Some((version, deps)) = newer::build_depends_elsewhere(&program, ctx) else { return false };
    let arch = dpkg_arch();
    let items = builddep::packages_from(&deps, &arch);
    let avail = pm.available(&items.iter().flatten().cloned().collect::<Vec<_>>());
    let missing = pm.missing(&items.iter().filter_map(|alts| alts.iter().find(|a| avail.contains(a)).cloned()).collect::<Vec<_>>());
    let missing = foreign::same_qt(missing, |p| pm.missing(&[p.to_string()]).is_empty());
    if missing.is_empty() {
        return false;
    }
    ctx.line("");
    ctx.line(format!(
        "▶ {} non ha «{program}», ma un'altra versione della distro sì ({}): uso le dipendenze che elenca lei ({} pacchetti).",
        versions::distro_name(),
        builddep::upstream_version(&version),
        missing.len()
    ));
    install_for_build(missing, "Installazione delle dipendenze indicate da un'altra versione della distro", ctx) != Some(false)
}

/// Crea i file che il progetto Go non ha nell'archivio: «go generate» se il codice lo chiede,
/// poi il Makefile (che spesso prepara file e dati incorporati). Vero se ha eseguito qualcosa.
fn go_generate(dir: &std::path::Path, ctx: &Ctx) -> bool {
    let sources: Vec<std::path::PathBuf> = package::list_files(dir)
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == "go") && !p.starts_with("vendor") && !p.starts_with(detect::BUILD_DIR))
        .collect();
    let generate = sources.iter().any(|p| std::fs::read_to_string(dir.join(p)).is_ok_and(|t| t.contains("//go:generate ")));
    let make = ["Makefile", "makefile", "GNUmakefile"].iter().any(|m| dir.join(m).exists());
    if !generate && !make {
        return false;
    }
    ctx.line("");
    ctx.line("▶ Al progetto mancano file che si creano prima di compilare: li preparo e riprovo.");
    let d = Some(dir.to_path_buf());
    if generate {
        let _ = run_steps(&[Step::user("Creazione dei file (go generate)", "go", vec!["generate".into(), "./...".into()], d.clone())], ctx);
    }
    if make {
        install_for_build(vec!["make".into()], "Installazione di make", ctx);
        let _ = run_steps(&[Step::user("Creazione dei file (make)", "make", vec![], d)], ctx);
    }
    true
}

/// Nel contenitore: Makefile che vogliono una libreria in un percorso fisso di altri sistemi
/// (/usr/local/lib/libcdb.a). Se quella della distro c'è, la si fa trovare anche lì.
fn link_old_paths(output: &[String], ctx: &Ctx) -> bool {
    if !container::inside() {
        return false;
    }
    let mut done = false;
    for p in deps::fixed_library_paths(output) {
        let p = std::path::PathBuf::from(p);
        let Some(name) = p.file_name() else { continue };
        let arch = format!("/usr/lib/{}-linux-gnu", std::env::consts::ARCH);
        let Some(real) = [arch.as_str(), "/usr/lib64", "/usr/lib"].iter().map(|d| std::path::Path::new(d).join(name)).find(|r| r.exists() && *r != p)
        else {
            continue;
        };
        if !p.exists()
            && p.parent().is_some_and(|d| std::fs::create_dir_all(d).is_ok())
            && std::os::unix::fs::symlink(&real, &p).is_ok()
        {
            ctx.line(format!("  Il progetto cerca {} in un percorso fisso: uso {}", p.display(), real.display()));
            done = true;
        }
    }
    done
}

/// Nel contenitore: il file CMake di una libreria della distro elenca una cartella di intestazioni
/// di un'altra libreria che non chiede come dipendenza (OpenImageIO con /usr/include/opencv4), e
/// CMake si ferma. Basta che la cartella esista: se qualche intestazione serve davvero lo dirà il
/// compilatore, e si installa allora.
fn create_missing_includes(output: &[String], ctx: &Ctx) -> bool {
    if !container::inside() {
        return false;
    }
    let mut done = false;
    for d in bundled::missing_includes(output) {
        if !std::path::Path::new(&d).exists() && std::fs::create_dir_all(&d).is_ok() {
            ctx.line(format!("  Una libreria della distro elenca {d}, che non esiste: la creo vuota e riprovo"));
            done = true;
        }
    }
    done
}

/// Progetti scritti per un CMake più vecchio: opzioni che li fanno configurare con quello di oggi.
/// - CMake 4 rifiuta chi dichiara di funzionare con versioni prima della 3.5, e dice l'opzione
///   che serve;
/// - «Unknown CMake command "check_include_files"»: il progetto usa il comando di un modulo senza
///   includerlo (una volta lo faceva un altro modulo): lo si include all'inizio.
fn old_cmake_options(output: &[String], dir: &std::path::Path) -> Vec<String> {
    let mut v = Vec::new();
    if output.iter().any(|l| l.contains("CMAKE_POLICY_VERSION_MINIMUM")) {
        v.push("-DCMAKE_POLICY_VERSION_MINIMUM=3.5".to_string());
    }
    let commands: Vec<String> = output
        .iter()
        .filter_map(|l| l.split_once("Unknown CMake command \"")?.1.split('"').next().map(str::to_lowercase))
        .collect();
    if commands.is_empty() {
        return v;
    }
    let modules: Vec<std::path::PathBuf> = std::fs::read_dir("/usr/share")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("cmake"))
        .filter_map(|e| std::fs::read_dir(e.path().join("Modules")).ok())
        .flat_map(|rd| rd.flatten().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "cmake"))
        .collect();
    let mut include: Vec<String> = Vec::new();
    for m in modules {
        let Ok(t) = std::fs::read_to_string(&m) else { continue };
        let t = t.to_lowercase();
        let defines = |c: &String| {
            ["macro", "function"].iter().any(|k| {
                t.lines().any(|l| {
                    let l = l.trim_start();
                    l.strip_prefix(k).and_then(|r| r.trim_start().strip_prefix('(')).is_some_and(|r| {
                        r.trim_start().strip_prefix(c.as_str()).is_some_and(|r| !r.starts_with(|x: char| x.is_ascii_alphanumeric() || x == '_'))
                    })
                })
            })
        };
        if commands.iter().any(defines)
            && let Some(n) = m.file_stem()
        {
            include.push(n.to_string_lossy().to_string());
        }
    }
    // Un modulo può contenere già quelli trovati prima (altro errore, stesso rimedio).
    let file = dir.join(detect::BUILD_DIR).join("ci-moduli.cmake");
    let mut text = std::fs::read_to_string(&file).unwrap_or_default();
    let before = text.len();
    for m in &include {
        let l = format!("include({m})\n");
        if !text.contains(&l) {
            text.push_str(&l);
        }
    }
    if text.len() > before && std::fs::create_dir_all(dir.join(detect::BUILD_DIR)).is_ok() && std::fs::write(&file, text).is_ok() {
        v.push(format!("-DCMAKE_PROJECT_INCLUDE={}", file.display()));
    }
    v
}

/// File di servizio che configure cerca e che gli autori non hanno messo nell'archivio:
/// «cannot find required auxiliary files: config.guess config.sub», «cannot find install-sh,
/// install.sh, or shtool in "." "./.."», «cannot run /bin/bash ./config.sub».
fn missing_aux_files(output: &[String]) -> Vec<String> {
    const KNOWN: [&str; 12] = [
        "config.guess", "config.sub", "install-sh", "missing", "compile", "depcomp", "ltmain.sh", "ylwrap", "ar-lib", "test-driver", "mkinstalldirs",
        "config.rpath",
    ];
    let mut v: Vec<String> = Vec::new();
    for l in output.iter().filter(|l| l.contains("configure: error: cannot ")) {
        let Some((_, rest)) = l.split_once("cannot find required auxiliary files:").or_else(|| l.split_once("cannot find ")).or_else(|| l.split_once("cannot run "))
        else {
            continue;
        };
        for w in rest.split([' ', ',', '/']).filter(|w| KNOWN.contains(w)) {
            // Chi non ha uno dei due di solito non ha nemmeno l'altro.
            let pair: &[&str] = if w.starts_with("config.") && w != "config.rpath" { &["config.guess", "config.sub"] } else { &[w] };
            for p in pair {
                if !v.iter().any(|x| x == p) {
                    v.push(p.to_string());
                }
            }
        }
    }
    v
}

/// Intestazioni interne di Clang (stddef.h, limits.h) della stessa versione della libclang installata.
fn add_clang_headers(ctx: &Ctx) -> bool {
    let pm = pkgmgr::current();
    let pkgs: Vec<String> = match pm {
        // Un nome per volta: dpkg-query dà errore se anche uno solo dei modelli non trova niente.
        pkgmgr::Pm::Apt => ["libclang1-*", "libclang-cpp*"]
            .iter()
            .filter_map(|p| runner::capture("dpkg-query", &["-W", "-f", "${db:Status-Status} ${Package}\n", p]))
            .collect::<String>()
            .lines()
            .filter_map(|l| l.strip_prefix("installed "))
            .filter_map(|p| p.strip_prefix("libclang1-").or_else(|| p.strip_prefix("libclang-cpp")))
            .map(|v| format!("libclang-common-{}-dev", v.trim_end_matches("t64").split('.').next().unwrap_or(v)))
            .collect(),
        pkgmgr::Pm::Dnf => vec!["clang-resource-filesystem".into(), "clang".into()],
        pkgmgr::Pm::Zypper | pkgmgr::Pm::Pacman => vec!["clang".into()],
    };
    let missing = pm.missing(&pm.available(&pkgs));
    if missing.is_empty() {
        return false;
    }
    ctx.line("");
    ctx.line("▶ Uno strumento della compilazione legge il codice con Clang, ma i file interni di Clang non sono installati: li aggiungo e riprovo.");
    install_for_build(missing, "File interni di Clang", ctx) != Some(false)
}

/// Nel contenitore c'è solo la lingua «C»: crea quella chiesta. Sul PC dell'utente si dice e basta.
fn add_locale(name: &str, ctx: &Ctx) -> bool {
    ctx.line("");
    if !container::inside() {
        ctx.line(format!("✘ La compilazione vuole la lingua {name}, che questo sistema non ha: aggiungila dalle impostazioni della lingua del PC e riprova."));
        return false;
    }
    ctx.line(format!("▶ La compilazione vuole la lingua {name}, che nel contenitore non c'è: la aggiungo e riprovo."));
    let lang = name.split('.').next().unwrap_or(name);
    let pkgs: &[&str] = match pkgmgr::current() {
        pkgmgr::Pm::Apt => &["locales"],
        // La lingua già pronta; con «localedef» la si ricrea comunque.
        pkgmgr::Pm::Dnf => &["glibc-locale-source", "glibc-langpack-en"],
        pkgmgr::Pm::Zypper => &["glibc-i18ndata", "glibc-locale"],
        pkgmgr::Pm::Pacman => &[],
    };
    let pkgs = pkgs.iter().map(|p| p.to_string()).collect();
    install_for_build(pkgs, "Dati delle lingue", ctx) != Some(false)
        && run_steps(
            &[Step::root(&format!("Lingua {name}"), ["localedef", "-i", lang, "-f", "UTF-8", name].map(String::from).to_vec(), None)],
            ctx,
        )
}

/// «Makefile.am: error: required file './ChangeLog' not found»: automake pretende i testi dei
/// progetti GNU, che molti autori generano da git solo quando pubblicano. Vuoti vanno bene.
fn add_text_files(dir: &std::path::Path, output: &[String], ctx: &Ctx) -> bool {
    const TEXTS: [&str; 7] = ["ChangeLog", "NEWS", "README", "AUTHORS", "INSTALL", "COPYING", "THANKS"];
    let mut done: Vec<&str> = Vec::new();
    for l in output {
        let Some((_, rest)) = l.split_once("required file '") else {
            continue;
        };
        let name = rest.split('\'').next().unwrap_or("").trim_start_matches("./");
        if let Some(n) = TEXTS.into_iter().find(|t| *t == name)
            && !done.contains(&n)
            && !dir.join(n).exists()
        {
            let _ = std::fs::remove_file(dir.join(n)); // collegamento a un file che qui non c'è
            if std::fs::write(dir.join(n), "").is_ok() {
                done.push(n);
            }
        }
    }
    if !done.is_empty() {
        ctx.line("");
        ctx.line(format!("▶ Nell'archivio mancano testi che automake pretende ({}): li creo vuoti e riprovo.", done.join(", ")));
    }
    !done.is_empty()
}

/// gettext recente non accetta più «AM_GNU_GETTEXT» senza «external» (la libreria delle
/// traduzioni copiata dentro il progetto): su Linux è già nel sistema, basta dichiararlo.
fn gettext_external(dir: &std::path::Path, output: &[String], ctx: &Ctx) -> bool {
    if !output.iter().any(|l| l.contains("AM_GNU_GETTEXT without 'external'")) {
        return false;
    }
    // Mai nella cartella dell'utente: si riparte su una copia, come per le correzioni della distro.
    if !source::is_ours(dir) {
        if container::inside() {
            PATCHES_WANTED.store(true, Ordering::SeqCst);
        }
        return false;
    }
    for name in ["configure.ac", "configure.in"] {
        let path = dir.join(name);
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let new = external_gettext(&text);
        if new != text && std::fs::write(&path, new).is_ok() {
            ctx.line("");
            ctx.line("▶ Il progetto usa gettext alla vecchia maniera: uso le traduzioni del sistema (external) e riprovo.");
            return true;
        }
    }
    false
}

fn external_gettext(text: &str) -> String {
    let mut out: String = text
        .lines()
        .map(|l| {
            let t = l.trim();
            let args = t.strip_prefix("AM_GNU_GETTEXT").filter(|r| r.is_empty() || r.starts_with('('));
            match args {
                Some("" | "()") => "AM_GNU_GETTEXT([external])".to_string(),
                Some(r) if r.starts_with("(,") || r.starts_with("([],") => {
                    format!("AM_GNU_GETTEXT([external]{}", &r[r.find(',').unwrap_or(0)..])
                }
                _ => l.to_string(),
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    if text.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Li prende da automake, nella cartella in cui configure li cerca.
fn add_aux_files(dir: &std::path::Path, names: &[String], ctx: &Ctx) -> bool {
    let sources = || -> Vec<std::path::PathBuf> {
        let mut v: Vec<std::path::PathBuf> = std::fs::read_dir("/usr/share")
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("automake-"))
            .map(|e| e.path())
            .collect();
        v.sort();
        v.reverse();
        v.extend(["/usr/share/misc", "/usr/share/libtool/build-aux", "/usr/share/gettext"].map(Into::into));
        v
    };
    let find = |n: &str| sources().into_iter().map(|d| d.join(n)).find(|p| p.is_file());
    if names.iter().any(|n| find(n).is_none()) {
        install_for_build(vec!["automake".into(), "autotools-dev".into(), "libtool".into()], "File di servizio di configure", ctx);
    }
    // «ac_aux_dir_candidates="${srcdir}/build-aux"», «for ac_dir in build-aux "$srcdir"/build-aux».
    let configure = std::fs::read_to_string(dir.join("configure")).unwrap_or_default();
    let aux = configure
        .lines()
        .filter(|l| l.contains("ac_aux_dir_candidates=") || l.trim_start().starts_with("for ac_dir in "))
        .flat_map(|l| l.split(['"', ' ', '\'', ':', '$']))
        .filter_map(|w| w.split_once("/").map(|(_, d)| d).or(Some(w)))
        .find(|w| !w.is_empty() && !w.contains(['{', '=', '(', '.']) && dir.join(w).is_dir())
        .map_or_else(|| dir.to_path_buf(), |w| dir.join(w));
    let mut done: Vec<&str> = Vec::new();
    for n in names {
        let to = aux.join(n);
        if let Some(from) = find(n)
            && !to.exists()
        {
            let _ = std::fs::remove_file(&to); // collegamento a un file che qui non c'è
            if std::fs::copy(from, &to).is_ok() {
                done.push(n);
            }
        }
    }
    if !done.is_empty() {
        ctx.line("");
        ctx.line(format!("▶ Nell'archivio mancano file di servizio di configure ({}): uso quelli della distro e riprovo.", done.join(", ")));
    }
    !done.is_empty()
}

fn old_config_sub(output: &[String]) -> bool {
    output.iter().any(|l| {
        (l.contains("config.sub") && l.contains("failed")) || (l.contains("Invalid configuration") && l.contains("not recognized"))
    })
}

/// Copia config.sub e config.guess della distro (autotools-dev) sopra quelli del progetto.
fn refresh_config_sub(dir: &std::path::Path, ctx: &Ctx) -> bool {
    let share = std::path::Path::new("/usr/share/misc");
    if !share.join("config.sub").exists() {
        install_for_build(vec!["autotools-dev".into()], "File aggiornati per riconoscere il PC", ctx);
    }
    let mut n = 0;
    for rel in package::list_files(dir) {
        let name = rel.file_name().unwrap_or_default().to_string_lossy().to_string();
        if (name == "config.sub" || name == "config.guess")
            && !rel.starts_with(detect::BUILD_DIR)
            && std::fs::copy(share.join(&name), dir.join(&rel)).is_ok()
        {
            n += 1;
        }
    }
    if n > 0 {
        ctx.line("");
        ctx.line("▶ Il progetto è vecchio e non riconosce questo tipo di PC: uso i file config.sub/config.guess aggiornati della distro e riprovo.");
    }
    n > 0
}

fn git_wanted(output: &[String]) -> bool {
    output.iter().any(|l| l.contains("not a git repository"))
}

/// Cartella del finto archivio git e nome del file che la indica (`.git` nel progetto).
const FAKE_GIT: &str = "_build-ci-git";

/// Gli archivi di GitHub/GitLab non hanno la storia git, che alcuni progetti usano per sapere la
/// propria versione («git describe»). Se ne crea una con una sola versione, quella del nome della
/// cartella, fuori dai file del progetto; alla fine [`remove_fake_git`] toglie tutto.
fn fake_git(dir: &std::path::Path, ctx: &Ctx) -> bool {
    if detect::which("git").is_none() && install_for_build(vec!["git".into()], "Installazione di git", ctx) != Some(true) {
        return false;
    }
    let (_, version) = detect::guess_name_version(dir, detect::detect(dir));
    // Git non accetta «~» nel nome di un tag.
    let version = if version.is_empty() { "0.0.0".to_string() } else { version.replace('~', "-") };
    let git = dir.join(FAKE_GIT);
    let script = r#"set -e
cd "$1"; rm -rf "$2"
git init -q --separate-git-dir="$2" .
echo '_build-ci*' >> "$2/info/exclude"; echo '_pkg-ci*' >> "$2/info/exclude"
git config user.name compila-installa; git config user.email compila-installa@localhost
git add -A >/dev/null 2>&1
git commit -q --no-gpg-sign -m "$3"
git tag -a "v$3" -m "$3""#;
    let ok = std::process::Command::new("sh")
        .args(["-c", script, "sh"])
        .arg(dir)
        .arg(&git)
        .arg(&version)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        remove_fake_git(dir);
        return false;
    }
    ctx.line("");
    ctx.line(format!(
        "▶ Il progetto chiede la sua versione a git, ma l'archivio scaricato non ne ha la storia: ne preparo una provvisoria con la versione {version} e riprovo."
    ));
    true
}

/// Toglie il finto archivio git (solo quello creato da [`fake_git`]).
fn remove_fake_git(dir: &std::path::Path) {
    let link = dir.join(".git");
    if link.is_file() && std::fs::read_to_string(&link).is_ok_and(|t| t.contains(FAKE_GIT)) {
        let _ = std::fs::remove_file(&link);
    }
    let _ = std::fs::remove_dir_all(dir.join(FAKE_GIT));
}

/// Dopo un cambio delle librerie la configurazione va rifatta da capo.
fn reset_configuration(dir: &std::path::Path, sys: BuildSystem) {
    let build = dir.join(detect::BUILD_DIR);
    let _ = std::fs::remove_file(build.join("CMakeCache.txt"));
    if sys == BuildSystem::Meson {
        wipe_keeping_origin(&build);
    }
}

/// Quando è stato scritto il progetto: ultimo commit, o il file più recente tra quelli in cima
/// all'archivio (che conserva le date originali).
fn project_date(dir: &std::path::Path) -> Option<std::time::SystemTime> {
    // Un file «.git» è la storia finta di [`fake_git`]: la sua data è quella di oggi.
    if dir.join(".git").is_dir() {
        let d = dir.to_string_lossy();
        let t = runner::capture("git", &["-c", "safe.directory=*", "-C", &d, "log", "-1", "--format=%ct"])?;
        return Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(t.trim().parse().ok()?));
    }
    let names = ["CMakeLists.txt", "meson.build", "configure.ac", "configure.in", "configure", "README", "README.md", "NEWS", "ChangeLog", "CHANGELOG.md"];
    names.iter().filter_map(|n| std::fs::metadata(dir.join(n)).ok()?.modified().ok()).max()
}

/// Con altre opzioni anche i file generati (moc di Qt, intestazioni) possono essere sbagliati, e
/// CMake terrebbe quelli di prima: Krita passata da Qt 5 a Qt 6 non si compilava più. Si riparte da
/// una cartella vuota; ciò che non cambia lo ridà ccache.
fn restart_build(dir: &std::path::Path, sys: BuildSystem) {
    if sys == BuildSystem::CMake {
        wipe_keeping_origin(&dir.join(detect::BUILD_DIR));
    } else {
        reset_configuration(dir, sys);
    }
}

/// Con «Automatico», nel contenitore: se un'altra base ha già tutte le versioni richieste,
/// chiede all'app sul sistema di ripartire con quella (invece di compilare le librerie).
/// Vero se l'ha chiesto: il lavoro qui va fermato.
fn switch_base(list: &[versions::TooOld], ctx: &Ctx) -> bool {
    if !container::inside() || !container::may_switch() {
        return false;
    }
    let Some(b) = newer::best_base(list, ctx) else { return false };
    let what: Vec<String> = list.iter().map(|t| format!("{} ≥ {}", t.what, t.need)).collect();
    ctx.line(format!(
        "{} {} [{}]: ha già {}. Le librerie di questa base sono troppo vecchie per il progetto.",
        container::SWITCH_LINE,
        b.name,
        b.key,
        what.join(", ")
    ));
    SWITCHING.store(true, Ordering::SeqCst);
    true
}

/// Programmi Python e GJS: i moduli e le librerie che il progetto dichiara di usare mentre gira
/// qui non ci sono o sono troppo vecchi. Si compilerebbe, ma non partirebbe: con «Automatico» si
/// passa subito alla base che li ha, altrimenti lo si scrive nel log.
fn switch_for_runtime(dir: &std::path::Path, pm: pkgmgr::Pm, ctx: &Ctx) -> bool {
    if !container::inside() || pm != pkgmgr::Pm::Apt {
        return false;
    }
    let unmet = newer::runtime_unmet(dir);
    if unmet.is_empty() {
        return false;
    }
    ctx.line(format!(
        "▶ Il programma, per girare, chiede pacchetti che {} non ha in quella versione:",
        versions::distro_name()
    ));
    for (n, need, have) in &unmet {
        ctx.line(format!(
            "   • {n}{}: {}",
            if need.is_empty() { String::new() } else { format!(" ≥ {need}") },
            have.as_ref().map_or("qui non c'è".to_string(), |h| format!("qui c'è la {h}"))
        ));
    }
    if !container::may_switch() {
        ctx.line("  Proseguo con la base scelta nelle Impostazioni: se poi non parte, scegli una base più recente o «Automatico».");
        return false;
    }
    let Some(b) = newer::base_for_runtime(&unmet, ctx) else { return false };
    let names: Vec<&str> = unmet.iter().map(|(n, _, _)| n.as_str()).collect();
    ctx.line(format!(
        "{} {} [{}]: ha ciò che il programma usa mentre gira ({}).",
        container::SWITCH_LINE,
        b.name,
        b.key,
        names.join(", ")
    ));
    SWITCHING.store(true, Ordering::SeqCst);
    true
}

/// Con «Automatico», nel contenitore: il progetto qui non si compila e nessuna correzione è
/// bastata. Spesso è scritto per librerie o compilatori più recenti senza dichiararlo (una
/// funzione, un'intestazione, un'opzione nuova): si chiede all'app sul sistema di riprovare
/// con la base che ha già questo programma in questa versione (o una più nuova: lì si compila
/// di sicuro), altrimenti con la successiva della stessa famiglia. L'ultima non chiede nulla.
fn switch_after_failure(ctx: &Ctx) {
    if !container::inside()
        || !container::may_switch()
        || SWITCHING.load(Ordering::SeqCst)
        || newer::NOWHERE.load(Ordering::SeqCst)
        || ctx.cancel.load(Ordering::SeqCst)
        // Disco pieno: un'altra base ne occuperebbe ancora.
        || cleanup::free_space(std::path::Path::new("/")).is_some_and(|b| b < 300_000_000)
    {
        return;
    }
    let here = versions::distro_name();
    let bases = container::auto_bases();
    let key = format!("{}-{}", newer::os_release("ID"), newer::os_release("VERSION_ID"));
    let Some(i) = bases.iter().position(|b| b.key == key) else { return };
    let program = PROGRAM.lock().unwrap().clone();
    let known = program
        .filter(|(_, v)| v.starts_with(|c: char| c.is_ascii_digit()))
        .and_then(|(n, v)| newer::base_building(&n, &v, &bases[i + 1..], ctx));
    let sure = known.is_some();
    let Some(b) = known.or_else(|| bases.get(i + 1).filter(|b| b.key != container::TESTING_KEY).cloned()) else { return };
    ctx.line("");
    ctx.line(format!(
        "{} {} [{}]: con {here} il {}; {}.",
        container::SWITCH_LINE,
        b.name,
        b.key,
        if package::LAUNCH_FAILED.load(Ordering::SeqCst) { "programma non parte" } else { "progetto non si compila" },
        if sure { "quella distro ha già questo programma, riprovo lì" } else { "riprovo con librerie e compilatori più recenti" },
    ));
    SWITCHING.store(true, Ordering::SeqCst);
}

/// Librerie troppo vecchie, con «Automatico»: la base che le ha già tutte, quella dove compilare
/// le mancanti, o quella che ne ha di più. Vero se si riparte da un'altra: il lavoro qui finisce.
fn switch_for_old(list: &[versions::TooOld], ctx: &Ctx) -> bool {
    if switch_base(list, ctx) {
        return true;
    }
    if container::may_switch()
        && let Some(b) = newer::base_to_compile(list, ctx)
    {
        ctx.line(format!(
            "{} {} [{}]: nessuna distro ha già {} nella versione richiesta; le compilo lì, dove il resto è più recente.",
            container::SWITCH_LINE,
            b.name,
            b.key,
            list.iter().map(|t| t.what.as_str()).collect::<Vec<_>>().join(", ")
        ));
        SWITCHING.store(true, Ordering::SeqCst);
        return true;
    }
    if container::may_switch()
        && let Some((b, ready)) = newer::base_with_most(list, ctx)
    {
        let rest: Vec<&str> = list.iter().map(|t| t.what.as_str()).filter(|w| !ready.iter().any(|r| r == w)).collect();
        ctx.line(format!(
            "{} {} [{}]: ha già {} nella versione richiesta; resta da sistemare {}.",
            container::SWITCH_LINE,
            b.name,
            b.key,
            ready.join(", "),
            rest.join(", ")
        ));
        SWITCHING.store(true, Ordering::SeqCst);
        return true;
    }
    false
}

/// Librerie troppo vecchie nel contenitore: si compilano quelle più nuove delle release
/// successive della distro (vedi [`newer`]). Ogni libreria si prova al massimo due volte
/// (la seconda con la versione ancora successiva). Vero se qualcosa è cambiato.
fn newer_libs(list: &[versions::TooOld], tries: &mut Vec<(String, usize)>, ctx: &Ctx) -> bool {
    if !container::inside() {
        return false;
    }
    if switch_for_old(list, ctx) {
        return false;
    }
    ctx.line(format!(
        "  Versioni richieste: {}",
        list.iter()
            .map(|t| format!("{} ≥ {} ({})", t.what, t.need, t.have.as_ref().map_or("qui non c'è".to_string(), |h| format!("qui c'è la {h}"))))
            .collect::<Vec<_>>()
            .join(", ")
    ));
    let mut wants: Vec<newer::Want> = Vec::new();
    for t in list {
        let n = tries.iter().find(|(w, _)| *w == t.what).map_or(0, |(_, n)| *n);
        if n >= 2 || t.what.eq_ignore_ascii_case("python") {
            continue;
        }
        let Some(w) = newer::want_for(t) else { continue };
        tries.retain(|(w, _)| *w != t.what);
        tries.push((t.what.clone(), n + 1));
        if !wants.iter().any(|x| x.binary == w.binary) {
            wants.push(w);
        }
    }
    !wants.is_empty() && newer::solve(&wants, ctx)
}

/// Dove si dà a una libreria il nome che il progetto cerca (vedi [`name_versioned_modules`]).
const RENAMED_MODULES: &str = "/usr/local/lib/pkgconfig";

/// Toglie i nomi dati da [`name_versioned_modules`] a queste librerie.
fn forget_versioned_names(list: &[versions::TooNew]) {
    if !container::inside() {
        return;
    }
    for t in list {
        let link = std::path::Path::new(RENAMED_MODULES).join(format!("{}.pc", t.what));
        if link.is_symlink() {
            let _ = std::fs::remove_file(link);
        }
    }
}

/// Nel contenitore: il progetto chiede il modulo «lua», la distro lo chiama «lua5.4». Si installa
/// e gli si dà anche il nome che il progetto cerca.
fn name_versioned_modules(found: &[deps::Missing], ctx: &Ctx) -> bool {
    if !container::inside() {
        return false;
    }
    let pm = pkgmgr::current();
    let mut done = false;
    for m in found {
        let deps::Missing::PkgConfig(n) = m else { continue };
        // Se la distro ha proprio quel nome, è solo da installare.
        if !index::lookup(pm, &[index::key(m)]).is_empty() {
            continue;
        }
        for (module, pkg) in index::versioned_modules(pm, n) {
            if install_for_build(vec![pkg.clone()], "Installazione delle dipendenze mancanti", ctx) == Some(false) {
                continue;
            }
            let file = std::process::Command::new("pkg-config")
                .args(["--variable=pcfiledir", &module])
                .output()
                .ok()
                .map(|o| std::path::PathBuf::from(String::from_utf8_lossy(&o.stdout).trim()).join(format!("{module}.pc")))
                .filter(|p| p.is_file());
            let dir = std::path::Path::new(RENAMED_MODULES);
            let link = dir.join(format!("{n}.pc"));
            if let Some(f) = file
                && !link.exists()
                && std::fs::create_dir_all(dir).is_ok()
                && std::os::unix::fs::symlink(&f, &link).is_ok()
            {
                ctx.line(format!("  modulo pkg-config «{n}» → {pkg} (la distro lo chiama «{module}»)"));
                done = true;
                break;
            }
        }
    }
    done
}

/// Cartella del progetto da cui `#include <h>` funziona, se è una sola.
fn project_include_dir(dir: &std::path::Path, h: &str) -> Option<std::path::PathBuf> {
    fn walk(d: &std::path::Path, h: &str, depth: usize, out: &mut Vec<std::path::PathBuf>) {
        if d.join(h).is_file() {
            out.push(d.to_path_buf());
        }
        if depth == 0 || out.len() > 1 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(d) else { return };
        for e in rd.flatten() {
            let n = e.file_name();
            let n = n.to_string_lossy();
            if e.file_type().is_ok_and(|t| t.is_dir()) && !n.starts_with('.') && !n.starts_with("_build-ci") && !n.starts_with("_pkg-ci") {
                walk(&e.path(), h, depth - 1, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, h, 7, &mut out);
    (out.len() == 1).then(|| out.remove(0))
}

/// La cartella /usr/lib/…/<libreria>/include che contiene l'intestazione, se è una sola.
fn private_include_dir(h: &str) -> Option<std::path::PathBuf> {
    let mut v: Vec<std::path::PathBuf> = Vec::new();
    let mut bases = vec![std::path::PathBuf::from("/usr/lib"), "/usr/lib64".into()];
    for e in std::fs::read_dir("/usr/lib").into_iter().flatten().flatten().filter(|e| e.file_name().to_string_lossy().contains("-linux-")) {
        bases.push(e.path());
    }
    for b in bases {
        for e in std::fs::read_dir(b).into_iter().flatten().flatten() {
            let d = e.path().join("include");
            if d.join(h).is_file() && !v.iter().any(|x| x.canonicalize().ok() == d.canonicalize().ok()) {
                v.push(d);
            }
        }
    }
    (v.len() == 1).then(|| v.remove(0))
}

/// Cartelle di intestazioni in più (vedi [`include_subdirs`]). Un'opzione «-I» nuova cambia tutti i
/// comandi e fa ricompilare tutto (QGIS: 3500 file per uno solo): se la configurazione è passata e
/// si è fermato il compilatore, la cartella va in `late`, che arriva a gcc e clang dall'ambiente, e
/// si riprende da dove si era. Vero se c'è una cartella nuova.
#[allow(clippy::too_many_arguments)]
fn more_includes(dir: &std::path::Path, sys: BuildSystem, found: &[deps::Missing], output: &[String], c: &mut Vec<String>, cxx: &mut Vec<String>, late: &mut Vec<String>, ctx: &Ctx) -> bool {
    let build = dir.join(detect::BUILD_DIR);
    let compiling = matches!(sys, BuildSystem::CMake | BuildSystem::Meson) && header_stopped_compiler(found, output);
    let mut known: Vec<String> = cxx.iter().cloned().chain(late.iter().map(|d| format!("-I{d}"))).collect();
    let before = known.len();
    if !include_subdirs(dir, found, &mut Vec::new(), &mut known, ctx) {
        return false;
    }
    let new = known.split_off(before);
    if compiling {
        late.extend(new.iter().filter_map(|f| f.strip_prefix("-I")).map(String::from));
        return true;
    }
    c.extend(new.iter().cloned());
    cxx.extend(new);
    let _ = std::fs::remove_file(build.join("CMakeCache.txt"));
    if sys == BuildSystem::Meson {
        wipe_keeping_origin(&build);
    }
    true
}

/// Ogni intestazione che manca l'ha chiesta il compilatore («x.cpp:49:10: fatal error: a/b.h: No
/// such file»), non un controllo della configurazione.
fn header_stopped_compiler(found: &[deps::Missing], output: &[String]) -> bool {
    let mut headers = found.iter().filter_map(|m| if let deps::Missing::Header(h) = m { Some(h) } else { None }).peekable();
    headers.peek().is_some()
        && headers.all(|h| output.iter().any(|l| l.contains(&format!("fatal error: {h}")) || l.contains(&format!("fatal error: '{h}'"))))
}

/// Versione di Qt trovata da CMake nell'ultima configurazione; nessuna se non c'è o sono due.
fn cmake_qt(dir: &std::path::Path) -> Option<u8> {
    cache_qt(&std::fs::read_to_string(dir.join(detect::BUILD_DIR).join("CMakeCache.txt")).ok()?)
}

fn cache_qt(cache: &str) -> Option<u8> {
    let has = |v: u8| {
        cache.lines().any(|l| {
            l.split_once('=').is_some_and(|(k, d)| {
                let k = k.split(':').next().unwrap_or("");
                (k == format!("Qt{v}_DIR") || k == format!("Qt{v}Core_DIR")) && d.starts_with('/')
            })
        })
    };
    match (has(5), has(6)) {
        (true, false) => Some(5),
        (false, true) => Some(6),
        _ => None,
    }
}

/// Vero se la cartella delle intestazioni è di un'altra versione di Qt.
fn other_qt(sub: &str, qt: u8) -> bool {
    sub.split('/').any(|p| matches!(p, "qt4" | "qt5" | "qt6") && p != format!("qt{qt}"))
}

/// Intestazioni che la distro mette in una sottocartella di /usr/include (il progetto scrive
/// `#include <a/b.h>`, la distro installa `/usr/include/<sotto>/a/b.h`): si installa il
/// pacchetto e si aggiunge `-I/usr/include/<sotto>`, come fanno le regole delle distro.
/// Vero se ha aggiunto almeno una cartella nuova.
fn include_subdirs(dir: &std::path::Path, found: &[deps::Missing], c: &mut Vec<String>, cxx: &mut Vec<String>, ctx: &Ctx) -> bool {
    let pm = pkgmgr::current();
    let mut added = false;
    for m in found {
        let deps::Missing::Header(h) = m else { continue };
        // Il file sta nel progetto stesso (libreria inclusa, sottomodulo) ma la sua cartella non
        // è tra quelle passate al compilatore.
        if let Some(d) = project_include_dir(dir, h) {
            let flag = format!("-I{}", d.display());
            if !cxx.contains(&flag) {
                ctx.line("");
                ctx.line(format!(
                    "▶ «{h}» è dentro il progetto, in {}: aggiungo questa cartella a quelle delle intestazioni e riprovo.",
                    d.strip_prefix(dir).unwrap_or(&d).display()
                ));
                c.push(flag.clone());
                cxx.push(flag);
                added = true;
                continue;
            }
        }
        // Librerie con la loro cartella privata: «mpi.h» sta in /usr/lib/<architettura>/openmpi/include.
        if let Some(d) = private_include_dir(h) {
            let flag = format!("-I{}", d.display());
            if !cxx.contains(&flag) {
                ctx.line("");
                ctx.line(format!("▶ «{h}» c'è, ma in {}: aggiungo questa cartella a quelle delle intestazioni e riprovo.", d.display()));
                c.push(flag.clone());
                cxx.push(flag);
                added = true;
                continue;
            }
        }
        let mut cands = index::header_subdirs(pm, h);
        // La stessa libreria fatta per l'altro Qt ha le stesse intestazioni in «qt5» e «qt6»
        // (QScintilla in QGIS): vale solo quella del Qt usato dal progetto.
        if let Some(qt) = cmake_qt(dir) {
            cands.retain(|(sub, _)| !other_qt(sub, qt));
        }
        // Un nome senza cartella (es. «config.h») è troppo comune: solo se il candidato è uno.
        if !h.contains('/') && cands.len() > 1 {
            continue;
        }
        for (sub, pkg) in cands {
            if !pm.missing(std::slice::from_ref(&pkg)).is_empty()
                && install_for_build(vec![pkg.clone()], "Installazione delle intestazioni", ctx) != Some(true)
            {
                continue;
            }
            // La sottocartella può stare anche sotto la tripletta dell'architettura.
            let mut dirs = vec![std::path::PathBuf::from("/usr/include").join(&sub)];
            if let Ok(rd) = std::fs::read_dir("/usr/include") {
                dirs.extend(
                    rd.flatten()
                        .filter(|e| e.file_name().to_string_lossy().contains("-linux-"))
                        .map(|e| e.path().join(&sub)),
                );
            }
            let Some(d) = dirs.into_iter().find(|d| d.join(h).exists()) else { continue };
            let flag = format!("-I{}", d.display());
            if !cxx.contains(&flag) {
                ctx.line("");
                ctx.line(format!(
                    "▶ «{h}» c'è, ma in {}: aggiungo questa cartella a quelle delle intestazioni e riprovo.",
                    d.display()
                ));
                c.push(flag.clone());
                cxx.push(flag);
                added = true;
            }
            break;
        }
    }
    added
}

/// Comandi «gcc», «g++»… che chiamano quelli veri con le opzioni in più; le librerie in fondo, e
/// solo quando si collega. Ritorna la cartella da mettere davanti nel PATH.
fn wrap_compilers(dir: &std::path::Path, c: &[String], cxx: &[String], libs: &[String]) -> Option<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let bin = dir.join(detect::BUILD_DIR).join("compilatore");
    std::fs::create_dir_all(&bin).ok()?;
    let l: String = libs.iter().map(|l| format!(" -l{l}")).collect();
    for (name, flags) in [("gcc", c), ("cc", c), ("g++", cxx), ("c++", cxx)] {
        let Some(real) = detect::which(name).filter(|p| !p.starts_with(&bin)) else { continue };
        let text = format!(
            "#!/bin/sh\n# crogiolo: opzioni che il progetto non prende dall'esterno\n\
             for a in \"$@\"; do case $a in -c|-S|-E|-M|-MM|--version|-v|-dump*|-print*) exec {real} \"$@\" {f};; esac; done\n\
             [ $# = 0 ] && exec {real}\nexec {real} \"$@\" {f}{l}\n",
            real = real.display(),
            f = flags.join(" ")
        );
        let p = bin.join(name);
        std::fs::write(&p, text).ok()?;
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).ok()?;
    }
    Some(bin)
}

/// Funzioni C che il linker non trova: «undefined reference to `pidfile_open'».
/// Solo nomi C semplici (quelli C++ dipendono dalla versione della libreria, non dal collegamento).
fn undefined_symbols(output: &[String]) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for l in output {
        // ld: «undefined reference to `x'»; mold: «undefined symbol: main.o: x» o «undefined symbol: x».
        let sym = if let Some(rest) = l.split("undefined reference to `").nth(1) {
            rest.split_once('\'').map(|(s, _)| s)
        } else {
            l.split("error: undefined symbol: ").nth(1).and_then(|r| r.split_whitespace().last())
        };
        let Some(sym) = sym else { continue };
        if !sym.is_empty() && sym.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !v.iter().any(|x| x == sym) {
            v.push(sym.to_string());
        }
    }
    v.truncate(20);
    v
}

/// Librerie collegabili (lib*.so di sviluppo già installate) che definiscono quei simboli.
fn libs_defining(syms: &[String]) -> Vec<String> {
    let mut dirs: Vec<std::path::PathBuf> = vec!["/usr/lib".into(), "/usr/lib64".into(), "/lib64".into()];
    if let Ok(rd) = std::fs::read_dir("/usr/lib") {
        dirs.extend(rd.flatten().filter(|e| e.file_name().to_string_lossy().contains("-linux-")).map(|e| e.path()));
    }
    let mut libs: Vec<String> = Vec::new();
    let mut left: Vec<&String> = syms.iter().collect();
    for d in dirs {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let Some(lib) = name.strip_prefix("lib").and_then(|n| n.strip_suffix(".so")) else { continue };
            if left.is_empty() {
                return libs;
            }
            let Ok(out) = std::process::Command::new("nm").args(["-D", "--defined-only"]).arg(e.path()).output() else {
                continue;
            };
            let text = String::from_utf8_lossy(&out.stdout);
            let defined: std::collections::HashSet<&str> = text
                .lines()
                .filter(|l| l.split_whitespace().nth(1).is_some_and(|t| t == "T" || t == "W"))
                .filter_map(|l| l.split_whitespace().nth(2))
                .map(|s| s.split('@').next().unwrap_or(s))
                .collect();
            let before = left.len();
            left.retain(|s| !defined.contains(s.as_str()));
            if left.len() < before && !libs.iter().any(|l| l == lib) {
                libs.push(lib.to_string());
            }
        }
    }
    libs
}

/// Collega le librerie in più: Rust con RUSTFLAGS, autotools con LIBS (vanno dopo gli oggetti),
/// gli altri con LDFLAGS senza «--as-needed», che altrimenti le scarterebbe.
fn add_link_libs(steps: &mut [Step], sys: BuildSystem, libs: &[String]) {
    let (var, val) = match sys {
        BuildSystem::Cargo => ("RUSTFLAGS", libs.iter().map(|l| format!("-C link-arg=-l{l}")).collect::<Vec<_>>().join(" ")),
        BuildSystem::Autotools | BuildSystem::Autogen => ("LIBS", libs.iter().map(|l| format!("-l{l}")).collect::<Vec<_>>().join(" ")),
        _ => ("LDFLAGS", format!("-Wl,--no-as-needed {}", libs.iter().map(|l| format!("-l{l}")).collect::<Vec<_>>().join(" "))),
    };
    for st in steps.iter_mut() {
        let cur = st
            .env
            .iter()
            .rev()
            .find(|(k, _)| k == var)
            .map(|(_, v)| v.clone())
            .or_else(|| std::env::var(var).ok())
            .unwrap_or_default();
        st.env.retain(|(k, _)| k != var);
        st.env.push((var.to_string(), format!("{cur} {val}").trim().to_string()));
    }
}

/// Cargo.lock non si accorda più con Cargo.toml e `--locked` impedisce di aggiornarlo.
fn cargo_lock_stale(output: &[String]) -> bool {
    output.iter().any(|l| {
        l.contains("failed to select a version for")
            || (l.contains("needs to be updated") && l.contains("--locked"))
    })
}

/// Librerie Rust per cui cargo non trova una versione: «failed to select a version for `nix`».
fn stale_crates(output: &[String]) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for l in output {
        if let Some(rest) = l.split("failed to select a version for `").nth(1)
            && let Some((c, _)) = rest.split_once('`')
            && !v.iter().any(|x| x == c)
        {
            v.push(c.to_string());
        }
    }
    v
}

/// cargo o rustc sono troppo vecchi per il progetto o per le librerie che scarica.
fn rust_too_old(output: &[String]) -> bool {
    output.iter().any(|l| {
        l.contains("not stabilized in this version of Cargo")
            || (l.contains("requires rustc") && (l.contains("cannot be built") || l.contains("is not supported")))
            || (l.contains("rustc ") && l.contains("is not supported by the following package"))
            || l.contains("which requires rustc")
            // Libreria scaricata scritta per un cargo più nuovo (resolver 3, nuove chiavi…).
            || (l.contains("failed to parse manifest at") && l.contains("/registry/"))
            || (l.contains("`resolver` setting") && l.contains("is not valid"))
    })
}

/// Installa il Rust più recente che la distro offre in pacchetti con la versione nel nome
/// (Ubuntu: cargo-1.NN in /usr/lib/rust-1.NN/bin, usati per Firefox e simili) e restituisce
/// la cartella da mettere in testa al PATH. Solo se è più nuovo di quello in uso.
fn newer_rust(ctx: &Ctx) -> Option<std::path::PathBuf> {
    if pkgmgr::current() != pkgmgr::Pm::Apt {
        return None;
    }
    let minor = |v: &str| v.strip_prefix("1.").and_then(|r| r.split(['.', ' ']).next()?.parse::<u32>().ok());
    let current = std::process::Command::new("cargo")
        .arg("--version")
        .output()
        .ok()
        .and_then(|o| {
            let t = String::from_utf8_lossy(&o.stdout).to_string();
            minor(t.split_whitespace().nth(1)?)
        })
        .unwrap_or(0);
    let out = std::process::Command::new("apt-cache").args(["pkgnames", "cargo-1."]).output().ok()?;
    let best = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.trim().strip_prefix("cargo-").and_then(|v| minor(v).map(|m| (m, v.to_string()))))
        .filter(|(m, v)| *m > current && !v.contains('-'))
        .max()?;
    let ver = best.1;
    ctx.line(format!("  Uso Rust {ver} della distro (quello predefinito è più vecchio)."));
    if install_for_build(vec![format!("cargo-{ver}"), format!("rustc-{ver}")], "Installazione di Rust più recente", ctx) == Some(false) {
        return None;
    }
    let dir = std::path::PathBuf::from(format!("/usr/lib/rust-{ver}/bin"));
    dir.join("cargo").exists().then_some(dir)
}

/// Versione di Go scritta nel go.mod («go 1.22.1», «toolchain go1.23.0») come (1, 22).
fn go_wanted(dir: &std::path::Path) -> Option<(u32, u32)> {
    let text = std::fs::read_to_string(dir.join("go.mod")).ok()?;
    let v = text.lines().find_map(|l| l.trim().strip_prefix("go "))?.trim().to_string();
    let mut p = v.split(['.', ' ', 'r', 'b']).map(|x| x.parse::<u32>().unwrap_or(0));
    Some((p.next()?, p.next().unwrap_or(0)))
}

/// Il progetto chiede un Go più recente di quello predefinito della distro? Si installa il più
/// recente che la distro ha (pacchetti golang-1.NN-go). Dalla 1.21 in poi è go stesso a
/// scaricare la versione esatta, se serve ancora più nuova.
fn newer_go(dir: &std::path::Path, ctx: &Ctx) -> Option<std::path::PathBuf> {
    if pkgmgr::current() != pkgmgr::Pm::Apt {
        return None;
    }
    let want = go_wanted(dir)?;
    let have = runner::capture("go", &["env", "GOVERSION"])
        .and_then(|t| {
            let mut p = t.trim().trim_start_matches("go").split('.').map(|x| x.parse::<u32>().unwrap_or(0));
            Some((p.next()?, p.next()?))
        })
        .unwrap_or((0, 0));
    if have >= want || have >= (1, 21) {
        return None;
    }
    let out = runner::capture("apt-cache", &["pkgnames", "golang-1."])?;
    let best = out
        .lines()
        .filter_map(|l| l.trim().strip_prefix("golang-1.")?.strip_suffix("-go")?.parse::<u32>().ok())
        .max()?;
    if (1, best) <= have {
        return None;
    }
    ctx.line("");
    ctx.line(format!("▶ Il progetto chiede Go {}.{}, più recente di quello predefinito della distro: uso Go 1.{best}.", want.0, want.1));
    if install_for_build(vec![format!("golang-1.{best}-go")], "Installazione di Go più recente", ctx) == Some(false) {
        return None;
    }
    let d = std::path::PathBuf::from(format!("/usr/lib/go-1.{best}/bin"));
    d.join("go").exists().then_some(d)
}

/// Progetto qmake non riuscito senza dipendenze mancanti: si passa all'altra versione di Qt
/// (5 ↔ 6), se la distro ce l'ha, ripartendo da una cartella senza file compilati.
fn switch_qmake_qt(dir: &std::path::Path, ctx: &Ctx) -> bool {
    let other = if detect::qmake_qt(dir) == 6 { 5 } else { 6 };
    if other == 5 && detect::qmake_only_qt6(dir) {
        return false;
    }
    let mark = dir.join(detect::BUILD_DIR);
    if std::fs::create_dir_all(&mark).is_err()
        || std::fs::write(mark.join(detect::QMAKE_QT_MARK), format!("{other}\n{}\n", versions::distro_name())).is_err()
    {
        return false;
    }
    let pm = pkgmgr::current();
    let missing = prescan::missing(&prescan::declared(dir, BuildSystem::QMake), pm);
    ctx.line("");
    ctx.line(format!("▶ Con questa versione di Qt non si compila: il progetto può essere scritto per Qt {other}, riprovo con quella."));
    if install_for_build(chosen_packages(&deps::resolve(&missing)), "Installazione delle dipendenze del progetto", ctx) == Some(false) {
        return false;
    }
    let _ = run_steps(
        &[Step::user(
            "Pulizia dei file compilati (make distclean)",
            "sh",
            vec!["-c".into(), "[ ! -f Makefile ] || make -s distclean >/dev/null 2>&1; true".into()],
            Some(dir.to_path_buf()),
        )],
        ctx,
    );
    resume::clean_qmake(dir, true);
    true
}

/// Intestazione che esiste solo su Windows o macOS: inutile cercarla nella distro. «windows.h»
/// da sola non basta se la distro ha questo programma (lì il file si esclude con un'opzione).
fn foreign_header(m: &deps::Missing, known: bool) -> Option<(&'static str, String)> {
    let deps::Missing::Header(h) = m else { return None };
    let l = h.to_lowercase();
    let windows = l.starts_with("winrt/") || ["combaseapi.h", "unknwn.h", "objbase.h"].contains(&l.as_str());
    let maybe = ["windows.h", "windowsx.h", "winsock2.h", "winbase.h"].contains(&l.as_str());
    let mac = ["cocoa/", "appkit/", "corefoundation/", "uikit/", "applicationservices/"].iter().any(|p| l.starts_with(p));
    if windows || maybe && !known {
        Some(("Windows", h.clone()))
    } else if mac && !known {
        Some(("macOS", h.clone()))
    } else {
        None
    }
}

/// File vuoti lasciati da un comando fallito («pyuic6 a.ui > a.py»): make li crede già fatti e al
/// giro dopo il programma resta senza quella parte. Si tolgono quelli creati in questo giro.
fn remove_empty_outputs(dir: &std::path::Path, since: std::time::SystemTime) {
    const EXT: [&str; 12] = ["py", "c", "h", "cc", "cpp", "hpp", "cxx", "vala", "js", "xml", "1", "8"];
    let since = since - std::time::Duration::from_secs(1);
    for r in package::list_files(dir) {
        let p = dir.join(&r);
        let ours = r.extension().is_some_and(|x| EXT.contains(&x.to_string_lossy().as_ref()))
            && r.file_name().is_some_and(|n| n != "__init__.py")
            && !r.starts_with(".git")
            && std::fs::symlink_metadata(&p).is_ok_and(|m| m.is_file() && m.len() == 0 && m.modified().is_ok_and(|t| t >= since));
        if ours {
            let _ = std::fs::remove_file(&p);
        }
    }
}

/// La libreria chiesta dal progetto (non da un'altra libreria) che pip non riesce a compilare.
fn failed_requirement(output: &[String]) -> Option<String> {
    let clean = |l: &String| l.trim_start_matches(['│', ' ']).to_string();
    let same = |a: &str, b: &str| a.to_lowercase().replace(['_', '.'], "-") == b.to_lowercase().replace(['_', '.'], "-");
    let wanted: Vec<String> = output
        .iter()
        .map(clean)
        .filter_map(|l| {
            let (n, from) = l.strip_prefix("Collecting ")?.split_once(" (from ")?;
            // «(from matplotlib->progetto==1)» è una dipendenza di una dipendenza.
            (!from.contains("->")).then(|| n.split(['=', '<', '>', '!', '~', '[', ' ', ';']).next().unwrap_or("").to_string())
        })
        .collect();
    output.iter().map(clean).find_map(|l| {
        let n = ["╰─> ", "Failed building wheel for ", "Failed to build "].iter().find_map(|p| l.split_once(p)).map(|(_, r)| r.trim_matches([' ', '\'']).to_string())?;
        let n = n.split_whitespace().next()?.trim_matches('\'').to_string();
        wanted.iter().find(|w| same(w, &n)).cloned()
    })
}

/// Librerie Python che si trovano solo in sorgenti (nome su PyPI, modulo): collegano librerie
/// della distro, che le dà già pronte e della versione giusta.
const DISTRO_PYTHON: &[(&str, &str)] = &[
    ("pygobject", "gi"),
    ("pycairo", "cairo"),
    ("dbus-python", "dbus"),
    ("pycups", "cups"),
    ("python-apt", "apt"),
    ("pygobject-stubs", "gi"),
];

/// PyQt5 della distro, se è abbastanza recente per il progetto: quella di pip si chiude da sola
/// (Segmentation fault) quando Qt scrive un avviso, per un errore nella sua configurazione
/// interna. Con i suoi moduli aggiuntivi presi da pip non si può mescolare.
fn distro_pyqt5(dir: &std::path::Path) -> Option<String> {
    let text = python_requirements(dir);
    let least = pyqt5_least(&text)?;
    let pkg = pkgmgr::current().available(&["python3-pyqt5".to_string()]).into_iter().next()?;
    let policy = runner::capture("apt-cache", &["policy", &pkg])?;
    let have = policy.lines().find_map(|l| l.trim().strip_prefix("Candidate:"))?.trim().to_string();
    (builddep::version_cmp(&builddep::upstream_version(&have), &least) != std::cmp::Ordering::Less).then_some(pkg)
}

/// La versione minima di PyQt5 chiesta dal progetto («0» se non lo dice), None se non la usa o
/// se usa anche moduli aggiuntivi (PyQtWebEngine, QScintilla…).
fn pyqt5_least(text: &str) -> Option<String> {
    if ["pyqtwebengine", "pyqtchart", "pyqtdatavisualization", "pyqt3d", "pyqt5-qt5", "qscintilla", "pyqtnetworkauth", "pyqtpurchasing"].iter().any(|m| text.contains(m)) {
        return None;
    }
    let mut least = None;
    for (i, _) in text.match_indices("pyqt5") {
        let rest = &text[i + 5..];
        if rest.starts_with(|c: char| c.is_alphanumeric() || "-_.".contains(c)) {
            continue;
        }
        let spec: String = rest.chars().take_while(|c| !"\n\"';#".contains(*c)).collect();
        let min = spec
            .split(',')
            .filter_map(|p| p.trim_matches([' ', '(', ')', '[', ']']).strip_prefix(['>', '=', '~']))
            .map(|p| p.trim_start_matches(['=', ' ']).trim_end_matches([')', '*', '.', ' ']).to_string())
            .find(|p| p.starts_with(|c: char| c.is_ascii_digit()))
            .unwrap_or_else(|| "0".into());
        least = Some(min);
        break;
    }
    least
}

/// I file in cui un progetto Python elenca le sue librerie, in minuscolo.
fn python_requirements(dir: &std::path::Path) -> String {
    ["setup.py", "setup.cfg", "pyproject.toml", "requirements.txt"].iter().filter_map(|f| std::fs::read_to_string(dir.join(f)).ok()).collect::<String>().to_lowercase()
}

/// Quelle che il progetto nomina e che la distro ha già installato: pip non deve ricompilarle.
fn distro_python(dir: &std::path::Path) -> Vec<&'static str> {
    let text = python_requirements(dir);
    let mut roots: Vec<std::path::PathBuf> = vec!["/usr/lib/python3/dist-packages".into()];
    for d in ["/usr/lib", "/usr/lib64"] {
        roots.extend(std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path().join("site-packages")).filter(|p| p.is_dir()));
    }
    let here = |m: &str| {
        roots.iter().any(|r| {
            r.join(m).is_dir() || std::fs::read_dir(r).into_iter().flatten().flatten().any(|e| e.file_name().to_string_lossy().starts_with(&format!("{m}.cpython")))
        })
    };
    DISTRO_PYTHON.iter().filter(|(d, m)| text.contains(d) && here(m)).map(|(d, _)| *d).collect()
}

/// Cartelle del progetto con i .ts da cui nascono i .qm che make non sa fare.
fn untranslated(output: &[String], dir: &std::path::Path) -> Vec<PathBuf> {
    let wanted: Vec<String> = output
        .iter()
        .filter_map(|l| l.split("No rule to make target ").nth(1))
        .filter_map(|r| r.trim_start_matches(['\'', '`']).split('\'').next()?.strip_suffix(".qm").map(|s| format!("{}.ts", s.rsplit('/').next().unwrap_or(s))))
        .collect();
    if wanted.is_empty() {
        return vec![];
    }
    let mut v: Vec<PathBuf> = package::list_files(dir)
        .into_iter()
        .filter(|f| f.file_name().is_some_and(|n| wanted.iter().any(|w| n == w.as_str())))
        .filter_map(|f| dir.join(f).parent().map(std::path::Path::to_path_buf))
        .collect();
    v.sort();
    v.dedup();
    v
}

/// Rende più recenti, nell'ordine in cui nascono, i file generati da autoconf e automake.
fn touch_generated(dir: &std::path::Path) {
    let files = package::list_files(dir);
    let named = |f: &std::path::Path, n: &[&str]| f.file_name().is_some_and(|x| n.iter().any(|n| x == *n));
    let steps: [&[&str]; 3] = [&["aclocal.m4"], &["Makefile.in", "config.h.in"], &["configure"]];
    let start = std::time::SystemTime::now();
    for (i, names) in steps.iter().enumerate() {
        let when = start + std::time::Duration::from_millis(10 * i as u64);
        for f in files.iter().filter(|f| named(f, names) && !f.starts_with(detect::BUILD_DIR)) {
            if let Ok(h) = std::fs::File::options().append(true).open(dir.join(f)) {
                let _ = h.set_modified(when);
            }
        }
    }
}

/// Toglie da .cargo/config.toml il rinvio a una cartella di librerie («directory = "vendor"») che
/// non c'è: succede con i sorgenti presi dal repository o ripuliti da una distro.
fn drop_absent_vendor(dir: &std::path::Path) -> bool {
    ["config.toml", "config"].iter().map(|n| dir.join(".cargo").join(n)).any(|p| {
        let Ok(text) = std::fs::read_to_string(&p) else { return false };
        let absent = text.lines().any(|l| {
            l.trim().strip_prefix("directory").and_then(|r| r.trim().strip_prefix('=')).is_some_and(|d| !dir.join(d.trim().trim_matches('"')).is_dir())
        });
        let kept: String = text.lines().filter(|l| !l.trim().starts_with("replace-with")).map(|l| format!("{l}\n")).collect();
        absent && kept.len() < text.len() && std::fs::write(&p, kept).is_ok()
    })
}

/// Una libreria chiesta dal progetto con la versione esatta («Collecting pygame==2.0.1 (from …)»)
/// non si trova o non si compila con il Python di questa distro.
fn pinned_failure(output: &[String]) -> bool {
    let pinned: Vec<&str> = output
        .iter()
        .filter_map(|l| l.trim_start_matches(['│', ' ']).strip_prefix("Collecting "))
        .filter(|l| l.contains(" (from "))
        .filter_map(|l| l.split_once("=="))
        .map(|(n, _)| n.split('[').next().unwrap_or(n))
        .collect();
    let failed = |n: &str| {
        output.iter().any(|l| {
            let named = |p: &str| l.split_once(p).is_some_and(|(_, r)| r.trim_start_matches(['\'', ' ']).to_lowercase().starts_with(&n.to_lowercase()));
            named("Failed to build ") || named("Failed building wheel for ") || named("╰─> ")
        })
    };
    pinned.iter().any(|n| failed(n))
        || output.iter().any(|l| l.contains("No matching distribution found for ") && l.contains("=="))
}

/// pip non ha potuto preparare il progetto perché manca un modulo nell'ambiente isolato
/// (ModuleNotFoundError/ImportError mentre legge setup.py o le richieste di compilazione).
fn pip_needs_system(output: &[String]) -> bool {
    let preparing = output.iter().any(|l| {
        l.contains("Getting requirements to build")
            || l.contains("Preparing metadata")
            || l.contains("python setup.py egg_info")
    });
    // setup.py che controlla da sé i moduli e si ferma con un messaggio suo.
    let refused = output.iter().any(|l| {
        (l.contains("Getting requirements to build") || l.contains("Preparing metadata")) && l.contains("finished with status 'error'")
    });
    preparing
        && output.iter().any(|l| {
            refused
                || l.contains("ModuleNotFoundError: No module named") || l.contains("ImportError: No module named")
        })
}

/// Le intestazioni aggiunte a mano («-include QPainterPath») valgono per tutto il progetto, ma
/// una sua parte può non avere quella libreria: si passano da un file che le include solo dove
/// il compilatore le trova.
fn gather_includes(dir: &std::path::Path, flags: &[String]) -> Vec<String> {
    let (inc, mut rest): (Vec<String>, Vec<String>) = flags.iter().cloned().partition(|f| f.starts_with("-include "));
    let file = dir.join(detect::BUILD_DIR).join("ci-intestazioni.h");
    let text: String = inc
        .iter()
        .filter_map(|f| f.strip_prefix("-include "))
        .map(|h| format!("#if __has_include(<{h}>)\n#include <{h}>\n#endif\n"))
        .collect();
    if inc.is_empty()
        || file.to_string_lossy().contains(' ')
        || std::fs::create_dir_all(dir.join(detect::BUILD_DIR)).is_err()
        || std::fs::write(&file, text).is_err()
    {
        return flags.to_vec();
    }
    rest.push(format!("-include {}", file.display()));
    rest
}

/// Compilatori C++ da mettere davanti nel PATH, che alzano lo standard («-std=c++11» → 20) dovunque
/// il progetto lo abbia scritto: vale per CMake, meson, qmake, autotools e Makefile. Uno standard
/// più recente chiesto da qualche file resta com'è.
fn cxx_wrappers(std: u32) -> Option<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let d = source::cache_dir().join(format!("compilatori/cxx{std}"));
    std::fs::create_dir_all(&d).ok()?;
    let newer: Vec<&str> = [(17, "17|1z"), (20, "20|2a"), (23, "23|2b"), (26, "26|2c")]
        .iter()
        .filter(|(n, _)| *n >= std)
        .flat_map(|(_, s)| s.split('|'))
        .collect();
    let keep: Vec<String> = newer.iter().map(|s| format!("-std=*++{s}")).collect();
    let mut any = false;
    for name in ["c++", "g++", "x86_64-linux-gnu-g++", "clang++"] {
        let Some(real) = ["/usr/bin", "/usr/local/bin"].iter().map(|b| std::path::Path::new(b).join(name)).find(|p| p.exists()) else {
            continue;
        };
        // Opzione aggiunta in fondo: per GCC e clang vale l'ultima.
        let text = format!(
            "#!/bin/sh\n# Crogiolo: standard C++ minimo {std}\nfor a; do case $a in\n{}) exec {real} \"$@\";;\n*.c) exec {real} \"$@\";;\nesac; done\nexec {real} \"$@\" -std=gnu++{std}\n",
            keep.join("|"),
            real = real.display()
        );
        let p = d.join(name);
        any |= std::fs::write(&p, text).is_ok() && std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).is_ok();
    }
    any.then_some(d)
}

/// Aggiunge le opzioni di compatibilità a CFLAGS/CXXFLAGS dei passi (dopo quelle già
/// impostate; autotools e make senza CFLAGS usano «-O2 -g», che si rimette).
fn add_compat_flags(steps: &mut [Step], sys: BuildSystem, c: &[String], cxx: &[String]) {
    let base = if matches!(sys, BuildSystem::CMake | BuildSystem::Meson) { "" } else { "-O2 -g" };
    for st in steps.iter_mut() {
        for (var, extra) in [("CFLAGS", c), ("CXXFLAGS", cxx)] {
            if extra.is_empty() {
                continue;
            }
            let cur = st
                .env
                .iter()
                .rev()
                .find(|(k, _)| k == var)
                .map(|(_, v)| v.clone())
                .or_else(|| std::env::var(var).ok())
                .unwrap_or_else(|| base.to_string());
            let v = format!("{cur} {}", extra.join(" ")).trim().to_string();
            st.env.retain(|(k, _)| k != var);
            st.env.push((var.to_string(), v));
        }
    }
}

/// L'errore non dipende da librerie o programmi mancanti: lo si dice e si mostrano i
/// messaggi che contano, invece di incolpare una dipendenza.
fn explain_not_deps(output: &[String], ctx: &Ctx) {
    ctx.line("");
    ctx.line("✘ L'errore non dipende da dipendenze mancanti. I messaggi che contano:");
    let errs = joblog::key_errors(output, 6);
    if errs.is_empty() {
        ctx.line("  (nessun messaggio chiaro: guarda le ultime righe qui sopra)");
    }
    for e in &errs {
        ctx.line(format!("  | {e}"));
    }
    // Un file che il progetto doveva scaricare: su un'altra base sarebbe lo stesso.
    let hosts = runner::UNREACHABLE.lock().map(|v| v.clone()).unwrap_or_default();
    let lost_file = |e: &String| {
        ["no known rule to make", "No rule to make target", "No such file or directory", "ould not resolve host"].iter().any(|k| e.contains(k))
            || e.to_lowercase().contains("download")
            || runner::unreachable_host(e).is_some()
    };
    if !hosts.is_empty() && errs.iter().any(lost_file) {
        ctx.line("");
        ctx.line(format!(
            "✘ Durante la compilazione il progetto scarica dei file da {}, che non risponde: senza quei file non si compila.",
            hosts.join(", ")
        ));
        ctx.line("  Cosa fare: controlla la connessione e riprova più tardi, oppure usa l'archivio completo del progetto, se c'è.");
        newer::NOWHERE.store(true, Ordering::SeqCst);
    }
    // Errore dentro i file di una libreria della distro, non del progetto: le versioni non
    // vanno d'accordo (troppo vecchia, o con un difetto noto). Vale per qualsiasi progetto.
    if let Some(path) = errs.iter().find_map(|e| system_file_in(e)) {
        let owner = std::process::Command::new("dpkg")
            .args(["-S", &path])
            .output()
            .ok()
            .and_then(|o| String::from_utf8_lossy(&o.stdout).split(':').next().map(|s| s.trim().to_string()))
            .filter(|s| !s.is_empty());
        ctx.line("");
        ctx.line(format!(
            "  L'errore nasce in un file della distro ({path}{}), non nel progetto: la versione di quella libreria \
             in {} non va d'accordo con questo progetto (troppo vecchia o con un difetto).",
            owner.map(|o| format!(", pacchetto {o}")).unwrap_or_default(),
            versions::distro_name()
        ));
        ctx.line(if container::inside() {
            "  Cosa fare: scegli una base del contenitore più recente nelle Impostazioni e riprova."
        } else {
            "  Cosa fare: crea un'AppImage con una base del contenitore più recente, oppure usa una versione del progetto più vecchia."
        });
    }
}

/// Percorso di un file di sistema (/usr/…) citato in una riga di errore, senza riga e colonna.
fn system_file_in(line: &str) -> Option<String> {
    let i = line.find("/usr/")?;
    let p: String = line[i..].chars().take_while(|c| !c.is_whitespace() && *c != ':' && *c != '(' && *c != ')').collect();
    // I moduli di CMake e la libreria standard del compilatore riportano errori del progetto.
    let generic = (p.starts_with("/usr/share/cmake") && p.contains("/Modules/"))
        || p.starts_with("/usr/include/c++/")
        || p.starts_with("/usr/lib/gcc/");
    (!generic && p.len() > 5 && std::path::Path::new(&p).extension().is_some()).then_some(p)
}

/// Librerie delle funzioni facoltative che la configurazione ha cercato senza trovarle:
/// installa quelle che la distro offre. true se ha installato qualcosa (va riconfigurato).
/// Si saltano i programmi (di solito documentazione o test) e le librerie troppo vecchie.
fn install_optional(conf_out: &[String], ctx: &Ctx) -> bool {
    let too_old: Vec<String> = versions::from_log(conf_out)
        .into_iter()
        .map(|t| t.what)
        .collect();
    let found: Vec<deps::Missing> = deps::parse_optional(conf_out)
        .into_iter()
        .filter(|m| !matches!(m, deps::Missing::Program(_)))
        .filter(|m| !too_old.iter().any(|o| m.describe().contains(o.as_str())))
        .collect();
    if found.is_empty() {
        return false;
    }
    let pm = pkgmgr::current();
    let pkgs = chosen_packages(&deps::resolve(&found));
    let pkgs = pm.missing(&pm.available(&pkgs));
    if pkgs.is_empty() {
        return false;
    }
    ctx.line("");
    ctx.line(format!(
        "▶ Funzioni facoltative: {} librerie disponibili ({}). Le installo e riconfiguro.",
        pkgs.len(),
        pkgs.join(" ")
    ));
    ctx.line("  (Si può disattivare nelle Impostazioni: «Includi le funzioni facoltative»)");
    let names = pkgs.clone();
    let done = install_for_build(
        pkgs,
        "Installazione delle librerie per le funzioni facoltative",
        ctx,
    ) == Some(true);
    if done && container::inside() {
        let list = std::fs::read_to_string(OPTIONAL_LIST).unwrap_or_default();
        let _ = std::fs::create_dir_all("/var/lib/compila-installa");
        let _ = std::fs::write(OPTIONAL_LIST, format!("{}\n{}", list.trim_end(), names.join("\n")));
    }
    done
}

/// Staging come utente, creazione del pacchetto e, se richiesto, installazione del .deb.
fn create_package(
    dir: &std::path::Path,
    sys: BuildSystem,
    fmt: Format,
    meta: &package::Meta,
    out_dir: &std::path::Path,
    install: bool,
    ctx: &Ctx,
) -> bool {
    let Some(root) = package::stage(sys, dir, ctx) else {
        return false;
    };
    let pm = pkgmgr::current();
    let mut meta = meta.clone();
    // Versione presa dal sorgente (es. un commit git) ma pip conosce quella vera: si usa quella.
    if sys == BuildSystem::Python
        && !meta.version.contains('.')
        && let Some(v) = package::python_version(dir)
    {
        ctx.line(format!("  Versione del programma (da pip): {v}"));
        meta.version = detect::sanitize_version(&v);
    }
    // Dipendenze che servono all'avvio (moduli QML, plugin Qt): si installano qui, così il
    // programma parte su questo PC, e vanno nel pacchetto, così parte anche sugli altri.
    let runtime = runtime::runtime_packages(pm, dir, &root);
    if !runtime.is_empty() {
        ctx.line("▶ Dipendenze che servono all'avvio (moduli QML, plugin Qt)");
        let found = if matches!(pm, pkgmgr::Pm::Apt | pkgmgr::Pm::Pacman) {
            pm.available(&runtime)
        } else {
            runtime
        };
        if !found.is_empty() {
            ctx.line(format!("  {}", found.join(" ")));
            if install_missing(
                found.clone(),
                "Installazione delle dipendenze di avvio",
                ctx,
            ) == Some(false)
            {
                return false;
            }
        }
        meta.runtime = found;
        if matches!(pm, pkgmgr::Pm::Dnf | pkgmgr::Pm::Zypper) {
            let absent = pm.missing(&meta.runtime);
            meta.runtime.retain(|p| !absent.contains(p));
        }
    }
    // Programma Python: serve l'interprete di sistema (gli avvii usano /usr/bin/python3).
    if sys == BuildSystem::Python && !meta.runtime.iter().any(|r| r == "python3") {
        meta.runtime.push("python3".into());
    }
    // Comandi che un programma in Rust o in Go avvia per nome. (Nell'AppImage si copiano: companions.)
    if fmt == Format::Deb && matches!(sys, BuildSystem::Cargo | BuildSystem::Go) {
        let mut need: Vec<String> = companions::called(dir).into_iter().map(|(_, p)| p).collect();
        need.sort();
        need.dedup();
        need.retain(|p| !meta.runtime.contains(p));
        if !need.is_empty() {
            ctx.line(format!("  Il programma avvia comandi di altri pacchetti, che diventano dipendenze: {}", need.join(" ")));
            meta.runtime.extend(need);
        }
    }
    let local = root.join("usr/local");
    // Programma Python installato con Meson, CMake o make: moduli e librerie GObject che importa.
    // (Nell'AppImage si copiano: ci pensa package::build.)
    if sys != BuildSystem::Python && fmt == Format::Deb && pm == pkgmgr::Pm::Apt {
        let mut need = scripts::python_depends(&local);
        need.retain(|p| !meta.runtime.contains(p));
        if !need.is_empty() {
            ctx.line(format!("▶ Programma Python: dipendenze lette dai suoi import: {}", need.join(" ")));
            if install_missing(pm.missing(&need), "Installazione delle dipendenze di avvio", ctx) == Some(false) {
                return false;
            }
            meta.runtime.extend(need);
        }
    }
    let to_try = runtime::program_to_try(&local, &meta.name);
    let qt = runtime::qt_major(&root);
    if fmt == Format::AppImage
        && let Some(v) = qt
    {
        package::complete_qml(dir, v, ctx);
    }
    // Pacchetto → (installazione) → prova di avvio; se manca qualcosa lo si installa, lo si
    // aggiunge alle dipendenze e si rifà il pacchetto. fix_launch dice di no quando la prova non
    // nomina niente di nuovo, quindi ogni giro fa un passo avanti; il limite è solo una sicurezza.
    const ROUNDS: usize = 10;
    let mut added: Vec<String> = Vec::new();
    for round in 0..ROUNDS {
        let built = package::build(fmt, dir, &root, &meta, out_dir, ctx);
        let appimage_missing = package::take_launch_missing();
        let file = match built {
            Some(f) => f,
            None if !appimage_missing.is_empty() && round + 1 < ROUNDS => {
                added.extend(runtime::missing_names(&appimage_missing));
                if !fix_launch(pm, &appimage_missing, qt, &mut meta, ctx) {
                    return false;
                }
                continue;
            }
            None => {
                if !appimage_missing.is_empty() {
                    ctx.line(format!(
                        "  Dopo {ROUNDS} tentativi manca ancora: {} (già aggiunti: {})",
                        runtime::missing_names(&appimage_missing).join(", "),
                        added.join(", ")
                    ));
                }
                ctx.line("✘ Il pacchetto non è stato creato.");
                ctx.line(
                    "  La compilazione è salva: «Crea pacchetto» rifà solo il pacchetto, senza ricompilare.",
                );
                return false;
            }
        };
        ctx.line("");
        ctx.line(format!("✔ Pacchetto creato: {}", file.display()));
        if install {
            if !install_file("Installazione del pacchetto", &file, ctx) {
                return false;
            }
            ctx.line(format!(
                "✔ Installato «{}». Lo rimuovi da «Installati».",
                meta.name
            ));
        }
        // L'AppImage è già stata provata da package::build.
        if fmt == Format::AppImage {
            return true;
        }
        let Some((prog, gui)) = &to_try else {
            return true;
        };
        ctx.line(format!("▶ Prova di avvio di «{prog}» (senza finestre)"));
        let (exe, (env, schemas)) = if install {
            (PathBuf::from("/usr/local/bin").join(prog), (vec![], None))
        } else {
            // Non installato: si prova dalla cartella del pacchetto.
            let libs = package::lib_dirs(&local);
            (
                local.join("bin").join(prog),
                runtime::staged_env(&local, &libs),
            )
        };
        let args: &[&str] = if *gui { &[] } else { &["--version"] };
        let l = runtime::try_launch(&exe, args, &env);
        if let Some(t) = schemas {
            let _ = std::fs::remove_dir_all(t);
        }
        if l.ok {
            ctx.line("  ✔ Parte");
            return true;
        }
        ctx.line(format!(
            "  ✘ Non parte: {}",
            l.error.as_deref().unwrap_or("errore all'avvio")
        ));
        if round + 1 == ROUNDS || !fix_launch(pm, &l.missing, qt, &mut meta, ctx) {
            return false;
        }
        ctx.line("  Rifaccio il pacchetto con le nuove dipendenze e lo riprovo.");
    }
    false
}

/// Installa ciò che mancava all'avvio e lo aggiunge alle dipendenze del pacchetto.
/// Ritorna false se non c'è niente di nuovo da installare (inutile riprovare).
fn fix_launch(
    pm: pkgmgr::Pm,
    missing: &[runtime::LaunchMissing],
    qt: Option<u8>,
    meta: &mut package::Meta,
    ctx: &Ctx,
) -> bool {
    runtime::ask_qml(missing);
    let mut pkgs = runtime::launch_packages(pm, missing, qt);
    if matches!(pm, pkgmgr::Pm::Apt | pkgmgr::Pm::Pacman) {
        pkgs = pm.available(&pkgs);
    }
    pkgs.retain(|p| !meta.runtime.contains(p));
    if pkgs.is_empty() && scripts::forced_is_here() {
        ctx.line("  Il modulo che manca è già qui: lo includo nell'AppImage.");
        return true;
    }
    if pkgs.is_empty() {
        ctx.line("  Non trovo un pacchetto che risolva l'errore: guarda le ultime righe del log.");
        return false;
    }
    ctx.line(format!("  Manca all'avvio: {}", pkgs.join(" ")));
    if install_missing(pkgs.clone(), "Installazione delle dipendenze di avvio", ctx) == Some(false)
    {
        return false;
    }
    // Su dnf e zypper i nomi si verificano solo installando: una dipendenza che la distro non ha
    // renderebbe il pacchetto impossibile da installare.
    if matches!(pm, pkgmgr::Pm::Dnf | pkgmgr::Pm::Zypper) {
        let absent = pm.missing(&pkgs);
        pkgs.retain(|p| !absent.contains(p));
        if pkgs.is_empty() {
            ctx.line(format!("  La distro non ha un pacchetto che risolva l'errore: {}", absent.join(" ")));
            return false;
        }
    }
    meta.runtime.extend(pkgs);
    true
}

/// Una voce lunga di un menù a tendina si accorcia con i puntini invece di allargare la finestra.
fn ellipsize(c: &gtk::ComboBoxText) {
    for r in c.cells() {
        if let Some(t) = r.downcast_ref::<gtk::CellRendererText>() {
            t.set_ellipsize(gtk::pango::EllipsizeMode::End);
        }
    }
}

/// La rotella del mouse sopra un menù a tendina, un numero o una scelta di cartella non deve
/// cambiarne il valore mentre si scorre la pagina: si passa alla pagina che scorre.
fn guard_wheel(w: &gtk::Widget) {
    let guarded = w.is::<gtk::ComboBox>()
        || w.is::<gtk::SpinButton>()
        || w.is::<gtk::FileChooserButton>()
        || w.ancestor(gtk::FileChooserButton::static_type()).is_some();
    if guarded {
        w.connect_scroll_event(|w, ev| {
            let mut p = w.parent();
            while let Some(x) = p {
                if let Some(sw) = x.downcast_ref::<gtk::ScrolledWindow>() {
                    sw.event(ev);
                    break;
                }
                p = x.parent();
            }
            glib::Propagation::Stop
        });
    }
    // forall: anche i pezzi interni (la scelta della cartella contiene un menù a tendina).
    if let Some(c) = w.downcast_ref::<gtk::Container>() {
        c.forall(guard_wheel);
    }
}

#[cfg(test)]
mod e2e {
    use super::*;

    #[test]
    fn libreria_facoltativa_che_da_errori() {
        let optional = ["libosl-dev", "libalembic-graphics-dev", "libopentimelineio-dev"].map(String::from);
        let log = ["../source/blender/io/otio/importer/otio_import.hh:23:17: error: 'OPENTIMELINEIO_VERSION_NS' in namespace 'opentimelineio' does not name a type".to_string()];
        assert_eq!(super::guilty_optional(&log, &optional).as_deref(), Some("libopentimelineio-dev"));
        let other = ["../source/a.cc:3:1: error: 'x' was not declared".to_string(), "../io/alembic/a.cc:3:1: warning: alembic".to_string()];
        assert_eq!(super::guilty_optional(&other, &optional), None);
    }

    /// Barra di avanzamento durante un download vero (curl --progress-bar e git --progress):
    /// `cargo test -- --ignored avanzamento_download --nocapture`.
    #[test]
    fn file_di_servizio_di_configure() {
        let f = |t: &str| super::missing_aux_files(&[t.to_string()]);
        assert_eq!(f("configure: error: cannot find required auxiliary files: config.guess config.sub"), ["config.guess", "config.sub"]);
        assert_eq!(f("configure: error: cannot find install-sh, install.sh, or shtool in \".\" \"./..\""), ["install-sh"]);
        assert_eq!(f("configure: error: cannot run /bin/bash ./config.sub"), ["config.guess", "config.sub"]);
        assert!(f("configure: error: cannot find the missing library").len() <= 1);
        assert!(f("checking for missing... no").is_empty());
    }

    #[test]
    fn gettext_dichiarato_esterno() {
        let f = super::external_gettext;
        assert_eq!(f("AM_GNU_GETTEXT_VERSION([0.18])\nAM_GNU_GETTEXT\n"), "AM_GNU_GETTEXT_VERSION([0.18])\nAM_GNU_GETTEXT([external])\n");
        assert_eq!(f("AM_GNU_GETTEXT([], [need-ngettext])"), "AM_GNU_GETTEXT([external], [need-ngettext])");
        assert_eq!(f("AM_GNU_GETTEXT([external])"), "AM_GNU_GETTEXT([external])");
        assert!(super::deps::is_relevant("Makefile.am: error: required file './ChangeLog' not found"));
        assert!(super::deps::is_relevant("autopoint: *** AM_GNU_GETTEXT without 'external' argument is no longer supported in version 0.20"));
    }

    #[test]
    fn compilatore_con_standard_alzato() {
        if !std::path::Path::new("/usr/bin/g++").exists() {
            return;
        }
        let d = super::cxx_wrappers(20).unwrap();
        let run = |std: &str| {
            let o = std::process::Command::new(d.join("g++"))
                .args([std, "-dM", "-E", "-x", "c++", "/dev/null"])
                .output()
                .unwrap();
            let t = String::from_utf8_lossy(&o.stdout).to_string();
            t.lines().find_map(|l| l.strip_prefix("#define __cplusplus ").map(String::from)).unwrap()
        };
        assert!(run("-std=c++11").as_str() >= "202002L");
        assert!(run("-O2").as_str() >= "202002L");
        assert!(run("-std=c++23").as_str() > "202002L");
    }

    #[test]
    fn pacchetti_entrati_dopo() {
        let sk = ["libdtk6core-dev".to_string(), "libpolkit-qt6-dev".into(), "blueprint-compiler".into()];
        assert_eq!(super::skipped_for("dtk6core", &sk), ["libdtk6core-dev"]);
        assert_eq!(super::skipped_for("blueprint-compiler", &sk), ["blueprint-compiler"]);
        assert!(super::skipped_for("x", &sk).is_empty());
    }

    #[test]
    #[ignore]
    fn avanzamento_download() {
        let dir = std::env::temp_dir().join(format!("ci-dl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let steps = [
            Step::user(
                "Download",
                "curl",
                vec![
                    "-fL".into(),
                    "--progress-bar".into(),
                    "-o".into(),
                    dir.join("a.tar.xz").display().to_string(),
                    "https://github.com/htop-dev/htop/releases/download/3.3.0/htop-3.3.0.tar.xz"
                        .into(),
                ],
                None,
            ),
            Step::user(
                "Scaricamento del repository (git clone)",
                "git",
                vec![
                    "clone".into(),
                    "--progress".into(),
                    "--depth".into(),
                    "1".into(),
                    "https://github.com/htop-dev/htop.git".into(),
                    dir.join("htop").display().to_string(),
                ],
                None,
            ),
        ];
        let (c, rx) = ctx();
        assert!(run_steps(&steps, &c));
        let mut t = progress::Tracker::default();
        t.start(&[progress::Phase::Prepare], None, 1.0);
        let (mut partials, mut seen) = (0, vec![]);
        for m in rx.try_iter() {
            match m {
                Msg::Partial(l) => {
                    partials += 1;
                    t.partial(&l);
                }
                Msg::Line(l) => {
                    t.line(&l);
                }
                _ => {}
            }
            t.tick(0.1);
            seen.push(t.value());
        }
        println!(
            "pezzi con \\r: {partials}, valori: {:?}",
            &seen[..seen.len().min(12)]
        );
        assert!(partials > 0 && seen.iter().any(|f| *f > 0.0));
    }

    /// Banco di prova sul sistema, come «Compila e crea pacchetto» dell'interfaccia:
    /// prepara il sorgente (cartella, archivio o link), compila con il ciclo automatico,
    /// crea il pacchetto (.deb o rpm) e lo prova.
    /// `CI_SRC=… CI_OUT=… [CI_INSTALL=1] [CI_APPIMAGE=1] cargo test -- --ignored lavoro_sistema --nocapture`.
    #[test]
    #[ignore]
    fn lavoro_sistema() {
        let src = std::env::var("CI_SRC").unwrap();
        let out = PathBuf::from(std::env::var("CI_OUT").unwrap());
        let (tx, rx) = channel();
        let c = runner::Ctx::new(tx, Arc::default());
        let printer = std::thread::spawn(move || {
            for m in rx {
                if let Msg::Line(l) = m {
                    println!("{l}");
                }
            }
        });
        let t = std::time::Instant::now();
        let ok = (|| {
            let dir = source::prepare(&src, &c)?;
            let sys = detect::detect(&dir);
            let (name, version) = detect::guess_name_version(&dir, sys);
            c.line(format!("PROGETTO {} {name} {version} ({})", dir.display(), sys.label()));
            let fmt0 = if pkgmgr::current() == pkgmgr::Pm::Apt { Format::Deb } else { Format::Rpm };
            // Come il pulsante «Installa strumenti» dell'interfaccia.
            let tools = pkgmgr::current().tools(&[sys], Some(fmt0));
            if install_for_build(tools, "Strumenti di compilazione", &c) == Some(false) {
                return None;
            }
            if !auto_build(&dir, sys, &c, false) {
                return None;
            }
            // CI_APPIMAGE=1: l'AppImage sul sistema, senza contenitore.
            let fmt = if std::env::var("CI_APPIMAGE").is_ok() { Format::AppImage } else { fmt0 };
            let meta = package::Meta { name, version, ..Default::default() };
            create_package(&dir, sys, fmt, &meta, &out, std::env::var("CI_INSTALL").is_ok(), &c).then_some(())
        })()
        .is_some();
        drop(c);
        let _ = printer.join();
        println!("RISULTATO {ok} in {:.1} s", t.elapsed().as_secs_f64());
    }

    /// Compila un progetto vero con il ciclo automatico e stampa il tempo:
    /// `CI_DIR=… cargo test -- --ignored misura_progetto --nocapture`.
    #[test]
    #[ignore]
    fn misura_progetto() {
        let d = PathBuf::from(std::env::var("CI_DIR").unwrap());
        let sys = detect::detect(&d);
        let (c, rx) = ctx();
        let t = std::time::Instant::now();
        let ok = auto_build(&d, sys, &c, false);
        let all = lines(&rx);
        for l in all.iter().filter(|l| {
            l.starts_with('▶') || l.starts_with('✔') || l.starts_with('✘') || l.starts_with("  ")
        }) {
            println!("{l}");
        }
        println!(
            "RISULTATO {ok} in {:.1} s, {} righe",
            t.elapsed().as_secs_f64(),
            all.len()
        );
        assert!(ok);
    }

    fn ctx() -> (Ctx, Receiver<Msg>) {
        let (tx, rx) = channel();
        (Ctx::new(tx, Arc::new(AtomicBool::new(false))), rx)
    }

    fn lines(rx: &Receiver<Msg>) -> Vec<String> {
        rx.try_iter()
            .filter_map(|m| if let Msg::Line(l) = m { Some(l) } else { None })
            .collect()
    }

    fn project(kind: &str, extra: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "ci-test-{kind}-{}-{}",
            std::process::id(),
            extra.len()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            d.join("main.c"),
            "#include <stdio.h>\nint main(){puts(\"ciao\");return 0;}\n",
        )
        .unwrap();
        match kind {
            "cmake" => std::fs::write(d.join("CMakeLists.txt"), format!("cmake_minimum_required(VERSION 3.10)\nproject(ciao C)\n{extra}\nadd_executable(ciao main.c)\ninstall(TARGETS ciao)\n")).unwrap(),
            "meson" => std::fs::write(d.join("meson.build"), format!("project('ciao','c')\n{extra}\nexecutable('ciao','main.c',install:true)\n")).unwrap(),
            _ => unreachable!(),
        }
        d
    }

    #[test]
    fn cmake_builds() {
        let d = project("cmake", "");
        assert_eq!(detect::detect(&d), BuildSystem::CMake);
        let (c, rx) = ctx();
        assert!(
            run_steps(&detect::build_steps(BuildSystem::CMake, &d), &c),
            "{:?}",
            lines(&rx)
        );
        assert!(d.join(detect::BUILD_DIR).join("ciao").exists());
    }

    /// Dal sorgente CMake ai pacchetti .deb e .rpm, senza root. Salta i formati i cui
    /// strumenti mancano. (L'AppImage richiede linuxdeploy scaricato: non è nei test.)
    #[test]
    fn cmake_to_packages() {
        let d = project("cmake", "# pkg");
        let (c, rx) = ctx();
        assert!(run_steps(&detect::build_steps(BuildSystem::CMake, &d), &c));
        let out = d.join("out");
        let meta = package::Meta {
            name: "ciao".into(),
            version: "1.0".into(),
            ..Default::default()
        };
        let mut formats = vec![];
        if detect::which("dpkg-deb").is_some() {
            formats.push(Format::Deb);
        }
        if detect::which("rpmbuild").is_some() {
            formats.push(Format::Rpm);
        }
        for f in formats {
            assert!(
                create_package(&d, BuildSystem::CMake, f, &meta, &out, false, &c),
                "{f:?}: {}",
                lines(&rx).join("\n")
            );
            let file = out.join(package::output_name(f, &meta));
            assert!(file.is_file(), "{f:?}: manca {}", file.display());
        }
    }

    #[test]
    fn meson_missing_dep_is_detected() {
        if detect::which("meson").is_none() {
            return;
        }
        let d = project("meson", "dependency('libfantasma-99')");
        let (c, rx) = ctx();
        assert!(!run_steps(&detect::build_steps(BuildSystem::Meson, &d), &c));
        let m = deps::parse_log(&lines(&rx));
        assert!(
            m.contains(&deps::Missing::PkgConfig("libfantasma-99".into())),
            "{m:?}"
        );
    }

    #[test]
    fn cmake_missing_pkg_is_detected() {
        let d = project(
            "cmake",
            "find_package(PkgConfig REQUIRED)\npkg_check_modules(X REQUIRED fantasma-gtk)",
        );
        let (c, rx) = ctx();
        assert!(!run_steps(&detect::build_steps(BuildSystem::CMake, &d), &c));
        let l = lines(&rx);
        let m = deps::parse_log(&l);
        assert!(
            m.contains(&deps::Missing::PkgConfig("fantasma-gtk".into())),
            "{m:?}\n{}",
            l.join("\n")
        );
    }
}


#[cfg(test)]
mod tests_pip {
    #[test]
    fn intestazione_chiesta_dal_compilatore() {
        let m = [super::deps::Missing::Header("QtSql/private/a_p.h".into())];
        let l = |t: &str| vec![t.to_string()];
        assert!(super::header_stopped_compiler(&m, &l("x.cpp:49:10: fatal error: QtSql/private/a_p.h: No such file or directory")));
        assert!(!super::header_stopped_compiler(&m, &l("CMake Error: QSCI_INCLUDE_DIR")));
        assert!(!super::header_stopped_compiler(&[], &[]));
    }

    #[test]
    fn intestazioni_del_qt_giusto() {
        let c = "Qt6_DIR:PATH=/usr/lib/x86_64-linux-gnu/cmake/Qt6\nQt5_DIR:PATH=Qt5_DIR-NOTFOUND\n";
        assert_eq!(super::cache_qt(c), Some(6));
        assert_eq!(super::cache_qt("Qt5Core_DIR:PATH=/a\nQt6Core_DIR:PATH=/b\n"), None);
        assert!(super::other_qt("x86_64-linux-gnu/qt5", 6) && !super::other_qt("x86_64-linux-gnu/qt6", 6) && !super::other_qt("pbseq", 6));
    }

    #[test]
    fn pyqt5_della_distro() {
        assert_eq!(super::pyqt5_least("pyqt5-sip<=12.15.0; python\npyqt5~=5.11\n").as_deref(), Some("5.11"));
        assert_eq!(super::pyqt5_least("install_requires=['numpy', 'pyqt5']").as_deref(), Some("0"));
        assert_eq!(super::pyqt5_least("pyqt5>=5.12\npyqtwebengine"), None);
        assert_eq!(super::pyqt5_least("pyqt6"), None);
    }

    #[test]
    fn pip_senza_isolamento() {
        let out: Vec<String> = [
            "  Getting requirements to build wheel: started",
            "      ModuleNotFoundError: No module named 'DistUtilsExtra'",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert!(super::pip_needs_system(&out));
        // Un modulo mancante quando il programma gira non c'entra con l'isolamento.
        assert!(!super::pip_needs_system(&out[1..]));
    }

    #[test]
    fn cartella_vendor_assente() {
        let d = std::env::temp_dir().join(format!("ci-vendor-{}", std::process::id()));
        std::fs::create_dir_all(d.join(".cargo")).unwrap();
        let f = d.join(".cargo/config.toml");
        let t = "[source.crates-io]\nreplace-with = \"vendored-sources\"\n\n[source.vendored-sources]\ndirectory = \"vendor\"\n";
        std::fs::write(&f, t).unwrap();
        assert!(super::drop_absent_vendor(&d));
        assert!(!super::drop_absent_vendor(&d));
        assert!(!std::fs::read_to_string(&f).unwrap().contains("replace-with"));
        std::fs::write(&f, t).unwrap();
        std::fs::create_dir_all(d.join("vendor")).unwrap();
        assert!(!super::drop_absent_vendor(&d));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn versioni_esatte_di_python() {
        let out: Vec<String> = [
            "Collecting pygame==2.0.1 (from freealchemist==0.7)",
            "ERROR: Failed to build 'pygame' when getting requirements to build wheel",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert!(out.iter().all(|l| crate::deps::is_relevant(l)));
        let o: Vec<String> = ["  1 │ ", "│ Collecting gpg (from tor==0.3.9)", "│ Collecting six>=1 (from gpg->tor==0.3.9)", "│ ╰─> gpg"].iter().map(|s| s.to_string()).collect();
        assert_eq!(super::failed_requirement(&o).as_deref(), Some("gpg"));
        assert_eq!(super::failed_requirement(&o[..3]), None);
        let o: Vec<String> = ["Collecting PyGObject (from gtimelog==0.11.3)", "ERROR: Failed to build 'PyGObject' when installing build dependencies for pygobject"].map(String::from).to_vec();
        assert_eq!(super::failed_requirement(&o).as_deref(), Some("PyGObject"));
        assert!(super::pinned_failure(&out));
        assert!(!super::pinned_failure(&out[..1]));
        assert!(!super::pinned_failure(&out[1..]));
    }

    /// Le righe che servono ai controlli devono passare il filtro dell'uscita dei passi.
    #[test]
    fn righe_conservate_dal_filtro() {
        let lines = [
            "  Getting requirements to build wheel: started",
            "      ModuleNotFoundError: No module named 'DistUtilsExtra'",
            "  The package requires the Cargo feature called `edition2024`, but that feature is not stabilized in this version of Cargo (1.75.0).",
        ];
        let kept: Vec<String> = lines
            .iter()
            .filter(|l| crate::deps::is_relevant(l) || crate::versions::is_relevant(l))
            .map(|s| s.to_string())
            .collect();
        assert!(super::pip_needs_system(&kept));
        assert!(super::rust_too_old(&kept));
    }

    #[test]
    fn errore_nei_file_di_sistema() {
        assert_eq!(
            super::system_file_in("CMake Error at /usr/lib/x86_64-linux-gnu/cmake/Qt6/QtFeature.cmake:1212 (message):").as_deref(),
            Some("/usr/lib/x86_64-linux-gnu/cmake/Qt6/QtFeature.cmake")
        );
        assert_eq!(super::system_file_in("/usr/include/pbseq/hdf/HDFAtom.hpp:33:28: error: x").as_deref(), Some("/usr/include/pbseq/hdf/HDFAtom.hpp"));
        assert_eq!(super::system_file_in("src/main.c:3: error: x"), None);
        assert_eq!(super::system_file_in("CMake Error at /usr/share/cmake-3.28/Modules/FindPackageHandleStandardArgs.cmake:230 (message):"), None);
        assert_eq!(super::system_file_in("installing in /usr/local now"), None);
    }

    #[test]
    fn podman_dopo_spegnimento() {
        let l = vec!["Error: current system boot ID differs from cached boot ID; an unhandled reboot has occurred. Please delete directories \"/tmp/storage-run-1001/containers\" and \"/tmp/storage-run-1001/libpod/tmp\" and re-run Podman".to_string()];
        assert_eq!(
            super::podman_stale_dirs(&l),
            vec![std::path::PathBuf::from("/tmp/storage-run-1001/containers"), std::path::PathBuf::from("/tmp/storage-run-1001/libpod/tmp")]
        );
        assert!(crate::deps::is_relevant(&l[0]));
    }

    #[test]
    fn simboli_non_definiti() {
        let out: Vec<String> = [
            "pidfile_rs.cgu.0:(.text+0x100): undefined reference to `pidfile_open'",
            "x.o: undefined reference to `pidfile_open'",
            "mold: error: undefined symbol: main.o: str2ba",
            "mold: error: undefined symbol: str2ba",
            "y.o: undefined reference to `Foo::bar(int)'",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(super::undefined_symbols(&out), ["pidfile_open", "str2ba"]);
        assert!(crate::deps::is_relevant(&out[0]));
        // Una funzione della libreria C standard si trova in una libreria collegabile.
        if std::path::Path::new("/usr/bin/nm").exists() {
            assert!(!super::libs_defining(&["inflate".to_string()]).is_empty() || !std::path::Path::new("/usr/include/zlib.h").exists());
        }
    }

    #[test]
    fn cargo_lock_da_aggiornare() {
        let l = |s: &str| vec![s.to_string()];
        assert!(super::cargo_lock_stale(&l("error: failed to select a version for `nix`.")));
        assert!(super::cargo_lock_stale(&l("error: the lock file /x/Cargo.lock needs to be updated but --locked was passed to prevent this")));
        assert!(crate::deps::is_relevant("error: failed to select a version for `nix`."));
        assert!(!super::cargo_lock_stale(&l("error: could not compile `x`")));
        assert_eq!(super::stale_crates(&l("error: failed to select a version for `nix`.")), vec!["nix".to_string()]);
    }

    #[test]
    fn versione_di_go() {
        let d = std::env::temp_dir().join(format!("ci-go-{}", std::process::id()));
        std::fs::create_dir_all(d.join("cmd/prog")).unwrap();
        std::fs::create_dir_all(d.join("examples/uno")).unwrap();
        std::fs::write(d.join("go.mod"), "module github.com/x/prog/v2\n\ngo 1.23.4\ntoolchain go1.24.0\n").unwrap();
        std::fs::write(d.join("cmd/prog/main.go"), "// c\npackage main\n").unwrap();
        std::fs::write(d.join("examples/uno/main.go"), "package main\n").unwrap();
        std::fs::write(d.join("gen.go"), "//go:build ignore\n\npackage main\n").unwrap();
        assert_eq!(super::go_wanted(&d), Some((1, 23)));
        assert_eq!(crate::detect::detect(&d), crate::detect::BuildSystem::Go);
        assert_eq!(crate::detect::go_programs(&d), vec!["./cmd/prog"]);
        assert_eq!(crate::detect::declared_names(&d), vec!["prog"]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn rust_vecchio() {
        let l = |s: &str| vec![s.to_string()];
        assert!(super::rust_too_old(&l("  The package requires the Cargo feature called `edition2024`, but that feature is not stabilized in this version of Cargo (1.75.0).")));
        assert!(super::rust_too_old(&l("error: package `clap v4.5.0` cannot be built because it requires rustc 1.74 or newer, while the currently active rustc version is 1.70.0")));
        assert!(super::rust_too_old(&l("error: rustc 1.75.0 is not supported by the following packages:")));
        assert!(super::rust_too_old(&l("  `resolver` setting `3` is not valid, valid options are \"1\" or \"2\"")));
        assert!(super::rust_too_old(&l("  failed to parse manifest at `/home/u/.cargo/registry/src/index.crates.io-6f/unicode-segmentation-1.14.0/Cargo.toml`")));
        assert!(!super::rust_too_old(&l("error[E0425]: cannot find value `x` in this scope")));
    }
}

#[cfg(test)]
mod tests_pulizia_compilazione {
    #[test]
    fn restano_segno_e_correzioni() {
        let d = std::env::temp_dir().join(format!("ci-svuota-{}", std::process::id()));
        let patches = d.join(crate::builddep::PATCHES_DIR);
        std::fs::create_dir_all(patches.join("debian")).unwrap();
        std::fs::create_dir_all(d.join("meson-private")).unwrap();
        std::fs::write(d.join(".origine"), "x").unwrap();
        std::fs::write(d.join("build.ninja"), "x").unwrap();
        super::wipe_keeping_origin(&d);
        assert!(d.join(".origine").exists() && patches.join("debian").exists());
        assert!(!d.join("meson-private").exists() && !d.join("build.ninja").exists());
        // Senza niente da tenere la cartella sparisce: chi la trova pensa che ci sia già qualcosa.
        std::fs::remove_dir_all(&patches).unwrap();
        std::fs::remove_file(d.join(".origine")).unwrap();
        super::wipe_keeping_origin(&d);
        assert!(!d.exists());
    }
}
