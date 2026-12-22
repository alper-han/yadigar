#!/usr/bin/env bash
# Encrypted favorites with a real Secret Service: tests/keyring.sh [path/to/yadigar]
set -euo pipefail
# shellcheck source=tests/session.sh
source "$(dirname "$0")/session.sh"
isolate wayland "$@"
start_sway

data=$HOME/.local/share/yadigar
key_file=$HOME/.local/state/yadigar/favorites.key
secrets() {
  gdbus call --session --dest org.freedesktop.secrets --object-path /org/freedesktop/secrets \
    --method "org.freedesktop.Secret.Service.$1" "${@:2}"
}
our_keys() { secrets SearchItems "{'application': 'io.github.alper_han.yadigar'}"; }
no_key_stored() { [[ $(our_keys) == '(@ao [], @ao [])' ]]; }
# Unlock the login keyring like PAM does; the first call also creates it.
unlock() {
  python3 - "$XDG_RUNTIME_DIR/keyring/control" <<'EOF' || fail 'keyring did not unlock'
import socket, struct, sys
with socket.socket(socket.AF_UNIX) as control:
    control.connect(sys.argv[1])
    control.sendall(b'\0' + struct.pack('>III', 16, 1, 4) + b'test')
    sys.exit(struct.unpack('>II', control.recv(8, socket.MSG_WAITALL)) != (8, 0))
EOF
}
start_keyring() {
  gnome-keyring-daemon --foreground --components=secrets >"$HOME/keyring.log" 2>&1 &
  keyring_pid=$!
  wait_until 'secret service' secrets ReadAlias default >/dev/null 2>&1
  unlock
}
stop_keyring() {
  kill -CONT "$keyring_pid"; kill "$keyring_pid"; wait "$keyring_pid" || true
  keyring_pid=''
  rm -rf "$XDG_RUNTIME_DIR/keyring"
}
# GNOME Keyring only exports a new login keyring after its next start.
create_keyring() { start_keyring; stop_keyring; }
# It does not announce an unlock at login; Yadigar looks again when opened.
reopen() { show; hide; }
star() {
  printf '%s' "$1" | wl-copy --type 'text/plain;charset=utf-8'
  status_is "captured: $1" "texts=$2"
  show; key Shift+F10; key Down Down Down Return
  status_is "starred: $1" "favorites=$3"
  hide
}
# The Favorites tab is remembered, but starring needs the Texts tab.
favorites_shot() {
  show; key Shift+Tab; sleep .3; shot "$1"; key Tab; sleep .1; hide
}
vault_sums() { find "$data/vault-$1" -type f -exec sha256sum {} + | sort; }
# No favorite, in clear or as a digest, may appear in any name or file.
nothing_readable() {
  local text digest
  for text in "$@"; do
    digest=$(printf 'text/plain;charset=utf-8\0%s' "$text" | sha256sum | cut -d' ' -f1)
    if grep -rlaF -e "$text" -e "$digest" "$data" "$HOME/.local/state/yadigar"; then fail "readable: $text"; fi
    if find "$data" -name "*$digest*" | grep .; then fail "digest used as name: $text"; fi
  done
  pass 'saved favorites are not readable'
}

create_keyring
# Without any keyring everything works, with a key file and a notice.
start_daemon LANGUAGE=tr
status_is 'no keyring' 'protection=basic'
[[ ! -e $key_file && ! -e $data ]] || fail 'files created before the first favorite'
star 'basic secret' 1 1
wait_until 'saved favorite' test -s "$data/vault-local/index"
[[ $(stat -c %a "$key_file") == 600 && $(stat -c %s "$key_file") == 32 ]] || fail 'key file'
[[ $(stat -c %a "$data" "$data/vault-local" | sort -u) == 700 ]] || fail 'vault mode'
nothing_readable 'basic secret'
favorites_shot 1-basic
if cat "/proc/$daemon_pid/environ" "/proc/$daemon_pid/maps" >/dev/null 2>&1; then fail 'daemon memory is accessible'; fi
pass 'other programs cannot inspect the daemon'

