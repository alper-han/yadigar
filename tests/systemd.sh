#!/usr/bin/env bash
# Run as root only in a disposable test VM. Never use the caller's user manager.
set -euo pipefail
[[ ${YADIGAR_DISPOSABLE_VM:-} == 1 && $EUID == 0 && -d /run/systemd/system ]] || exit 2
systemd-detect-virt --vm --quiet || exit 2
[[ -f /usr/lib/systemd/user/yadigar.service && -x /usr/bin/yadigar ]]
user=ydtest$$
useradd --create-home --shell /bin/bash "$user"
uid=$(id -u "$user")
cleanup() {
  loginctl disable-linger "$user"
  loginctl terminate-user "$user" || :
  # terminate-user returns before the manager and its children have exited.
  systemctl stop "user-$uid.slice"
  userdel -r "$user"
}
trap cleanup EXIT
loginctl enable-linger "$user"
systemctl start "user@$uid.service"
runuser -u "$user" -- env -i PATH=/usr/bin:/bin HOME="/home/$user" XDG_RUNTIME_DIR="/run/user/$uid" DBUS_SESSION_BUS_ADDRESS="unix:path=/run/user/$uid/bus" bash -es <<'EOF'
cd "$HOME"
ctl() { timeout 10 systemctl --user "$@"; }
unit=yadigar.service
systemd-analyze --user verify "$unit"
[[ $(ctl show -p Type --value "$unit") == dbus ]]
grep -qx RestartPreventExitStatus=3 /usr/lib/systemd/user/yadigar.service
grep -qx UMask=0077 /usr/lib/systemd/user/yadigar.service
grep -qx NoNewPrivileges=true /usr/lib/systemd/user/yadigar.service
[[ $(ctl show -p MemorySwapMax --value "$unit") == 0 ]]
printf 'xwayland disable\n' >sway.conf
WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 sway -c "$HOME/sway.conf" >sway.log 2>&1 &
pid=$!
trap 'kill "$pid" || :; wait "$pid" || :' EXIT
for ((i=0;i<200;i++)); do
  for sock in "$XDG_RUNTIME_DIR"/wayland-*; do
    if [[ -S $sock ]] && WAYLAND_DISPLAY=${sock##*/} wayland-info >globals; then export WAYLAND_DISPLAY=${sock##*/}; break 2; fi
  done
  sleep .05
done
[[ -n ${WAYLAND_DISPLAY:-} ]]

# A session whose compositor publishes its display late, as UWSM does.
units=$HOME/.config/systemd/user
mkdir -p "$units"
cat >"$units/test-session.target" <<'UNIT'
[Unit]
Requires=test-display.service
BindsTo=graphical-session.target
UNIT
cat >"$units/test-display.service" <<UNIT
[Service]
Type=oneshot
RemainAfterExit=yes
ExecStartPre=$(type -P sleep) 3
ExecStart=$(type -P systemctl) --user set-environment WAYLAND_DISPLAY=$WAYLAND_DISPLAY
UNIT
active_within() {
  local end=$((SECONDS + $1))
  until [[ $(ctl show -p ActiveState --value "$unit") == active ]]; do
    if (( SECONDS >= end )); then ctl show -p Result,NRestarts "$unit"; return 1; fi
    sleep .1
  done
}
end_session() {
  ctl stop test-session.target graphical-session.target test-display.service "$unit"
  ctl reset-failed
  ctl unset-environment WAYLAND_DISPLAY
}
ctl unset-environment WAYLAND_DISPLAY
ctl add-wants graphical-session.target "$unit"
# The session target waits for the display: the first start must succeed.
mkdir "$units/test-display.service.d"
printf '[Unit]\nBefore=graphical-session.target\n' >"$units/test-display.service.d/order.conf"
ctl daemon-reload
ctl start test-session.target
active_within 5
[[ $(ctl show -p NRestarts --value "$unit") == 0 ]]
end_session
# The session target does not wait: retries must outlast the start limit.
rm "$units/test-display.service.d/order.conf"
ctl daemon-reload
ctl start test-session.target
active_within 12
end_session

ctl import-environment WAYLAND_DISPLAY
ctl start "$unit"
timeout 5 yadigar status | grep 'shell=layer'
rc=0; timeout 5 yadigar daemon || rc=$?; [[ $rc == 3 ]]
ctl stop "$unit"
rc=0; timeout 5 yadigar status || rc=$?; [[ $rc == 1 ]]
echo 'systemd passed=9 failed=0'
EOF
