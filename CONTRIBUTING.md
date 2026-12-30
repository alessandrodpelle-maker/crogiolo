# Contributing to Crogiolo

Thank you for being here. You can write in English or in Italian: *puoi scrivere in italiano o in inglese.*

## The most useful thing: try a program

Pick an app you like, build it, and tell us how it went. A failed build is a gift, as long as it comes with its log: [send it with this form](../../issues/new?template=log.yml). The log starts with a diagnosis and usually has everything needed to find the cause.

Audio, video and graphics apps, and system tools that ask for the password, are where the interesting problems hide.

## The rule for every fix

**Fix the general cause, never the single program.** No `if name == "gimp"`. Ask what is true for every project that fails in the same way, write that rule, and add a test with the message that made you find it. That is why fixing one app usually fixes several others.

Two more rules:

- **Download as little as possible.** Containers, packages and indexes are reused; a change that makes everybody download them again needs a good reason. For the same reason some internal names still say `compila-installa`, the name of the app until 0.2.19: renaming the images would rebuild every container.
- **If an error cannot be fixed, explain it.** The diagnosis must say what happened and what the user can do.

## Working on the code

```sh
sudo apt install build-essential libgtk-3-dev cmake meson ninja-build
cargo test
cargo run
```

Comments and test names are in Italian. New ones in English are fine.

| File | What it does |
|---|---|
| `src/main.rs` | the window and the build loop |
| `src/detect.rs` | recognises the build system |
| `src/prescan.rs`, `src/deps.rs`, `src/known.rs` | find dependencies in the project and in error messages |
| `src/pkgmgr.rs` | apt, dnf, zypper, pacman |
| `src/container.rs` | the podman containers |
| `src/package.rs`, `src/runtime.rs` | create and test `.deb`, `.rpm` and AppImage |
| `src/compat.c`, `src/percorsi.c` | small parts that go inside the AppImages |
| `src/joblog.rs`, `src/logview.rs`, `src/privacy.rs` | logs, diagnosis, removal of personal data |
| `src/i18n_en.rs` | Italian to English strings |

A real build in the container, without the window:

```sh
cargo build --release
CI_SRC=https://github.com/htop-dev/htop CI_OUT=/tmp/out CI_EXE=target/release/crogiolo \
  cargo test -- --ignored lavoro_contenitore --nocapture
```

`/tmp/out` must exist, and the program must be compiled for a glibc that the container has.

## Pull requests

Keep them small, say which program made you find the problem, and run `cargo test` first. Contributions are accepted under the license of the project, AGPL-3.0-or-later.

## Things we would love help with

- openSUSE and Arch, both experimental today
- moving from GTK 3 to a maintained toolkit (the `gtk3-rs` bindings are no longer maintained)
- new languages, and an English version of the [guide](docs/guida.md)
- Java, SCons and Electron projects
