#!/usr/bin/env bash
# Run in the development shell: tests/e2e.sh [path/to/yadigar]
set -euo pipefail
# shellcheck source=tests/session.sh
source "$(dirname "$0")/session.sh"
isolate wayland "$@"

start_sway

changed() { grim "$HOME/after.png" && ! cmp -s "$HOME/before.png" "$HOME/after.png"; }
transition() {
  grim "$HOME/before.png"
  "$@"
  wait_until "$*" changed
}
menu() { transition key Shift+F10; }
color_is() {
  local red green blue
  shot "$1"
  read -r red green blue < <(center_rgb "$1") || return 1
  case $2 in
    red) ((red > 200 && green < 50 && blue < 50));;
    blue) ((blue > 200 && red < 50 && green < 50));;
    wave) ((red > 150 && blue > 200 && blue > green));;
  esac
}
nothing_shown() {
  local rgb
  shot "$1"
  read -ra rgb < <(center_rgb "$1")
  (( rgb[0] + rgb[1] + rgb[2] == 0 )) || fail "$2"
}
# For an item without a target or formatting, as in the Images tab.
star_image() { show; menu; key Down; key Down; transition key Return; }
center_rgb() {
  ffmpeg -loglevel error -i "$E2E_OUT/$1.png" -vf 'crop=12:12,scale=1:1' -frames:v 1 -pix_fmt rgb24 -f rawvideo - | od -An -tu1
}

check_cli
wl-copy existing
wait_until existing clipboard_is existing
start_daemon
status_is 'backend and empty start' "capture=$capture shell=layer private=off retention=0 texts=0 images=0 links=0 files=0 favorites=0"
idle_sample 'Wayland before first panel'
wl-copy --primary 'not a clipboard offer'
wait_until primary clipboard_is 'not a clipboard offer' --primary
status_is 'PRIMARY is ignored' 'texts=0'
wl-copy --type 'text/plain;charset=utf-8' '123456ç'
status_is 'UTF-8 spanning byte seven' 'texts=1'
check_owner
show; key Return
copied 'Unicode clipboard round trip' '123456ç'
yd clear
message='zekayı kısınca kota da kısılıyor'
wl-copy --type text/html "<ol><li><div><p>$message</p></div></li></ol>"
status_is 'nested chat selection' 'texts=1'
show; shot chat; cm type kota; key Delete; key Return
copied 'filtered chat selection copies without a stray bullet' "$message"
copied 'bare text/plain preserves Turkish characters' "$message" --type text/plain
yd clear

ffmpeg -loglevel error -f lavfi -i color=c=0xcba6f7:s=64x48 -frames:v 1 "$HOME/sample.png"
mkdir -p "$HOME/Documents"
wl-copy 'Example note'; status_is 'plain text' 'texts=1'
wl-copy --type image/png <"$HOME/sample.png"; status_is 'image' 'images=1'
wl-copy --type text/html '<p><b>x</b> y</p>'; status_is 'HTML' 'texts=2'
wl-copy --type text/uri-list "file://$HOME/Documents"; status_is 'folder' 'files=1'
wl-copy https://example.org/demo
status_is 'captured kinds' 'texts=2 images=1 links=1 files=1 favorites=0'

yd private on
wl-copy hidden; wait_until private clipboard_is hidden
status_is 'private mode records nothing' 'private=on retention=0 texts=2 images=1 links=1 files=1'
yd private next
wl-copy skipped; wait_until 'skipped copy' clipboard_is skipped
status_is 'recording resumes after the next copy' 'private=off retention=0 texts=2'
wl-copy 'not skipped'; status_is 'the copy after it is recorded' 'private=off retention=0 texts=3'
show; key Delete; status_is 'the copy after it is deleted' texts=2; hide
yd toggle; panel_ready
shot 1-texts
key Return
copied 'Enter copies HTML as plain text' 'x y'
wait_until dismissed hidden
nothing_shown 2-after-copy 'panel still visible after copy'
pass 'copy closes panel'
status_is 'own offer is not recorded' 'texts=2 images=1'
wl-copy 'x y'
status_is 'same text from another owner is recorded' 'texts=3 images=1'
show; key Down; menu; key Down; key Down; key Return
copied 'formatted HTML still available' '<p><b>x</b> y</p>' --type text/html

