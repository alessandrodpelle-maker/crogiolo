<div align="center">

<img src="packaging/crogiolo.svg" width="112" alt="Crogiolo icon">

# Crogiolo

**Source code goes in. A ready-to-run Linux app comes out.**

Paste a link, press one button, get an AppImage, a `.deb` or an `.rpm`.<br>
No terminal, no hunting for missing `-dev` packages, no mess left on your system.

![License: AGPL-3.0-or-later](https://img.shields.io/badge/license-AGPL--3.0--or--later-blue)
![Status: beta](https://img.shields.io/badge/status-beta-orange)
![Written in Rust](https://img.shields.io/badge/Rust-GTK3-b7410e)

**English** · [Italiano](README.it.md)

<img src="docs/images/compile.png" width="820" alt="Crogiolo building a program from source">

</div>

A *crogiolo* (kro-JO-lo) is a crucible: the pot where raw metal melts and becomes something useful. This one takes source code.

You know the story. The app you want is on GitHub, but your distro has an old version, or none at all. The README says `./configure && make`, and half an hour later you are still searching for the package that contains `foo.h`. Crogiolo does that part for you.

## What it does

- 🔗 **Takes any source**: a GitHub or GitLab link, a git repository, a `.tar.xz` or `.zip`, or a folder you drag into the window.
- 🧠 **Understands the project**: CMake, Meson, Autotools, Cargo, Go, QMake, Waf, Python and plain Makefiles.
- 📦 **Finds the dependencies by itself**: it reads the project, installs what is missing, and when the build stops it reads the error, fixes the cause and tries again.
- 🧼 **Keeps your PC clean**: by default everything happens in a rootless [podman](https://podman.io) container. Building needs no password.
- 🚀 **Builds AppImages that travel**: libraries, plugins, translations and even glibc can go inside, so an app built on a recent distro can start on older ones.
- ✅ **Tests before it hands over**: AppImages are started on a clean copy of the distro, and container-built packages are installed on one. If something is missing, you hear it from Crogiolo and not from your users.
- 🔄 **Keeps apps updated**: it remembers where each program came from and rebuilds it when a new version is out. Crogiolo updates itself too, with one click and only from signed packages.
- 🩺 **Explains failures**: every log starts with a diagnosis in plain words: what broke, why, and what to do.
- 🔒 **Respects you**: no telemetry, no account, no servers of ours.

## Does it really work?

Crogiolo builds very different programs, from small utilities to large graphical applications. It does not always work the first time: when something stops, we look for the general rule behind the error and teach it to the app, so the improvement counts for every program. That is why even your failed build is valuable to us.

## 🤝 Help Crogiolo learn

There are thousands of programs out there and nobody can try them all alone. **Every program you try makes Crogiolo better for everyone**, even if you do not write code:

| You have… | You can… |
|---|---|
| 5 minutes | Build an app you like. If it fails, [send the log](../../issues/new?template=log.yml): personal data is removed first, and you review the text before posting it. |
| openSUSE or Arch | Tell us what happens. Support there is experimental, and you would be among the first to try it. |
| Another language | Translate the interface: copy [`src/i18n_en.rs`](src/i18n_en.rs), fill in your language, and we connect it to the app. |
| An idea | [Open an idea](../../issues/new?template=idea.yml). |
| Some Rust | Read [CONTRIBUTING.md](CONTRIBUTING.md) and pick an [open issue](../../issues). |

If you like the project, a ⭐ helps other people find it.

## Install

Crogiolo is a **beta**: expect some bugs, and please report them. Packages are for x86-64 PCs and are published on the [Releases](../../releases) page.

**Debian, Ubuntu, Linux Mint, MX Linux**

```sh
sudo apt install ./crogiolo_*_amd64.deb
```

**Fedora**

```sh
sudo dnf install ./crogiolo-*.x86_64.rpm
```

**openSUSE** (same `.rpm` as Fedora)

```sh
sudo zypper install --allow-unsigned-rpm ./crogiolo-*.x86_64.rpm
```

The option is needed because the package has no RPM signature: without it zypper stops.

**Any other distro: AppImage**

```sh
chmod +x Crogiolo-x86_64.AppImage
./Crogiolo-x86_64.AppImage
```

One file, nothing to install: it brings its own libraries, glibc included, so it also starts on older distros. The tools for building (podman and the rest) still come from your distro: **Install tools** takes care of them.

| Distro | Status |
|---|---|
| Ubuntu 22.04, 24.04, 26.04 · Debian 12, 13 · Linux Mint 22 · MX Linux · Fedora 45 | ✅ tested |
| openSUSE Tumbleweed, Leap 16.1, 15.6 | 🧪 experimental: the `.rpm` installs and the app opens (tried in containers), building programs has not been properly tested yet |
| Arch | 🧪 experimental: the code is there, but it has not been properly tested yet |

## First steps

1. Press **Install tools** once: it sets up podman and what the app needs.
2. Paste a link, for example `https://github.com/htop-dev/htop`, and press **Prepare**.
3. Choose AppImage, `.deb` or `.rpm`, and start.

The first build prepares the container and takes a few extra minutes. The next ones reuse it.

## Good to know

- **Build only sources you trust.** The container protects your files from a careless build, but it is not a virtual machine, and once you run or install a program, its code runs on your PC. Details in [SECURITY.md](SECURITY.md).
- **Not everything can be built.** Java, SCons and Electron projects are not supported yet: Crogiolo tells you so right away.
- **Check the license** of a program before sharing the package you made. AppImages also contain a few small AGPL pieces of Crogiolo: see [License](#license).

## Build Crogiolo from source

You need Rust 1.88 or later.

```sh
sudo apt install build-essential libgtk-3-dev
cargo build --release
./target/release/crogiolo
```

`sh packaging/build-deb-debian12.sh` creates the `.deb` and the `.rpm` in a Debian 12 container, so that they also work on older distros.

The AppImage is made by Crogiolo itself: see `packaging/build-appimage.sh`.

## More

- [Complete guide](docs/guida.md) and [release notes](docs/novita.md) (in Italian, translations welcome)
- [How to contribute](CONTRIBUTING.md)
- [Security](SECURITY.md)

## License

Copyright © 2026 alessandrodpelle-maker

Crogiolo is free software under the [GNU Affero General Public License](LICENSE), version 3 or later. The license covers this app, not the programs you build with it: each one keeps its own.

The small parts that Crogiolo copies into the AppImages it creates (`src/compat.c`, `src/percorsi.c` and the start-up scripts it generates) are AGPL-3.0-or-later too. If you distribute an AppImage made with Crogiolo, you must also make the source of those parts available: a link to this repository, at the version you used, is the simplest way.
