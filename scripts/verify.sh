#!/usr/bin/env bash
source scripts/common.sh
[[ $# == 2 && -f $2 && ! -L $2 && -s $2 ]] || fail 'usage: verify.sh FORMAT ARTIFACT'
file=$(realpath "$2")
v=${VERSION:-$(version)}
[[ $v =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
case $1 in
  source)
    [[ ${file##*/} == "yadigar-$v.tar.gz" ]]
    tar -tzf "$file" | awk -v base="yadigar-$v/" 'index($0,base)!=1 || /\/(\.|target\/)/ {exit 1}'
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    tar -xzf "$file" -C "$tmp" --strip-components=1
    [[ $(cd "$tmp" && version) == "$v" ]]
    exit 0;;
  deb)
    [[ ${file##*/} == "yadigar_${v}-1_$debarch.deb" && $(dpkg-query -W -f='${Version}:${Architecture}' yadigar) == "$v-1:$debarch" ]]
    deps=$(dpkg-deb -f "$file" Depends)
    [[ $deps == *libgtk-4-1* && $deps == *libglib2.0-0t64* && $deps == *webp-pixbuf-loader* ]];;
  rpm)
    [[ $(rpm -qp --qf '%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}.rpm' "$file") == "${file##*/}" && $(rpm -q --qf '%{VERSION}:%{ARCH}' yadigar) == "$v:$arch" ]]
    deps=$(rpm -qR yadigar)
    [[ $deps == *libgtk-4.so* && $deps == *libglib-2.0.so* ]];;
  arch)
    [[ ${file##*/} == "yadigar-$v-1-$arch.pkg.tar.zst" && $(pacman -Q yadigar) == "yadigar $v-1" ]]
    deps=$(pacman -Qi yadigar)
    [[ $deps == *"$arch"* && $deps == *webp-pixbuf-loader* ]];;
  appimage)
    [[ ${file##*/} == "yadigar-$v-$arch.AppImage" ]]
    [[ $(timeout 30 "$file" --appimage-extract-and-run --version) == "yadigar $v" ]]
    cd "$HOME"
    "$file" --appimage-extract >/dev/null
    for location in squashfs-root 'moved image'; do
      if [[ $location != squashfs-root ]]; then mv squashfs-root "$location"; fi
      [[ $("$location/AppRun" --version) == "yadigar $v" ]]
      if [[ ${PHASE:-} == gui ]]; then
        /check/tests/package.sh "$location/AppRun"
        /check/tests/runtime.sh "$location/AppRun"
      fi
    done
    rm -rf 'moved image'
    exit 0;;
  *) fail 'unknown format';;
esac
[[ $deps == *bash* && $deps == *gtk4-layer-shell* ]]
id=io.github.alper_han.yadigar
elf=/usr/libexec/yadigar/yadigar
for path in /usr/bin/yadigar "$elf" /usr/share/applications/$id.desktop /usr/share/icons/hicolor/scalable/apps/$id.svg /usr/share/doc/yadigar/{LICENSE-MIT,LICENSE-APACHE,NOTICE} /usr/lib/systemd/user/yadigar.service; do
  mode=644
  if [[ $path == /usr/bin/yadigar || $path == "$elf" ]]; then mode=755; fi
  [[ -s $path && $(stat -c '%u:%g:%a' "$path") == "0:0:$mode" ]] || fail "$path missing or wrong mode"
done
grep -qx 'ExecStart=/usr/bin/yadigar daemon' /usr/lib/systemd/user/yadigar.service
if grep -E '@out@|/tmp/|/work/' /usr/bin/yadigar /usr/lib/systemd/user/yadigar.service; then exit 1; fi
check_libs "$elf"
[[ $(timeout 5 /usr/bin/yadigar --version) == "yadigar $v" ]]
if [[ ${PHASE:-} == gui ]]; then
  check_elf "$elf"
  desktop-file-validate /usr/share/applications/$id.desktop
  tests/package.sh /usr/bin/yadigar
  tests/runtime.sh /usr/bin/yadigar
  case ${SUITE:-} in
    desktop) tests/e2e.sh /usr/bin/yadigar; tests/x11.sh /usr/bin/yadigar; tests/backends.sh /usr/bin/yadigar;;
    performance) tests/soak.sh /usr/bin/yadigar "$BACKEND" 12; tests/performance.sh /usr/bin/yadigar "$BACKEND";;
  esac
fi
