#!/usr/bin/env bash
# tests/soak.sh [binary] [wayland|x11] [rounds]
set -euo pipefail
# shellcheck source=tests/session.sh
source "$(dirname "$0")/session.sh"
backend=${2:-wayland}
rounds=${3:-12}
[[ $rounds =~ ^[1-9][0-9]*$ ]] || fail 'expected a positive round count'
[[ $backend == wayland || $backend == x11 ]] || fail 'expected wayland or x11'
isolate "$backend" "$@"

if [[ $backend == wayland ]]; then
  start_sway
  shell=layer
else
  [[ -n ${DISPLAY:-} ]] || fail 'Xvfb display missing'
  capture=x11
  shell=window
fi

# Own and reap the publishers rather than daemonizing thousands of clients.
offer() {
  local old=${owner_pid:-}
  if [[ $backend == wayland ]]; then
    wl-copy --foreground --type "${2:-text/plain}" <"$1" &
  else
    xclip -quiet -selection clipboard -target "${2:-UTF8_STRING}" <"$1" 2>/dev/null &
  fi
  owner_pid=$!
  if [[ -n $old ]]; then wait "$old" || true; fi
}

sample() {
  printf '%s round=%s phase=%s elapsed=%ss ' "$backend" "$round" "$1" "$SECONDS"
  awk '/^(VmRSS|RssAnon|VmHWM):/ {printf "%s%dKiB ", $1,$2} /^Threads:/ {print "threads=" $2}' "/proc/$daemon_pid/status"
}

# Use the same inputs each round: sample at the same point after every clear.
# Random text does not compress, so that every item counts in full.
cd "$HOME"
head -c 25165824 /dev/urandom | base64 -w0 >large
ffmpeg -loglevel error -f lavfi -i testsrc2=size=960x540:rate=5 -frames:v 40 frame-%02d.png
start_daemon YADIGAR_BACKEND="$backend"
status_is 'empty session' "capture=$capture shell=$shell private=off retention=0 texts=0 images=0 links=0 files=0 favorites=0"
round=0
sample start
printf y >>large
offer large
sleep 0.6
truncate -s 33554432 large
printf 'https://example.org/barrier' >link.txt
offer link.txt
status_is '32 MiB + 1 rejected; next offer accepted' 'texts=0 images=0 links=1'
yd clear

warm=0
late=0
for ((round=1; round<=rounds; round++)); do
  for ((i=1; i<=16; i++)); do
    printf '%02d' "$i" | dd of=large conv=notrunc status=none
    offer large
    status_is "32 MiB item $i" "texts=$i"
  done
  sample full
  offer link.txt
  status_is 'byte cap evicts oldest' 'texts=15 images=0 links=1'
  yd clear
  # During a burst the transfer gate may skip offers. Check saturation, not
  # one-to-one delivery, then verify that the next distinct kind displaces one.
  for ((i=1; i<=900; i++)); do
    if (( i == 821 )); then
      status_is 'count cap' 'texts=750'
      printf 'selected note %d' "$round" >marker
      offer marker; wait_until marker bytes_is marker
      show
    fi
    printf 'note %04d\n%04096d' "$i" "$round" >note
    offer note
    sleep 0.008
  done
  offer link.txt
  status_is 'count cap with visible panel' 'texts=749 images=0 links=1'
  key space; key Return
  wait_until selection bytes_is marker
  wait_until dismissed hidden
  pass 'selection survives eviction'
  yd clear
  show; key Tab
  images=0
  for frame in frame-*.png; do
    offer "$frame" image/png
    images=$((images + 1))
    status_is "$frame" "images=$images" >/dev/null
  done
  status_is 'image grid' 'texts=0 images=40 links=0'
  key space; sleep 0.25; sample preview
  yd clear
  key Shift+Tab
  sleep 0.1
  yd hide
  wait_until dismissed hidden
  yd private on; offer note; wait_until private bytes_is note; yd private off
  status_is 'empty after clear and private offer' 'texts=0 images=0 links=0 files=0 favorites=0'
  sleep 0.25
  sample cleared
  if (( rounds >= 12 )); then
    anon=$(awk '/^RssAnon:/ {print $2}' "/proc/$daemon_pid/status")
    [[ -n $anon ]] || fail 'kernel does not report RssAnon'
    if (( round >= 5 && round <= 8 )); then warm=$((warm + anon)); fi
    if (( round > rounds - 4 )); then late=$((late + anon)); fi
  fi
done
if (( rounds >= 12 )); then
  printf '%s cleared anonymous growth: %d KiB\n' "$backend" "$(((late - warm) / 4))"
  (( late - warm <= 4 * 32768 )) || fail 'post-warmup growth exceeds one maximum-size payload'
  pass 'cleared memory within budget'
fi
idle_sample "$backend after load"
stop_daemon
printf '%s: rounds=%d passed=%d failed=0\n' "$backend" "$rounds" "$passed"
