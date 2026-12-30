//! Programmi divisi in due: la finestra gira da utente, i lavori da amministratore li fa un
//! servizio di sistema che D-Bus avvia da root. Il bus di sistema cerca questi servizi solo nelle
//! cartelle del PC, mai in un'AppImage: il programma si apre ma dice «The name … was not provided
//! by any .service files» e la password non viene mai chiesta.
//!
//! L'AppImage, se il PC non ha già lo stesso servizio (stesso programma, non solo stesso nome: tra
//! due versioni possono cambiare i comandi), si rilancia con pkexec: da root registra per il
//! tempo dell'uso la regola del bus e quelle di polkit, avvia il servizio e, quando il programma si
//! chiude, ferma il servizio e toglie i file. Chi può usare il servizio lo decide sempre il
//! servizio stesso con polkit, come se fosse installato.

use std::path::{Path, PathBuf};

use crate::runner::Ctx;

/// Cartella dell'AppDir con gli script e l'elenco dei servizi.
pub const DIR: &str = "usr/lib/compila-installa-servizi";

/// Un servizio di sistema del progetto.
#[derive(Debug, PartialEq, Clone)]
pub struct Service {
    pub name: String,
    /// Programma, relativo all'AppDir, e argomenti.
    pub exec: String,
    pub args: String,
    /// Opzioni di setpriv che riprendono i limiti scritti nell'unità systemd.
    pub limits: String,
    /// sha256 del programma com'è nel pacchetto: dice se quello del PC è della stessa versione.
    pub sum: String,
}

/// sha256 di un file; vuoto se non si può leggere.
fn sum(p: &Path) -> String {
    let out = crate::runner::capture("sha256sum", &["--", &p.to_string_lossy()]).unwrap_or_default();
    out.split_whitespace().next().filter(|h| h.len() == 64).unwrap_or_default().to_string()
}

/// Valori di una chiave in un file .service (D-Bus o systemd), in ordine.
fn values<'a>(text: &'a str, key: &'a str) -> impl Iterator<Item = &'a str> {
    text.lines().filter_map(move |l| l.trim().strip_prefix(key)?.trim_start().strip_prefix('=').map(str::trim))
}

/// Limiti dell'unità systemd che setpriv sa applicare.
fn limits(unit: &str) -> String {
    let mut out = Vec::new();
    if values(unit, "NoNewPrivileges").last().is_some_and(|v| matches!(v, "yes" | "true" | "1" | "on")) {
        out.push("--no-new-privs".to_string());
    }
    let caps: Vec<String> = values(unit, "CapabilityBoundingSet")
        .flat_map(str::split_whitespace)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    let valid = |c: &String| c.strip_prefix("cap_").is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'));
    // «~CAP_X» (tutte tranne) o altro che non si capisce: nessun limite, piuttosto che uno sbagliato.
    if !caps.is_empty() && caps.iter().all(valid) {
        let list: Vec<String> = caps.iter().map(|c| format!("+{}", &c[4..])).collect();
        out.push(format!("--bounding-set=-all,{}", list.join(",")));
    }
    out.join(" ")
}

/// Percorso nell'AppDir di un programma installato dal progetto.
fn in_appdir(root: &Path, appdir: &Path, exec: &str) -> Option<String> {
    let rel = exec.strip_prefix('/')?;
    if !root.join(rel).is_file() {
        return None;
    }
    let tail = rel.strip_prefix("usr/local/").or_else(|| rel.strip_prefix("usr/")).unwrap_or(rel);
    let inside = format!("usr/{tail}");
    if appdir.join(&inside).is_file() {
        return Some(inside);
    }
    // I programmi di servizio delle librerie della distro stanno tutti in usr/libexec.
    let helper = format!("usr/libexec/{}", rel.rsplit_once("/libexec/")?.1);
    appdir.join(&helper).is_file().then_some(helper)
}

