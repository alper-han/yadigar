#!/usr/bin/env bash
set -euo pipefail
# shellcheck source=tests/session.sh
source "$(dirname "$0")/session.sh"
if (( $# == 1 )); then
  bash "$0" "$1" wayland
  exec bash "$0" "$1" x11
fi
backend=$2
isolate "$backend" "$@"
if [[ $backend == wayland ]]; then start_sway; shell=layer; else capture=x11; shell=window; fi
start_daemon YADIGAR_BACKEND="$backend"
status_is "capture=$capture shell=$shell" "capture=$capture shell=$shell private=off retention=0 texts=0 images=0 links=0 files=0 favorites=0"
text='İstanbul, çığ ve özgürlük'
offer_text() {
  if [[ $backend == wayland ]]; then wl-copy --type text/plain "$1"; else printf %s "$1" | xclip -selection clipboard; fi
}
offer_text "$text"
status_is capture texts=1
show
offer_text next
status_is second texts=2
key Return
copied roundtrip "$text"
wait_until dismiss hidden
yd hide
yd private on
offer_text private
wait_until private clipboard_is private
status_is privacy 'private=on retention=0 texts=2'
yd clear
status_is clear texts=0
if [[ $backend == wayland && ${bin##*/} == AppRun ]]; then
  # A blue 64x64, 24-bit BMP exercises a loadable decoder without FFmpeg.
  {
    printf 'BM\x36\x30\0\0\0\0\0\0\x36\0\0\0\x28\0\0\0\x40\0\0\0\x40\0\0\0\x01\0\x18\0'
    head -c24 /dev/zero
    printf '\xff\0\0%.0s' {1..4096}
  } >"$HOME/blue.bmp"
  blue() {
    local r g b
    read -r r g b < <(grim -g '640,400 1x1' -t ppm - | tail -c3 | od -An -tu1) || return 1
    (( r < 50 && g < 50 && b > 200 ))
  }
  yd private off
  wl-copy --type image/bmp <"$HOME/blue.bmp"
  status_is BMP images=1
  show; key Tab; key space
  wait_until 'AppRun BMP preview' blue
  pass 'AppRun BMP preview'
fi
stop_daemon
if [[ $backend == x11 && ${bin##*/} == AppRun ]]; then
  mkdir "$HOME/cache-test"
  start_daemon --default-signal=INT TMPDIR="$HOME/cache-test" YADIGAR_BACKEND=x11
  status_is 'AppRun restart' capture=x11
  kill -INT "$daemon_pid"
  timeout 10 tail --pid="$daemon_pid" -s .05 -f /dev/null || fail 'AppRun ignored SIGINT'
  rc=0; wait "$daemon_pid" || rc=$?
  daemon_pid=''
  expect 'AppRun SIGINT' 130 "$rc"
  [[ -z $(find "$HOME/cache-test" -name loaders.cache -print -quit) ]] || fail 'stale loader cache'
fi
printf 'passed=%d failed=0\n' "$passed"
