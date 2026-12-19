#!/usr/bin/env bash
set -euo pipefail
if [[ $1 == deps ]]; then
  [[ ${YADIGAR_CONTAINER:-} == 1 && -f /etc/debian_version && ( -f /.dockerenv || -f /run/.containerenv ) ]]
  printf 'path-include=/usr/share/doc/*/copyright\n' >/etc/dpkg/dpkg.cfg.d/zz-licenses
  apt-get install -y --no-install-recommends ninja-build python3-setuptools python3-pyelftools python3-packaging python3-jinja2 \
    gettext bison flex libpcre2-dev libffi-dev libmount-dev libexpat1-dev libxml2-dev libfreetype-dev libfontconfig-dev \
    libpixman-1-dev libtiff-dev libjpeg-dev libx11-xcb-dev libxml2-utils gperf \
    libpng-dev libx11-dev libxi-dev libxrender-dev libxext-dev libxfixes-dev libxcursor-dev libxdamage-dev libxrandr-dev \
    libxinerama-dev libxkbcommon-dev libxkbcommon-x11-dev libxcb-render0-dev libxcb-shm0-dev libxcomposite-dev \
    libfribidi-dev libthai-dev libgraphene-1.0-dev libepoxy-dev libdrm-dev libegl1-mesa-dev libgles2-mesa-dev \
    libgdk-pixbuf-2.0-dev libgdk-pixbuf2.0-bin librsvg2-common webp-pixbuf-loader libavif-gdk-pixbuf gsettings-desktop-schemas \
    adwaita-icon-theme shared-mime-info sassc libcloudproviders-dev pax-utils patchelf squashfs-tools zstd
  exit 0
fi
source scripts/common.sh
source packaging/appimage/env.sh
build() {
  local pkg=$1 dir=$HOME/sources/$1
  shift
  mkdir -p "$dir" "$prefix/licenses/$pkg"
  fetch ".sources[\"$pkg\"]" "$dir.tar"
  tar xf "$dir.tar" -C "$dir" --strip-components=1
  if [[ $pkg == meson ]]; then return; fi
  if [[ -f $dir/LICENSE ]]; then cp "$dir/LICENSE" "$prefix/licenses/$pkg/"; else cp "$dir"/COPYING* "$prefix/licenses/$pkg/"; fi
  python3 "$HOME/sources/meson/meson.py" setup "$dir/out" "$dir" --wrap-mode=nodownload --prefix="$prefix" --libdir=lib --buildtype=release "$@"
  if [[ $pkg == fontconfig ]]; then
    DESTDIR="$dir/stage" ninja -C "$dir/out" -j2 install
    cp -a "$dir/stage$prefix/." "$prefix/"
  else
    ninja -C "$dir/out" -j2 install
  fi
  jq -r 'to_entries[].value | select(type=="string")' "$dir/out/meson-info/intro-installed.json" | while read -r f; do
    if [[ $f == *.so* || $f == */gio-launch-desktop ]]; then printf '%s\t%s\n' "${f##*/}" "$pkg"; fi
  done >>"$prefix/origins"
  rm -rf "$dir" "$dir.tar"
}
if [[ $1 == prefix ]]; then
  scripts/tool.sh appimagetool "$prefix/bin"
  scripts/tool.sh type2-runtime "$prefix/bin"
  build meson
  build glib2.0 -Dtests=false -Dintrospection=disabled -Dsysprof=disabled -Dnls=disabled -Dman-pages=disabled
  build fontconfig --sysconfdir=/etc -Dtests=disabled -Dtools=disabled -Ddoc=disabled -Dcache-build=disabled
  build cairo -Dtests=disabled -Dglib=enabled -Dgtk2-utils=disabled
  build harfbuzz -Dtests=disabled -Dintrospection=disabled -Ddocs=disabled -Dutilities=disabled -Dfreetype=enabled -Dgobject=enabled
  build pango1.0 -Dbuild-testsuite=false -Dbuild-examples=false -Dintrospection=disabled
  build wayland -Dtests=false -Ddocumentation=false
  build wayland-protocols -Dtests=false
  build gtk4 -Dx11-backend=true -Dwayland-backend=true -Dmedia-gstreamer=disabled -Dprint-cups=disabled -Dprint-cpdb=disabled \
    -Dvulkan=disabled -Dintrospection=disabled -Dbuild-demos=false -Dbuild-testsuite=false -Dbuild-tests=false -Dbuild-examples=false \
    -Df16c=disabled -Daccesskit=disabled -Dcloudproviders=disabled
  build gtk4-layer-shell -Dexamples=false -Ddocs=false -Dtests=false -Dsmoke-tests=false -Dintrospection=false -Dvapi=false
  rm -rf "$HOME/sources"
  exit 0