/// Servizi di sistema che arrivano con le librerie della distro usate dal programma (kpmcore per
/// KDE Partition Manager): senza, il programma si apre ma non può fare niente da amministratore.
/// Copia i loro file in una cartella fatta come quella d'installazione del progetto.
fn of_libraries(linked: &[PathBuf], appdir: &Path) -> Option<PathBuf> {
    let stage = appdir.parent()?.join("servizi-librerie");
    let _ = std::fs::remove_dir_all(&stage);
    let mut owners: Vec<String> = crate::package::dpkg_owned(linked).into_iter().map(|(_, p)| p).collect();
    owners.sort();
    owners.dedup();
    let mut any = false;
    for pkg in owners {
        let files = crate::runner::capture("dpkg-query", &["-L", &pkg]).unwrap_or_default();
        if !files.lines().any(|f| f.contains("/dbus-1/system-services/") && f.ends_with(".service")) {
            continue;
        }
        any = true;
        for f in files.lines().filter(|f| ["/dbus-1/system", "/polkit-1/actions/", "/systemd/system/", "/libexec/"].iter().any(|k| f.contains(k))) {
            let (src, dest) = (Path::new(f), stage.join(f.trim_start_matches('/')));
            if src.is_file() && dest.parent().is_some_and(|d| std::fs::create_dir_all(d).is_ok()) {
                let _ = std::fs::copy(src, &dest);
            }
        }
    }
    any.then_some(stage)
}

/// Testo dei file installati dal progetto in una certa cartella, sotto qualunque prefisso.
fn installed(root: &Path, dir: &str, ext: &str) -> Vec<PathBuf> {
    crate::package::list_files(root)
        .into_iter()
        .filter(|f| f.extension().is_some_and(|e| e == ext) && f.parent().is_some_and(|d| d.ends_with(dir)))
        .map(|f| root.join(f))
        .collect()
}

/// Servizi di sistema del progetto che l'AppImage può avviare, e nomi di quelli che non può.
pub fn find(root: &Path, appdir: &Path) -> (Vec<Service>, Vec<String>) {
    let (mut ok, mut no) = (Vec::new(), Vec::new());
    for f in installed(root, "dbus-1/system-services", "service") {
        let text = std::fs::read_to_string(&f).unwrap_or_default();
        let Some(name) = values(&text, "Name").next().map(String::from) else { continue };
        if !name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')) {
            continue;
        }
        let unit = values(&text, "SystemdService")
            .next()
            .and_then(|u| installed(root, "systemd/system", "service").into_iter().find(|p| p.file_name().is_some_and(|n| n.to_string_lossy() == u)))
            .and_then(|p| std::fs::read_to_string(p).ok())
            .unwrap_or_default();
        // Con systemd il comando vero è nell'unità: qui spesso c'è solo /bin/false.
        let command = values(&text, "Exec")
            .chain(values(&unit, "ExecStart"))
            .map(|c| c.trim_start_matches(['-', '@', ':', '+', '!']))
            .find_map(|c| {
                let (p, a) = c.split_once(char::is_whitespace).unwrap_or((c, ""));
                in_appdir(root, appdir, p).map(|inside| (inside, a.trim().to_string(), sum(&root.join(p.trim_start_matches('/')))))
            });
        let user = values(&unit, "User").last().or_else(|| values(&text, "User").next()).unwrap_or("root");
        match command {
            Some((exec, args, sum)) if user == "root" && !args.contains(['%', '$', '`', '\\', '\t']) => {
                ok.push(Service { name, exec, args, limits: limits(&unit), sum })
            }
            _ => no.push(name),
        }
    }
    (ok, no)
}