# A keyring that appears later is used without a restart.
start_keyring
reopen
status_is 'keyring found while running' 'protection=keyring'
star 'strong secret' 2 2
wait_until 'keyring vault' test -s "$data/vault-keyring/index"
nothing_readable 'basic secret' 'strong secret'

secrets Lock "['/org/freedesktop/secrets/collection/login']" >/dev/null
status_is 'locking hides its favorites' 'favorites=1 protection=hidden'
favorites_shot 2-hidden
sums=$(vault_sums keyring)
star 'while locked' 2 2
[[ $(vault_sums keyring) == "$sums" ]] || fail 'locked vault changed'
unlock
reopen
status_is 'unlocking brings them back' 'favorites=3 protection=keyring'

# Without its key the open vault would be unreadable after the next start.
our_key() { our_keys | grep -o "/org/[^']*"; }
gdbus call --session --dest org.freedesktop.secrets --object-path "$(our_key)" \
  --method org.freedesktop.Secret.Item.Delete >/dev/null
reopen
wait_until 'deleted key' our_key >/dev/null
pass 'a key deleted while running is stored again'
star 'after deleting the key' 4 4

stop_keyring
status_is 'stopping the service hides its favorites' 'favorites=2 protection=hidden'
stop_daemon
start_daemon
status_is 'start without the service' 'favorites=2 protection=hidden'
start_keyring
reopen
status_is 'service returns' 'favorites=4 protection=keyring'

# All favorites in one file, encrypted with a password.
backup=$HOME/favorites.ydb
answer() {
  local want=$1 rc=0 text
  shift
  text=$(yd "$@" 2>&1) || rc=$?
  [[ $text == "$want" ]] || fail "$1: expected '$want', got '$text'"
  pass "$1: $want"
  return "$rc"
}
refused() { if answer "$@"; then fail "$2 succeeded"; fi; }
printf 'päss word\n' | answer "Saved 4 favorites to $backup" backup "$backup"
[[ $(stat -c %a "$backup") == 600 ]] || fail 'backup mode'
if grep -aF -e secret -e locked -e text/plain "$backup"; then fail 'readable backup'; fi
sum=$(sha256sum "$backup")
printf 'other\n' | refused 'yadigar: File exists (os error 17)' backup "$backup"
[[ $(sha256sum "$backup") == "$sum" ]] || fail 'backup replaced'
printf '\n' | refused 'yadigar: empty password' backup "$HOME/other.ydb"
secrets Lock "['/org/freedesktop/secrets/collection/login']" >/dev/null
status_is 'locked again' 'favorites=2 protection=hidden'
for command in backup restore; do
  printf 'päss word\n' | refused 'yadigar: some favorites wait for the keyring; unlock it and try again' "$command" "$HOME/other.ydb"
done
[[ ! -e $HOME/other.ydb ]] || fail 'file of a refused backup'
unlock; reopen
status_is 'unlocked again' 'favorites=4 protection=keyring'
# A terminal asks twice, shows nothing, and the path may be relative.
(cd "$HOME" && timeout 10 python3 - "$bin" <<'EOF') || fail 'password from a terminal'
import os, pty, sys, termios

def ask(answers):
    pid, terminal = pty.fork()
    if pid == 0:
        os.execv(sys.argv[1], [sys.argv[1], 'backup', 'typed.ydb'])
    shown = b''
    while True:
        try:
            data = os.read(terminal, 1024)
        except OSError:
            break
        if not data:
            break
        shown += data
        if answers and shown.endswith((b'Password: ', b'Repeat: ')):
            os.write(terminal, answers.pop(0))
    code = os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1])
    assert termios.tcgetattr(terminal)[3] & (termios.ECHO | termios.ISIG) == termios.ECHO | termios.ISIG
    return code, shown.decode()

