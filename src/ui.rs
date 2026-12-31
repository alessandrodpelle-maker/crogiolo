//! Mattoni dell'interfaccia: riquadri, righe, pulsanti con icona, barra laterale e colori.
//!
//! I colori di fondo e del testo vengono dal tema del sistema; di suo l'app mette solo il
//! colore principale (verde acqua, come l'icona) e quelli delle sezioni nella barra laterale.
//! La forma dei pulsanti e la barra del titolo sono quelle del tema.

use std::path::{Path, PathBuf};

use gtk::glib::translate::ToGlibPtr;
use gtk::prelude::*;
use gtk::{gdk, gdk_pixbuf, glib};

use crate::i18n::tr;

/// Disegno del crogiolo senza sfondo, per la zona dove si trascina il sorgente.
const LOGO: &[u8] = include_bytes!("../packaging/crogiolo-senza-sfondo.svg");

pub fn class(w: &impl IsA<gtk::Widget>, names: &[&str]) {
    for n in names {
        w.style_context().add_class(n);
    }
}

pub fn vbox(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Vertical, spacing)
}

pub fn hbox(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Horizontal, spacing)
}

pub fn icon(name: &str, px: i32) -> gtk::Image {
    let i = gtk::Image::from_icon_name(Some(name), gtk::IconSize::Button);
    i.set_pixel_size(px);
    i
}

pub fn logo(px: i32) -> gtk::Image {
    let l = gdk_pixbuf::PixbufLoader::new();
    l.set_size(px, px);
    let _ = l.write(LOGO);
    let _ = l.close();
    match l.pixbuf() {
        Some(p) => gtk::Image::from_pixbuf(Some(&p)),
        // Senza il lettore di SVG (librsvg) resta un'icona del tema.
        None => icon("package-x-generic", px),
    }
}

/// Testo allineato a sinistra che va a capo.
pub fn text(t: &str, names: &[&str]) -> gtk::Label {
    let l = gtk::Label::builder().label(t).xalign(0.0).wrap(true).build();
    class(&l, names);
    l
}

/// Testo su una riga sola: se non ci sta si accorcia.
pub fn line(t: &str, names: &[&str]) -> gtk::Label {
    let l = gtk::Label::builder().label(t).xalign(0.0).build();
    l.set_ellipsize(gtk::pango::EllipsizeMode::End);
    class(&l, names);
    l
}

/// Riquadro con il bordo: contiene righe (`row`) separate da una linea.
pub fn card() -> gtk::Box {
    let b = vbox(0);
    class(&b, &["ci-card"]);
    b
}

/// Riga di un riquadro: titolo e spiegazione a sinistra, comando a destra.
pub fn row(title: &str, sub: &str, control: Option<&gtk::Widget>) -> gtk::Box {
    let r = hbox(12);
    class(&r, &["ci-row"]);
    let words = vbox(1);
    words.set_valign(gtk::Align::Center);
    words.pack_start(&text(title, &["ci-bold"]), false, false, 0);
    if !sub.is_empty() {
        words.pack_start(&text(sub, &["ci-sub"]), false, false, 0);
    }
    r.pack_start(&words, true, true, 0);
    if let Some(c) = control {
        c.set_valign(gtk::Align::Center);
        r.pack_start(c, false, false, 0);
    }
    r
}

/// Quadratino colorato con un simbolo bianco.
pub fn tile(name: &str, color: &str, px: i32) -> gtk::Box {
    let t = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    class(&t, &["ci-tile", color]);
    t.set_size_request(px, px);
    t.set_valign(gtk::Align::Center);
    t.set_halign(gtk::Align::Center);
    t.set_center_widget(Some(&icon(name, px * 9 / 16)));
    t
}

pub fn button(label: &'static str, icon_name: Option<&str>) -> gtk::Button {
    let b = gtk::Button::with_label(tr(label));
    if let Some(n) = icon_name {
        let i = icon(n, 16);
        i.set_margin_end(4);
        b.set_image(Some(&i));
        b.set_always_show_image(true);
    }
    b.set_valign(gtk::Align::Center);
    b
}

/// Colora il pulsante del passo successivo: in ogni schermata ce n'è uno solo.
pub fn primary(b: &impl IsA<gtk::Widget>) {
    class(b, &["ci-primary"]);
}