/// Mette nell'AppDir i servizi del progetto e gli script che li avviano.
/// `linked` sono le librerie del PC usate dal programma: anche loro possono averne.
pub fn add(root: &Path, appdir: &Path, linked: &[PathBuf], ctx: &Ctx) {
    let stage = of_libraries(linked, appdir);
    let (mut services, mut unable) = find(root, appdir);
    if let Some(d) = &stage {
        let (more, no) = find(d, appdir);
        services.extend(more.into_iter().filter(|m| !services.iter().any(|s| s.name == m.name)).collect::<Vec<_>>());
        unable.extend(no);
        // La libreria controlla che la sua regola sia nelle cartelle dei dati.
        for f in installed(d, "polkit-1/actions", "policy") {
            let to = appdir.join("usr/share/polkit-1/actions");
            let _ = std::fs::create_dir_all(&to).and_then(|()| std::fs::copy(&f, to.join(f.file_name().unwrap_or_default())));
        }
    }
    for n in &unable {
        ctx.line(format!(
            "  ⚠ Il servizio di sistema {n} non si può avviare da un'AppImage: alcune funzioni non andranno. In «Risultato» scegli .deb o .rpm, che lo installano."
        ));
    }
    if services.is_empty() {
        return;
    }
    let dir = appdir.join(DIR);
    let res = (|| -> std::io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        for (sub, from, ext) in [("bus", "dbus-1/system.d", "conf"), ("polkit", "polkit-1/actions", "policy")] {
            std::fs::create_dir_all(dir.join(sub))?;
            for f in installed(root, from, ext).into_iter().chain(stage.iter().flat_map(|d| installed(d, from, ext))) {
                std::fs::copy(&f, dir.join(sub).join(f.file_name().unwrap_or_default()))?;
            }
        }
        let list: String = services.iter().map(|s| format!("{}|{}|{}|{}|{}\n", s.name, s.exec, s.limits, s.sum, s.args)).collect();
        std::fs::write(dir.join("elenco"), list)?;
        for (name, text) in [("comune.sh", COMMON), ("utente.sh", USER), ("root.sh", ROOT)] {
            std::fs::write(dir.join(name), text)?;
            std::fs::set_permissions(dir.join(name), std::fs::Permissions::from_mode(0o755))?;
        }
        Ok(())
    })();
    let names: Vec<&str> = services.iter().map(|s| s.name.as_str()).collect();
    match res {
        Ok(()) => ctx.line(format!(
            "  Il programma usa un servizio di sistema ({}): se il PC non lo ha, o lo ha di un'altra versione, l'AppImage chiede la password, lo avvia e lo toglie quando la chiudi.",
            names.join(", ")
        )),
        Err(e) => ctx.line(format!("  ⚠ Non riesco a preparare il servizio di sistema {}: {e}", names.join(", "))),
    }
}

/// Funzioni usate dai due script.
const COMMON: &str = r#"# crogiolo: domande al bus di sistema, con lo strumento che c'è
_ci_bus() {
    if command -v dbus-send >/dev/null 2>&1; then
        dbus-send --system --print-reply --dest=org.freedesktop.DBus /org/freedesktop/DBus "org.freedesktop.DBus.$1" ${2:+"string:$2"}
    elif command -v busctl >/dev/null 2>&1; then
        busctl --system call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus "$1" ${2:+s "$2"}
    else
        gdbus call --system --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus --method "org.freedesktop.DBus.$1" ${2:+"$2"}
    fi 2>/dev/null
}
# Il servizio risponde già, o il PC lo sa avviare da sé (programma installato anche con un pacchetto).
_ci_attivo() { _ci_bus NameHasOwner "$1" | grep -q true; }
_ci_installato() {
    grep -qsx "Name=$1" /usr/share/dbus-1/system-services/*.service /usr/local/share/dbus-1/system-services/*.service \
        /lib/dbus-1/system-services/*.service /etc/dbus-1/system-services/*.service
}
# Programma del servizio installato nel PC: scritto nel file del bus o nell'unità di systemd.
_ci_programma() {
    for _ci_d in /usr/local/share /usr/share /lib /etc; do
        for _ci_f in "$_ci_d"/dbus-1/system-services/*.service; do
            grep -qsx "Name=$1" "$_ci_f" || continue
            _ci_u="$(sed -n 's/^SystemdService=//p' "$_ci_f" | head -n 1)"
            for _ci_g in "$_ci_f" /etc/systemd/system/"$_ci_u" /usr/local/lib/systemd/system/"$_ci_u" /usr/lib/systemd/system/"$_ci_u" /lib/systemd/system/"$_ci_u"; do
                [ -f "$_ci_g" ] || continue
                _ci_x="$(sed -n 's/^Exec\(Start\)\{0,1\}=[-@:+!]*\([^[:space:]]*\).*/\2/p' "$_ci_g" | head -n 1)"
                case "$_ci_x" in ""|/bin/false|/usr/bin/false|/bin/true|/usr/bin/true) continue ;; esac
                [ ! -f "$_ci_x" ] || { echo "$_ci_x"; return; }
            done
        done
    done
}
# Quello del PC è di un'altra versione? Se non si può sapere, no.
_ci_diverso() {
    [ -n "$2" ] || return 1
    _ci_x="$(_ci_programma "$1")"
    [ -n "$_ci_x" ] && [ -r "$_ci_x" ] || return 1
    _ci_h="$(sha256sum < "$_ci_x" 2>/dev/null)"
    [ -n "$_ci_h" ] && [ "${_ci_h%% *}" != "$2" ]
}
# Si usa quello del PC se è già in uso (il nome sul bus è uno solo) o se è lo stesso programma.
# CI_SERVIZI_PROVA: si prova il nostro anche dove c'è quello della distro.
_ci_dal_pc() {
    [ -z "${CI_SERVIZI_PROVA:-}" ] || return 1
    _ci_attivo "$1" || { _ci_installato "$1" && ! _ci_diverso "$1" "$2"; }
}
"#;

