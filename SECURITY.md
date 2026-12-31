# Security

## Reporting a vulnerability

Please do not open a public issue. Use **Security → Report a vulnerability** on the GitHub page of this repository: only the maintainer sees it. Only the latest version gets fixes. You can write in English or Italian.

## What Crogiolo protects you from, and what it does not

Building a program means running code written by its authors. Crogiolo reduces the damage a careless or hostile project can do, but it cannot make untrusted code safe.

**Building in the container (default)**

- The container is rootless: root inside it is your normal user outside. Building never asks for your password.
- The project sees its own folder, an empty folder for the finished package and the container's caches. It does not see your home or your downloads.
- Only regular `.AppImage`, `.deb` and `.rpm` files come out of it.
- The tools that end up in every AppImage are read-only for the project, and are checked against a fixed SHA-256.
- The container is not a virtual machine. It has network access, SELinux separation is turned off for it, and a flaw in the kernel or in podman could let code out.
- Dependencies and compiler caches are shared between container builds to save time and downloads. A hostile project could tamper with them and affect later builds. If you built something you do not trust, empty them from **Space and cleanup**.

**Building on this PC**

- The build runs with your user's permissions and can read and change your files. Choose this only for projects you trust.
- Installing dependencies asks for your password. Package names taken from the project are filtered, so they cannot become options of the package manager, remove packages or point to files outside your distro's repositories.

**Installing and running**

- Installing a package, or using "No package", runs the project's files or install commands as root.
- Starting an app you built runs its code with your permissions, or as root if the app asks for your password.

**Network**

- Sources come from the address you give, and submodules from the addresses the project declares. Prefer `https://`: the app warns you when a link is not secure.
- Container images come from Docker Hub and the official registries of the distros. Packages come from the distros' repositories, which verify signatures.
- When a library is too new for a project, Crogiolo may read recipes and source patches published by other distributions. It applies them to the code but does not run their scripts.
- There is no telemetry. Checking for updates contacts only the site of each project.

**Updates of Crogiolo**

- Once a day, at startup, Crogiolo reads a small file from the Releases page of this repository. You can turn this off in Settings. Nothing is installed until you click **Update**.
- That file lists the version and the SHA-256 of each package, and it is signed (minisign, Ed25519). The public key is inside the app; the private key is not stored on GitHub. Someone who only takes over the GitHub account cannot make installed copies accept a package.
- An older signed file is ignored, so nobody can push you back to an old version.
- After your password, root checks the SHA-256 again on its own copy of the package before installing it.
- The first installation is not covered: download it only from this repository.

## Logs

Saved and exported logs have your user name, account name, PC name, home folder, credentials in web addresses and disk identifiers removed. Filters can miss something: read a log before you publish it.
