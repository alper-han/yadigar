#!/usr/bin/env bash
source scripts/common.sh
reject() { if "$@"; then fail "unexpected success: $*"; fi; }
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
scripts/package.sh source "$tmp/a"
scripts/package.sh source "$tmp/b"
archive=yadigar-$(version).tar.gz
cmp "$tmp/a/$archive" "$tmp/b/$archive"
scripts/verify.sh source "$tmp/a/$archive"
reject scripts/package.sh source "$tmp/a"
reject scripts/package.sh zip "$tmp"
reject scripts/verify.sh deb "$tmp/missing"
reject scripts/platform.sh other
reject env VERSION=0.0.0 scripts/package.sh source "$tmp/c"
install -m755 "$(type -P true)" "$tmp/elf"
check_elf "$tmp/elf"
check_libs "$tmp/elf"
patchelf --add-needed libyadigar-absent.so "$tmp/elf"
if (check_libs "$tmp/elf"); then exit 1; fi
printf '\0\0' | dd of="$tmp/elf" bs=1 seek=18 conv=notrunc status=none
if (check_elf "$tmp/elf"); then exit 1; fi
printf '%064d  %s\n' 0 "$tmp/a/$archive" >"$tmp/bad"
reject sha256sum -c --strict "$tmp/bad"