/// Letto dall'AppRun, da utente. Se il servizio parte lascia aperto il descrittore 8: quando si
/// chiude (programma finito, anche male) la parte da root ferma il servizio e toglie i file.
const USER: &str = r#"# crogiolo: servizio di sistema del programma, per il tempo dell'uso
_ci_servizio=""
_ci_serve=""
case "${1:-}" in
    --version|--help|-h|-v|-V) ;;
    *) if [ -S /run/dbus/system_bus_socket ] || [ -S /var/run/dbus/system_bus_socket ]; then _ci_serve=1; fi ;;
esac
if [ -n "$_ci_serve" ] && [ -n "${APPIMAGE:-}" ]; then
    # I comandi del PC con le librerie del PC.
    _ci_ld="${LD_LIBRARY_PATH:-}"; _ci_pre="${LD_PRELOAD:-}"; unset LD_LIBRARY_PATH LD_PRELOAD
    # In un processo nuovo: questa shell può avere già in memoria la libreria dell'AppImage che
    # mostra i suoi file al posto di quelli di /usr/local, e il servizio sembrerebbe installato.
    _ci_serve=""
    if /bin/sh -c '. "$1/comune.sh"
        while IFS="|" read -r n p l h a; do
            [ -n "$n" ] || continue
            _ci_dal_pc "$n" "$h" || exit 0
            ! _ci_diverso "$n" "$h" || echo "crogiolo: il servizio $n del PC ha una versione diversa ed è già in uso: chiudi gli altri programmi che lo usano e riapri questo." >&2
        done < "$1/elenco"
        exit 1' compila-installa "$APPDIR/usr/lib/compila-installa-servizi"; then _ci_serve=1; fi
    _ci_pk="${CI_PKEXEC_VERO:-/usr/bin/pkexec}"
    if [ -n "$_ci_serve" ] && [ "$(id -u)" != 0 ] && [ ! -x "$_ci_pk" ]; then
        echo "crogiolo: manca pkexec, non posso avviare il servizio di sistema del programma." >&2
    elif [ -n "$_ci_serve" ] && _ci_t="$(mktemp -d "${TMPDIR:-/tmp}/compila-installa-servizio.XXXXXX")"; then
        echo "crogiolo: il programma usa un servizio di sistema. Lo avvio dopo la password e lo tolgo alla chiusura." >&2
        mkfifo "$_ci_t/a" "$_ci_t/da"
        (
            [ "$(id -u)" = 0 ] && _ci_pk=""
            if [ -n "${APPIMAGE_EXTRACT_AND_RUN:-}" ]; then
                # Senza FUSE l'AppImage si estrae: da root in una cartella solo sua, mai in quella
                # dell'utente, che altri potrebbero aver modificato.
                $_ci_pk /bin/sh -c 'umask 077; TMPDIR="$(mktemp -d /var/tmp/compila-installa.XXXXXX)" || exit 1; export TMPDIR
                    trap : HUP INT TERM
                    CI_SERVIZI=1 APPIMAGE_EXTRACT_AND_RUN=1 "$1"; rm -rf "$TMPDIR"' compila-installa "$APPIMAGE"
            else
                $_ci_pk /usr/bin/env CI_SERVIZI=1 "$APPIMAGE"
            fi < "$_ci_t/a" > "$_ci_t/da"
        ) &
        exec 8> "$_ci_t/a" 9< "$_ci_t/da"
        rm -rf "$_ci_t"
        _ci_r=""
        while read -r _ci_r <&9; do
            case "$_ci_r" in pronto|errore*) break ;; esac
        done
        exec 9<&-
        if [ "$_ci_r" = pronto ]; then
            _ci_servizio=1
        else
            exec 8>&-
            echo "crogiolo: il servizio di sistema non è partito${_ci_r:+ ($_ci_r)}: il programma potrebbe non funzionare." >&2
        fi
    fi
    [ -z "$_ci_ld" ] || export LD_LIBRARY_PATH="$_ci_ld"
    [ -z "$_ci_pre" ] || export LD_PRELOAD="$_ci_pre"