show; key Tab; yd hide; show
shot 3-images-remembered
key Return
wait_until image bytes_is "$HOME/sample.png" --type image/png
pass 'image tab and original bytes preserved'
show; key Tab; key Return
copied 'Links tab copies the URL' 'https://example.org/demo'
show; transition key space; shot 4-preview; transition key Escape
menu; shot 5-item-menu
key Down; key Down; key Down; transition key Return; shot 6-qr
transition key Escape; menu; key Down; key Down; key Down; key Down; key Return
status_is 'item menu stars the link' 'links=1 files=1 favorites=1'
transition menu; for _ in {1..5}; do key Down; done; transition key Return
cm type 'Quarterly report'; shot 6-naming; transition key Return; shot 6-named
# Closing the panel gives up a name being typed.
transition menu; for _ in {1..5}; do key Down; done; transition key Return
cm type draft; hide
show; key Return
copied 'the panel opens without the naming box' 'https://example.org/demo'
wait_until dismissed hidden
stop_daemon
mkdir -p "$HOME/.config/yadigar"
printf ':root { --yd-accent: #ff0000; }\n' >"$HOME/.config/yadigar/theme.css"
# A pause goes on in the next process, and ends in time.
python3 -c 'import time; print("until", time.monotonic_ns() // 1000 + 3_000_000)' >"$XDG_RUNTIME_DIR/yadigar/private"
start_daemon LANGUAGE=tr
status_is 'pause after a restart' 'private=on'
show; shot 7-paused; hide
status_is 'pause ends in time' 'private=off'
status_is 'only favorites survive quit' 'texts=0 images=0 links=1 files=0 favorites=1'
show; cm type 'report quart'; key Return
copied 'a favorite is found by its name' 'https://example.org/demo'
wait_until dismissed hidden
wl-copy 'Merhaba dünya'; status_is 'new session captures' 'texts=1'
show; shot 7-turkish-red-accent
key Tab
wl-copy --type x-special/gnome-copied-files "cut
file://$HOME/Documents"
status_is 'GNOME file list' 'files=1'
key Return
copied 'history never moves files' "copy
file://$HOME/Documents" --type x-special/gnome-copied-files

ffmpeg -loglevel error -f lavfi -i color=red:size=160x120:rate=2 -t 2 -c:v mpeg4 "$HOME/clip.mp4"
wl-copy --type text/uri-list "file://$HOME/clip.mp4"
status_is 'local video' 'files=2'
show; key space; wait_until video color_is 8-video red
pass 'FFmpeg renders a video frame from the open descriptor'
key Escape; yd hide
ffmpeg -loglevel error -f lavfi -i sine=frequency=440:duration=1 "$HOME/audio.wav"
wl-copy --type text/uri-list "file://$HOME/audio.wav"
status_is 'local audio' 'files=3'
show; key space; wait_until audio color_is 9-audio wave
pass 'FFmpeg renders the synthetic audio waveform'
yd clear
status_is 'clear preserves favorites' 'texts=0 images=0 links=1 files=0 favorites=1'
key Escape; wait_until dismissed hidden
nothing_shown 10-after-clear 'stale preview left open after clear'
pass 'clearing closes a removed preview'