/// Pulsante che apre un menù con le voci date (pulsanti già collegati). Il menù si chiude
/// quando se ne preme uno.
pub fn menu(icon_name: &str, tip: &'static str, items: &[gtk::Button]) -> gtk::MenuButton {
    let b = gtk::MenuButton::new();
    b.set_image(Some(&icon(icon_name, 16)));
    b.set_tooltip_text(Some(tr(tip)));
    b.set_valign(gtk::Align::Center);
    if let Some(a) = b.accessible() {
        a.set_name(tr(tip));
    }
    let pop = gtk::Popover::new(Some(&b));
    let col = vbox(0);
    class(&col, &["ci-menu"]);
    for i in items {
        i.set_relief(gtk::ReliefStyle::None);
        if let Some(l) = i.child().and_then(|c| c.downcast::<gtk::Label>().ok()) {
            l.set_xalign(0.0);
        }
        let p = pop.clone();
        i.connect_clicked(move |_| p.popdown());
        col.pack_start(i, false, false, 0);
    }
    col.show_all();
    pop.add(&col);
    b.set_popover(Some(&pop));
    b
}

/// Il tema ha questa icona, e il suo file c'è ancora?
pub fn theme_has(icon: &gtk::gio::Icon) -> bool {
    gtk::IconTheme::default().is_none_or(|t| {
        t.lookup_by_gicon(icon, 36, gtk::IconLookupFlags::empty()).is_some_and(|i| i.filename().is_none_or(|f| f.starts_with("/org/gtk") || f.exists()))
    })
}

/// Fa rileggere a GTK le cartelle delle icone. Da solo guarda se è cambiata «hicolor», non le
/// cartelle dentro: in /usr/local, dove nessuno rifà l'indice delle icone, quella di un programma
/// appena installato si vedrebbe solo riaprendo l'app.
pub fn reread_icons() {
    let Some(theme) = gtk::IconTheme::default() else { return };
    let theme: *mut gtk::ffi::GtkIconTheme = theme.to_glib_none().0;
    let mut dirs = std::ptr::null_mut();
    let mut n = 0;
    // SAFETY: si rimettono le cartelle che il tema ha già, da una copia che si libera dopo.
    unsafe {
        gtk::ffi::gtk_icon_theme_get_search_path(theme, &mut dirs, &mut n);
        gtk::ffi::gtk_icon_theme_set_search_path(theme, dirs as _, n);
        glib::ffi::g_strfreev(dirs);
    }
}

/// Icona di un programma: un file (SVG o PNG) oppure quella generica.
pub fn set_app_icon(img: &gtk::Image, file: Option<&Path>, px: i32) {
    let scale = img.scale_factor().max(1);
    let pix = file.and_then(|p| gdk_pixbuf::Pixbuf::from_file_at_size(p, px * scale, px * scale).ok());
    match pix.and_then(|p| p.create_surface(scale, None::<&gdk::Window>)) {
        Some(s) => img.set_from_surface(Some(&s)),
        None => {
            img.set_from_icon_name(Some("package-x-generic"), gtk::IconSize::Button);
            img.set_pixel_size(px);
        }
    }
}

/// L'icona del programma dentro i suoi sorgenti: un SVG o PNG che si chiama come il
/// progetto («inkscape.svg», «org.inkscape.Inkscape.svg»). Si guardano al massimo 20.000 voci.
pub fn find_icon(dir: &Path, name: &str) -> Option<PathBuf> {
    let name = name.to_lowercase();
    if name.len() < 2 {
        return None;
    }
    let mut todo = std::collections::VecDeque::from([(dir.to_path_buf(), 0)]);
    let mut left = 20_000;
    let mut best: Option<(i64, PathBuf)> = None;
    while let Some((d, depth)) = todo.pop_front() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            left -= 1;
            if left == 0 {
                return best.map(|b| b.1);
            }
            let Ok(kind) = e.file_type() else { continue };
            let p = e.path();
            let file = e.file_name().to_string_lossy().to_lowercase();
            if kind.is_dir() {
                if depth < 7 && !file.starts_with('.') {
                    todo.push_back((p, depth + 1));
                }
                continue;
            }
            let Some((stem, ext)) = file.rsplit_once('.') else { continue };
            if !kind.is_file() || !matches!(ext, "svg" | "png") || !(stem == name || stem.ends_with(&format!(".{name}"))) {
                continue;
            }
            // Vince l'SVG, poi il PNG più grande; oltre 2 MB non è un'icona.
            let size = e.metadata().map(|m| m.len() as i64).unwrap_or(i64::MAX);
            let score = if ext == "svg" { 1 << 40 } else { size };
            if size <= 2 << 20 && best.as_ref().is_none_or(|b| score > b.0) {
                best = Some((score, p));
            }
        }
    }
    best.map(|b| b.1)
}

