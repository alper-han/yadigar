#!/usr/bin/env bash
# Run in the development shell: tests/x11.sh [path/to/yadigar]
set -euo pipefail
# shellcheck source=tests/session.sh
source "$(dirname "$0")/session.sh"
isolate x11 "$@"
[[ -n ${DISPLAY:-} ]] || fail 'Xvfb display missing'
check_cli

shot() { xwd -id "${2:-$win}" -silent | ffmpeg -loglevel error -y -f xwd_pipe -i - -frames:v 1 "$E2E_OUT/$1"; }
# Xvfb's root drawable can omit a popup lying entirely inside the main window.
popup() {
  popup_id=$(x_window popup "$win") || fail 'X11 popup query'
  [[ -n $popup_id ]]
}
popup_shot() { wait_until "$1" popup; shot "$1" "$popup_id"; }
popup_closed() { ! popup; }
# Without a window manager GTK can return focus to the Xvfb root on
# popdown, dismissing the panel. Give each subsequent check its own focus.
after_popup() { wait_until 'popover closed' popup_closed; show; }
# The list's theme padding changes with GTK. Locate the bright star glyph
# within its row, waiting for the first rendered frame after a capture.
star_ready() {
  star=$(xwd -silent -id "$win" | ffmpeg -loglevel error -f xwd_pipe -i - -frames:v 1 \
    -vf crop=60:40:565:200 -pix_fmt gray -f rawvideo - | od -An -v -tu1 | awk '
      {for(i=1;i<=NF;i++) {if ($i>130) {x+=n%60; y+=int(n/60); count++} n++}}
      END {if (count>10) print int(565+x/count), int(200+y/count)}')
  [[ -n $star ]]
}
click_star() {
  wait_until 'star rendered' star_ready
  click "${star% *}" "${star#* }" left
}
menu_visible() { xwd -silent -id "$win" >"$HOME/menu" && ! cmp -s "$HOME/base" "$HOME/menu"; }

printf 'pre-existing selection' | xclip -selection clipboard
start_daemon YADIGAR_BACKEND=x11
status_is 'X11 starts empty' 'capture=x11 shell=window private=off retention=0 texts=0'
idle_sample 'X11 before first panel'
status_is 'startup ignores the existing owner' 'texts=0 images=0 links=0 files=0 favorites=0'
printf x11-sample | xclip -selection clipboard
status_is 'X11 capture' 'texts=1 images=0 links=0 files=0 favorites=0'
check_owner
yd --client toggle; panel_ready
shot x11-1-window.png
click_star
status_is 'star click saves a favorite' 'favorites=1'

cm type x11
key End Delete ctrl+Delete shift+Delete Home Delete ctrl+Delete
status_is 'editing search never deletes a favorite' 'texts=1 images=0 links=0 files=0 favorites=1'
key ctrl+a BackSpace
cm type x
key Home
cm run key down Delete delay 1000 key up Delete
status_is 'holding Delete while editing never reaches history' 'texts=1 images=0 links=0 files=0 favorites=1'
key ctrl+p
status_is 'keyboard pauses recording' 'private=on'
key ctrl+p
status_is 'keyboard resumes recording' 'private=off'
click 356 38 left
popup_shot x11-1-pause-menu.png
key Down Return
status_is 'menu pauses for a while' 'private=on'
grep -q '^until ' "$XDG_RUNTIME_DIR/yadigar/private" || fail 'pause without an end'
after_popup
shot x11-1-paused.png
click 356 38 left
status_is 'one click resumes' 'private=off'
popup_closed || fail 'resuming opened the menu'
cm run move abs "$((win_x+352))" "$((win_y+220))" down current left \
  move abs "$((win_x+360))" "$((win_y+340))" up current left
wait_until drag x_visible
pass 'drag outside cancels copy'

xwd -silent -id "$win" >"$HOME/base"
click 352 220 right
wait_until menu menu_visible
shot x11-2-item-menu.png
click 400 436 left
status_is 'item menu deletes the item' 'texts=0 images=0 links=0 files=0 favorites=0'
click 628 38 left
popup_shot x11-3-settings-menu.png
key Escape
after_popup
key ctrl+,
popup_shot x11-4-settings-keyboard.png
# Theme and favorites come first; a right-to-left language mirrors the open panel.
choose_language() {
  local -a steps=()
  local i
  for (( i = 0; i < $2; i++ )); do steps+=(Down); done
  key "${steps[@]}" Return
  wait_until "$1" grep -qx "language=$1" "$HOME/.local/state/yadigar/state.ini"
  pass "keyboard language selection persists: $1"
  after_popup
}
choose_language ar 15
shot x11-4-arabic.png
key ctrl+,
popup_shot x11-4-settings-arabic.png
choose_language tr 13
key ctrl+r
popup_shot x11-5-retention.png
key Down Return
status_is 'keyboard selects retention' 'retention=15'
printf 'clear only when confirmed' | xclip -selection clipboard
status_is 'text ready for clear confirmation' 'texts=1'
after_popup
key ctrl+shift+BackSpace
popup_shot x11-6-confirm.png
status_is 'opening clear confirmation is non-destructive' 'texts=1'
key Down Return
status_is 'confirming clear removes history' 'texts=0'

yd hide
printf 'keep this ıİçş' | xclip -selection clipboard
status_is 'new text after deletion' 'texts=1'
show
printf 'newer text' | xclip -selection clipboard
status_is 'incoming copy while browsing' 'texts=2'
key Return
copied 'selection stays on the same entry' 'keep this ıİçş'
copied 'X11 bare text/plain preserves Unicode' 'keep this ıİçş' -target text/plain
wait_until dismissed hidden
pass 'copy dismisses panel'
show
# These points are inside the rows with the padding of any GTK version.
cm run key down ctrl move abs "$((win_x+300))" "$((win_y+305))" click current left \
  move abs "$((win_x+300))" "$((win_y+212))" click current left key up ctrl
sleep .3; shot x11-5-marked.png
key Return
copied 'Ctrl+click marks items to copy together' 'newer text
keep this ıİçş'
wait_until dismissed hidden
show; sleep .3; xwd -silent -id "$win" >"$HOME/base"
python3 "$test_dir/xwindows.py" secret &
owner_pid=$!
wait_until 'secret notice' menu_visible
shot x11-6-secret.png
status_is 'a copy marked as secret is not recorded' 'texts=3'
hide
kill "$owner_pid"; wait "$owner_pid" || :
owner_pid=''
yd clear
status_is 'clear while hidden' 'texts=0 images=0 links=0 files=0 favorites=0'
idle_sample 'X11 hidden after clear'

# Closing under a hovered button leaves a tooltip timer behind, and a panel that
# stays closed loses its window. Neither may upset GTK or the next opening.
for delay in 1 6; do
  show
  cm move abs "$((win_x+628))" "$((win_y+38))"
  yd hide; sleep "$delay"
done
printf 'opened again' | xclip -selection clipboard
status_is 'recording without a window' 'texts=1'
show; key Return
copied 'panel works after its window was released' 'opened again'
wait_until dismissed hidden
yd clear; status_is cleared texts=0

# X11 owners send large data in pieces, and xclip answers every request with it.
{ printf '\x89PNG\r\n\x1a\n'; head -c 3000000 /dev/urandom; } >"$HOME/large.png"
xclip -selection clipboard -target image/png <"$HOME/large.png"
status_is 'large image captured' 'images=1'
yd clear; status_is cleared images=0

# What an application copied goes when it closes, unless the last copy is kept.
nothing_offered() { ! xclip -selection clipboard -o -target TARGETS >/dev/null 2>&1; }
opens() {
  xclip -quiet -selection clipboard -target "$3" <"$2" >/dev/null 2>&1 &
  owner_pid=$!
  status_is "copied from a running app ($1)" "$1"
}
closes() { kill "$owner_pid"; wait "$owner_pid" || :; owner_pid=''; }
stays_empty() { closes; sleep .6; nothing_offered || fail "$1"; pass "$1"; }
printf 'kept text' >"$HOME/kept.txt"; printf '<p>kept <b>html</b></p>' >"$HOME/kept.html"
printf 'file://%s\r\n' "$HOME/one" "$HOME/two" >"$HOME/list"
opens texts=1 "$HOME/kept.txt" UTF8_STRING
stays_empty 'the clipboard is empty after its app closed'
yd clear
show; key ctrl+,
key Down Down Down Down Down
popup_shot x11-7-keep.png
key Return
wait_until 'keeping enabled' grep -qx keep_clipboard=on "$HOME/.local/state/yadigar/state.ini"
after_popup; hide
opens texts=1 "$HOME/kept.txt" UTF8_STRING; closes
wait_until 'kept text' bytes_is "$HOME/kept.txt" -target UTF8_STRING
opens texts=2 "$HOME/kept.html" text/html; closes
wait_until 'kept HTML' bytes_is "$HOME/kept.html" -target text/html
copied 'HTML is kept with its text' 'kept html' -target UTF8_STRING
opens images=1 "$HOME/large.png" image/png; closes
wait_until 'kept image' bytes_is "$HOME/large.png" -target image/png
opens files=1 "$HOME/list" text/uri-list; closes
wait_until 'kept files' bytes_is "$HOME/list" -target text/uri-list
sleep 1
status_is 'a kept copy is not a new item' 'texts=2 images=1 links=0 files=1'
python3 "$test_dir/xwindows.py" secret &
owner_pid=$!
sleep .5
stays_empty 'a secret never comes back'
printf 'cleared' >"$HOME/kept.txt"
opens texts=3 "$HOME/kept.txt" UTF8_STRING
yd clear
stays_empty 'a cleared copy never comes back'

# A long unbroken paragraph used to block the GTK command receiver for seconds.
head -c 65536 /dev/zero | tr '\0' x >"$HOME/long"
xclip -selection clipboard -target UTF8_STRING <"$HOME/long"
status_is 'long single line captured' 'texts=1'
show
key space
timeout 2 "$bin" status >/dev/null || fail 'unresponsive long preview'
key Return
wait_until dismissed hidden
wait_until wrapping bytes_is "$HOME/long"
pass 'long preview stays responsive and copies the original bytes'
yd clear
show
key ctrl+,
key Down Down Down
popup_shot x11-7-temporary-stars.png
key Return
# Let GTK activate the setting before a new clipboard offer refreshes the panel.
wait_until 'session favorites enabled' grep -qx favorites=session "$HOME/.local/state/yadigar/state.ini"
after_popup
printf 'temporary star' | xclip -selection clipboard
status_is 'temporary item captured' 'texts=1'
click_star
status_is starred favorites=1
yd clear
status_is 'session star survives clear' 'favorites=1'
[[ -z $(find "$HOME/.local/share/yadigar" -type f ! -name index -print -quit) ]] || fail 'session star leaked to disk'
stop_daemon
start_daemon YADIGAR_BACKEND=x11
status_is 'temporary stars disappear at restart' 'texts=0 images=0 links=0 files=0 favorites=0'
stop_daemon
printf 'passed=%d failed=0\n' "$passed"
