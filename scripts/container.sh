#!/usr/bin/env bash
# Passed on stdin to disposable containers, never run package managers on the host.
set -euo pipefail
[[ ${YADIGAR_CONTAINER:-} == 1 && $EUID == 0 && -f /run/.containerenv || ${YADIGAR_CONTAINER:-} == 1 && $EUID == 0 && -f /.dockerenv ]] || exit 2
export DEBIAN_FRONTEND=noninteractive LC_ALL=C.UTF-8
os=$1
op=$2
apt_add() { apt-get install -y --no-install-recommends "$@"; }
install_tools() {
  case $os in
    debian*|ubuntu*) apt_add "$@";;
    fedora*) dnf -y --setopt=install_weak_deps=False install "$@";;
    tumbleweed) zypper -n install --no-recommends "$@";;
    arch) pacman --noconfirm -S --needed "$@";;
  esac
}
if [[ $op == remove ]]; then
  case $os in
    debian*|ubuntu*) apt-get -y purge yadigar;;
    fedora*) dnf -y --cacheonly remove yadigar;;
    tumbleweed) zypper -n --no-refresh remove yadigar;;
    arch) pacman --noconfirm -R yadigar;;
  esac
  for p in /usr/bin/yadigar /usr/libexec/yadigar/yadigar /usr/lib/systemd/user/yadigar.service /usr/share/doc/yadigar/* /usr/share/applications/io.github.alper_han.yadigar.desktop /usr/share/icons/hicolor/scalable/apps/io.github.alper_han.yadigar.svg; do [[ ! -e $p ]]; done
  [[ -f /home/tester/sentinel ]]
  exit 0
fi
if [[ $op != gui ]]; then
  case $os in
    debian*|ubuntu*) apt-get update; install_tools passwd util-linux;;
    fedora*) install_tools shadow-utils util-linux;;
    tumbleweed) zypper -n refresh; install_tools shadow util-linux;;
    arch)
      if [[ $(uname -m) == aarch64 ]]; then
        pacman-key --init
        pacman-key --populate archlinuxarm
        # Use the signed rootfs mirror over HTTPS, not the default HTTP redirect.
        echo "Server = https://de3.mirror.archlinuxarm.org/\$arch/\$repo" >/etc/pacman.d/mirrorlist
        # Containers share the runner's kernel and never boot the board image.
        pacman -Rns --noconfirm linux-aarch64 linux-firmware
      fi
      pacman -Syu --noconfirm;;
  esac
  useradd -m -s /bin/bash tester
  runuser -u tester -- touch /home/tester/sentinel
fi
case $op in
  build)
    case $os in
      debian12) install_tools build-essential pkg-config; bash /recipe/build.sh deps;;
      debian*|ubuntu*) install_tools build-essential pkg-config libgtk-4-dev libgtk4-layer-shell-dev libglib2.0-dev-bin dpkg-dev;;
      fedora*) install_tools gcc pkgconf-pkg-config gtk4-devel gtk4-layer-shell-devel glib2-devel rpm-build;;
      tumbleweed) install_tools gcc pkgconf gtk4-devel gtk4-layer-shell-devel glib2-devel glib2-tools rpm-build;;
      arch) install_tools base-devel gtk4 gtk4-layer-shell glib2-devel webp-pixbuf-loader;;
    esac
    case $os in debian*|ubuntu*) xz='xz-utils';; *) xz=xz;; esac
    install_tools ca-certificates jq tar gzip "$xz" binutils file findutils
    command -v curl || install_tools curl
    cd /home/tester
    runuser -u tester -- bash -es <<'BUILD'
      mkdir work out
      tar -xzf "$SOURCE_ARCHIVE" -C work --strip-components=1
      cd work
      scripts/tool.sh rustup "$HOME"
      "$HOME/rustup-init" -y --no-modify-path --profile minimal --default-toolchain "$STABLE"
      export PATH="$HOME/.cargo/bin:$PATH"
      rustc -vV
      cargo fetch --locked
      if [[ -f /input/gtk.tar ]]; then
        tar -xf /input/gtk.tar -C "$HOME"
      elif [[ -f /recipe/build.sh ]]; then
        /recipe/build.sh prefix
        tar -C "$HOME" -cf "$HOME/gtk.tar" gtk
      fi
BUILD
    ;;
  install)
    case $os in
      debian*|ubuntu*)
        # Slim images normally discard /usr/share/doc/* at unpack time.
        if [[ $3 == deb ]]; then
          apt_add -o 'Dpkg::Options::=--path-include=/usr/share/doc/yadigar*' "$4"
        else
          install_tools libgl1 libegl1 fonts-dejavu-core
        fi;;
      fedora*) dnf -y --setopt=tsflags= --setopt=install_weak_deps=False install "$4";;
      # Only the locally built file has no RPM signature. Repositories stay checked.
      tumbleweed)
        printf '[main]\nrpm.install.excludedocs = no\n' >/etc/zypp/zypp.conf.d/50-excludedocs.conf
        zypper -n install --no-recommends --allow-unsigned-rpm "$4";;
      arch)
        sed -i '/^NoExtract[[:space:]]*=/s|$| !usr/share/doc/yadigar !usr/share/doc/yadigar/*|' /etc/pacman.conf
        pacman -U --noconfirm "$4";;
    esac
    if command -v rustc || command -v ffmpeg; then exit 1; fi;;
  gui)
    case $os in
      debian*|ubuntu*)
        install_tools sway swaybg grim wayland-utils wl-clipboard xauth xvfb xclip libxtst6 python3-xlib icu-devtools x11-xkb-utils x11-apps dbus-daemon fonts-dejavu-core procps
        if [[ $SUITE == desktop || $SUITE == performance ]]; then install_tools ffmpeg weston xwayland; fi;;
      fedora*) install_tools sway swaybg grim wayland-utils wl-clipboard xorg-x11-xauth xorg-x11-server-Xvfb xclip libXtst python3-xlib libicu setxkbmap xwd dbus-daemon dejavu-sans-fonts procps-ng;;
      tumbleweed) install_tools sway swaybg grim wayland-utils wl-clipboard xauth xorg-x11-server-Xvfb xclip libXtst6 python3-python-xlib icu setxkbmap xwd dbus-1-daemon dejavu-fonts procps;;
      arch) install_tools sway swaybg grim wayland-utils wl-clipboard xorg-xauth xorg-server-xvfb xclip libxtst python-xlib icu xorg-setxkbmap xorg-xwd dbus ttf-dejavu procps-ng;;
    esac
    install_tools binutils desktop-file-utils
    if ! command -v diff || ! command -v cmp; then install_tools diffutils; fi
    if [[ $3 == appimage && ( $os == debian12 || $os == ubuntu2404 ) ]]; then
      if dpkg-query -W 'libgtk-4-1' 2>/dev/null || dpkg-query -W libgtk4-layer-shell0 2>/dev/null; then exit 1; fi
    fi;;
  *) exit 2;;
esac