printf '[yadigar]\ntheme=light\nretention=15\nlanguage=en\n' >"$HOME/.config/yadigar/config.ini"
rm "$HOME/.config/yadigar/theme.css"
show; status_is 'reload config' 'retention=15'
key Tab; shot 11-light-favorites
key Tab; yd hide
seq 1 200 | wl-copy --type text/plain
status_is 'multiline text' 'texts=1'
show; transition key space; shot 12-preview-start
transition key End; shot 13-preview-end
if cmp -s "$E2E_OUT/12-preview-start.png" "$E2E_OUT/13-preview-end.png"; then fail 'preview did not scroll'; fi
pass 'keyboard scrolls long previews'
transition key Escape; menu; yd clear; status_is cleared texts=0; key Escape; wait_until dismissed hidden
nothing_shown 14-after-clear 'stale menu left open after clear'
pass 'clearing closes a removed menu'
idle_sample 'Wayland hidden after previews and clear'
buffers_released() { grep -Eq '^RssShmem:[[:space:]]+0 kB' "/proc/$daemon_pid/status"; }
wait_until 'screen buffers' buffers_released
pass 'a closed panel releases its screen buffers'
wl-copy 'opened again'; status_is 'recording without a surface' 'texts=1'
show; key Return
copied 'panel works after its buffers were released' 'opened again'
wait_until dismissed hidden
yd clear; status_is cleared texts=0

# On a narrow output the image grid must wrap, and Down must match its actual columns.
sockets=("$XDG_RUNTIME_DIR"/sway-ipc.*.sock)
[[ -S ${sockets[0]} ]] || fail 'missing isolated Sway IPC socket'
swaymsg -s "${sockets[0]}" -q output '*' resolution 360x520
wl-copy --type image/png <"$HOME/sample.png"; status_is 'compact grid first image' 'images=1'
for i in 2 3; do
  ffmpeg -loglevel error -f lavfi -i "color=c=blue:s=$((64*i))x48" -frames:v 1 "$HOME/$i.png"
  wl-copy --type image/png <"$HOME/$i.png"
  status_is "compact grid image $i" "images=$i"
done
show; transition key Tab; transition key Down; shot 15-compact
key Return
wait_until compact bytes_is "$HOME/sample.png" --type image/png
pass 'compact grid navigation matches visible rows'
wait_until dismissed hidden

# Ctrl and a digit copy that item, also when the layout has other signs there.
# CrossMacro takes a number for a key code: 4 is the key of the digit 3.
layout() { swaymsg -s "${sockets[0]}" -q input type:keyboard "$@"; }
show; key ctrl+4
wait_until number bytes_is "$HOME/2.png" --type image/png
pass 'Ctrl+3 copies the third item'
wait_until dismissed hidden
layout xkb_layout fr
show; key ctrl+4
wait_until 'French number' bytes_is "$HOME/3.png" --type image/png
pass 'Ctrl+3 copies the third item with a French layout'
wait_until dismissed hidden

# Shortcuts are Latin letters, also while another layout is active.
layout xkb_layout '"us,ru"'
layout xkb_switch_layout 1
show; key ctrl+p
status_is 'shortcut with a Russian layout' 'private=on'
key ctrl+p; status_is 'shortcut with a Russian layout again' 'private=off'
layout xkb_layout us
stop_daemon

# From right to left, the next image is on the left.
state=$HOME/.local/state/yadigar/state.ini
printf '[yadigar]\nlanguage=ar\ntab=1\n' >"$state"
start_daemon
status_is 'right-to-left start' 'images=0 links=1'
wl-copy --type image/png <"$HOME/sample.png"; status_is 'right-to-left first image' 'images=1'
wl-copy --type image/png <"$HOME/2.png"; status_is 'right-to-left second image' 'images=2'
wait_until 'own copy' bytes_is "$HOME/2.png" --type image/png
show; transition key Left; shot 15-right-to-left; key Return
wait_until 'mirrored grid' bytes_is "$HOME/sample.png" --type image/png
pass 'arrow keys follow a right-to-left grid'
stop_daemon
printf '[yadigar]\ntab=1\n' >"$state"

