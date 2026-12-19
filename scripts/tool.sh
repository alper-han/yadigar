#!/usr/bin/env bash
source scripts/common.sh
[[ $# == 2 ]]
mkdir -p "$2"
out=$(realpath "$2")
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
case $1 in
  crossmacro)
    # Extract just the self-contained CLI. Never install the daemon or device rules.
    fetch ".tools.crossmacro.$arch" "$tmp/tool.deb"
    ar p "$tmp/tool.deb" data.tar.zst | tar --zstd -xOf - ./usr/lib/crossmacro/CrossMacro.UI >"$tmp/crossmacro"
    check_elf "$tmp/crossmacro"
    install -m755 "$tmp/crossmacro" "$out/crossmacro";;
  rustup|appimagetool|type2-runtime)
    fetch ".tools[\"$1\"].$arch" "$tmp/tool"
    install -m755 "$tmp/tool" "$out/${1/rustup/rustup-init}";;
  cargo-machete|cargo-deny|actionlint|syft)
    fetch ".tools[\"$1\"].$arch" "$tmp/tool.tar.gz"
    tar -xzf "$tmp/tool.tar.gz" -C "$tmp"
    install -m755 "$(find "$tmp" -name "$1" -type f)" "$out/$1";;
  *) fail 'unknown tool';;
esac
