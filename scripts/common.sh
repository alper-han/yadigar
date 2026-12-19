#!/usr/bin/env bash
set -euo pipefail
export LC_ALL=C.UTF-8 TZ=UTC
fail() { printf 'yadigar: %s\n' "$*" >&2; exit 1; }
arch=$(uname -m)
case $arch in
  x86_64) debarch=amd64; machine='Advanced Micro Devices X86-64';;
  aarch64) debarch=arm64; machine=AArch64;;
  *) fail "unsupported architecture: $arch";;
esac
export arch debarch
version() {
  cargo metadata --locked --no-deps --format-version 1 | jq -er '
    [.packages[]|select(.name=="yadigar")]|select(length==1)|.[0].version|select(test("^[0-9]+[.][0-9]+[.][0-9]+$"))'
}
check_elf() {
  readelf -h "$1" | grep -F "Machine:" | grep -F "$machine" >/dev/null || fail "wrong architecture: $1"
}
check_libs() {
  local libs
  libs=$(ldd "$1") && [[ $libs != *'not found'* ]] || fail "unresolved dependencies: $libs"
}
fetch() {
  local url hash
  url=$(jq -er "$1.url" packaging/inputs.lock)
  hash=$(jq -er "$1.sha256" packaging/inputs.lock)
  curl --proto '=https' --proto-redir '=https' --retry 3 --retry-max-time 90 -fsSL "$url" -o "$2"
  printf '%s  %s\n' "$hash" "$2" | sha256sum -c --strict -
}
