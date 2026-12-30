//! Tabella interna dei nomi dei pacchetti: risposta istantanea, senza apt-file.
//!
//! Ogni riga: chiave, poi il pacchetto per apt (Debian 12+, Ubuntu, Mint), dnf (Fedora),
//! zypper (openSUSE) e pacman (Arch). "" = nessun nome noto per quella distro (si usa il
//! ripiego: capacità virtuali su dnf/zypper, nomi ipotizzati e verificati altrove).
//!
//! Chiavi: `pc:<modulo pkg-config>`, `cmake:<find_package, minuscolo>`, `h:<header>`
//! (anche prefisso di cartella, es. `h:boost/`), `lib:<nome per -l>`, `prog:<comando>`.

use crate::deps::Missing;
use crate::pkgmgr::Pm;

type Row = (&'static str, [&'static str; 4]);

#[rustfmt::skip]
const TABLE: &[Row] = &[
    // --- GLib / GTK / GNOME
    ("pc:glib-2.0", ["libglib2.0-dev", "glib2-devel", "glib2-devel", "glib2"]),
    ("pc:gio-2.0", ["libglib2.0-dev", "glib2-devel", "glib2-devel", "glib2"]),
    ("pc:gobject-2.0", ["libglib2.0-dev", "glib2-devel", "glib2-devel", "glib2"]),
    ("pc:gthread-2.0", ["libglib2.0-dev", "glib2-devel", "glib2-devel", "glib2"]),
    ("pc:gmodule-2.0", ["libglib2.0-dev", "glib2-devel", "glib2-devel", "glib2"]),
    ("pc:gtk+-3.0", ["libgtk-3-dev", "gtk3-devel", "gtk3-devel", "gtk3"]),
    ("pc:gtk4", ["libgtk-4-dev", "gtk4-devel", "gtk4-devel", "gtk4"]),
    ("pc:libadwaita-1", ["libadwaita-1-dev", "libadwaita-devel", "libadwaita-devel", "libadwaita"]),
    ("pc:cairo", ["libcairo2-dev", "cairo-devel", "cairo-devel", "cairo"]),
    ("pc:pango", ["libpango1.0-dev", "pango-devel", "pango-devel", "pango"]),
    ("pc:pangocairo", ["libpango1.0-dev", "pango-devel", "pango-devel", "pango"]),
    ("pc:gdk-pixbuf-2.0", ["libgdk-pixbuf-2.0-dev", "gdk-pixbuf2-devel", "gdk-pixbuf-devel", "gdk-pixbuf2"]),
    ("pc:librsvg-2.0", ["librsvg2-dev", "librsvg2-devel", "librsvg-devel", "librsvg"]),
    ("pc:gtkmm-3.0", ["libgtkmm-3.0-dev", "gtkmm3.0-devel", "gtkmm3-devel", "gtkmm3"]),
    ("pc:glibmm-2.4", ["libglibmm-2.4-dev", "glibmm2.4-devel", "glibmm2-devel", "glibmm"]),
    ("pc:cairomm-1.0", ["libcairomm-1.0-dev", "cairomm-devel", "cairomm-devel", "cairomm"]),
    ("pc:pangomm-1.4", ["libpangomm-1.4-dev", "pangomm-devel", "pangomm-devel", "pangomm"]),
    ("pc:libnotify", ["libnotify-dev", "libnotify-devel", "libnotify-devel", "libnotify"]),
    ("pc:libsecret-1", ["libsecret-1-dev", "libsecret-devel", "libsecret-devel", "libsecret"]),
    ("pc:json-glib-1.0", ["libjson-glib-dev", "json-glib-devel", "json-glib-devel", "json-glib"]),
    ("pc:libsoup-3.0", ["libsoup-3.0-dev", "libsoup3-devel", "libsoup-3_0-devel", "libsoup3"]),
    ("pc:webkit2gtk-4.1", ["libwebkit2gtk-4.1-dev", "webkit2gtk4.1-devel", "webkitgtk3-devel", "webkit2gtk-4.1"]),
    ("pc:gtksourceview-4", ["libgtksourceview-4-dev", "gtksourceview4-devel", "gtksourceview4-devel", "gtksourceview4"]),
    ("pc:vte-2.91", ["libvte-2.91-dev", "vte291-devel", "vte-devel", "vte3"]),
    ("pc:dbus-1", ["libdbus-1-dev", "dbus-devel", "dbus-1-devel", "dbus"]),
    // --- Documenti, grafica, testo
    ("pc:poppler-glib", ["libpoppler-glib-dev", "poppler-glib-devel", "libpoppler-glib-devel", "poppler-glib"]),
    ("pc:poppler", ["libpoppler-dev", "poppler-devel", "libpoppler-devel", "poppler"]),
    ("pc:poppler-cpp", ["libpoppler-cpp-dev", "poppler-cpp-devel", "libpoppler-cpp-devel", "poppler"]),
    ("pc:libqpdf", ["libqpdf-dev", "qpdf-devel", "libqpdf-devel", "qpdf"]),
    ("pc:libxml-2.0", ["libxml2-dev", "libxml2-devel", "libxml2-devel", "libxml2"]),
    ("pc:libxslt", ["libxslt1-dev", "libxslt-devel", "libxslt-devel", "libxslt"]),
    ("pc:libzip", ["libzip-dev", "libzip-devel", "libzip-devel", "libzip"]),
    ("pc:freetype2", ["libfreetype-dev", "freetype-devel", "freetype2-devel", "freetype2"]),
    ("pc:fontconfig", ["libfontconfig-dev", "fontconfig-devel", "fontconfig-devel", "fontconfig"]),
    ("pc:harfbuzz", ["libharfbuzz-dev", "harfbuzz-devel", "harfbuzz-devel", "harfbuzz"]),
    ("pc:libpng", ["libpng-dev", "libpng-devel", "libpng16-devel", "libpng"]),
    ("pc:libpng16", ["libpng-dev", "libpng-devel", "libpng16-devel", "libpng"]),
    ("pc:libjpeg", ["libjpeg-dev", "libjpeg-turbo-devel", "libjpeg8-devel", "libjpeg-turbo"]),
    ("pc:libtiff-4", ["libtiff-dev", "libtiff-devel", "libtiff-devel", "libtiff"]),
    ("pc:libwebp", ["libwebp-dev", "libwebp-devel", "libwebp-devel", "libwebp"]),
    ("pc:icu-uc", ["libicu-dev", "libicu-devel", "libicu-devel", "icu"]),
    ("pc:icu-i18n", ["libicu-dev", "libicu-devel", "libicu-devel", "icu"]),
    // --- Audio e video
    ("pc:portaudiocpp", ["portaudio19-dev", "portaudio-devel", "portaudio-devel", "portaudio"]),
    ("pc:portaudio-2.0", ["portaudio19-dev", "portaudio-devel", "portaudio-devel", "portaudio"]),
    ("pc:sndfile", ["libsndfile1-dev", "libsndfile-devel", "libsndfile-devel", "libsndfile"]),
    ("pc:alsa", ["libasound2-dev", "alsa-lib-devel", "alsa-devel", "alsa-lib"]),
    ("pc:libpulse", ["libpulse-dev", "pulseaudio-libs-devel", "libpulse-devel", "libpulse"]),
    ("pc:jack", ["libjack-jackd2-dev", "pipewire-jack-audio-connection-kit-devel", "libjack-devel", "jack2"]),
    ("pc:libpipewire-0.3", ["libpipewire-0.3-dev", "pipewire-devel", "pipewire-devel", "pipewire"]),
    ("pc:samplerate", ["libsamplerate0-dev", "libsamplerate-devel", "libsamplerate-devel", "libsamplerate"]),
    ("pc:fftw3", ["libfftw3-dev", "fftw-devel", "fftw3-devel", "fftw"]),
    ("pc:fftw3f", ["libfftw3-dev", "fftw-devel", "fftw3-devel", "fftw"]),
    ("pc:rubberband", ["librubberband-dev", "rubberband-devel", "librubberband-devel", "rubberband"]),
    ("pc:aubio", ["libaubio-dev", "aubio-devel", "aubio-devel", "aubio"]),
    ("pc:lv2", ["lv2-dev", "lv2-devel", "lv2-devel", "lv2"]),
    ("pc:lilv-0", ["liblilv-dev", "lilv-devel", "lilv-devel", "lilv"]),
    ("pc:serd-0", ["libserd-dev", "serd-devel", "serd-devel", "serd"]),
    ("pc:sord-0", ["libsord-dev", "sord-devel", "sord-devel", "sord"]),
    ("pc:sratom-0", ["libsratom-dev", "sratom-devel", "sratom-devel", "sratom"]),
    ("pc:suil-0", ["libsuil-dev", "suil-devel", "suil-devel", "suil"]),
    ("pc:vamp-sdk", ["vamp-plugin-sdk", "vamp-plugin-sdk-devel", "vamp-plugin-sdk-devel", "vamp-plugin-sdk"]),
    ("pc:taglib", ["libtag1-dev", "taglib-devel", "taglib-devel", "taglib"]),
    ("pc:liblo", ["liblo-dev", "liblo-devel", "liblo-devel", "liblo"]),
    ("pc:libwebsockets", ["libwebsockets-dev", "libwebsockets-devel", "libwebsockets-devel", "libwebsockets"]),
    ("pc:libusb-1.0", ["libusb-1.0-0-dev", "libusb1-devel", "libusb-1_0-devel", "libusb"]),
    ("pc:libavcodec", ["libavcodec-dev", "ffmpeg-free-devel", "ffmpeg-devel", "ffmpeg"]),
    ("pc:libavformat", ["libavformat-dev", "ffmpeg-free-devel", "ffmpeg-devel", "ffmpeg"]),
    ("pc:libavutil", ["libavutil-dev", "ffmpeg-free-devel", "ffmpeg-devel", "ffmpeg"]),
    ("pc:libswscale", ["libswscale-dev", "ffmpeg-free-devel", "ffmpeg-devel", "ffmpeg"]),
    ("pc:libswresample", ["libswresample-dev", "ffmpeg-free-devel", "ffmpeg-devel", "ffmpeg"]),
    ("pc:gstreamer-1.0", ["libgstreamer1.0-dev", "gstreamer1-devel", "gstreamer-devel", "gstreamer"]),
    ("pc:gstreamer-plugins-base-1.0", ["libgstreamer-plugins-base1.0-dev", "gstreamer1-plugins-base-devel", "gstreamer-plugins-base-devel", "gst-plugins-base-libs"]),
    ("pc:mpv", ["libmpv-dev", "mpv-devel", "mpv-devel", "mpv"]),
    // --- Grafica 3D, X11, Wayland, giochi
    ("pc:x11", ["libx11-dev", "libX11-devel", "libX11-devel", "libx11"]),
    ("pc:xext", ["libxext-dev", "libXext-devel", "libXext-devel", "libxext"]),
    ("pc:xrandr", ["libxrandr-dev", "libXrandr-devel", "libXrandr-devel", "libxrandr"]),
    ("pc:xi", ["libxi-dev", "libXi-devel", "libXi-devel", "libxi"]),
    ("pc:xcursor", ["libxcursor-dev", "libXcursor-devel", "libXcursor-devel", "libxcursor"]),
    ("pc:xinerama", ["libxinerama-dev", "libXinerama-devel", "libXinerama-devel", "libxinerama"]),
    ("pc:xft", ["libxft-dev", "libXft-devel", "libXft-devel", "libxft"]),
    ("pc:xkbcommon", ["libxkbcommon-dev", "libxkbcommon-devel", "libxkbcommon-devel", "libxkbcommon"]),
    ("pc:wayland-client", ["libwayland-dev", "wayland-devel", "wayland-devel", "wayland"]),
    ("pc:wayland-server", ["libwayland-dev", "wayland-devel", "wayland-devel", "wayland"]),
    ("pc:wayland-protocols", ["wayland-protocols", "wayland-protocols-devel", "wayland-protocols-devel", "wayland-protocols"]),
    ("pc:gl", ["libgl-dev", "mesa-libGL-devel", "Mesa-libGL-devel", "libglvnd"]),
    ("pc:egl", ["libegl-dev", "mesa-libEGL-devel", "Mesa-libEGL-devel", "libglvnd"]),
    ("pc:epoxy", ["libepoxy-dev", "libepoxy-devel", "libepoxy-devel", "libepoxy"]),
    ("pc:glew", ["libglew-dev", "glew-devel", "glew-devel", "glew"]),
    ("pc:glfw3", ["libglfw3-dev", "glfw-devel", "libglfw-devel", "glfw"]),
    ("pc:vulkan", ["libvulkan-dev", "vulkan-loader-devel", "vulkan-devel", "vulkan-icd-loader"]),
    ("pc:sdl2", ["libsdl2-dev", "SDL2-devel", "SDL2-devel", "sdl2"]),
    ("pc:sdl2_image", ["libsdl2-image-dev", "SDL2_image-devel", "SDL2_image-devel", "sdl2_image"]),
    ("pc:sdl2_mixer", ["libsdl2-mixer-dev", "SDL2_mixer-devel", "SDL2_mixer-devel", "sdl2_mixer"]),
    ("pc:sdl2_ttf", ["libsdl2-ttf-dev", "SDL2_ttf-devel", "SDL2_ttf-devel", "sdl2_ttf"]),
    // --- Sistema, rete, compressione, crittografia
    ("pc:libcurl", ["libcurl4-openssl-dev", "libcurl-devel", "libcurl-devel", "curl"]),
    ("pc:openssl", ["libssl-dev", "openssl-devel", "libopenssl-devel", "openssl"]),
    ("pc:libssl", ["libssl-dev", "openssl-devel", "libopenssl-devel", "openssl"]),
    ("pc:libcrypto", ["libssl-dev", "openssl-devel", "libopenssl-devel", "openssl"]),
    ("pc:gnutls", ["libgnutls28-dev", "gnutls-devel", "libgnutls-devel", "gnutls"]),
    ("pc:libgcrypt", ["libgcrypt20-dev", "libgcrypt-devel", "libgcrypt-devel", "libgcrypt"]),
    ("pc:libsodium", ["libsodium-dev", "libsodium-devel", "libsodium-devel", "libsodium"]),
    ("pc:zlib", ["zlib1g-dev", "zlib-devel", "zlib-devel", "zlib"]),
    ("pc:liblzma", ["liblzma-dev", "xz-devel", "xz-devel", "xz"]),
    ("pc:bzip2", ["libbz2-dev", "bzip2-devel", "libbz2-devel", "bzip2"]),
    ("pc:libzstd", ["libzstd-dev", "libzstd-devel", "libzstd-devel", "zstd"]),
    ("pc:libarchive", ["libarchive-dev", "libarchive-devel", "libarchive-devel", "libarchive"]),
    ("pc:expat", ["libexpat1-dev", "expat-devel", "libexpat-devel", "expat"]),
    ("pc:libffi", ["libffi-dev", "libffi-devel", "libffi-devel", "libffi"]),
    ("pc:uuid", ["uuid-dev", "libuuid-devel", "libuuid-devel", "util-linux-libs"]),
    ("pc:blkid", ["libblkid-dev", "libblkid-devel", "libblkid-devel", "util-linux-libs"]),
    ("pc:mount", ["libmount-dev", "libmount-devel", "libmount-devel", "util-linux-libs"]),
    ("pc:libpcre2-8", ["libpcre2-dev", "pcre2-devel", "pcre2-devel", "pcre2"]),
    ("pc:sqlite3", ["libsqlite3-dev", "sqlite-devel", "sqlite3-devel", "sqlite"]),
    ("pc:libpq", ["libpq-dev", "libpq-devel", "postgresql-devel", "postgresql-libs"]),
    ("pc:libsystemd", ["libsystemd-dev", "systemd-devel", "systemd-devel", "systemd-libs"]),
    ("pc:libudev", ["libudev-dev", "systemd-devel", "libudev-devel", "systemd-libs"]),
    ("pc:libinput", ["libinput-dev", "libinput-devel", "libinput-devel", "libinput"]),
    ("pc:libcap", ["libcap-dev", "libcap-devel", "libcap-devel", "libcap"]),
    ("pc:libseccomp", ["libseccomp-dev", "libseccomp-devel", "libseccomp-devel", "libseccomp"]),
    ("pc:libnl-3.0", ["libnl-3-dev", "libnl3-devel", "libnl3-devel", "libnl"]),
    ("pc:hwloc", ["libhwloc-dev", "hwloc-devel", "hwloc-devel", "hwloc"]),
    ("pc:gpgme", ["libgpgme-dev", "gpgme-devel", "libgpgme-devel", "gpgme"]),
    ("pc:ncurses", ["libncurses-dev", "ncurses-devel", "ncurses-devel", "ncurses"]),
    ("pc:ncursesw", ["libncurses-dev", "ncurses-devel", "ncurses-devel", "ncurses"]),
    ("pc:readline", ["libreadline-dev", "readline-devel", "readline-devel", "readline"]),
    ("pc:lua", ["liblua5.4-dev", "lua-devel", "lua54-devel", "lua"]),
    ("pc:lua5.4", ["liblua5.4-dev", "lua-devel", "lua54-devel", "lua"]),
    ("pc:lua-5.4", ["liblua5.4-dev", "lua-devel", "lua54-devel", "lua"]),
    ("pc:luajit", ["libluajit-5.1-dev", "luajit-devel", "luajit-devel", "luajit"]),
    ("pc:python3", ["python3-dev", "python3-devel", "python3-devel", "python"]),
    ("pc:qt5core", ["qtbase5-dev", "qt5-qtbase-devel", "libqt5-qtbase-devel", "qt5-base"]),
    ("pc:qt6core", ["qt6-base-dev", "qt6-qtbase-devel", "qt6-base-devel", "qt6-base"]),
    // --- Moduli e pacchetti CMake (find_package / Could NOT find)
    ("cmake:haru", ["libhpdf-dev", "libharu-devel", "libharu-devel", "libharu"]),
    ("cmake:lua", ["liblua5.4-dev", "lua-devel", "lua54-devel", "lua"]),
    ("cmake:zlib", ["zlib1g-dev", "zlib-devel", "zlib-devel", "zlib"]),
    ("cmake:png", ["libpng-dev", "libpng-devel", "libpng16-devel", "libpng"]),
    ("cmake:jpeg", ["libjpeg-dev", "libjpeg-turbo-devel", "libjpeg8-devel", "libjpeg-turbo"]),
    ("cmake:tiff", ["libtiff-dev", "libtiff-devel", "libtiff-devel", "libtiff"]),
    ("cmake:gif", ["libgif-dev", "giflib-devel", "giflib-devel", "giflib"]),
    ("cmake:openssl", ["libssl-dev", "openssl-devel", "libopenssl-devel", "openssl"]),
    ("cmake:curl", ["libcurl4-openssl-dev", "libcurl-devel", "libcurl-devel", "curl"]),
    ("cmake:boost", ["libboost-all-dev", "boost-devel", "boost-devel", "boost"]),
    ("cmake:sdl2", ["libsdl2-dev", "SDL2-devel", "SDL2-devel", "sdl2"]),
    ("cmake:freetype", ["libfreetype-dev", "freetype-devel", "freetype2-devel", "freetype2"]),
    ("cmake:fontconfig", ["libfontconfig-dev", "fontconfig-devel", "fontconfig-devel", "fontconfig"]),
    ("cmake:libxml2", ["libxml2-dev", "libxml2-devel", "libxml2-devel", "libxml2"]),
    ("cmake:bzip2", ["libbz2-dev", "bzip2-devel", "libbz2-devel", "bzip2"]),
    ("cmake:liblzma", ["liblzma-dev", "xz-devel", "xz-devel", "xz"]),
    ("cmake:expat", ["libexpat1-dev", "expat-devel", "libexpat-devel", "expat"]),
    ("cmake:sqlite3", ["libsqlite3-dev", "sqlite-devel", "sqlite3-devel", "sqlite"]),
    ("cmake:gettext", ["gettext", "gettext-devel", "gettext-tools", "gettext"]),
    ("cmake:intl", ["libc6-dev", "glibc-devel", "glibc-devel", "glibc"]),
    ("cmake:x11", ["libx11-dev", "libX11-devel", "libX11-devel", "libx11"]),
    ("cmake:opengl", ["libgl-dev", "mesa-libGL-devel", "Mesa-libGL-devel", "libglvnd"]),
    ("cmake:glew", ["libglew-dev", "glew-devel", "glew-devel", "glew"]),
    ("cmake:glfw3", ["libglfw3-dev", "glfw-devel", "libglfw-devel", "glfw"]),
    ("cmake:qt5", ["qtbase5-dev", "qt5-qtbase-devel", "libqt5-qtbase-devel", "qt5-base"]),
    ("cmake:qt6", ["qt6-base-dev", "qt6-qtbase-devel", "qt6-base-devel", "qt6-base"]),
    ("cmake:gtest", ["libgtest-dev", "gtest-devel", "gtest", "gtest"]),
    ("cmake:doxygen", ["doxygen", "doxygen", "doxygen", "doxygen"]),
    ("cmake:pythonlibs", ["python3-dev", "python3-devel", "python3-devel", "python"]),
    ("cmake:pythoninterp", ["python3", "python3", "python3", "python"]),
    ("cmake:python", ["python3-dev", "python3-devel", "python3-devel", "python"]),
    ("cmake:perllibs", ["libperl-dev", "perl-devel", "perl", "perl"]),
    ("cmake:bison", ["bison", "bison", "bison", "bison"]),
    ("cmake:flex", ["flex", "flex", "flex", "flex"]),
    ("cmake:swig", ["swig", "swig", "swig", "swig"]),
    ("cmake:perl", ["perl", "perl", "perl", "perl"]),
    ("cmake:git", ["git", "git-core", "git", "git"]),
    ("cmake:subversion", ["subversion", "subversion", "subversion", "subversion"]),
    ("cmake:ruby", ["ruby-dev", "ruby-devel", "ruby-devel", "ruby"]),
    ("cmake:java", ["default-jdk-headless", "java-devel", "java-devel", "jdk-openjdk"]),
    ("cmake:jni", ["default-jdk-headless", "java-devel", "java-devel", "jdk-openjdk"]),
    ("cmake:latex", ["texlive-latex-base", "texlive-latex", "texlive-latex", "texlive-latex"]),
    ("cmake:postgresql", ["libpq-dev", "libpq-devel", "postgresql-devel", "postgresql-libs"]),
    ("cmake:cups", ["libcups2-dev", "cups-devel", "cups-devel", "libcups"]),
    ("cmake:gnutls", ["libgnutls28-dev", "gnutls-devel", "libgnutls-devel", "gnutls"]),
    ("cmake:libxslt", ["libxslt1-dev", "libxslt-devel", "libxslt-devel", "libxslt"]),
    ("cmake:libinput", ["libinput-dev", "libinput-devel", "libinput-devel", "libinput"]),
    ("cmake:sdl", ["libsdl1.2-dev", "SDL-devel", "libSDL-devel", "sdl"]),
    ("cmake:sdl_image", ["libsdl-image1.2-dev", "SDL_image-devel", "libSDL_image-devel", "sdl_image"]),
    ("cmake:sdl_mixer", ["libsdl-mixer1.2-dev", "SDL_mixer-devel", "libSDL_mixer-devel", "sdl_mixer"]),
    ("cmake:sdl_ttf", ["libsdl-ttf2.0-dev", "SDL_ttf-devel", "libSDL_ttf-devel", "sdl_ttf"]),
    ("cmake:sdl_net", ["libsdl-net1.2-dev", "SDL_net-devel", "libSDL_net-devel", "sdl_net"]),
    ("cmake:sdl_gfx", ["libsdl-gfx1.2-dev", "SDL_gfx-devel", "libSDL_gfx-devel", "sdl_gfx"]),
    ("cmake:gtk2", ["libgtk2.0-dev", "gtk2-devel", "gtk2-devel", "gtk2"]),
    ("cmake:glut", ["freeglut3-dev", "freeglut-devel", "freeglut-devel", "freeglut"]),
    ("cmake:glu", ["libglu1-mesa-dev", "mesa-libGLU-devel", "glu-devel", "glu"]),
    ("cmake:openal", ["libopenal-dev", "openal-soft-devel", "openal-soft-devel", "openal"]),
    ("cmake:vulkan", ["libvulkan-dev", "vulkan-loader-devel", "vulkan-devel", "vulkan-headers"]),
    ("cmake:opencl", ["ocl-icd-opencl-dev", "ocl-icd-devel", "ocl-icd-devel", "opencl-icd-loader"]),
    ("cmake:wxwidgets", ["libwxgtk3.2-dev", "wxGTK-devel", "wxGTK3-3_2-devel", "wxwidgets-gtk3"]),
    ("cmake:tcl", ["tcl-dev", "tcl-devel", "tcl-devel", "tcl"]),
    ("cmake:tclsh", ["tcl", "tcl", "tcl", "tcl"]),
    ("cmake:hdf5", ["libhdf5-dev", "hdf5-devel", "hdf5-devel", "hdf5"]),
    ("cmake:mpi", ["libopenmpi-dev", "openmpi-devel", "openmpi-devel", "openmpi"]),
    ("cmake:lapack", ["liblapack-dev", "lapack-devel", "lapack-devel", "lapack"]),
    ("cmake:blas", ["libblas-dev", "blas-devel", "blas-devel", "blas"]),
    ("cmake:openmp", ["libomp-dev", "libomp-devel", "libomp-devel", "openmp"]),
    ("cmake:physfs", ["libphysfs-dev", "physfs-devel", "physfs-devel", "physfs"]),
    ("cmake:xercesc", ["libxerces-c-dev", "xerces-c-devel", "libxerces-c-devel", "xerces-c"]),
    ("cmake:icu", ["libicu-dev", "libicu-devel", "libicu-devel", "icu"]),
    ("cmake:gnuplot", ["gnuplot", "gnuplot", "gnuplot", "gnuplot"]),
    ("cmake:imagemagick", ["libmagick++-dev", "ImageMagick-c++-devel", "ImageMagick-devel", "imagemagick"]),
    ("cmake:jasper", ["libjasper-dev", "jasper-devel", "libjasper-devel", "jasper"]),
    ("cmake:lua51", ["liblua5.1-0-dev", "compat-lua-devel", "lua51-devel", "lua51"]),
    ("cmake:fltk", ["libfltk1.3-dev", "fltk-devel", "fltk-devel", "fltk"]),
    ("cmake:odbc", ["unixodbc-dev", "unixODBC-devel", "unixODBC-devel", "unixodbc"]),
    ("cmake:gdal", ["libgdal-dev", "gdal-devel", "gdal-devel", "gdal"]),
    ("cmake:devil", ["libdevil-dev", "DevIL-devel", "DevIL-devel", "devil"]),
    ("cmake:openscenegraph", ["libopenscenegraph-dev", "OpenSceneGraph-devel", "OpenSceneGraph-devel", "openscenegraph"]),
    ("cmake:cxxtest", ["cxxtest", "cxxtest", "cxxtest", "cxxtest"]),
    ("cmake:wget", ["wget", "wget", "wget", "wget"]),
    ("cmake:patch", ["patch", "patch", "patch", "patch"]),
    ("cmake:threads", ["libc6-dev", "glibc-devel", "glibc-devel", "glibc"]),
    ("cmake:gsl", ["libgsl-dev", "gsl-devel", "gsl-devel", "gsl"]),
    ("cmake:python3", ["python3-dev", "python3-devel", "python3-devel", "python"]),
    ("cmake:alsa", ["libasound2-dev", "alsa-lib-devel", "alsa-devel", "alsa-lib"]),
    ("cmake:readline", ["libreadline-dev", "readline-devel", "readline-devel", "readline"]),
    ("cmake:curses", ["libncurses-dev", "ncurses-devel", "ncurses-devel", "ncurses"]),
    ("cmake:libarchive", ["libarchive-dev", "libarchive-devel", "libarchive-devel", "libarchive"]),
    ("cmake:protobuf", ["libprotobuf-dev", "protobuf-devel", "protobuf-devel", "protobuf"]),
    ("cmake:pkgconfig", ["pkg-config", "pkgconf-pkg-config", "pkg-config", "pkgconf"]),
    ("cmake:eigen3", ["libeigen3-dev", "eigen3-devel", "eigen3-devel", "eigen"]),
    ("cmake:fmt", ["libfmt-dev", "fmt-devel", "fmt-devel", "fmt"]),
    ("cmake:spdlog", ["libspdlog-dev", "spdlog-devel", "spdlog-devel", "spdlog"]),
    ("cmake:nlohmann_json", ["nlohmann-json3-dev", "json-devel", "nlohmann_json-devel", "nlohmann-json"]),
    ("cmake:yaml-cpp", ["libyaml-cpp-dev", "yaml-cpp-devel", "yaml-cpp-devel", "yaml-cpp"]),
    ("cmake:catch2", ["catch2", "catch2-devel", "Catch2-devel", "catch2"]),
    ("cmake:qpdf", ["libqpdf-dev", "qpdf-devel", "libqpdf-devel", "qpdf"]),
    // --- Librerie per il linker (-l)
    ("lib:z", ["zlib1g-dev", "zlib-devel", "zlib-devel", "zlib"]),
    // bindgen (crate Rust che generano i collegamenti alle librerie C) usa libclang.
    ("lib:clang", ["libclang-dev", "clang-devel", "clang-devel", "clang"]),
    ("lib:m", ["libc6-dev", "glibc-devel", "glibc-devel", "glibc"]),
    ("lib:dl", ["libc6-dev", "glibc-devel", "glibc-devel", "glibc"]),
    ("lib:pthread", ["libc6-dev", "glibc-devel", "glibc-devel", "glibc"]),
    ("lib:rt", ["libc6-dev", "glibc-devel", "glibc-devel", "glibc"]),
    ("lib:ncurses", ["libncurses-dev", "ncurses-devel", "ncurses-devel", "ncurses"]),
    ("lib:ssl", ["libssl-dev", "openssl-devel", "libopenssl-devel", "openssl"]),
    ("lib:crypto", ["libssl-dev", "openssl-devel", "libopenssl-devel", "openssl"]),
    ("lib:curl", ["libcurl4-openssl-dev", "libcurl-devel", "libcurl-devel", "curl"]),
    ("lib:readline", ["libreadline-dev", "readline-devel", "readline-devel", "readline"]),
    ("lib:sensors", ["libsensors-dev", "lm_sensors-devel", "libsensors4-devel", "lm_sensors"]),
    ("lib:cap", ["libcap-dev", "libcap-devel", "libcap-devel", "libcap"]),
    ("lib:bz2", ["libbz2-dev", "bzip2-devel", "libbz2-devel", "bzip2"]),
    ("lib:lzma", ["liblzma-dev", "xz-devel", "xz-devel", "xz"]),
    ("lib:uuid", ["uuid-dev", "libuuid-devel", "libuuid-devel", "util-linux-libs"]),
    ("lib:expat", ["libexpat1-dev", "expat-devel", "libexpat-devel", "expat"]),
    ("lib:xml2", ["libxml2-dev", "libxml2-devel", "libxml2-devel", "libxml2"]),
    ("lib:sqlite3", ["libsqlite3-dev", "sqlite-devel", "sqlite3-devel", "sqlite"]),
    ("lib:png", ["libpng-dev", "libpng-devel", "libpng16-devel", "libpng"]),
    ("lib:jpeg", ["libjpeg-dev", "libjpeg-turbo-devel", "libjpeg8-devel", "libjpeg-turbo"]),
    ("lib:gmp", ["libgmp-dev", "gmp-devel", "gmp-devel", "gmp"]),
    ("lib:ffi", ["libffi-dev", "libffi-devel", "libffi-devel", "libffi"]),
    ("lib:magic", ["libmagic-dev", "file-devel", "file-devel", "file"]),
    ("lib:x11", ["libx11-dev", "libX11-devel", "libX11-devel", "libx11"]),
    ("lib:gl", ["libgl-dev", "mesa-libGL-devel", "Mesa-libGL-devel", "libglvnd"]),
    // --- Intestazioni C/C++
    ("h:openssl/", ["libssl-dev", "openssl-devel", "libopenssl-devel", "openssl"]),
    ("h:mpi.h", ["libopenmpi-dev", "openmpi-devel", "openmpi5-devel", "openmpi"]),
    ("h:zlib.h", ["zlib1g-dev", "zlib-devel", "zlib-devel", "zlib"]),
    ("h:curl/", ["libcurl4-openssl-dev", "libcurl-devel", "libcurl-devel", "curl"]),
    ("h:png.h", ["libpng-dev", "libpng-devel", "libpng16-devel", "libpng"]),
    ("h:jpeglib.h", ["libjpeg-dev", "libjpeg-turbo-devel", "libjpeg8-devel", "libjpeg-turbo"]),
    ("h:tiffio.h", ["libtiff-dev", "libtiff-devel", "libtiff-devel", "libtiff"]),
    ("h:ncurses.h", ["libncurses-dev", "ncurses-devel", "ncurses-devel", "ncurses"]),
    ("h:curses.h", ["libncurses-dev", "ncurses-devel", "ncurses-devel", "ncurses"]),
    ("h:readline/", ["libreadline-dev", "readline-devel", "readline-devel", "readline"]),
    ("h:lua.h", ["liblua5.4-dev", "lua-devel", "lua54-devel", "lua"]),
    ("h:sqlite3.h", ["libsqlite3-dev", "sqlite-devel", "sqlite3-devel", "sqlite"]),
    ("h:expat.h", ["libexpat1-dev", "expat-devel", "libexpat-devel", "expat"]),
    ("h:ffi.h", ["libffi-dev", "libffi-devel", "libffi-devel", "libffi"]),
    ("h:bzlib.h", ["libbz2-dev", "bzip2-devel", "libbz2-devel", "bzip2"]),
    ("h:lzma.h", ["liblzma-dev", "xz-devel", "xz-devel", "xz"]),
    ("h:zstd.h", ["libzstd-dev", "libzstd-devel", "libzstd-devel", "zstd"]),
    ("h:uuid/", ["uuid-dev", "libuuid-devel", "libuuid-devel", "util-linux-libs"]),
    ("h:x11/", ["libx11-dev", "libX11-devel", "libX11-devel", "libx11"]),
    ("h:gl/", ["libgl-dev", "mesa-libGL-devel", "Mesa-libGL-devel", "libglvnd"]),
    ("h:alsa/", ["libasound2-dev", "alsa-lib-devel", "alsa-devel", "alsa-lib"]),
    ("h:pulse/", ["libpulse-dev", "pulseaudio-libs-devel", "libpulse-devel", "libpulse"]),
    ("h:sndfile.h", ["libsndfile1-dev", "libsndfile-devel", "libsndfile-devel", "libsndfile"]),
    ("h:portaudio.h", ["portaudio19-dev", "portaudio-devel", "portaudio-devel", "portaudio"]),
    ("h:fftw3.h", ["libfftw3-dev", "fftw-devel", "fftw3-devel", "fftw"]),
    ("h:libudev.h", ["libudev-dev", "systemd-devel", "libudev-devel", "systemd-libs"]),
    ("h:systemd/", ["libsystemd-dev", "systemd-devel", "systemd-devel", "systemd-libs"]),
    ("h:sys/capability.h", ["libcap-dev", "libcap-devel", "libcap-devel", "libcap"]),
    ("h:magic.h", ["libmagic-dev", "file-devel", "file-devel", "file"]),
    ("h:gmp.h", ["libgmp-dev", "gmp-devel", "gmp-devel", "gmp"]),
    ("h:mpfr.h", ["libmpfr-dev", "mpfr-devel", "mpfr-devel", "mpfr"]),
    ("h:boost/", ["libboost-dev", "boost-devel", "boost-devel", "boost"]),
    ("h:python.h", ["python3-dev", "python3-devel", "python3-devel", "python"]),
    ("h:yaml.h", ["libyaml-dev", "libyaml-devel", "libyaml-devel", "libyaml"]),
    ("h:json-c/", ["libjson-c-dev", "json-c-devel", "libjson-c-devel", "json-c"]),
    ("h:sensors/", ["libsensors-dev", "lm_sensors-devel", "libsensors4-devel", "lm_sensors"]),
    ("h:netlink/", ["libnl-3-dev", "libnl3-devel", "libnl3-devel", "libnl"]),
    ("h:pcre2.h", ["libpcre2-dev", "pcre2-devel", "pcre2-devel", "pcre2"]),
    ("h:libintl.h", ["libc6-dev", "glibc-devel", "glibc-devel", "glibc"]),
    // --- Programmi
    ("prog:pkg-config", ["pkg-config", "pkgconf-pkg-config", "pkg-config", "pkgconf"]),
    ("prog:gtkdocize", ["gtk-doc-tools", "gtk-doc", "gtk-doc", "gtk-doc"]),
    ("prog:msgfmt", ["gettext", "gettext", "gettext-tools", "gettext"]),
    ("prog:xgettext", ["gettext", "gettext", "gettext-tools", "gettext"]),
    ("prog:intltoolize", ["intltool", "intltool", "intltool", "intltool"]),
    ("prog:glib-compile-resources", ["libglib2.0-dev-bin", "glib2-devel", "glib2-devel", "glib2"]),
    ("prog:glib-compile-schemas", ["libglib2.0-bin", "glib2", "glib2-tools", "glib2"]),
    ("prog:glib-mkenums", ["libglib2.0-dev-bin", "glib2-devel", "glib2-devel", "glib2"]),
    ("prog:glib-genmarshal", ["libglib2.0-dev-bin", "glib2-devel", "glib2-devel", "glib2"]),
    ("prog:wayland-scanner", ["libwayland-bin", "wayland-devel", "wayland-devel", "wayland"]),
    ("prog:desktop-file-validate", ["desktop-file-utils", "desktop-file-utils", "desktop-file-utils", "desktop-file-utils"]),
    ("prog:appstreamcli", ["appstream", "appstream", "AppStream", "appstream"]),
    ("prog:appstream-util", ["appstream-util", "libappstream-glib", "appstream-glib", "appstream-glib"]),
    ("prog:itstool", ["itstool", "itstool", "itstool", "itstool"]),
    ("prog:xsltproc", ["xsltproc", "libxslt", "libxslt-tools", "libxslt"]),
    ("prog:bison", ["bison", "bison", "bison", "bison"]),
    ("prog:yacc", ["bison", "byacc", "bison", "bison"]),
    ("prog:flex", ["flex", "flex", "flex", "flex"]),
    ("prog:lex", ["flex", "flex", "flex", "flex"]),
    ("prog:gperf", ["gperf", "gperf", "gperf", "gperf"]),
    ("prog:nasm", ["nasm", "nasm", "nasm", "nasm"]),
    ("prog:yasm", ["yasm", "yasm", "yasm", "yasm"]),
    ("prog:help2man", ["help2man", "help2man", "help2man", "help2man"]),
    ("prog:newuidmap", ["uidmap", "shadow-utils", "shadow", "shadow"]),
    ("prog:newgidmap", ["uidmap", "shadow-utils", "shadow", "shadow"]),
    ("prog:catatonit", ["catatonit", "catatonit", "catatonit", "catatonit"]),
    ("prog:nft", ["nftables", "nftables", "nftables", "nftables"]),
    ("prog:iptables", ["iptables", "iptables", "iptables", "iptables"]),
    ("prog:fuse-overlayfs", ["fuse-overlayfs", "fuse-overlayfs", "fuse-overlayfs", "fuse-overlayfs"]),
    ("prog:pasta", ["passt", "passt", "passt", "passt"]),
    ("prog:slirp4netns", ["slirp4netns", "slirp4netns", "slirp4netns", "slirp4netns"]),
    ("prog:makeinfo", ["texinfo", "texinfo", "makeinfo", "texinfo"]),
    ("prog:ninja", ["ninja-build", "ninja-build", "ninja", "ninja"]),
    ("prog:meson", ["meson", "meson", "meson", "meson"]),
    ("prog:cmake", ["cmake", "cmake", "cmake", "cmake"]),
    ("prog:sassc", ["sassc", "sassc", "sassc", "sassc"]),
    ("prog:valac", ["valac", "vala", "vala", "vala"]),
    ("prog:doxygen", ["doxygen", "doxygen", "doxygen", "doxygen"]),
    ("prog:swig", ["swig", "swig", "swig", "swig"]),
    // Moduli di ricerca di Qt e KDE (FindXKB, FindWrapVulkanHeaders…), comuni a tutti i
    // progetti Qt/KDE.
    ("cmake:qt5coreprivate", ["qtbase5-private-dev", "qt5-qtbase-private-devel", "libqt5-qtbase-private-headers-devel", "qt5-base"]),
    ("cmake:qt5guiprivate", ["qtbase5-private-dev", "qt5-qtbase-private-devel", "libqt5-qtbase-private-headers-devel", "qt5-base"]),
    ("cmake:qt5widgetsprivate", ["qtbase5-private-dev", "qt5-qtbase-private-devel", "libqt5-qtbase-private-headers-devel", "qt5-base"]),
    ("cmake:qt6coreprivate", ["qt6-base-private-dev", "qt6-qtbase-private-devel", "qt6-base-private-devel", "qt6-base"]),
    ("cmake:qt6guiprivate", ["qt6-base-private-dev", "qt6-qtbase-private-devel", "qt6-base-private-devel", "qt6-base"]),
    ("cmake:xkb", ["libxkbcommon-dev", "libxkbcommon-devel", "libxkbcommon-devel", "libxkbcommon"]),
    ("cmake:wrapvulkanheaders", ["libvulkan-dev", "vulkan-headers", "vulkan-devel", "vulkan-headers"]),
    ("prog:qmake", ["qtbase5-dev", "qt5-qtbase-devel", "libqt5-qtbase-devel", "qt5-base"]),
    ("prog:qmake6", ["qt6-base-dev", "qt6-qtbase-devel", "qt6-base-devel", "qt6-base"]),
    ("h:qtcore/qtglobal", ["qtbase5-dev", "qt5-qtbase-devel", "libqt5-qtbase-devel", "qt5-base"]),
    // distutils non è più in Python 3.12: lo fornisce setuptools.
    ("py:distutils", ["python3-setuptools", "python3-setuptools", "python3-setuptools", "python-setuptools"]),
    ("py:pkg_resources", ["python3-pkg-resources", "python3-setuptools", "python3-setuptools", "python-setuptools"]),
    ("prog:perl", ["perl", "perl", "perl", "perl"]),
    ("prog:python", ["python-is-python3", "python-unversioned-command", "python3", "python"]),
    ("prog:python3", ["python3", "python3", "python3", "python"]),
    ("prog:git", ["git", "git", "git", "git"]),
    ("prog:autoreconf", ["autoconf", "autoconf", "autoconf", "autoconf"]),
    ("prog:libtoolize", ["libtool", "libtool", "libtool", "libtool"]),
    ("prog:autopoint", ["autopoint", "gettext-devel", "gettext-tools", "gettext"]),
];

