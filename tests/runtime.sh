#!/usr/bin/env bash
set -euo pipefail
# shellcheck source=tests/session.sh
source "$(dirname "$0")/session.sh"
if [[ $1 != --inner && -f data/runtime.sh ]]; then
  env -i PATH="$PATH" bash -eu <<'EOF'
source data/runtime.sh
for flags in gl,vulkan gl,vulkan,threads; do
  ( yadigar_runtime glibc "$flags"; [[ $GSK_RENDERER:$GDK_DISABLE:$YADIGAR_SOFTWARE_RENDERING == cairo:"$flags":1 && $MALLOC_ARENA_MAX:$MALLOC_MMAP_THRESHOLD_:$YADIGAR_MALLOC_DEFAULTS == 2:2097152:1 ]] )
  ( yadigar_runtime other "$flags"; [[ ! -v MALLOC_ARENA_MAX && ! -v MALLOC_MMAP_THRESHOLD_ && ! -v YADIGAR_MALLOC_DEFAULTS ]] )
  for setting in GSK_RENDERER= GSK_RENDERER=gl GDK_DISABLE= GDK_DISABLE=vulkan; do
    ( export "$setting"; yadigar_runtime glibc "$flags"; [[ ! -v YADIGAR_SOFTWARE_RENDERING && $(printenv "${setting%=*}") == "${setting#*=}" ]] )
  done
  for setting in MALLOC_ARENA_MAX= MALLOC_ARENA_MAX=4 MALLOC_MMAP_THRESHOLD_=100 GLIBC_TUNABLES=glibc.malloc.arena_max=4; do
    ( export "$setting"; yadigar_runtime glibc "$flags"; [[ ! -v YADIGAR_MALLOC_DEFAULTS && $(printenv "${setting%%=*}") == "${setting#*=}" ]] )
  done
done
if scripts/install.sh /missing /tmp /usr || scripts/install.sh /proc/self/exe relative /usr; then exit 1; fi
EOF
fi
isolate x11 "$@"
mkdir -p "$HOME/.local/share/applications"
cat >"$HOME/handler" <<'EOF'
#!/usr/bin/env bash
printf '%s\n' "$1" >"$HOME/url"
env | grep -E '^(GSK_RENDERER|GDK_DISABLE|MALLOC_ARENA_MAX|MALLOC_MMAP_THRESHOLD_|YADIGAR_(SOFTWARE_RENDERING|MALLOC_DEFAULTS|APPIMAGE.*)|GSETTINGS_SCHEMA_DIR|GDK_PIXBUF_MODULE_FILE|GIO_LAUNCH_DESKTOP|APPDIR|APPIMAGE|ARGV0|OWD)=' | sort >"$HOME/vars"
touch "$HOME/done"
EOF
chmod 700 "$HOME/handler"
printf '[Desktop Entry]\nType=Application\nName=Test\nExec=%s/handler %%u\nMimeType=x-scheme-handler/https;\n' "$HOME" >"$HOME/.local/share/applications/test.desktop"
update-desktop-database "$HOME/.local/share/applications"
printf '[Default Applications]\nx-scheme-handler/https=test.desktop;\n[Added Associations]\nx-scheme-handler/https=test.desktop;\n' >"$HOME/.config/mimeapps.list"
url=https://example.invalid/
# Xvfb is 24-bit with 32-bit pixel storage. Sample the row/menu background,
# not the blinking caret or a stale frame after switching tabs.
rendered() {
  local frame=$HOME/frame bytes
  xwd -silent -id "$win" >"$frame" || return 1
  bytes=$(stat -c%s "$frame")
  [[ $(od -An -N3 -tu1 -j "$((bytes - (704*(632-$2)-$1)*4))" "$frame") != \
     "$(od -An -N3 -tu1 -j "$((bytes - (704*(632-500)-200)*4))" "$frame")" ]]
}
for mode in default custom; do
  if [[ $mode == custom ]]; then export MALLOC_ARENA_MAX=4 GSK_RENDERER=cairo; fi
  if [[ $mode == custom && ${bin##*/} == AppRun ]]; then export GIO_LAUNCH_DESKTOP=$HOME/prior; fi
  rm -f "$HOME/.local/state/yadigar/state.ini"
  start_daemon YADIGAR_BACKEND=x11
  status_is start links=0
  printf %s "$url" | xclip -selection clipboard
  status_is link links=1
  show
  click 352 144 left
  wait_until 'link row' rendered 352 220
  click 352 220 right
  wait_until 'link menu' rendered 440 320
  click 440 320 left
  wait_until Open test -e "$HOME/done"
  expect URL "$url" "$(<"$HOME/url")"
  if [[ ${bin##*/} != AppRun ]]; then sed -i '/^GSETTINGS_SCHEMA_DIR=/d; /^GDK_PIXBUF_MODULE_FILE=/d' "$HOME/vars"; fi
  mv "$HOME/vars" "$HOME/actual"
  "$HOME/handler" "$url"
  if [[ ${bin##*/} != AppRun ]]; then sed -i '/^GSETTINGS_SCHEMA_DIR=/d; /^GDK_PIXBUF_MODULE_FILE=/d' "$HOME/vars"; fi
  diff -u "$HOME/vars" "$HOME/actual"
  stop_daemon
  rm "$HOME/done"
done
