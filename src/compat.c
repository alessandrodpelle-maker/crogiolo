/* SPDX-License-Identifier: AGPL-3.0-or-later
 * Copyright (c) 2026 alessandrodpelle-maker */
/* Crogiolo, «Massima compatibilità».
 *
 * Con la glibc inclusa nell'AppImage il programma parte attraverso il suo caricatore
 * (compat/ld-linux…): per il kernel il programma in esecuzione è il caricatore, quindi
 * /proc/self/exe punterebbe lì. Molti programmi (Qt, GLib, Python, programmi
 * «rilocabili») cercano dati, plugin e qt.conf accanto al proprio eseguibile: questa
 * libreria fa vedere loro il programma vero (variabile CI_PROGRAMMA) e, se il programma
 * riavvia se stesso con /proc/self/exe, lo fa ripartire dal suo avvio (CI_AVVIO).
 */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <spawn.h>
#include <stdarg.h>
#include <unistd.h>

static int is_self(const char *p) {
    if (!p)
        return 0;
    if (strcmp(p, "/proc/self/exe") == 0 || strcmp(p, "/proc/thread-self/exe") == 0)
        return 1;
    char mine[64];
    snprintf(mine, sizeof mine, "/proc/%d/exe", (int)getpid());
    return strcmp(p, mine) == 0;
}

static const char *real_program(void) {
    const char *p = getenv("CI_PROGRAMMA");
    return (p && *p == '/') ? p : NULL;
}

static ssize_t copy_link(const char *src, char *buf, size_t size) {
    size_t n = strlen(src);
    if (n > size)
        n = size;
    memcpy(buf, src, n);
    return (ssize_t)n;
}

ssize_t readlink(const char *path, char *buf, size_t size) {
    const char *r = real_program();
    if (r && is_self(path))
        return copy_link(r, buf, size);
    ssize_t (*orig)(const char *, char *, size_t) = dlsym(RTLD_NEXT, "readlink");
    return orig(path, buf, size);
}

ssize_t readlinkat(int dirfd, const char *path, char *buf, size_t size) {
    const char *r = real_program();
    if (r && is_self(path))
        return copy_link(r, buf, size);
    ssize_t (*orig)(int, const char *, char *, size_t) = dlsym(RTLD_NEXT, "readlinkat");
    return orig(dirfd, path, buf, size);
}

char *realpath(const char *path, char *resolved) {
    /* dlsym darebbe la versione antica, che non accetta «resolved» nullo (std::filesystem). */
    char *(*orig)(const char *, char *) = dlvsym(RTLD_NEXT, "realpath", "GLIBC_2.3");
    if (!orig) orig = dlsym(RTLD_NEXT, "realpath");
    const char *r = real_program();
    if (r && is_self(path)) {
        if (resolved) {
            snprintf(resolved, PATH_MAX, "%s", r);
            return resolved;
        }
        return strdup(r);
    }
    return orig(path, resolved);
}

char *canonicalize_file_name(const char *path) {
    const char *r = real_program();
    if (r && is_self(path))
        return strdup(r);
    char *(*orig)(const char *) = dlsym(RTLD_NEXT, "canonicalize_file_name");
    return orig(path);
}

/* Riavvio di se stesso: si riparte dal programma d'avvio, che rimette il caricatore. */
static const char *restart_path(const char *path) {
    const char *a = getenv("CI_AVVIO");
    if (a && *a == '/' && is_self(path))
        return a;
    return path;
}

int execve(const char *path, char *const argv[], char *const envp[]) {
    int (*orig)(const char *, char *const[], char *const[]) = dlsym(RTLD_NEXT, "execve");
    return orig(restart_path(path), argv, envp);
}

int execv(const char *path, char *const argv[]) {
    int (*orig)(const char *, char *const[]) = dlsym(RTLD_NEXT, "execv");
    return orig(restart_path(path), argv);
}

int execvp(const char *file, char *const argv[]) {
    int (*orig)(const char *, char *const[]) = dlsym(RTLD_NEXT, "execvp");
    return orig(restart_path(file), argv);
}

int execvpe(const char *file, char *const argv[], char *const envp[]) {
    int (*orig)(const char *, char *const[], char *const[]) = dlsym(RTLD_NEXT, "execvpe");
    return orig(restart_path(file), argv, envp);
}

/* execl/execle: glibc li fa passare per la sua execve interna, quindi si rifanno qui. */
static char **collect_args(const char *arg0, va_list ap, char ***envp_out) {
    size_t n = 1, cap = 16;
    char **argv = malloc(cap * sizeof *argv);
    if (!argv)
        return NULL;
    argv[0] = (char *)arg0;
    for (;;) {
        char *a = arg0 ? va_arg(ap, char *) : NULL;
        if (n + 1 >= cap) {
            cap *= 2;
            char **t = realloc(argv, cap * sizeof *argv);
            if (!t) {
                free(argv);
                return NULL;
            }
            argv = t;
        }
        argv[n++] = a;
        if (!a)
            break;
    }
    if (envp_out)
        *envp_out = va_arg(ap, char **);
    return argv;
}

int execl(const char *path, const char *arg, ...) {
    va_list ap;
    va_start(ap, arg);
    char **argv = collect_args(arg, ap, NULL);
    va_end(ap);
    if (!argv) {
        errno = ENOMEM;
        return -1;
    }
    int r = execv(path, argv);
    free(argv);
    return r;
}

int execle(const char *path, const char *arg, ...) {
    va_list ap;
    va_start(ap, arg);
    char **envp = NULL;
    char **argv = collect_args(arg, ap, &envp);
    va_end(ap);
    if (!argv) {
        errno = ENOMEM;
        return -1;
    }
    int r = execve(path, argv, envp);
    free(argv);
    return r;
}

int posix_spawn(pid_t *pid, const char *path, const posix_spawn_file_actions_t *fa,
                const posix_spawnattr_t *attr, char *const argv[], char *const envp[]) {
    int (*orig)(pid_t *, const char *, const posix_spawn_file_actions_t *,
                const posix_spawnattr_t *, char *const[], char *const[]) =
        dlsym(RTLD_NEXT, "posix_spawn");
    return orig(pid, restart_path(path), fa, attr, argv, envp);
}

int posix_spawnp(pid_t *pid, const char *file, const posix_spawn_file_actions_t *fa,
                 const posix_spawnattr_t *attr, char *const argv[], char *const envp[]) {
    int (*orig)(pid_t *, const char *, const posix_spawn_file_actions_t *,
                const posix_spawnattr_t *, char *const[], char *const[]) =
        dlsym(RTLD_NEXT, "posix_spawnp");
    return orig(pid, restart_path(file), fa, attr, argv, envp);
}
