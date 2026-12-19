#!/usr/bin/env bash
set -euo pipefail
# shellcheck source=tests/session.sh
source "$(dirname "$0")/session.sh"
if (( $# == 1 )); then
  bash "$0" "$1" focus
  exec bash "$0" "$1" mixed
fi
isolate weston "$@"
args=(--backend=headless-backend.so)
parent_display=
if [[ $2 == mixed ]]; then
  # Older Weston needs a virtual seat for Xwayland. Only Weston sees the
  # private Xvfb parent; its autolaunch child must report a different server.
  if weston --help | grep -F -- '--fake-seat' >/dev/null; then
    args+=(--fake-seat)
  else
    # Weston 14 may choose :0 even when its abstract socket is taken.
    start_x 1024x768 :99
    parent_display=$DISPLAY
    args=(--backend=x11-backend.so --use-pixman)
  fi
  args+=(--xwayland)
fi
cat >"$HOME/child" <<'EOF'
#!/usr/bin/env bash
printf '%s\n' "${DISPLAY-}" >"$HOME/child-display"
EOF
chmod 700 "$HOME/child"
printf '[core]\nidle-time=0\n[xwayland]\npath=%s\n[autolaunch]\npath=%s/child\n' "$(command -v Xwayland)" "$HOME" >"$HOME/weston.ini"
weston --config="$HOME/weston.ini" "${args[@]}" >"$HOME/weston.log" 2>&1 &
weston_pid=$!
unset DISPLAY XAUTHORITY
wait_until Weston probe_socket
probe_capture
[[ $capture == focus-only ]] || fail 'Weston advertises data-control; use Bookworm Weston'
if [[ $2 == mixed ]]; then
  wait_until 'Weston child display' grep -Eq '^:[0-9]+$' "$HOME/child-display"
  DISPLAY=$(<"$HOME/child-display")
  [[ $DISPLAY != "$parent_display" ]] || fail 'Weston returned the parent display'
  export DISPLAY
  wait_until Xwayland x_window ready
  wait_until 'Weston Xwayland process' pgrep -P "$weston_pid" -x Xwayland
  start_daemon
  status_is 'automatic capture=x11 shell=window' 'capture=x11 shell=window'
  printf 'Türkçe' | xclip -selection clipboard
  status_is Xwayland texts=1
  yd show
  wait_until visible x_visible
  printf second | xclip -selection clipboard
  status_is selection texts=2
  if [[ -n $parent_display ]]; then
    DISPLAY=$parent_display XAUTHORITY=$HOME/.Xauthority x_window focus
    key Return
  else
    input_display=$DISPLAY
    click 350 290 left
  fi
  wait_until 'Xwayland dismissal' hidden
  copied 'Xwayland panel copy' Türkçe
  stop_daemon
  start_daemon YADIGAR_BACKEND=wayland
else
  [[ ! -v DISPLAY ]]
  start_daemon
fi
status_is "$2 capture=focus-only shell=window" 'capture=focus-only shell=window'
grep -Fq 'compositor offers no data-control protocol' "$HOME/yadigar.log"
stop_daemon
printf 'passed=%d failed=0\n' "$passed"