# Reload an original image larger than the in-memory summary, then unstar it.
start_daemon
status_is 'saved link restored' 'links=1 files=0 favorites=1'
ffmpeg -loglevel error -f lavfi -i color=c=blue:s=800x600 -frames:v 1 "$HOME/large.bmp"
wl-copy --type image/bmp <"$HOME/large.bmp"
status_is 'large image captured' 'images=1'
star_image
status_is 'large image pinned' 'favorites=2'
stop_daemon
start_daemon
status_is 'large favorite indexed' 'images=1 links=1 files=0 favorites=2'
show; key space; wait_until deferred color_is 16-deferred blue
key Return
wait_until reload bytes_is "$HOME/large.bmp" --type image/bmp
# The original owner still offers the same bytes: also wait for our copy.
wait_until dismissed hidden
star_image
status_is 'unstar keeps session image' 'images=1 links=1 files=0 favorites=1'
key Return
wait_until unstar bytes_is "$HOME/large.bmp" --type image/bmp
stop_daemon
printf '[yadigar]\nfavorites=session\n' >"$HOME/.config/yadigar/config.ini"
start_daemon
status_is 'session policy skips disk favorites' 'texts=0 images=0 links=0 files=0 favorites=0'
stop_daemon
rm "$HOME/.config/yadigar/config.ini"
start_daemon
status_is 'disk favorite still intact' 'links=1 files=0 favorites=1'