/// Voce della barra laterale.
pub fn nav_item(group: Option<&gtk::RadioButton>, label: &'static str, icon_name: &str, color: &str) -> (gtk::RadioButton, gtk::Label) {
    let b = gtk::RadioButton::new();
    if let Some(g) = group {
        b.join_group(Some(g));
    }
    b.set_mode(false);
    b.set_relief(gtk::ReliefStyle::None);
    class(&b, &["ci-nav"]);
    let r = hbox(11);
    r.pack_start(&tile(icon_name, color, 30), false, false, 0);
    // Il nome si legge sempre intero: con un carattere largo si allarga la barra.
    let name = line(tr(label), &[]);
    name.set_ellipsize(gtk::pango::EllipsizeMode::None);
    r.pack_start(&name, true, true, 0);
    let badge = gtk::Label::new(None);
    class(&badge, &["ci-accent", "ci-bold"]);
    r.pack_end(&badge, false, false, 4);
    b.add(&r);
    if let Some(a) = b.accessible() {
        a.set_name(tr(label));
    }
    (b, badge)
}

fn css(dark: bool) -> String {
    let pick = |light: &'static str, night: &'static str| if dark { night } else { light };
    format!(
        "@define-color ci_main #1c7a78;\n\
         @define-color ci_text {main_text};\n\
         @define-color ci_danger {danger};\n\
         @define-color ci_card {card};\n\
         @define-color ci_side {side};\n\
         @define-color ci_line mix(@theme_bg_color, @theme_fg_color, 0.16);\n\
         .ci-title {{ font-size: 1.15em; font-weight: bold; }}\n\
         .ci-big {{ font-size: 1.35em; font-weight: bold; }}\n\
         .ci-bold {{ font-weight: bold; }}\n\
         .ci-sub {{ color: alpha(@theme_fg_color, 0.72); }}\n\
         .ci-faint {{ color: alpha(@theme_fg_color, 0.55); }}\n\
         .ci-accent {{ color: @ci_text; }}\n\
         .ci-danger, button.ci-danger label {{ color: @ci_danger; }}\n\
         .ci-card {{ background-color: @ci_card; border: 1px solid @ci_line; border-radius: 10px; }}\n\
         .ci-row {{ padding: 9px 14px; border-top: 1px solid @ci_line; }}\n\
         .ci-row:first-child {{ border-top: none; }}\n\
         .ci-drop {{ background-color: alpha(@ci_main, {drop}); border: 2px dashed alpha(@ci_text, 0.6); border-radius: 14px; padding: 16px; }}\n\
         button.ci-primary {{ background-image: none; background-color: @ci_main; border-color: shade(@ci_main, 0.8); color: #ffffff; text-shadow: none; box-shadow: none; }}\n\
         button.ci-primary label, button.ci-primary image {{ color: #ffffff; }}\n\
         button.ci-primary label {{ font-weight: bold; }}\n\
         button.ci-primary:hover {{ background-color: shade(@ci_main, 1.12); }}\n\
         button.ci-primary:active, button.ci-primary:checked {{ background-color: shade(@ci_main, 0.88); }}\n\
         button.ci-primary:disabled {{ background-color: alpha(@ci_main, 0.45); }}\n\
         button.ci-soft {{ background-image: none; background-color: {soft}; border-color: transparent; text-shadow: none; box-shadow: none; }}\n\
         button.ci-soft label {{ color: {soft_text}; }}\n\
         button.ci-soft:hover {{ background-color: shade({soft}, {soft_hover}); }}\n\
         button.ci-soft:disabled {{ background-color: alpha({soft}, 0.5); }}\n\
         button.ci-soft:disabled label {{ color: alpha({soft_text}, 0.5); }}\n\
         .ci-page progressbar trough {{ min-height: 8px; border: none; border-radius: 4px; background-image: none; background-color: alpha(@theme_fg_color, 0.15); }}\n\
         .ci-page progressbar progress {{ min-height: 8px; border: none; border-radius: 4px; background-image: none; background-color: @ci_main; }}\n\
         .ci-page progressbar.ci-thin trough, .ci-page progressbar.ci-thin progress {{ min-height: 5px; }}\n\
         .ci-strip {{ background-color: @ci_card; border-top: 1px solid @ci_line; padding: 7px 16px; }}\n\
         .ci-update {{ background-color: {update}; border-bottom: 1px solid @ci_line; padding: 8px 16px; }}\n\
         .ci-side {{ background-color: @ci_side; border-right: 1px solid @ci_line; }}\n\
         .ci-nav {{ background-image: none; background-color: transparent; border: none; box-shadow: none; text-shadow: none; padding: 7px 9px; border-radius: 9px; }}\n\
         .ci-nav:hover {{ background-color: alpha(@theme_fg_color, 0.07); }}\n\
         .ci-nav:checked {{ background-color: {nav}; }}\n\
         .ci-nav label {{ color: @theme_fg_color; }}\n\
         .ci-nav label.ci-accent {{ color: @ci_text; }}\n\
         .ci-tile {{ border-radius: 8px; }}\n\
         .ci-tile image {{ color: #ffffff; }}\n\
         .ci-t-acqua {{ background-color: #1c7a78; }}\n\
         .ci-t-blu {{ background-color: #2f6fd0; }}\n\
         .ci-t-viola {{ background-color: #7e57c2; }}\n\
         .ci-t-arancio {{ background-color: #c9631a; }}\n\
         .ci-t-grigio {{ background-color: #66737c; }}\n\
         .ci-t-verde {{ background-color: #2e8b57; }}\n\
         .ci-t-rosso {{ background-color: #c0392b; }}\n\
         .ci-menu {{ padding: 5px; }}\n",
        main_text = pick("#17605f", "#6fd0c8"),
        danger = pick("#b3261e", "#ff8a80"),
        card = pick("@theme_base_color", "mix(@theme_bg_color, #ffffff, 0.06)"),
        side = pick("mix(@theme_bg_color, #17605f, 0.07)", "mix(@theme_bg_color, #000000, 0.2)"),
        nav = pick("@theme_base_color", "mix(@theme_bg_color, #ffffff, 0.12)"),
        update = pick("mix(@theme_bg_color, #1c7a78, 0.14)", "mix(@theme_bg_color, #1c7a78, 0.35)"),
        drop = pick("0.07", "0.14"),
        soft = pick("#d9e6fa", "#28466f"),
        soft_text = pick("#1b4a94", "#cfe0fb"),
        soft_hover = pick("0.96", "1.15"),
    )
}

