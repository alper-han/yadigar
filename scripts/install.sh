#!/usr/bin/env bash
set -euo pipefail
[[ $# == 3 && -f $1 && -x $1 && $2 == /* && $3 == /* && $3 != */ ]] || exit 2
stage=$(realpath -m "$2")
[[ $stage != / && $3 =~ ^(/[a-zA-Z0-9_+.-]+)+$ && $(realpath -ms "$3") == "$3" ]] || exit 2
root=$stage$3
[[ $(realpath -m "$root") == "$root" ]] || exit 2
for dir in bin libexec/yadigar share/applications share/icons/hicolor/scalable/apps share/doc/yadigar lib/systemd/user; do
  [[ $(realpath -m "$root/$dir") == "$root/$dir" ]] || exit 2
done
headers=$(LC_ALL=C readelf -lW "$1")
[[ $headers == *'Requesting program interpreter:'* ]] || exit 2
libc=other
if [[ $headers == *'/ld-linux'* ]]; then libc=glibc; fi
pkg-config --exists 'gtk4 >= 4.16' 'gio-2.0 >= 2.80' 'gtk4-layer-shell-0 >= 1'
flags=gl,vulkan
if pkg-config --atleast-version=4.18 gtk4; then flags+=,threads; fi
binary=$(realpath "$1")
cd "$(dirname "$0")/.."
id=io.github.alper_han.yadigar
install -Dm755 "$binary" "$root/libexec/yadigar/yadigar"
{
  echo '#!/bin/bash'
  cat data/runtime.sh
  printf 'yadigar_runtime %s %s\n' "$libc" "$flags"
  cat <<'EOF'
exec "${BASH_SOURCE[0]%/*}/../libexec/yadigar/yadigar" "$@"
EOF
} | install -Dm755 /dev/stdin "$root/bin/yadigar"
install -Dm644 "data/$id.desktop" -t "$root/share/applications"
install -Dm644 "data/$id.svg" -t "$root/share/icons/hicolor/scalable/apps"
install -Dm644 LICENSE-MIT LICENSE-APACHE data/icons/NOTICE -t "$root/share/doc/yadigar"
sed "s|@out@|$3|g" data/yadigar.service | install -Dm644 /dev/stdin "$root/lib/systemd/user/yadigar.service"