fi
[[ $1 == bundle && -n $2 ]]
app=$HOME/AppDir
usr=$app/usr
id=io.github.alper_han.yadigar
doc=$usr/share/doc/yadigar
scripts/install.sh target/release/yadigar "$app" /usr
rm "$usr/lib/systemd/user/yadigar.service"
cp packaging/appimage/AppRun "data/$id.desktop" "data/$id.svg" "$app/"
ln -s "$id.svg" "$app/.DirIcon"
cp -r "$prefix/licenses" "$doc/"
mkdir -p "$usr/lib/pixbuf" "$usr/share/glib-2.0/schemas"
cp /usr/share/glib-2.0/schemas/*.xml "$usr/share/glib-2.0/schemas/"
glib-compile-schemas "$usr/share/glib-2.0/schemas"
cp -r /usr/share/icons/Adwaita "$usr/share/icons/"
# Bookworm builds PNG and JPEG into GdkPixbuf. Keep the other formats
# accepted by raster_loader available when AppRun replaces the module list.
loaders=(/usr/lib/*/gdk-pixbuf-2.0/2.10.0/loaders/libpixbufloader-{avif,bmp,gif,ico,pnm,svg,tiff,webp}.so)
cp "${loaders[@]}" "$usr/lib/pixbuf/"
cp /usr/lib/*/gdk-pixbuf-2.0/gdk-pixbuf-query-loaders "$usr/bin/"
launcher=$(find "$prefix" -type f -name gio-launch-desktop)
install -m755 "$launcher" "$usr/bin/"
record() {
  local path=$1 real pkg ver license
  real=$(realpath "$path")
  if [[ $real == "$prefix/"* ]]; then
    pkg=$(awk -v n="${real##*/}" '$1==n {print $2;exit}' "$prefix/origins")
    ver=$(jq -er --arg p "$pkg" '.sources[$p].version' packaging/inputs.lock)
  else
    # lddtree can report either side of Bookworm's merged /usr symlinks.
    pkg=$(dpkg-query -S "$real" 2>/dev/null || dpkg-query -S "${real#/usr}")
    pkg=${pkg%%:*}
    ver=$(dpkg-query -W -f='${source:Version}' "$pkg")
    mkdir -p "$doc/licenses/$pkg"
    cp -L "/usr/share/doc/$pkg/copyright" "$doc/licenses/$pkg/"
  fi
  license=$(find "$doc/licenses/$pkg" -type f -printf '%f\n' | sort | sed -n '1p')
  [[ -n $pkg && -n $ver && -s $doc/licenses/$pkg/$license ]]
  printf '%s\t%s\t%s\t%s\n' "${path##*/}" "$pkg" "$ver" "licenses/$pkg/$license" >>"$doc/inventory.tsv"
}
for path in "$launcher" "${loaders[@]}" /usr/lib/*/gdk-pixbuf-2.0/gdk-pixbuf-query-loaders; do record "$path"; done
programs=("$usr/libexec/yadigar/yadigar" "$usr/bin/gdk-pixbuf-query-loaders" "$usr/bin/gio-launch-desktop" "$usr"/lib/pixbuf/*.so)
lddtree -l "${programs[@]}" | sort -u >"$HOME/closure"
while read -r path; do
  lib=${path##*/}
  case $lib in ld-linux*|libc.so.*|libm.so.*|libdl.so.*|libpthread.so.*|libresolv.so.*|libnss_*|librt.so.*|libutil.so.*|libGL*|libEGL*|libvulkan*|libdrm*|libgbm*|libcuda*|*.dri.so|yadigar|gdk-pixbuf-query-loaders|libpixbufloader-*) continue;; esac
  [[ $path != "$usr/"* ]] || continue
  [[ -f $path ]] || fail "unresolved: $lib"
  cp -L "$path" "$usr/lib/$lib"
  record "$path"
done <"$HOME/closure"
unset LD_LIBRARY_PATH
for elf in "${programs[@]}" "$usr"/lib/*.so*; do
  rel=$(realpath --relative-to="$(dirname "$elf")" "$usr/lib")
  patchelf --set-rpath "\$ORIGIN/$rel" "$elf"
  check_elf "$elf"
done
for elf in "${programs[@]}" "$usr"/lib/*.so*; do
  check_libs "$elf"
  newest=$(readelf --version-info "$elf" | sed -nE 's/.*Name: GLIBC_([0-9.]+) .*/\1/p' | sort -V | tail -1)
  if [[ -z $newest ]]; then continue; fi
  dpkg --compare-versions "$newest" le 2.36 || fail "$elf requires GLIBC_$newest"
done
ARCH=$arch appimagetool --appimage-extract-and-run --runtime-file "$prefix/bin/type2-runtime" "$app" "$2"
