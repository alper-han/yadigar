#!/usr/bin/env bash
set -euo pipefail
# shellcheck source=tests/session.sh
source "$(dirname "$0")/session.sh"
[[ $2 == wayland || $2 == x11 ]] || exit 2
if (( $# == 2 )); then
  for size in 360x520 default 2560x1440; do bash "$0" "$1" "$2" "$size"; done
  exit 0
fi
backend=$2
screen=$3
if [[ $screen == default ]]; then screen=''; fi
isolate "$backend" "$@"
cd "$HOME"
if [[ $backend == wayland ]]; then start_sway; else cm move abs 8 8; fi
mkdir -p .config/yadigar
config=.config/yadigar/config.ini
case $3 in
  360x520) printf '[yadigar]\nlanguage=tr\ntheme=light\n' >"$config";;
  2560x1440) printf '[yadigar]\nlanguage=en\ntheme=dark\n' >"$config";;
esac
start_daemon YADIGAR_BACKEND="$backend"
status_is empty 'texts=0 images=0 links=0 files=0 favorites=0'
show; yd hide; wait_until warmup hidden
# The first field of /proc/uptime is monotonic, but too coarse for short CLI calls.
PYTHONPATH="$test_dir" python3 -B - "$bin" "$daemon_pid" "$backend" "$3" <<'PY'
import os, platform, statistics, subprocess, sys, time
binary, pid, backend, size = sys.argv[1:]
if backend == 'x11':
    import xwindows
    server = xwindows.connect()
base = f'/proc/{pid}'
label = f'metrics {platform.machine()} {backend} {size}'
def ticks():
    with open(base+'/stat') as f:
        return sum(map(int, f.read().split()[13:15]))
def memory():
    with open(base+'/status') as f:
        return ' '.join(k+'='+v.strip() for line in f for k,v in [line.split(':',1)] if k in ('VmRSS','RssAnon','VmHWM','Threads'))
def run(*args):
    return subprocess.run(args, stdout=subprocess.PIPE, timeout=5, check=True).stdout

def visible():
    if backend == 'x11':
        return xwindows.panel(server.screen().root) is not None
    _, shape, _, pixels = run('grim','-t','ppm','-').split(b'\n',3)
    w,h = map(int,shape.split())
    i = 3*((h//2)*w+w//2)
    return any(pixels[i:i+3])
rate = int(run('getconf','CLK_TCK'))
latency = {'status':[], 'toggle':[]}
for phase in ('idle','load'):
    start, before = time.monotonic(), ticks()
    if phase == 'idle': time.sleep(1)
    else:
        for i in range(100):
            for want in (True,False):
                for command in ('status','toggle'):
                    then = time.monotonic_ns()
                    run(binary,command)
                    latency[command].append((time.monotonic_ns()-then)/1e6)
                end = time.monotonic()+10
                while visible() != want:
                    if time.monotonic() >= end: raise TimeoutError((i,want))
                    time.sleep(.05)
    dt, delta = time.monotonic()-start, ticks()-before
    print(label,phase,f'{dt:.3f}s ticks={delta} cpu={100*delta/rate/dt:.2f}%',memory())
for name, samples in latency.items():
    print(label,name,f'median={statistics.median(samples):.3f}ms p95={sorted(samples)[189]:.3f}ms')
PY
offer_file() {
  if [[ $backend == wayland ]]; then wl-copy --type text/plain <"$1"; else xclip -selection clipboard -target UTF8_STRING <"$1"; fi
}
star() {
  show
  if [[ $backend == wayland ]]; then
    key Shift+F10
  else
    click 352 220 right
  fi
  key Down; key Down; key Down; key Return
  status_is pinned "favorites=$1"
  yd hide; wait_until hidden hidden
}
printf 'hızlı örnek' >selected
offer_file selected; status_is control texts=1
printf 'second text' >other
offer_file other; status_is second texts=2
show; cm type hizli; key Return
wait_until search bytes_is selected
wait_until hidden hidden
yd clear
status_is cleared texts=0
printf 'metrics %s %s %s cleared ' "$(uname -m)" "$backend" "$3"
awk '/^(VmRSS|RssAnon|VmHWM|Threads):/ {printf "%s%s ",$1,$2} END {print ""}' "/proc/$daemon_pid/status"
if [[ $3 == default ]]; then
  for n in {1..5}; do
    head -c 33554432 /dev/zero | tr '\0' x >"item$n"
    printf 'unique%s ' "$n" | dd of="item$n" conv=notrunc status=none
    offer_file "item$n"; status_is recorded "texts=$n"; star "$n"
  done
  stop_daemon
  start_daemon YADIGAR_BACKEND="$backend"
  status_is restored favorites=5
  for n in {1..5}; do
    show; cm type "unique$n"; key Return
    wait_until hidden hidden
    wait_until "32 MiB original $n" bytes_is "item$n"
  done
  stop_daemon
  printf '[yadigar]\nfavorites=session\n' >"$config"
  start_daemon YADIGAR_BACKEND="$backend"
  status_is temporary favorites=0
  offer_file selected; status_is session texts=1; star 1
  stop_daemon
  start_daemon YADIGAR_BACKEND="$backend"
  status_is forgotten 'texts=0 images=0 links=0 files=0 favorites=0'
fi
stop_daemon
printf 'passed=%d failed=0\n' "$passed"
