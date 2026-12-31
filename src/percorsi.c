/* SPDX-License-Identifier: AGPL-3.0-or-later
 * Copyright (c) 2026 alessandrodpelle-maker */
/* Crogiolo: percorsi fissi dentro l'AppImage.
 *
 * I programmi compilati con prefisso /usr/local cercano dati, traduzioni (gettext .mo,
 * Qt .qm), plugin e programmi ausiliari in percorsi scritti nel binario. Dentro l'AppImage
 * quei file stanno in $APPDIR/usr. Questa libreria (caricata con LD_PRELOAD dall'AppRun)
 * fa sì che una richiesta di /usr/local/X usi $APPDIR/usr/X quando quel file esiste
 * nell'AppImage; altrimenti il percorso resta quello originale. Non scrive nulla e non
 * cambia nessun altro percorso. */
#define _GNU_SOURCE
#include <alloca.h>
#include <dirent.h>
#include <dlfcn.h>
#include <fcntl.h>
#include <libintl.h>
#include <limits.h>
#include <spawn.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <unistd.h>

static const char PREFIX[] = "/usr/local/";
#define PREFIX_LEN (sizeof PREFIX - 1)
static char base[PATH_MAX];
static size_t base_len;
/* Copia dei plugin di sistema (moduli di babl, gegl, caricatori di immagini, plugin di
 * Qt/KDE…) che le librerie incluse cercano nei percorsi della distro: $APPDIR/<MIRROR>/usr/... */
static const char MIRROR[] = "usr/lib/compila-installa-sistema";
static char mirror[PATH_MAX];
static size_t mirror_len;

__attribute__((constructor)) static void ci_init(void) {
    const char *a = getenv("APPDIR");
    if (a && *a && strlen(a) + 6 < sizeof base) {
        base_len = (size_t)snprintf(base, sizeof base, "%s/usr/", a);
    }
    if (a && *a && strlen(a) + sizeof MIRROR + 2 < sizeof mirror) {
        size_t n = (size_t)snprintf(mirror, sizeof mirror, "%s/%s", a, MIRROR);
        if (syscall(SYS_faccessat, AT_FDCWD, mirror, F_OK) == 0) mirror_len = n;
    }
}

/* Spazio che serve a ci_map per questo percorso; 0 = percorso che non cambia mai.
 * Si prende dalla pila solo quello: QProcess di Qt e altri avviano i programmi da un processo
 * figlio con una pila di pochi KB, dentro quella del padre. Con dei buffer da PATH_MAX la si
 * sfonda e il programma va in crash appena ne avvia un altro. */
#define MARK "/.ci-copia"
static size_t ci_need(const char *p) {
    if (!p || p[0] != '/' || (strncmp(p, "/usr/", 5) != 0 && strncmp(p, "/lib", 4) != 0 && strncmp(p, "/etc/", 5) != 0)) return 0;
    if (!base_len && !mirror_len) return 0;
    size_t n = strlen(p) + (base_len > mirror_len ? base_len : mirror_len) + sizeof MARK;
    return n < PATH_MAX ? n : 0;
}
#define BUF(p) size_t ci_n = ci_need(p); char *b = ci_n ? alloca(ci_n) : NULL

static const char *const CI_CERTS[] = {
    "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem", "/etc/pki/tls/certs/ca-bundle.crt",
    "/var/lib/ca-certificates/ca-bundle.pem", "/etc/ssl/ca-bundle.pem", "/etc/ssl/cert.pem", NULL};

