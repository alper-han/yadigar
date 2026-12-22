#!/usr/bin/env bash
set -euo pipefail

isolate() {
  local backend=$1
  shift
  (( EUID != 0 )) || exit 2
  if [[ ${1:-} == --inner ]]; then
    [[ -n ${TEST_ROOT:-} && $HOME == "$TEST_ROOT/home" && $XDG_RUNTIME_DIR == "$TEST_ROOT/run" && -n ${DBUS_SESSION_BUS_ADDRESS:-} ]] || exit 2
    [[ ! -v DISPLAY && ! -v WAYLAND_DISPLAY && $XDG_DATA_DIRS == "$TEST_ROOT/empty" ]] || exit 2
    if [[ ${TEST_GUEST:-} != 1 ]]; then
      local net tmp
      net=$(readlink /proc/self/ns/net)
      tmp=$(stat -Lc %d:%i /tmp)
      [[ $tmp != "${OUTER_TMP:?}" && $net != "${OUTER_NET:?}" ]] || fail 'missing private X11 socket namespaces'
      mkdir -m 1777 /tmp/.X11-unix
    fi
    if [[ -n $TEST_DATA_DIRS ]]; then export XDG_DATA_DIRS=$TEST_DATA_DIRS; else unset XDG_DATA_DIRS; fi
    bin=$YADIGAR_BIN
    test_dir=$(realpath "$(dirname "$0")")
    passed=0
    daemon_pid=''
    trap cleanup EXIT
    trap 'exit 130' INT TERM HUP
    mkdir -p "$HOME/.config/gtk-4.0"
    printf '[Settings]\ngtk-font-name=DejaVu Sans 10\ngtk-enable-animations=false\ngtk-cursor-blink=false\n' >"$HOME/.config/gtk-4.0/settings.ini"
    if [[ $backend == x11 ]]; then start_x "${screen:-1024x768}"; fi
    return
  fi
  local work shots rc=0 runner script output top
  local -a gtk=() sandbox=()
  bin=$(realpath -e "${1:-target/debug/yadigar}")
  [[ -x $bin ]] || exit 2
  work=$(mktemp -d /tmp/yadigar.XXXXXXXX)
  shots=${YADIGAR_E2E_OUT:-$work/shots}
  mkdir -m 700 "$work/home" "$work/run" "$work/empty"
  mkdir -p "$shots"
  script=$(realpath "$0")
  output=$(realpath "$shots")
  # -displayfd alone can unlink a live compositor's socket. Local sessions
  # need private filesystem AND abstract sockets, including Weston's Xwayland.
  if [[ ${YADIGAR_CONTAINER:-} == 1 && ( -f /run/.containerenv || -f /.dockerenv ) ||
        ${GITHUB_ACTIONS:-} == true && ${RUNNER_ENVIRONMENT:-} == github-hosted ]]; then
    gtk+=(TEST_GUEST=1)
  else
    gtk+=("OUTER_TMP=$(stat -Lc %d:%i /tmp)" "OUTER_NET=$(readlink /proc/self/ns/net)")
    sandbox=(bwrap --die-with-parent --unshare-user --unshare-net --unshare-pid
      --ro-bind / / --dev /dev --proc /proc --tmpfs /tmp --chdir "$work"
      --bind "$work" "$work" --bind "$output" /tmp/screens --ro-bind "${script%/*}" /tmp/tests)
    if [[ $bin == /tmp/* ]]; then
      top=${bin#/tmp/}
      sandbox+=(--ro-bind "/tmp/${top%%/*}" "/tmp/${top%%/*}")
    fi
    script=/tmp/tests/${script##*/}
    output=/tmp/screens
  fi
  cat >"$work/bus.conf" <<'EOF'
<busconfig>
  <type>session</type><listen>unix:tmpdir=/tmp</listen>
  <policy context="default">
    <allow send_destination="*"/><allow receive_sender="*"/><allow own="*"/>
  </policy>
</busconfig>
EOF
  if [[ -v GDK_PIXBUF_MODULE_FILE ]]; then gtk+=("GDK_PIXBUF_MODULE_FILE=$GDK_PIXBUF_MODULE_FILE"); fi
  if [[ -v GSETTINGS_SCHEMA_DIR ]]; then gtk+=("GSETTINGS_SCHEMA_DIR=$GSETTINGS_SCHEMA_DIR"); fi
  env -i PATH="$PATH" HOME="$work/home" TEST_ROOT="$work" XDG_RUNTIME_DIR="$work/run" \
    XDG_DATA_DIRS="$work/empty" TEST_DATA_DIRS="${XDG_DATA_DIRS:-}" "${gtk[@]}" \
    LANG=C.UTF-8 GTK_A11Y=none GDK_SCALE=1 YADIGAR_BIN="$bin" E2E_OUT="$output" \
    setsid "${sandbox[@]}" dbus-run-session --config-file="$work/bus.conf" -- bash "$script" --inner "${@:2}" 2>"$work/stderr.log" &
  runner=$!
  trap 'kill -TERM -- "-$runner" 2>/dev/null || :; wait "$runner" || :; rm -rf -- "$work"; exit 130' INT TERM HUP
  wait "$runner" || rc=$?
  trap - INT TERM HUP
  if (( rc != 0 )); then
    tail -n 35 "$work/stderr.log" "$work/home/"*.log >&2 || true
  elif [[ -n ${YADIGAR_E2E_OUT:-} ]]; then
    printf 'screenshots: %s\n' "$shots"
  fi
  rm -rf -- "$work"
  exit "$rc"
}

cleanup() {
  local pid
  for pid in "${owner_pid:-}" "${daemon_pid:-}" "${proxy_pid:-}" "${keyring_pid:-}" "${sway_pid:-}" "${weston_pid:-}" "${x_pid:-}"; do
    if [[ -n $pid ]]; then kill "$pid" 2>/dev/null || true; fi
  done
  wait 2>/dev/null || true
}

wait_until() {
  local label=$1 end=$(( ${EPOCHREALTIME/./} + 10000000 ))
  shift
  until "$@"; do
    (( ${EPOCHREALTIME/./} < end )) || fail "timeout: $label"
    sleep 0.05
  done
}

start_x() {
  local cookie display
  export XAUTHORITY=$HOME/.Xauthority
  install -m600 /dev/null "$XAUTHORITY"
  cookie=$(od -An -N16 -tx1 /dev/urandom | tr -d ' ')
  xauth add :0 MIT-MAGIC-COOKIE-1 "$cookie"
  mkfifo "$HOME/display"
  Xvfb "${@:2}" -displayfd 3 -nolisten tcp -auth "$XAUTHORITY" -screen 0 "${1}x24" 3>"$HOME/display" &
  x_pid=$!
  read -rt 10 display <>"$HOME/display" && [[ $display =~ ^[0-9]+$ ]] || fail Xvfb
  xauth add ":$display" MIT-MAGIC-COOKIE-1 "$cookie"
  export DISPLAY=:$display
  wait_until Xvfb x_window ready
  # CrossMacro uses setxkbmap before falling back to the host's localectl.
  timeout 2 setxkbmap -query | grep -Eq '^layout:[[:space:]]+us$' || fail 'Xvfb keyboard layout'
  input_display=$DISPLAY
  kill -0 "$x_pid"
  printf 'Xvfb %s pid=%s\n' "$DISPLAY" "$x_pid"
}

probe_socket() {
  local sock
  for sock in "$XDG_RUNTIME_DIR"/wayland-*; do
    if [[ -S $sock ]] && WAYLAND_DISPLAY=${sock##*/} timeout 2 wayland-info >"$HOME/globals" 2>/dev/null; then
      export WAYLAND_DISPLAY=${sock##*/}
      return 0
    fi
  done
  return 1
}

probe_capture() {
  if grep -q ext_data_control_manager_v1 "$HOME/globals"; then capture=ext-data-control
  elif grep -q zwlr_data_control_manager_v1 "$HOME/globals"; then capture=wlr-data-control
  else capture=focus-only; fi
}

start_sway() {
  local compositor=sway
  # File capabilities on a packaged Sway can prevent exec in rootless containers.
  if [[ -f /run/.containerenv || -f /.dockerenv ]]; then
    compositor=$HOME/sway
    install -m755 "$(type -P sway)" "$compositor"
  fi
  # Nest Sway on a private XTEST seat. Only the compositor and CrossMacro
  # see Xvfb; the application and clipboard clients are Wayland-only.
  start_x "${screen:-1280x800}"
  printf 'xwayland disable\noutput * resolution %s bg #000000 solid_color\n' "${screen:-1280x800}" >"$HOME/sway.conf"
  WLR_BACKENDS=x11 WLR_RENDERER=pixman \
    "$compositor" -c "$HOME/sway.conf" >"$HOME/sway.log" 2>&1 &
  sway_pid=$!
  wait_until 'Sway output' x_window focus
  unset DISPLAY XAUTHORITY
  wait_until 'Sway socket' probe_socket
  probe_capture
  [[ $capture != focus-only ]] || fail 'Sway lacks data control'
  printf 'capture=%s shell=layer\n' "$capture"
  cm move abs 8 8
  wait_until keyboard keyboard_ready
}
keyboard_ready() { wayland-info 2>/dev/null | grep -E 'capabilities:.*keyboard' >/dev/null; }

# Bare Xvfb has no window manager. Query mapped windows and focus directly;
# all keyboard and pointer events go through the CrossMacro CLI.
x_window() { timeout 4 python3 "$test_dir/xwindows.py" "$@"; }
x_visible() {
  local geometry
  geometry=$(x_window panel) || fail 'X11 window query'
  read -r win win_x win_y <<<"$geometry"
  [[ -n $win ]]
}
wl_visible() {
  local w h
  timeout 2 grim -t ppm "$HOME/frame" || return 1
  read -r w h < <(sed -n '2p;2q' "$HOME/frame")
  [[ $(od -An -j "$(( $(stat -c%s "$HOME/frame") - 3*(w*h/2-w/2) ))" -N3 -tu1 "$HOME/frame") =~ [1-9] ]]
}
shot() { grim "$E2E_OUT/$1.png"; }
panel_ready() {
  if [[ -n ${DISPLAY:-} ]]; then
    wait_until visible x_visible
    x_window focus "$win"
  else
    wait_until visible wl_visible
  fi
}
hidden() {
  if [[ -n ${DISPLAY:-} ]]; then
    if x_visible; then return 1; fi
  elif wl_visible; then return 1; fi
}
show() { yd --client show; panel_ready; }
hide() { yd hide; wait_until hidden hidden; }
cm() {
  local display=${input_display:?}
  [[ $display =~ ^:[0-9]+$ && $HOME == "$TEST_ROOT/home" ]] || fail 'missing isolated input display'
  timeout 8 env -u WAYLAND_DISPLAY DISPLAY="$display" XAUTHORITY="$HOME/.Xauthority" \
    XDG_SESSION_TYPE=x11 crossmacro "$@" >"$HOME/crossmacro.log" || fail "CrossMacro $1"
}
key() {
  local combo
  local -a steps=()
  for combo in "$@"; do steps+=(tap "$combo"); done
  cm run "${steps[@]}"
}
click() { cm run move abs "$((win_x+$1))" "$((win_y+$2))" click current "$3"; }
clipboard() { if [[ -n ${DISPLAY:-} ]]; then timeout 2 xclip -selection clipboard -o "$@"; else timeout 2 wl-paste --no-newline "$@"; fi; }
clipboard_is() { local want=$1; shift; [[ $(clipboard "$@" 2>/dev/null) == "$want" ]]; }
copied() { wait_until "$1" clipboard_is "${@:2}"; pass "$1"; }
bytes_is() { local file=$1; shift; clipboard "$@" >"$HOME/returned" 2>/dev/null && cmp -s "$file" "$HOME/returned"; }
yd() { timeout 5 "$bin" "$@"; }
pass() { passed=$((passed + 1)); printf 'ok   %s\n' "$1"; }
fail() { printf 'FAIL %s\n' "$*" >&2; exit 1; }
expect() {
  [[ $2 == "$3" ]] || fail "$1: expected '$2', got '$3'"
  pass "$1"
}

has_status() { local actual; actual=$(yd status 2>/dev/null) && [[ " $actual " == *" $1 "* ]]; }
status_is() { wait_until "$1 ($2)" has_status "$2"; pass "$1"; }

start_daemon() {
  env "$@" "$bin" daemon >>"$HOME/yadigar.log" 2>&1 &
  daemon_pid=$!
}

stop_daemon() {
  yd quit
  timeout 10 tail --pid="$daemon_pid" -s .05 -f /dev/null || fail shutdown
  wait "$daemon_pid"
  daemon_pid=''
  if grep -Ei 'CRITICAL|panicked at|could not disable core dumps|monitor stopped|Theme parser error|unrecognized value|unknown.*GDK_DISABLE|failed to load.*(module|loader)|error while loading shared libraries' "$HOME/yadigar.log"; then
    fail 'unexpected runtime diagnostics'
  fi
}

idle_sample() {
  local before after rss
  before=$(awk '{print $14+$15}' "/proc/$daemon_pid/stat")
  sleep 1
  after=$(awk '{print $14+$15}' "/proc/$daemon_pid/stat")
  rss=$(awk '/^VmRSS:/ {print $2}' "/proc/$daemon_pid/status")
  printf 'idle (%s): RSS=%s KiB CPU=%s ticks/1s\n' "$1" "$rss" "$((after-before))"
}

check_cli() {
  local rc=0
  yd status >"$HOME/status" 2>&1 || rc=$?
  expect 'offline status exit' 1 "$rc"
  expect 'offline status message' 'yadigar: not running' "$(<"$HOME/status")"
  rc=0
  timeout 4 "$bin" --client toggle 2>/dev/null || rc=$?
  expect 'offline client does not become a monitor' 1 "$rc"
  rc=0
  DBUS_SESSION_BUS_ADDRESS="unix:path=$TEST_ROOT/missing" timeout 4 "$bin" daemon 2>"$HOME/bus-error" || rc=$?
  expect 'no recording without a session bus' 1 "$rc"
  grep -q 'session D-Bus unavailable' "$HOME/bus-error" || fail 'missing session bus diagnostic'
  rc=0
  yd --client quit 2>/dev/null || rc=$?
  expect 'panel client cannot request shutdown' 2 "$rc"
  rc=0
  yd clear all >/dev/null 2>&1 || rc=$?
  expect 'invalid destructive command' 2 "$rc"
  rc=0
  printf 'pass\n' | yd backup "$HOME/offline.ydb" 2>/dev/null || rc=$?
  expect 'no backup without the daemon' 1 "$rc"
  yd private on
  [[ -f $XDG_RUNTIME_DIR/yadigar/private ]] || fail 'offline privacy flag'
  yd private toggle
  [[ ! -e $XDG_RUNTIME_DIR/yadigar/private ]] || fail 'offline privacy toggle'
  pass 'change privacy without launching the daemon'
}

check_owner() {
  local rc=0
  timeout 4 "$bin" daemon 2>/dev/null || rc=$?
  expect 'duplicate daemon reports an ownership conflict' 3 "$rc"
  kill -0 "$daemon_pid" || fail 'original monitor exited'
}