code, shown = ask([b'typed-pass\n', b'typed-pasS\n'])
assert code == 1 and 'the passwords differ' in shown and not os.path.exists('typed.ydb'), shown
code, shown = ask([b'typed-pass\n', b'typed\x03'])
assert code == 1 and 'yadigar: cancelled' in shown and not os.path.exists('typed.ydb'), shown
code, shown = ask([b'typed-pass\n', b'typed-pass\n'])
assert code == 0 and f'Saved 4 favorites to {os.getcwd()}/typed.ydb' in shown, shown
assert 'typed-pass' not in shown, shown
EOF
pass 'a terminal asks for the password without showing it'
printf typed-pass | answer 'Restored 0 favorites; 4 were already there' restore "$HOME/typed.ydb"

# A service that owns its name but never answers must not delay anything.
stop_daemon
kill -STOP "$keyring_pid"
start_daemon
status_is 'frozen service: started' 'favorites=2 protection=pending'
printf 'not delayed' | wl-copy; status_is 'frozen service: recording' 'texts=3'
before=${EPOCHREALTIME/./}
show
(( ${EPOCHREALTIME/./} - before < 2000000 )) || fail 'panel waited for the keyring'
pass 'frozen service: panel opens'
hide
status_is 'frozen service: basic protection' 'favorites=2 protection=hidden'
kill -CONT "$keyring_pid"
reopen
status_is 'thawed service' 'favorites=4 protection=keyring'

# Losing the key must neither replace it nor touch what it protects.
stop_daemon
stop_keyring
rm -r "$HOME/.local/share/keyrings"
create_keyring
start_keyring
sums=$(vault_sums keyring)
start_daemon
status_is 'lost key' 'favorites=2 protection=lost'
favorites_shot 3-lost
star 'after the loss' 3 3
[[ $(vault_sums keyring) == "$sums" ]] || fail 'vault with a lost key changed'
no_key_stored || fail 'lost key replaced'
pass 'lost key is not replaced'
stop_daemon
mv "$key_file" "$HOME/saved.key"
sums=$(vault_sums local)
start_daemon
status_is 'lost key file' 'favorites=0 protection=lost'
[[ ! -e $key_file && $(vault_sums local) == "$sums" ]] || fail 'key file replaced'
stop_daemon
mv "$HOME/saved.key" "$key_file"

# Favorites return from the backup when everything else is lost.
new_keyring() { stop_keyring; rm -r "$HOME/.local/share/keyrings"; create_keyring; start_keyring; }
rm -r "$data" "$key_file"
new_keyring
start_daemon
status_is 'everything lost' 'favorites=0 protection=keyring'
printf 'pass word\n' | refused 'yadigar: wrong password or damaged file' restore "$backup"
head -c -1 "$backup" >"$HOME/cut.ydb"
printf 'päss word\n' | refused 'yadigar: wrong password or damaged file' restore "$HOME/cut.ydb"
status_is 'nothing restored' 'texts=0 images=0 links=0 files=0 favorites=0'
printf 'päss word\n' | answer 'Restored 4 favorites' restore "$backup"
status_is 'all restored' 'texts=4 images=0 links=0 files=0 favorites=4 protection=keyring'
printf 'päss word\n' | answer 'Restored 0 favorites; 4 were already there' restore "$backup"
stop_daemon
nothing_readable 'basic secret' 'strong secret' 'while locked'
start_daemon
status_is 'restored favorites are saved' 'favorites=4 protection=keyring'
show; cm type strong; key Return
copied 'restored favorite has its content' 'strong secret'
stop_daemon
new_keyring

# The session policy never creates or reads a vault or a key.
rm -r "$data"
mkdir -p "$HOME/.config/yadigar"
printf '[yadigar]\nfavorites=session\n' >"$HOME/.config/yadigar/config.ini"
start_daemon
status_is 'session policy' 'favorites=0 protection=session'
star 'session secret' 1 1
printf 'päss word\n' | refused 'yadigar: favorites are kept for this session only' backup "$HOME/other.ydb"
stop_daemon
[[ ! -e $data && ! -e $key_file ]] || fail 'session policy wrote favorites'
no_key_stored || fail 'session policy used the keyring'
pass 'session policy leaves no trace'
stop_keyring
printf 'passed=%d failed=0\n' "$passed"