/* Percorso nell'AppImage, se esiste; altrimenti quello originale. */
static const char *ci_map(const char *p, char *buf) {
    if (!p || !buf) return p;
    if (base_len && strncmp(p, PREFIX, PREFIX_LEN) == 0) {
        size_t rest = strlen(p + PREFIX_LEN);
        if (base_len + rest < PATH_MAX) {
            memcpy(buf, base, base_len);
            memcpy(buf + base_len, p + PREFIX_LEN, rest + 1);
            /* Chiamata diretta al kernel: niente ricorsione nelle funzioni qui sotto. */
            if (syscall(SYS_faccessat, AT_FDCWD, buf, F_OK) == 0) return buf;
        }
    }
    if (mirror_len && (strncmp(p, "/usr/", 5) == 0 || strncmp(p, "/lib", 4) == 0)) {
        size_t rest = strlen(p);
        if (mirror_len + rest < PATH_MAX) {
            memcpy(buf, mirror, mirror_len);
            memcpy(buf + mirror_len, p, rest + 1);
            /* File copiati, oppure le cartelle copiate intere (segnate con .ci-copia): le
             * cartelle intermedie (/usr, /usr/lib…) restano quelle del PC, se ci sono. QCA
             * chiede il percorso vero di «qca-qt6», che contiene solo la cartella dei plugin. */
            struct stat st;
            if (syscall(SYS_newfstatat, AT_FDCWD, buf, &st, 0) == 0) {
                if (!S_ISDIR(st.st_mode)) return buf;
                char *end = buf + mirror_len + rest;
                memcpy(end, MARK, sizeof MARK);
                int copied = syscall(SYS_faccessat, AT_FDCWD, buf, F_OK) == 0;
                *end = 0;
                if (copied || syscall(SYS_faccessat, AT_FDCWD, p, F_OK) != 0) return buf;
            }
        }
    }
    /* Dati del programma cercati in /usr/… (percorso scritto a mano nel codice): si usano quelli
     * dell'AppImage solo se sul PC non c'è niente con quel nome. */
    if (base_len && strncmp(p, "/usr/", 5) == 0 && syscall(SYS_faccessat, AT_FDCWD, p, F_OK) != 0) {
        size_t rest = strlen(p + 5);
        if (rest && base_len + rest < PATH_MAX) {
            memcpy(buf, base, base_len);
            memcpy(buf + base_len, p + 5, rest + 1);
            if (syscall(SYS_faccessat, AT_FDCWD, buf, F_OK) == 0) return buf;
        }
    }
    /* Configurazione installata dal progetto in /etc (profili di gufw): stessa regola. */
    if (base_len && strncmp(p, "/etc/", 5) == 0 && syscall(SYS_faccessat, AT_FDCWD, p, F_OK) != 0) {
        /* Certificati per https: ogni famiglia di distro li tiene in un posto suo. */
        if (strcmp(p, "/etc/ssl/certs/ca-certificates.crt") == 0) {
            for (const char *const *c = CI_CERTS; *c; c++)
                if (syscall(SYS_faccessat, AT_FDCWD, *c, F_OK) == 0) return *c;
        }
        size_t rest = strlen(p + 1);
        if (base_len + rest < PATH_MAX) {
            memcpy(buf, base, base_len);
            memcpy(buf + base_len, p + 1, rest + 1);
            if (syscall(SYS_faccessat, AT_FDCWD, buf, F_OK) == 0) return buf;
        }
    }
    return p;
}