fi
"#;

/// Eseguito da root nell'AppImage montata (o estratta) da root stesso.
const ROOT: &str = r#"#!/bin/sh
# crogiolo: avvia i servizi di sistema del programma finché chi l'ha chiesto resta aperto
[ "$(id -u)" = 0 ] || { echo "errore: servono i permessi di amministratore"; exit 1; }
umask 022
ld="${CI_LD:-}"; pre="${CI_PRE:-}"; unset CI_LD CI_PRE
PATH=/usr/sbin:/usr/bin:/sbin:/bin; export PATH
d="$APPDIR/usr/lib/compila-installa-servizi"
. "$d/comune.sh"
files=""; jobs=""
togli() {
    trap '' HUP INT TERM
    for j in $jobs; do kill "$j" 2>/dev/null; done
    [ -z "$jobs" ] || wait $jobs 2>/dev/null
    for f in $files; do rm -f "$f"; done
    [ -z "$files" ] || _ci_bus ReloadConfig >/dev/null
}
trap togli EXIT
trap 'exit 1' HUP INT TERM

# Nomi nostri: non si sovrascrive mai un file della distro, e un avanzo si riconosce.
metti() {
    mkdir -p "$2" 2>/dev/null || return 1
    dest="$2/compila-installa-${1##*/}"
    case "$dest" in *[!A-Za-z0-9._/-]*) return 1 ;; esac
    files="$files $dest"
    rm -f "$dest"; cp "$1" "$dest" 2>/dev/null && chmod 644 "$dest"
}
for f in "$d"/polkit/*.policy; do
    [ -f "$f" ] || continue
    ids="$(sed -n 's/.*<action[[:space:]][^>]*id="\([^"]*\)".*/\1/p' "$f")"
    # Un'altra versione del programma può avere meno azioni di questa: si guardano tutte.
    if command -v pkaction >/dev/null 2>&1; then
        id=""
        for i in $ids; do pkaction --action-id "$i" >/dev/null 2>&1 || { id="$i"; break; }; done
        [ -n "$id" ] || continue
    fi
    metti "$f" /usr/share/polkit-1/actions || metti "$f" /etc/polkit-1/actions || { echo "errore: non posso scrivere le regole di polkit"; exit 1; }
    # polkit se ne accorge da solo, dopo un attimo.
    if command -v pkaction >/dev/null 2>&1; then
        n=0
        while [ $n -lt 25 ] && ! pkaction --action-id "$id" >/dev/null 2>&1; do sleep 0.2; n=$((n + 1)); done
    else
        sleep 1
    fi