# The order of favorites is written in the background and must survive an exit.
open_tab() {
  stop_daemon
  printf '[yadigar]\ntab=%s\n' "$1" >"$HOME/.local/state/yadigar/state.ini"
  start_daemon
  wait_until restart has_status private=off
}
open_tab 0
wl-copy 'newer favorite'; status_is 'second favorite captured' 'texts=1'
show; menu; key Down; key Down; key Down; key Return
status_is 'second favorite' 'favorites=2'
terminate() { kill -TERM "$daemon_pid"; wait "$daemon_pid" || fail 'unclean end'; daemon_pid=''; }
for quit in stop_daemon terminate; do
  open_tab 4
  status_is 'favorites restored' 'favorites=2'
  wl-copy unrelated; status_is unrelated texts=2
  show; key Down; key Return; wait_until dismissed hidden
  older=$(clipboard)
  [[ $older == https://example.org/demo || $older == 'newer favorite' ]] || fail "copied '$older'"
  "$quit"
  start_daemon
  status_is 'favorites restored' 'favorites=2'
  wl-copy unrelated; status_is unrelated texts=2
  show; key Return
  copied "reused favorite stays first after $quit" "$older"
done

# Writing a large favorite takes longer than quitting, and may fail.
open_tab 1
{ printf '\x89PNG\r\n\x1a\n'; head -c 30000000 /dev/urandom; } >"$HOME/noise.png"
wl-copy --type image/png <"$HOME/noise.png"
status_is 'huge image captured' 'images=1'
vault=$HOME/.local/share/yadigar/vault-local
mv "$vault/index" "$HOME/index"; mkdir "$vault/index"
star_image
status_is 'a star that cannot be saved goes away' 'images=1 links=1 files=0 favorites=2'
wait_until 'failed write' grep -q 'could not save favorites' "$HOME/yadigar.log"
wait_until 'failed star' has_status favorites=2
shot 17-star-failed
rmdir "$vault/index"; mv "$HOME/index" "$vault/index"
: >"$HOME/yadigar.log"
hide
files_left() { (( $(find "$vault" -type f | wc -l) == $1 )); }
for quit in stop_daemon terminate; do
  star_image; "$quit"
  start_daemon
  status_is "a star survives $quit" 'images=1 links=1 files=0 favorites=3'
  show; key Return
  wait_until 'huge favorite' bytes_is "$HOME/noise.png" --type image/png
  pass 'huge favorite is complete'
  wait_until dismissed hidden
  show; key Delete
  status_is 'huge favorite deleted' 'images=0 links=1 files=0 favorites=2'
  files_left 4 || fail 'file removed while the deletion can be undone'
  shot 18-undo
  key ctrl+z
  status_is 'deletion undone' 'images=1 links=1 files=0 favorites=3'
  key Delete
  status_is 'huge favorite deleted again' 'images=0 links=1 files=0 favorites=2'
  hide
  wait_until 'deleted file' files_left 3
  wl-copy --type image/png <"$HOME/noise.png"
  status_is 'huge image captured again' 'images=1'
done

# The third row of the item menu, for items that have another way to be copied.
copy_other() { show; menu; key Down; key Down; shot "18-$1"; key Return; }
open_tab 2
wl-copy 'https://example.org/a?utm_source=x&id=7#s'; status_is 'link with tracking' links=2
copy_other clean
copied 'link copied without tracking' 'https://example.org/a?id=7#s'
wait_until dismissed hidden
open_tab 0
printf 'first \n\n  second' | wl-copy; status_is 'several lines' texts=2
copy_other one-line
copied 'lines copied as one' 'first second'
wait_until dismissed hidden
wl-copy '{"b":[1.0],"a":{}}'; status_is JSON texts=3
copy_other json
copied 'JSON copied with indentation' '{
  "b": [
    1.0
  ],
  "a": {}
}'
wait_until dismissed hidden
status_is 'other copies are not recorded' texts=3
yd clear

# Marked items are copied together, in the order of marking.
wl-copy a; status_is 'first of two' texts=2
wl-copy b; status_is 'second of two' texts=3
show; key shift+Return shift+Return; shot 18-marked; key Return
copied 'two items copied together' 'b
a'
status_is 'items copied together become a new one' texts=4
wait_until dismissed hidden
show; transition key shift+Return; transition key Escape
wl_visible || fail 'Escape closed the panel instead of the selection'
key Return
copied 'Escape gives up the selection' b
wait_until dismissed hidden
open_tab 3
files=0
for file in one two; do wl-copy --type text/uri-list "file://$HOME/$file"; status_is "file $file" "files=$((++files))"; done
show; key Down shift+Return Up shift+Return Return
printf 'file://%s\r\n' "$HOME/one" "$HOME/two" >"$HOME/list"
wait_until 'joined files' bytes_is "$HOME/list" --type text/uri-list
pass 'files copied together stay files'
status_is 'joined files' files=3
wait_until dismissed hidden
yd clear
stop_daemon

# What an application copied goes when it closes, unless the last copy is kept.
nothing_offered() { ! wl-paste --list-types >/dev/null 2>&1; }
opens() {
  wl-copy --foreground "${@:3}" <"$2" &
  owner_pid=$!
  if [[ $1 ]]; then status_is "copied from a running app ($1)" "$1"; else sleep .4; fi
}
closes() { kill "$owner_pid"; wait "$owner_pid" || :; owner_pid=''; }
stays_empty() { closes; sleep .6; nothing_offered || fail "$1"; pass "$1"; }
printf 'kept text' >"$HOME/kept.txt"; printf '<p>kept <b>html</b></p>' >"$HOME/kept.html"
{ printf '\x89PNG\r\n\x1a\n'; head -c 3000000 /dev/urandom; } >"$HOME/kept.png"
start_daemon
status_is 'keeping is off by default' texts=1
opens texts=2 "$HOME/kept.txt"
stays_empty 'the clipboard is empty after its app closed'
stop_daemon
printf '[yadigar]\nkeep_clipboard=on\n' >"$state"
start_daemon
status_is 'start with keeping on' texts=1
opens texts=2 "$HOME/kept.txt"; closes
wait_until 'kept text' bytes_is "$HOME/kept.txt" --type 'text/plain;charset=utf-8'
opens texts=3 "$HOME/kept.html" --type text/html; closes
wait_until 'kept HTML' bytes_is "$HOME/kept.html" --type text/html
copied 'HTML is kept with its text' 'kept html' --type text/plain
opens images=1 "$HOME/kept.png" --type image/png; closes
wait_until 'kept image' bytes_is "$HOME/kept.png" --type image/png
opens images=2 "$HOME/large.bmp" --type image/bmp; closes
wait_until 'kept compressed image' bytes_is "$HOME/large.bmp" --type image/bmp
opens files=1 "$HOME/list" --type text/uri-list; closes
wait_until 'kept files' bytes_is "$HOME/list" --type text/uri-list
copied 'kept files can be pasted in a file manager' "copy
file://$HOME/one
file://$HOME/two" --type x-special/gnome-copied-files
sleep 1
status_is 'a kept copy is not a new item' 'texts=3 images=2 links=1 files=1'
opens '' "$HOME/kept.txt" --type x-kde-passwordManagerHint
stays_empty 'a secret never comes back'
yd private on
opens '' "$HOME/kept.html"
stays_empty 'a copy in private mode never comes back'
yd private off
printf 'cleared' >"$HOME/kept.txt"
opens texts=4 "$HOME/kept.txt"
yd clear
stays_empty 'a cleared copy never comes back'
wl-copy 'last one'; status_is 'recording goes on' texts=2
stop_daemon

# The monitor has its own connection. Losing only that one must be visible and temporary.
python3 "$test_dir/wlproxy.py" "$WAYLAND_DISPLAY" monitor-proxy "$HOME/cut" &
proxy_pid=$!
wait_until proxy test -S "$XDG_RUNTIME_DIR/monitor-proxy"
# Compare the 360x520 output below the search field, whose caret can come and go.
below_search() { grim -g '0,135 360x385' "$HOME/$1.png"; }
same_as() { below_search after && cmp -s "$HOME/$1.png" "$HOME/after.png"; }
differs_from() { below_search after && ! cmp -s "$HOME/$1.png" "$HOME/after.png"; }
for lang in en tr; do
  start_daemon WAYLAND_DISPLAY=monitor-proxy LANGUAGE="$lang"
  status_is "$lang monitor through its own connection" "capture=$capture"
  wl-copy "before $lang"; status_is 'recorded before the loss' 'texts=2'
  show; sleep .3; below_search recording
  printf secret | wl-copy --type x-kde-passwordManagerHint
  wait_until 'secret notice' differs_from recording; shot "19-secret-$lang"
  hide; show
  wait_until 'secret notice removed' same_as recording
  pass 'panel tells once that a secret was skipped'
  touch "$HOME/cut"
  status_is 'lost monitor is reported' 'capture=unavailable'
  wait_until notice differs_from recording; shot "18-not-recording-$lang"
  pass 'panel shows that recording stopped'
  sleep 1.5
  has_status 'capture=unavailable' || fail 'recovered without a compositor'
  rm "$HOME/cut"
  status_is 'monitor reconnects' "capture=$capture"
  wait_until 'notice removed' same_as recording
  pass 'panel notice disappears'
  wl-copy "after $lang"; status_is 'recorded after reconnecting' 'texts=3'
  (( $(grep -c 'clipboard monitor stopped' "$HOME/yadigar.log") == 1 )) || fail 'expected one monitor diagnostic'
  : >"$HOME/yadigar.log"
  stop_daemon
done
# What was copied while the monitor was away is not known, so nothing returns.
printf '[yadigar]\nkeep_clipboard=on\n' >"$state"
start_daemon WAYLAND_DISPLAY=monitor-proxy
status_is 'keeping through its own connection' "capture=$capture"
printf 'before the cut' >"$HOME/kept.txt"
opens texts=2 "$HOME/kept.txt"
touch "$HOME/cut"; status_is 'monitor lost' 'capture=unavailable'
wl-copy --foreground 'during the cut' & other_pid=$!
wait_until 'unseen copy' clipboard_is 'during the cut'
wait "$owner_pid" || :
rm "$HOME/cut"; status_is 'monitor back' "capture=$capture"
owner_pid=$other_pid
stays_empty 'an older copy does not replace an unseen one'
: >"$HOME/yadigar.log"
stop_daemon
printf 'passed=%d failed=0\n' "$passed"