/// Applica i colori e li rifà quando il tema passa da chiaro a scuro con l'app aperta.
pub fn install_css(window: &gtk::ApplicationWindow) {
    let provider = gtk::CssProvider::new();
    if let Some(screen) = gdk::Screen::default() {
        gtk::StyleContext::add_provider_for_screen(&screen, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
    let shown = std::rc::Rc::new(std::cell::Cell::new(None::<bool>));
    let refresh = move |w: &gtk::ApplicationWindow| {
        let dark = is_dark(w);
        // Ricaricare i colori fa ripartire questo stesso segnale: si fa solo se cambia qualcosa.
        if shown.replace(Some(dark)) != Some(dark)
            && let Err(e) = provider.load_from_data(css(dark).as_bytes())
        {
            glib::g_warning!("crogiolo", "CSS: {}", e);
        }
    };
    refresh(window);
    window.connect_style_updated(refresh);
}

/// Testo chiaro = tema scuro.
pub fn is_dark(w: &impl IsA<gtk::Widget>) -> bool {
    #[allow(deprecated)]
    let fg = w.style_context().color(gtk::StateFlags::NORMAL);
    0.299 * fg.red() + 0.587 * fg.green() + 0.114 * fg.blue() > 0.5
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icona_nei_sorgenti() {
        let d = std::env::temp_dir().join(format!("ci-icona-{}", std::process::id()));
        std::fs::create_dir_all(d.join("share/icons")).unwrap();
        for f in ["share/icons/htop.png", "share/icons/org.x.Htop.svg", "share/icons/htop-symbolic.svg", "share/altro.svg"] {
            std::fs::write(d.join(f), "x").unwrap();
        }
        assert_eq!(find_icon(&d, "htop"), Some(d.join("share/icons/org.x.Htop.svg")));
        assert_eq!(find_icon(&d, "mancante"), None);
        std::fs::remove_dir_all(&d).unwrap();
    }
}