done
for f in "$d"/bus/*.conf; do
    [ -f "$f" ] || continue
    metti "$f" /etc/dbus-1/system.d || { echo "errore: non posso scrivere in /etc/dbus-1/system.d"; exit 1; }
done
_ci_bus ReloadConfig >/dev/null || sleep 2

# Alcuni servizi si chiudono da soli quando non servono: finché il programma è aperto si riavviano.
tieni() {
    figlio=""
    trap '[ -z "$figlio" ] || { kill "$figlio" 2>/dev/null; wait "$figlio"; }; exit 0' TERM
    [ -z "$ld" ] || export LD_LIBRARY_PATH="$ld"
    [ -z "$pre" ] || export LD_PRELOAD="$pre"
    male=0
    while [ $male -lt 5 ]; do
        "$@" </dev/null >&2 &
        figlio=$!
        if wait "$figlio"; then male=0; else male=$((male + 1)); fi
        figlio=""
        sleep 0.3
    done
}
nomi=""
while IFS='|' read -r nome prog limiti somma argomenti; do
    [ -n "$nome" ] || continue
    if _ci_dal_pc "$nome" "$somma"; then continue; fi
    nomi="$nomi $nome"
    # Gli stessi limiti che il servizio avrebbe con systemd, dove setpriv li sa applicare.
    if [ -n "$limiti" ] && command -v setpriv >/dev/null 2>&1 && setpriv $limiti true 2>/dev/null; then
        tieni setpriv $limiti "$APPDIR/$prog" $argomenti &
    else
        tieni "$APPDIR/$prog" $argomenti &
    fi
    jobs="$jobs $!"
done < "$d/elenco"
for nome in $nomi; do
    n=0
    while ! _ci_attivo "$nome"; do
        n=$((n + 1))
        [ $n -lt 50 ] || { echo "errore: $nome non risponde"; exit 1; }
        sleep 0.2
    done
    echo "servizio $nome"
done
echo pronto
exec >&2
# Chi ci ha chiamato tiene aperto l'altro capo: si chiude quando il programma finisce.
cat >/dev/null
exit 0
"#;

/// Righe dell'AppRun per la parte da root, prima di avviare il programma. Le librerie
/// dell'AppImage si passano a parte: servono al servizio, non allo script e ai comandi del PC.
pub const APPRUN_ROOT: &str = r#"if [ -n "${CI_SERVIZI:-}" ]; then
    CI_LD="${LD_LIBRARY_PATH:-}"; CI_PRE="${LD_PRELOAD:-}"; export CI_LD CI_PRE
    unset CI_SERVIZI LD_LIBRARY_PATH LD_PRELOAD
    exec "$this_dir/usr/lib/compila-installa-servizi/root.sh"
fi
"#;

/// Avvio del programma: se il servizio è partito la shell resta aperta finché il programma vive.
pub fn apprun_start(command: &str) -> String {
    format!(
        ". \"$this_dir/usr/lib/compila-installa-servizi/utente.sh\"\n\
         if [ -n \"$_ci_servizio\" ]; then\n    {command} \"$@\" 8>&-\n    _ci_c=$?\n    exec 8>&-\n    exit $_ci_c\nfi\n"
    )
}

fn no_permission(text: &str) -> bool {
    text.contains("Operation not permitted") || text.contains("Permission denied") && text.contains("/dev/")
}

/// Nel contenitore: avvia un vero bus di sistema e controlla che il servizio dell'AppImage si
/// registri e risponda, e che alla fine non restino file. Senza, il programma si apre lo stesso
/// (con una finestra d'errore) e la prova direbbe che va tutto bene.
pub fn verify(out: &Path, ctx: &Ctx) {
    use std::io::BufRead;
    use std::process::{Command, Stdio};
    if !crate::container::inside() || crate::detect::which("dbus-daemon").is_none() {
        return;
    }
    let socket = Path::new("/run/dbus/system_bus_socket");
    let pid = std::env::temp_dir().join("compila-installa-bus.pid");
    let mut bus = None;
    if !socket.exists() {
        let _ = std::fs::create_dir_all("/run/dbus");
        bus = Command::new("dbus-daemon")
            .args(["--system", "--nofork", "--nopidfile"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok();
        for _ in 0..50 {
            if socket.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    let log = pid.with_extension("log");
    let run = || -> std::io::Result<(String, bool)> {
        let mut c = Command::new("timeout")
            .args(["-k", "5", "60"])
            .arg(out)
            .env("CI_SERVIZI", "1")
            // Il servizio può essere anche nel contenitore, con una libreria installata per compilare.
            .env("CI_SERVIZI_PROVA", "1")
            .env("APPIMAGE_EXTRACT_AND_RUN", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(std::fs::File::create(&log)?)
            .spawn()?;
        let mut answer = String::new();
        let mut started = false;
        if let Some(o) = c.stdout.take() {
            for l in std::io::BufReader::new(o).lines().map_while(Result::ok) {
                started |= l.starts_with("servizio ");
                answer = l;
                if answer == "pronto" || answer.starts_with("errore") {
                    break;
                }
            }
        }
        if answer == "pronto" && !started {
            answer = "non ha avviato niente".into();
        }
        drop(c.stdin.take());
        c.wait()?;
        let clean = !["/etc/dbus-1/system.d", "/usr/share/polkit-1/actions", "/etc/polkit-1/actions"].iter().any(|d| {
            std::fs::read_dir(d).is_ok_and(|r| r.flatten().any(|e| e.file_name().to_string_lossy().starts_with("compila-installa-")))
        });
        Ok((answer, clean))
    };
    match run() {
        Ok((a, true)) if a == "pronto" => {
            ctx.line("  ✔ Il servizio di sistema del programma parte, risponde e alla chiusura non lascia file");
        }
        Ok((a, clean)) => {
            let said = std::fs::read_to_string(&log).unwrap_or_default();
            // Un servizio può volere permessi che un contenitore non dà nemmeno a root (dischi,
            // spazi dei nomi): non è un difetto dell'AppImage.
            if clean && a.starts_with("errore") && no_permission(&said) {
                ctx.line("  Nota: il servizio di sistema del programma qui non si può provare (vuole permessi che nel contenitore non ci sono); sul PC dovrebbe partire dopo la password. Il suo messaggio:");
            } else {
                ctx.line(format!(
                    "  ⚠ Il servizio di sistema del programma non funziona dall'AppImage: {}{}",
                    if a.is_empty() { "nessuna risposta" } else { &a },
                    if clean { "" } else { " (e lascia file nel sistema)" }
                ));
            }
            // Il servizio riprova più volte e ripete lo stesso errore.
            let mut lines: Vec<&str> = said.lines().collect();
            lines.dedup();
            for l in lines.iter().skip(lines.len().saturating_sub(10)) {
                ctx.line(format!("    ┊ {l}"));
            }
        }
        Err(e) => ctx.line(format!("  ⚠ Servizio di sistema non provato: {e}")),
    }
    let _ = std::fs::remove_file(&log);
    if let Some(mut b) = bus {
        let _ = b.kill();
        let _ = b.wait();
        let _ = std::fs::remove_file(socket);
    }
}

/// Pacchetti .deb e .rpm: il bus di sistema legge le regole solo in /usr/share e /etc, e polkit
/// fino alla 123 solo in /usr/share. Installate sotto /usr/local, il servizio parte ma il bus non
/// gli dà il nome. Ritorna i file spostati.
pub fn relocate(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for (dir, ext) in [("dbus-1/system.d", "conf"), ("dbus-1/system-services", "service"), ("polkit-1/actions", "policy")] {
        for f in installed(root, dir, ext) {
            if !f.starts_with(root.join("usr/local")) {
                continue;
            }
            let to = root.join("usr/share").join(dir).join(f.file_name().unwrap_or_default());
            if !to.exists() && to.parent().is_some_and(|d| std::fs::create_dir_all(d).is_ok()) && std::fs::rename(&f, &to).is_ok() {
                // Le cartelle rimaste vuote non servono.
                let mut d = f.parent();
                while let Some(p) = d.filter(|p| *p != root.join("usr/local")) {
                    if std::fs::remove_dir(p).is_err() {
                        break;
                    }
                    d = p.parent();
                }
                out.push(to.strip_prefix(root).unwrap_or(&to).display().to_string());
            }
        }
    }
    out
}

/// Il pacchetto porta unità systemd in /usr/local? Le distro ricaricano da sole solo per /usr/lib.
pub fn has_local_units(root: &Path) -> bool {
    !installed(&root.join("usr/local"), "systemd/system", "service").is_empty()
}

pub const RELOAD_SCRIPT: &str = "if [ -d /run/systemd/system ]; then systemctl daemon-reload || true; fi\n\
    if [ -S /run/dbus/system_bus_socket ] && command -v dbus-send >/dev/null 2>&1; then\n\
    \x20   dbus-send --system --type=method_call --dest=org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus.ReloadConfig || true\nfi";

#[cfg(test)]
mod tests {
    use super::*;

    fn put(p: PathBuf, t: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    }

    #[test]
    fn servizi_del_progetto() {
        let d = std::env::temp_dir().join(format!("ci-servizi-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let (root, app) = (d.join("root"), d.join("app"));
        let l = root.join("usr/local");
        put(l.join("lib/x/x-helper"), "");
        put(app.join("usr/lib/x/x-helper"), "");
        put(l.join("share/dbus-1/system-services/org.x.H.service"), "[D-BUS Service]\nName=org.x.H\nExec=/bin/false\nUser=root\nSystemdService=x.service\n");
        put(l.join("lib/systemd/system/x.service"), "[Service]\nExecStart=/usr/local/lib/x/x-helper --a b\nNoNewPrivileges=yes\nCapabilityBoundingSet=CAP_SYS_ADMIN CAP_CHOWN\n");
        put(l.join("share/dbus-1/system-services/org.y.service"), "[D-BUS Service]\nName=org.y\nExec=/usr/bin/y\nUser=root\n");
        put(l.join("share/dbus-1/system.d/org.x.H.conf"), "<busconfig/>");
        put(l.join("share/polkit-1/actions/org.x.policy"), "");
        let (mut ok, no) = find(&root, &app);
        // sha256 del file vuoto.
        assert_eq!(std::mem::take(&mut ok[0].sum), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(no, ["org.y"]);
        assert_eq!(
            ok,
            [Service {
                name: "org.x.H".into(),
                exec: "usr/lib/x/x-helper".into(),
                args: "--a b".into(),
                limits: "--no-new-privs --bounding-set=-all,+sys_admin,+chown".into(),
                sum: String::new()
            }]
        );
        assert_eq!(limits("CapabilityBoundingSet=~CAP_SYS_ADMIN"), "");
        assert!(has_local_units(&root));
        let moved = relocate(&root);
        assert_eq!(moved.len(), 4, "{moved:?}");
        assert!(root.join("usr/share/dbus-1/system.d/org.x.H.conf").is_file() && !l.join("share").exists());
        assert!(relocate(&root).is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn permessi_del_contenitore() {
        assert!(no_permission("Failed to create a mount namespace: Operation not permitted\n"));
        assert!(!no_permission("error while loading shared libraries: libx.so.1\n"));
    }

    /// Servizio del PC con lo stesso nome: si usa solo se è lo stesso programma.
    #[test]
    fn versione_del_servizio() {
        let d = std::env::temp_dir().join(format!("ci-servizi-ver-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let common = COMMON
            .replace("in /usr/local/share /usr/share /lib /etc;", &format!("in {}/share;", d.display()))
            .replace("/usr/share/dbus-1", &format!("{}/share/dbus-1", d.display()))
            .replace(" /usr/lib/systemd/system/", &format!(" {}/unit/", d.display()));
        put(d.join("comune.sh"), &(common + "\n_ci_attivo() { [ -n \"${ATTIVO:-}\" ]; }\n"));
        put(d.join("helper"), "uno");
        put(d.join("share/dbus-1/system-services/a.service"), &format!("[D-BUS Service]\nName=org.a\nExec={}/helper --x\n", d.display()));
        put(d.join("share/dbus-1/system-services/b.service"), "[D-BUS Service]\nName=org.b\nExec=/bin/false\nSystemdService=b-ci.service\n");
        put(d.join("unit/b-ci.service"), &format!("[Service]\nExecStart=-{}/helper\n", d.display()));
        let same = sum(&d.join("helper"));
        let pc = |name: &str, h: &str, env: &str| {
            std::process::Command::new("sh")
                .args(["-c", &format!("{env} . {}/comune.sh; _ci_dal_pc {name} '{h}'", d.display())])
                .status()
                .unwrap()
                .success()
        };
        for n in ["org.a", "org.b"] {
            assert!(pc(n, &same, ""), "{n}");
            assert!(!pc(n, "altro", ""), "{n}");
            assert!(pc(n, "", ""), "{n}: somma sconosciuta");
            assert!(pc(n, "altro", "ATTIVO=1;"), "{n}: già in uso");
            assert!(!pc(n, &same, "CI_SERVIZI_PROVA=1;"), "{n}: prova");
        }
        assert!(!pc("org.c", &same, ""));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn script_validi() {
        for t in [COMMON, USER, ROOT, RELOAD_SCRIPT, &apprun_start("exec_no")] {
            let p = std::env::temp_dir().join(format!("ci-servizi-sh-{}", std::process::id()));
            std::fs::write(&p, t).unwrap();
            assert!(std::process::Command::new("sh").arg("-n").arg(&p).status().unwrap().success());
            let _ = std::fs::remove_file(&p);
        }
    }
}
