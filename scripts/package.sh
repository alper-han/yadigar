#!/usr/bin/env bash
source scripts/common.sh
[[ $# == 2 && -n $2 ]] || fail 'usage: package.sh FORMAT OUTDIR'
format=$1
v=$(version)
[[ -n $v && ${VERSION:-$v} == "$v" ]]
if [[ -z ${SOURCE_DATE_EPOCH:-} ]]; then SOURCE_DATE_EPOCH=$(git show -s --format=%ct HEAD); fi
[[ $SOURCE_DATE_EPOCH =~ ^[0-9]+$ ]]
export SOURCE_DATE_EPOCH
mkdir -p "$2"
out=$(realpath "$2")
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
name=yadigar-$v
case $format in
  source) file=$name.tar.gz;;
  deb) file=yadigar_${v}-1_$debarch.deb;;
  rpm)
    case ${TARGET:-} in fedora44|fedora45) dist=fc${TARGET#fedora};; tumbleweed) dist=tw;; *) fail 'unknown RPM distribution';; esac
    file=$name-1.$dist.$arch.rpm;;
  arch) file=$name-1-$arch.pkg.tar.zst;;
  appimage) file=$name-$arch.AppImage;;
  *) fail 'unknown format';;
esac
[[ ! -e $out/$file && ! -L $out/$file ]] || fail "output exists: $file"
if [[ $format == source ]]; then
  mkdir "$tmp/$name"
  {
    printf '%s\0' Cargo.toml Cargo.lock build.rs LICENSE-MIT LICENSE-APACHE README.md docs/preview.gif yadigar.pub
    find src data scripts packaging tests -type f ! -path '*/.*' \( -name '*.rs' -o -name '*.sh' -o -name '*.py' -o -name '*.css' -o -name '*.xml' -o -name '*.svg' -o -name '*.desktop' -o -name '*.service' -o -name NOTICE -o -name '*.spec' -o -name '*.in' -o -name AppRun -o -name inputs.lock -o -name targets.json \) -print0
  } | xargs -0 cp --parents -t "$tmp/$name"
  tar -C "$tmp" --sort=name --owner=0 --group=0 --numeric-owner --mtime="@$SOURCE_DATE_EPOCH" --mode='u+rwX,go+rX,go-w' -cf - "$name" | gzip -n >"$out/$file"
  exit 0
fi
[[ $(rustc -vV | awk '/^host:/ {print $2}') == "$arch-unknown-linux-gnu" ]]
pkg-config --exists 'gtk4 >= 4.18' 'gio-2.0 >= 2.80' 'gtk4-layer-shell-0 >= 1'
command -v glib-compile-resources
cargo build --release --frozen
binary=$PWD/target/release/yadigar
check_elf "$binary"
case $format in
  deb)
    scripts/install.sh "$binary" "$tmp/root" /usr
    mkdir "$tmp/root/DEBIAN" "$tmp/debian"
    printf 'Source: yadigar\n\nPackage: yadigar\nArchitecture: any\n' >"$tmp/debian/control"
    deps=$(cd "$tmp" && dpkg-shlibdeps -O root/usr/libexec/yadigar/yadigar | sed -n 's/^shlibs:Depends=//p')
    [[ -n $deps ]]
    sed "s/@VERSION@/$v/;s/@ARCH@/$debarch/;s|@SHLIBS@|$deps|" packaging/debian/control.in >"$tmp/root/DEBIAN/control"
    dpkg-deb --root-owner-group --build "$tmp/root" "$out/$file";;
  rpm)
    rpmbuild -bb --define "_topdir $tmp" --define "yadigar_src $PWD" --define "yadigar_version $v" --define "yadigar_dist $dist" packaging/rpm/yadigar.spec
    mv "$tmp/RPMS/$arch/$file" "$out/";;
  arch)
    [[ ! -e $out/PKGBUILD && ! -L $out/PKGBUILD ]]
    cp "$SOURCE_ARCHIVE" "$tmp/$name.tar.gz"
    sum=$(sha256sum "$tmp/$name.tar.gz" | cut -d' ' -f1)
    sed "s/@VERSION@/$v/;s/@SHA256@/$sum/" packaging/arch/PKGBUILD.in >"$out/PKGBUILD"
    cp "$out/PKGBUILD" "$tmp/"
    (cd "$tmp" && YADIGAR_BUILT=$binary PKGEXT=.pkg.tar.zst makepkg --nodeps --clean)
    mv "$tmp/$file" "$out/";;
  appimage) packaging/appimage/build.sh bundle "$out/$file";;
esac
[[ -s $out/$file ]]
