#!/usr/bin/env bash
set -euo pipefail
# shellcheck source=tests/session.sh
source "$(dirname "$0")/session.sh"
manual() { printf 'manual-required: %s: %s\n' "$desktop" "$*"; exit 0; }
if [[ $1 != --inner ]]; then
  desktop=$1
  case $desktop in
    sway) exec "$(dirname "$0")/e2e.sh" "$2";;
    hyprland|niri|gnome|plasma) ;;
    *) exit 2;;
  esac
  if [[ ${YADIGAR_DISPOSABLE_VM:-} != 1 ]] || ! systemd-detect-virt --vm --quiet; then
    manual 'requires a clean offline desktop VM and virtual GPU'
  fi
  isolate x11 "$2" "$desktop"
else
  desktop=$2
  isolate x11 "$@"
fi
# Only the compositor gets the Xvfb parent display, never the clipboard daemon.
parent=$DISPLAY
export LIBGL_ALWAYS_SOFTWARE=1 XDG_SESSION_TYPE=wayland
case $desktop in
  hyprland) cmd=(Hyprland --config "$HOME/hyprland.conf"); printf 'monitor=,preferred,auto,1\n' >"$HOME/hyprland.conf";;
  niri) cmd=(niri);;
  gnome) cmd=(gnome-shell --nested --wayland);;
  plasma) cmd=(kwin_wayland --x11 --width 1024 --height 768);;
esac
command -v "${cmd[0]}" >/dev/null || manual "missing ${cmd[0]}"
"${cmd[0]}" --version
"${cmd[@]}" >"$HOME/desktop.log" 2>&1 &
sway_pid=$!
unset DISPLAY
wait_until "$desktop socket" probe_socket
probe_capture
shell=window
if [[ $capture != focus-only ]] && grep -q zwlr_layer_shell_v1 "$HOME/globals"; then shell=layer; fi
grep -E 'data_control|layer_shell|wl_seat|wl_output' "$HOME/globals"
frame() { DISPLAY=$parent xwd -root -silent >"$1"; }
changed() { frame "$HOME/current" && ! cmp -s "$HOME/current" "$HOME/previous"; }
start_daemon YADIGAR_BACKEND=wayland
status_is "capture=$capture shell=$shell" "capture=$capture shell=$shell"
frame "$HOME/previous"
yd toggle
wait_until visible changed
key ctrl+p
status_is focus private=on
key ctrl+p
status_is recording private=off
wl-copy --type text/plain 'kontrol metni'
status_is foreground texts=1
yd private on
wl-copy --type text/plain 'replacement'
wait_until replacement clipboard_is replacement
yd private off
frame "$HOME/previous"
key Return
copied roundtrip 'kontrol metni'
wait_until dismissed changed
stop_daemon
printf 'passed=%d failed=0\n' "$passed"