#define REAL(name)                                                     \
    static __typeof__(name) *real_##name;                              \
    if (!real_##name) real_##name = (__typeof__(name) *)dlsym(RTLD_NEXT, #name)

#define MODE_ARG(flags, mode)                                          \
    mode_t mode = 0;                                                   \
    if ((flags) & O_CREAT || ((flags) & O_TMPFILE) == O_TMPFILE) {     \
        va_list ap;                                                    \
        va_start(ap, flags);                                           \
        mode = (mode_t)va_arg(ap, int);                                \
        va_end(ap);                                                    \
    }

int open(const char *p, int f, ...) {
    MODE_ARG(f, m);
    BUF(p);
    REAL(open);
    return real_open(ci_map(p, b), f, m);
}
int open64(const char *p, int f, ...) {
    MODE_ARG(f, m);
    BUF(p);
    REAL(open64);
    return real_open64(ci_map(p, b), f, m);
}
int openat(int d, const char *p, int f, ...) {
    MODE_ARG(f, m);
    BUF(p);
    REAL(openat);
    return real_openat(d, ci_map(p, b), f, m);
}
int openat64(int d, const char *p, int f, ...) {
    MODE_ARG(f, m);
    BUF(p);
    REAL(openat64);
    return real_openat64(d, ci_map(p, b), f, m);
}
/* Varianti usate dai programmi compilati con _FORTIFY_SOURCE. */
int __open_2(const char *p, int f);
int __open64_2(const char *p, int f);
int __openat_2(int d, const char *p, int f);
int __openat64_2(int d, const char *p, int f);
int __open_2(const char *p, int f) { BUF(p); REAL(__open_2); return real___open_2(ci_map(p, b), f); }
int __open64_2(const char *p, int f) { BUF(p); REAL(__open64_2); return real___open64_2(ci_map(p, b), f); }
int __openat_2(int d, const char *p, int f) { BUF(p); REAL(__openat_2); return real___openat_2(d, ci_map(p, b), f); }
int __openat64_2(int d, const char *p, int f) { BUF(p); REAL(__openat64_2); return real___openat64_2(d, ci_map(p, b), f); }

FILE *fopen(const char *p, const char *m) { BUF(p); REAL(fopen); return real_fopen(ci_map(p, b), m); }
FILE *fopen64(const char *p, const char *m) { BUF(p); REAL(fopen64); return real_fopen64(ci_map(p, b), m); }

int stat(const char *p, struct stat *s) { BUF(p); REAL(stat); return real_stat(ci_map(p, b), s); }
int stat64(const char *p, struct stat64 *s) { BUF(p); REAL(stat64); return real_stat64(ci_map(p, b), s); }
int lstat(const char *p, struct stat *s) { BUF(p); REAL(lstat); return real_lstat(ci_map(p, b), s); }
int lstat64(const char *p, struct stat64 *s) { BUF(p); REAL(lstat64); return real_lstat64(ci_map(p, b), s); }
int fstatat(int d, const char *p, struct stat *s, int f) { BUF(p); REAL(fstatat); return real_fstatat(d, ci_map(p, b), s, f); }
int fstatat64(int d, const char *p, struct stat64 *s, int f) { BUF(p); REAL(fstatat64); return real_fstatat64(d, ci_map(p, b), s, f); }
int statx(int d, const char *p, int f, unsigned int m, struct statx *s) { BUF(p); REAL(statx); return real_statx(d, ci_map(p, b), f, m, s); }
/* Programmi collegati a glibc più vecchie (< 2.33) chiamano queste al posto di stat(). */
int __xstat(int v, const char *p, struct stat *s);
int __xstat64(int v, const char *p, struct stat64 *s);
int __lxstat(int v, const char *p, struct stat *s);
int __lxstat64(int v, const char *p, struct stat64 *s);
int __fxstatat(int v, int d, const char *p, struct stat *s, int f);
int __fxstatat64(int v, int d, const char *p, struct stat64 *s, int f);
int __xstat(int v, const char *p, struct stat *s) { (void)v; BUF(p); REAL(stat); return real_stat(ci_map(p, b), s); }
int __xstat64(int v, const char *p, struct stat64 *s) { (void)v; BUF(p); REAL(stat64); return real_stat64(ci_map(p, b), s); }
int __lxstat(int v, const char *p, struct stat *s) { (void)v; BUF(p); REAL(lstat); return real_lstat(ci_map(p, b), s); }
int __lxstat64(int v, const char *p, struct stat64 *s) { (void)v; BUF(p); REAL(lstat64); return real_lstat64(ci_map(p, b), s); }
int __fxstatat(int v, int d, const char *p, struct stat *s, int f) { (void)v; BUF(p); REAL(fstatat); return real_fstatat(d, ci_map(p, b), s, f); }
int __fxstatat64(int v, int d, const char *p, struct stat64 *s, int f) { (void)v; BUF(p); REAL(fstatat64); return real_fstatat64(d, ci_map(p, b), s, f); }
int access(const char *p, int m) { BUF(p); REAL(access); return real_access(ci_map(p, b), m); }
int faccessat(int d, const char *p, int m, int f) { BUF(p); REAL(faccessat); return real_faccessat(d, ci_map(p, b), m, f); }
DIR *opendir(const char *p) { BUF(p); REAL(opendir); return real_opendir(ci_map(p, b)); }
ssize_t readlink(const char *p, char *o, size_t n) { BUF(p); REAL(readlink); return real_readlink(ci_map(p, b), o, n); }
/* Percorso vero di un file: la glibc lo cerca da sé, senza passare dalle funzioni qui sopra. Qt lo
 * chiede con canonicalPath() e per un file che c'è solo nell'AppImage riceveva un testo vuoto. Se il
 * percorso esiste sul PC la risposta resta la sua: le aperture passano comunque da qui. */
char *__realpath_chk(const char *p, char *o, size_t n);
char *realpath(const char *p, char *o) {
    BUF(p);
    REAL(realpath);
    char *r = real_realpath(p, o);
    const char *m = r ? p : ci_map(p, b);
    return m == p ? r : real_realpath(m, o);
}
char *__realpath_chk(const char *p, char *o, size_t n) {
    BUF(p);
    REAL(__realpath_chk);
    char *r = real___realpath_chk(p, o, n);
    const char *m = r ? p : ci_map(p, b);
    return m == p ? r : real___realpath_chk(m, o, n);
}
char *canonicalize_file_name(const char *p) { return realpath(p, NULL); }

/* C'è <cartella>/<lingua>/LC_MESSAGES/<dominio>.mo? La lingua è lunga n. */
static int ci_has_catalog(const char *dir, const char *lang, size_t n, const char *dom) {
    char p[PATH_MAX];
    int k = snprintf(p, sizeof p, "%s/%.*s/LC_MESSAGES/%s.mo", dir, (int)n, lang, dom);
    return k > 0 && (size_t)k < sizeof p && syscall(SYS_faccessat, AT_FDCWD, p, R_OK) == 0;
}

/* Le librerie della distro (GTK, GLib, libadwaita…) cercano le traduzioni in
 * /usr/share/locale, che ogni PC ha: ma lì possono mancare quelle di una libreria che sul PC non
 * c'è, o essere di un'altra versione. Per la prima lingua dell'utente che ne ha una si sceglie
 * la cartella: quella dell'AppImage, poi quella del PC, poi quella dei pacchetti delle lingue di
 * Ubuntu e Mint (la glibc di altre distro non la conosce). 0 = nessuna, resta quella chiesta. */
static int ci_catalogs(const char *dom, const char *dir, char *out) {
    static const char SHARE[] = "/usr/share/locale";
    size_t n = strlen(dir);
    while (n > 1 && dir[n - 1] == '/') n--;
    if (!base_len || n != sizeof SHARE - 1 || strncmp(dir, SHARE, n) != 0) return 0;
    char ours[PATH_MAX];
    if ((size_t)snprintf(ours, sizeof ours, "%sshare/locale", base) >= sizeof ours) return 0;
    const char *dirs[] = {ours, SHARE, "/usr/share/locale-langpack"};
    const char *locale = NULL, *vars[] = {"LC_ALL", "LC_MESSAGES", "LANG"};
    for (int i = 0; i < 3 && !(locale && *locale); i++) locale = getenv(vars[i]);
    /* Con «C» gettext non traduce, nemmeno se LANGUAGE dice altro. */
    if (!locale || !*locale || !strcmp(locale, "C") || !strcmp(locale, "POSIX")) return 0;
    const char *l = getenv("LANGUAGE");
    if (!l || !*l) l = locale;
    while (*l) {
        size_t all = strcspn(l, ":"), cc = strcspn(l, ":.@"), ll = strcspn(l, ":.@_");
        /* «it_IT.UTF-8» → «it_IT.UTF-8», «sr@latin», «it_IT», «it». */
        char mod[64];
        const char *at = memchr(l, '@', all);
        int m = at ? snprintf(mod, sizeof mod, "%.*s%.*s", (int)ll, l, (int)(all - (size_t)(at - l)), at) : 0;
        for (int i = 0; all && i < 3; i++) {
            if (ci_has_catalog(dirs[i], l, all, dom) || (m > 0 && (size_t)m < sizeof mod && ci_has_catalog(dirs[i], mod, (size_t)m, dom))
                || ci_has_catalog(dirs[i], l, cc, dom) || ci_has_catalog(dirs[i], l, ll, dom)) {
                strcpy(out, dirs[i]);
                return 1;
            }
        }
        /* L'inglese è la lingua dei testi originali: chi lo mette prima lo vuole. */
        if (ll == 2 && strncmp(l, "en", 2) == 0) return 0;
        l += all;
        if (*l == ':') l++;
    }
    return 0;
}

/* Traduzioni gettext: glibc apre i .mo con chiamate interne (che qui non passano), quindi
 * si cambia la cartella data a bindtextdomain. */
char *bindtextdomain(const char *dom, const char *dir) {
    char cat[PATH_MAX];
    REAL(bindtextdomain);
    if (dom && dir && ci_catalogs(dom, dir, cat)) return real_bindtextdomain(dom, cat);
    BUF(dir);
    return real_bindtextdomain(dom, ci_map(dir, b));
}

/* Plugin e moduli caricati a runtime: dlopen non passa da open(). */
void *dlopen(const char *p, int f) { BUF(p); REAL(dlopen); return real_dlopen(ci_map(p, b), f); }

/* Programmi ausiliari (es. scanner di plugin) installati sotto il prefisso. Anche gli
 * argomenti che sono percorsi di file dell'AppImage si traducono: il programma avviato può
 * essere uno del PC senza questa libreria (es. /bin/sh per uno script che il programma
 * avvia da sé leggendo la riga «#!»), e il percorso originale per lui non esiste. */
#define CI_MAXA 256
#define CI_ARGS(a)                                                     \
    size_t ci_sz;                                                      \
    int ci_c = ci_count(a, &ci_sz);                                    \
    char **ci_na = ci_c ? alloca((size_t)(ci_c + 1) * sizeof *ci_na) : NULL; \
    char *ci_nb = ci_c ? alloca(ci_sz) : NULL;                         \
    char *const *ci_a = ci_c ? ci_args(a, ci_na, ci_nb, ci_c) : a

/* Numero di argomenti, se tra quelli dopo il primo c'è almeno un percorso da tradurre. */
static int ci_count(char *const a[], size_t *size) {
    *size = 0;
    if (!a || !a[0]) return 0;
    int n = 1;
    for (; a[n]; n++) {
        if (n >= CI_MAXA) return 0;
        *size += ci_need(a[n]);
    }
    return *size && *size < 16 * 1024 ? n : 0;
}

static char *const *ci_args(char *const a[], char **na, char *nb, int n) {
    na[0] = a[0];
    for (int i = 1; i < n; i++) {
        size_t need = ci_need(a[i]);
        na[i] = need ? (char *)ci_map(a[i], nb) : a[i];
        nb += need;
    }
    na[n] = NULL;
    return na;
}

/* Script in Python dell'AppImage («#!/usr/bin/python3») avviato da un altro programma: il kernel
 * cercherebbe l'interprete del PC, che può mancare o non vedere i moduli inclusi. Si avvia con
 * quello dell'AppImage. */
#define CI_PYTHON "bin/python3"
static int ci_python(const char *p) {
    char h[96];
    if (!p || !base_len || strncmp(p, base, base_len) != 0) return 0;
    long fd = syscall(SYS_openat, AT_FDCWD, p, O_RDONLY | O_CLOEXEC);
    if (fd < 0) return 0;
    long n = syscall(SYS_read, (int)fd, h, sizeof h - 1);
    syscall(SYS_close, (int)fd);
    if (n < 4) return 0;
    h[n] = 0;
    char *end = strchr(h, '\n');
    if (end) *end = 0;
    return h[0] == '#' && h[1] == '!' && (strstr(h, "/python") || strstr(h, " python"));
}
/* Programma che chiama pkexec con il percorso intero («/usr/bin/pkexec prog», GDebi): da root il PC
 * non troverebbe «prog», che è solo nell'AppImage. Si usa il pkexec dell'AppImage, lo stesso che
 * si trova nel PATH; quando è lui a chiamare quello vero, la variabile lo dice. */
#define CI_PKEXEC "lib/compila-installa-pkexec/pkexec"
static int ci_is_pkexec(const char *p) {
    return p && base_len && (strcmp(p, "/usr/bin/pkexec") == 0 || strcmp(p, "/bin/pkexec") == 0);
}
static const char *ci_pkexec(char *const e[], char *buf) {
    if (!buf) return NULL;
    for (; e && *e; e++)
        if (strncmp(*e, "CI_PKEXEC_DIRETTO=", 18) == 0) return NULL;
    memcpy(buf, base, base_len);
    memcpy(buf + base_len, CI_PKEXEC, sizeof CI_PKEXEC);
    return syscall(SYS_faccessat, AT_FDCWD, buf, X_OK) == 0 ? buf : NULL;
}
/* Dopo CI_ARGS: ci_p è il programma da avviare e ci_v i suoi argomenti. */
#define CI_RUN(p, env)                                                 \
    char *ci_pb = ci_is_pkexec(p) ? alloca(base_len + sizeof CI_PKEXEC) : NULL; \
    const char *ci_p = ci_pkexec(env, ci_pb);                          \
    if (!ci_p) ci_p = ci_map(p, b);                                    \
    char *const *ci_v = ci_a;                                          \
    if (ci_python(ci_p)) {                                             \
        char *ci_i = alloca(base_len + sizeof CI_PYTHON);              \
        memcpy(ci_i, base, base_len);                                  \
        memcpy(ci_i + base_len, CI_PYTHON, sizeof CI_PYTHON);          \
        int ci_k = 0;                                                  \
        while (ci_a && ci_a[ci_k]) ci_k++;                             \
        if (ci_k < CI_MAXA && syscall(SYS_faccessat, AT_FDCWD, ci_i, X_OK) == 0) { \
            char **ci_w = alloca((size_t)(ci_k + 3) * sizeof *ci_w);   \
            ci_w[0] = ci_i;                                            \
            ci_w[1] = (char *)ci_p;                                    \
            for (int i = 1; i <= ci_k; i++) ci_w[i + 1] = ci_a[i];     \
            if (ci_k == 0) ci_w[2] = NULL;                             \
            ci_p = ci_i;                                               \
            ci_v = ci_w;                                               \
        }                                                              \
    }

/* Programmi del PC avviati da quello dell'AppImage (dpkg, il gestore dei file, un altro programma):
 * con le variabili dell'AppImage caricherebbero le sue librerie e i suoi moduli, e spesso non
 * partono («dpkg-deb: version XZ_5.4 not found»). Le variabili si mettono da parte con un altro nome,
 * e tornano se da lì riparte un programma dell'AppImage (uno script della shell che lo avvia).
 * Lo spazio si chiede al kernel e non alla pila, che può essere di pochi KB (vedi ci_need). */
static const char *const CI_VARS[] = {
    "LD_LIBRARY_PATH", "PYTHONHOME", "PYTHONPATH", "PERL5LIB", "GI_TYPELIB_PATH", "GTK_PATH", "GTK_EXE_PREFIX",
    "GTK_DATA_PREFIX", "GTK_IM_MODULE_FILE", "GDK_PIXBUF_MODULE_FILE", "GDK_PIXBUF_MODULEDIR", "GIO_MODULE_DIR",
    "GIO_EXTRA_MODULES", "GSETTINGS_SCHEMA_DIR", "GST_PLUGIN_SYSTEM_PATH", "GST_PLUGIN_SYSTEM_PATH_1_0",
    "GST_PLUGIN_PATH_1_0", "GST_PLUGIN_SCANNER", "GST_PLUGIN_SCANNER_1_0", "QT_PLUGIN_PATH",
    "QT_QPA_PLATFORM_PLUGIN_PATH", "QML_IMPORT_PATH", "QML2_IMPORT_PATH", "PIPEWIRE_MODULE_DIR", "PIPEWIRE_CONFIG_NAME",
    "SPA_PLUGIN_DIR", NULL};
#define CI_KEPT "CI_MESSA_DA_PARTE_"
#define CI_KEPT_LEN (sizeof CI_KEPT - 1)

/* 1 = programma del PC, 0 = dell'AppImage, -1 = non si sa. */
static int ci_outside(const char *p) {
    if (!p || !*p || !base_len) return -1;
    size_t root = base_len - 4; /* senza «usr/» */
    if (p[0] == '/') return strncmp(p, base, root) != 0;
    if (strchr(p, '/')) return -1;
    const char *path = getenv("PATH");
    size_t n = strlen(p);
    while (path && *path) {
        size_t d = strcspn(path, ":");
        if (d && d + n + 2 < 1024) {
            char *f = alloca(d + n + 2);
            memcpy(f, path, d);
            f[d] = '/';
            memcpy(f + d + 1, p, n + 1);
            if (syscall(SYS_faccessat, AT_FDCWD, f, X_OK) == 0) return strncmp(f, base, root) != 0;
        }
        path += d;
        if (*path) path++;
    }
    return -1;
}

/* Pezzo di un elenco («a:b») che viene dall'AppImage o dalle cartelle fatte dal suo avvio. */
static int ci_ours(const char *v, size_t n) {
    return (n >= base_len - 5 && strncmp(v, base, base_len - 5) == 0) || memmem(v, n, "/compila-installa-", 18) != NULL;
}
static int ci_has_ours(const char *v) {
    for (;;) {
        size_t n = strcspn(v, ":");
        if (ci_ours(v, n)) return 1;
        if (!v[n]) return 0;
        v += n + 1;
    }
}
static int ci_named(const char *entry, size_t n) {
    for (const char *const *v = CI_VARS; *v; v++)
        if (strlen(*v) == n && strncmp(entry, *v, n) == 0) return 1;
    return 0;
}

/* Ambiente per il programma `p`; `e` stesso se non cambia niente. */
static char *const *ci_env(const char *p, char *const e[], void **mem, size_t *mem_len) {
    *mem = NULL;
    *mem_len = 0;
    int preload = 0, n = 0;
    size_t text = 0;
    for (; e && e[n]; n++) {
        const char *eq = strchr(e[n], '=');
        /* Con la glibc inclusa i programmi del PC non hanno questa libreria e partono già puliti. */
        if (strncmp(e[n], "LD_PRELOAD=", 11) == 0 && strstr(e[n], "compila-installa-percorsi")) preload = 1;
        if (eq && ci_named(e[n], (size_t)(eq - e[n]))) text += 2 * strlen(e[n]) + CI_KEPT_LEN + 2;
        if (strncmp(e[n], CI_KEPT, CI_KEPT_LEN) == 0) text += 1;
    }
    if (!preload || !text) return e;
    int out = ci_outside(p);
    if (out < 0) return e;
    size_t need = (size_t)(2 * n + 1) * sizeof(char *) + text;
    char *m = mmap(NULL, need, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (m == MAP_FAILED) return e;
    *mem = m;
    *mem_len = need;
    char **v = (char **)m;
    char *t = m + (size_t)(2 * n + 1) * sizeof(char *);
    int k = 0;
    for (int i = 0; i < n; i++) {
        char *x = e[i];
        if (strncmp(x, CI_KEPT, CI_KEPT_LEN) == 0) {
            const char *own = x + CI_KEPT_LEN;
            size_t name = strcspn(own, "=") + 1;
            int current = 0;
            for (int j = 0; j < n && !current; j++)
                current = strncmp(e[j], own, name) == 0 && ci_has_ours(e[j] + name);
            /* Già a posto, oppure di un'altra AppImage: non serve più. */
            if (current || !own[name - 1] || !ci_has_ours(own + name)) continue;
            v[k++] = out ? x : (char *)own;
            continue;
        }
        const char *eq = strchr(x, '=');
        if (!eq || !ci_named(x, (size_t)(eq - x))) {
            v[k++] = x;
            continue;
        }
        if (!out) {
            /* Torna quella messa da parte, se c'è, al posto di quella ripulita. */
            int kept = 0;
            for (int j = 0; j < n && !kept; j++)
                kept = strncmp(e[j], CI_KEPT, CI_KEPT_LEN) == 0 && strncmp(e[j] + CI_KEPT_LEN, x, (size_t)(eq - x) + 1) == 0
                       && ci_has_ours(e[j] + CI_KEPT_LEN + (eq - x) + 1);
            if (!kept || ci_has_ours(eq + 1)) v[k++] = x;
            continue;
        }
        if (!ci_has_ours(eq + 1)) {
            v[k++] = x;
            continue;
        }
        size_t len = strlen(x);
        v[k++] = t;
        memcpy(t, CI_KEPT, CI_KEPT_LEN);
        memcpy(t + CI_KEPT_LEN, x, len + 1);
        t += CI_KEPT_LEN + len + 1;
        /* Le cartelle che non sono dell'AppImage restano. */
        char *w = t;
        memcpy(w, x, (size_t)(eq - x) + 1);
        w += eq - x + 1;
        char *first = w;
        for (const char *c = eq + 1;;) {
            size_t d = strcspn(c, ":");
            if (d && !ci_ours(c, d)) {
                if (w != first) *w++ = ':';
                memcpy(w, c, d);
                w += d;
            }
            if (!c[d]) break;
            c += d + 1;
        }
        *w = 0;
        if (w != first) {
            v[k++] = t;
            t = w + 1;
        }
    }
    v[k] = NULL;
    return v;
}
/* Dopo CI_RUN: ci_e è l'ambiente; CI_END libera lo spazio se il programma non è partito. */
#define CI_ENV(env)                                                    \
    void *ci_m;                                                        \
    size_t ci_ml;                                                      \
    char *const *ci_e = ci_env(ci_p, env, &ci_m, &ci_ml)
#define CI_END(call)                                                   \
    int ci_r = call;                                                   \
    if (ci_m) syscall(SYS_munmap, ci_m, ci_ml);                        \
    return ci_r

int execve(const char *p, char *const a[], char *const e[]) {
    BUF(p); CI_ARGS(a); CI_RUN(p, e); CI_ENV(e);
    REAL(execve);
    CI_END(real_execve(ci_p, ci_v, ci_e));
}
int execv(const char *p, char *const a[]) { return execve(p, a, environ); }
int execvpe(const char *p, char *const a[], char *const e[]) {
    BUF(p); CI_ARGS(a); CI_RUN(p, e); CI_ENV(e);
    REAL(execvpe);
    CI_END(real_execvpe(ci_p, ci_v, ci_e));
}
int execvp(const char *p, char *const a[]) { return execvpe(p, a, environ); }
int posix_spawn(pid_t *pid, const char *p, const posix_spawn_file_actions_t *fa,
                const posix_spawnattr_t *at, char *const a[], char *const e[]) {
    if (!e) e = environ;
    BUF(p); CI_ARGS(a); CI_RUN(p, e); CI_ENV(e);
    REAL(posix_spawn);
    CI_END(real_posix_spawn(pid, ci_p, fa, at, ci_v, ci_e));
}
int posix_spawnp(pid_t *pid, const char *p, const posix_spawn_file_actions_t *fa,
                 const posix_spawnattr_t *at, char *const a[], char *const e[]) {
    if (!e) e = environ;
    BUF(p); CI_ARGS(a); CI_RUN(p, e); CI_ENV(e);
    REAL(posix_spawnp);
    CI_END(real_posix_spawnp(pid, ci_p, fa, at, ci_v, ci_e));
}

/* execl/execle/execlp: glibc li fa passare per la sua execve interna, quindi si rifanno qui
 * sopra quelle con l'elenco degli argomenti. */
#define CI_LIST(arg, extra)                                            \
    char *ci_l[CI_MAXA + 1];                                           \
    int ci_n = 0;                                                      \
    va_list ap;                                                        \
    va_start(ap, arg);                                                 \
    ci_l[ci_n++] = (char *)(arg);                                      \
    if (ci_l[0]) {                                                     \
        char *x;                                                       \
        while ((x = va_arg(ap, char *)) != NULL && ci_n < CI_MAXA)     \
            ci_l[ci_n++] = x;                                          \
    }                                                                  \
    ci_l[ci_n] = NULL;                                                 \
    extra;                                                             \
    va_end(ap)

int execl(const char *p, const char *arg, ...) { CI_LIST(arg, (void)0); return execv(p, ci_l); }
int execlp(const char *p, const char *arg, ...) { CI_LIST(arg, (void)0); return execvp(p, ci_l); }
int execle(const char *p, const char *arg, ...) {
    char *const *env;
    CI_LIST(arg, env = va_arg(ap, char *const *));
    return execve(p, ci_l, env);
}