fn key(m: &Missing) -> String {
    match m {
        Missing::PkgConfig(n) => format!("pc:{}", n.to_lowercase()),
        Missing::CMake(n) => format!("cmake:{}", n.to_lowercase()),
        Missing::Header(n) => format!("h:{}", n.to_lowercase()),
        Missing::Lib(n) => format!("lib:{}", n.to_lowercase()),
        Missing::Program(n) => format!("prog:{}", n.to_lowercase()),
        Missing::File(p) => format!("path:{}", p.trim_start_matches('/')),
        Missing::PyModule(n) => format!("py:{n}"),
        Missing::Gir(n) => format!("gir:{n}"),
    }
}

/// Pacchetto noto per questa dipendenza sulla distro indicata.
pub fn lookup(m: &Missing, pm: Pm) -> Option<&'static str> {
    let k = key(m);
    let col = pm.column();
    let pick = |row: &Row| Some(row.1[col]).filter(|p| !p.is_empty());
    if let Some(row) = TABLE.iter().find(|r| r.0 == k) {
        return pick(row);
    }
    // Header in una cartella (es. «openssl/ssl.h» → «h:openssl/»).
    if let Missing::Header(h) = m {
        let h = h.to_lowercase();
        return TABLE
            .iter()
            .filter(|r| r.0.ends_with('/'))
            .find(|r| h.starts_with(&r.0[2..]))
            .and_then(pick);
    }
    // Varianti di versione pkg-config: «lua5.3» → riga di «lua».
    if let Missing::PkgConfig(n) = m {
        let base = n
            .to_lowercase()
            .trim_end_matches(|c: char| c.is_ascii_digit() || c == '.' || c == '-')
            .to_string();
        if base != n.to_lowercase() {
            return lookup(&Missing::PkgConfig(base), pm);
        }
    }
    None
}

/// Traduce il nome di un pacchetto da una distro all'altra, se la tabella lo conosce.
pub fn translate(name: &str, from: Pm, to: Pm) -> Option<&'static str> {
    if from == to {
        return TABLE.iter().map(|r| r.1[to.column()]).find(|p| *p == name);
    }
    TABLE
        .iter()
        .find(|r| r.1[from.column()] == name)
        .map(|r| r.1[to.column()])
        .filter(|p| !p.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_unique_and_lowercase() {
        for (i, r) in TABLE.iter().enumerate() {
            assert_eq!(r.0, r.0.to_lowercase(), "{}", r.0);
            assert!(
                !TABLE[i + 1..].iter().any(|o| o.0 == r.0),
                "doppione: {}",
                r.0
            );
        }
    }

    #[test]
    fn xournalpp_cases() {
        let pc = |n: &str| Missing::PkgConfig(n.into());
        assert_eq!(
            lookup(&pc("poppler-glib"), Pm::Apt),
            Some("libpoppler-glib-dev")
        );
        assert_eq!(lookup(&pc("librsvg-2.0"), Pm::Apt), Some("librsvg2-dev"));
        assert_eq!(
            lookup(&pc("portaudiocpp"), Pm::Apt),
            Some("portaudio19-dev")
        );
        assert_eq!(lookup(&pc("sndfile"), Pm::Pacman), Some("libsndfile"));
        assert_eq!(lookup(&pc("libqpdf"), Pm::Apt), Some("libqpdf-dev"));
        assert_eq!(
            lookup(&Missing::CMake("Lua".into()), Pm::Zypper),
            Some("lua54-devel")
        );
        assert_eq!(
            lookup(&Missing::Header("openssl/ssl.h".into()), Pm::Dnf),
            Some("openssl-devel")
        );
        assert_eq!(lookup(&pc("lua5.3"), Pm::Pacman), Some("lua"));
    }
}
