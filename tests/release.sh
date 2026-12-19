#!/usr/bin/env bash
# Offline: no repository credentials, signing secrets or release requests.
source scripts/common.sh
umask 077
export CARGO_NET_OFFLINE=true LC_ALL=C
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
release=scripts/release.sh
v=$(version)
reject() {
  if "$@" >"$tmp/error" 2>&1; then fail "accepted: $*"; fi
  echo "rejected $*"
}
"$release" tag "refs/tags/v$v"
reject "$release" tag "refs/tags/v${v%.*}.$((${v##*.} + 1))"
reject "$release" tag "refs/tags/v$v-rc1"
reject "$release" tag refs/heads/main
in=$tmp/in
out=$tmp/out
mkdir -p "$in/source-all"
printf 'source\n' >"$in/source-all/yadigar-$v.tar.gz"
hash=$(sha256sum "$in/source-all/yadigar-$v.tar.gz" | cut -d' ' -f1)
for a in x86_64 aarch64; do
  deb=amd64; if [[ $a == aarch64 ]]; then deb=arm64; fi
  for t in debian13 fedora44 fedora45 tumbleweed arch appimage; do
    d=$in/$t-$a
    mkdir "$d"
    case $t in
      debian13) f=yadigar_${v}-1_$deb.deb;;
      fedora*) f=yadigar-$v-1.fc${t#fedora}.$a.rpm;;
      tumbleweed) f=yadigar-$v-1.tw.$a.rpm;;
      arch) f=yadigar-$v-1-$a.pkg.tar.zst
        sed "s/@VERSION@/$v/;s/@SHA256@/$hash/" packaging/arch/PKGBUILD.in >"$d/PKGBUILD";;
      appimage) f=yadigar-$v-$a.AppImage;;
    esac
    printf '%s\n' "$t-$a" >"$d/$f"
  done
done
for d in "$in"/*; do (cd "$d" && sha256sum -- * >receipt); done
arm=yadigar_${v}-1_arm64.deb
mv "$in/debian13-aarch64/$arm" "$tmp/$arm"
reject "$release" merge "$in" "$out"
cp "$tmp/$arm" "$in/debian13-aarch64/"
cp "$tmp/$arm" "$in/debian13-x86_64/"
reject "$release" merge "$in" "$out"
rm "$in/debian13-x86_64/$arm"
ln -sf "$tmp/$arm" "$in/debian13-aarch64/$arm"
reject "$release" merge "$in" "$out"
rm "$in/debian13-aarch64/$arm"
mv "$tmp/$arm" "$in/debian13-aarch64/$arm"
"$release" merge "$in" "$out"
[[ $(find "$out" -type f | wc -l) == 14 ]]
for file in "$out"/yadigar*; do printf 'inventory %s\n' "${file##*/}" >"$file.spdx.json"; done
(cd "$out" && sha256sum -- * >SHA256SUMS)
openssl genpkey -algorithm ED25519 -out "$tmp/key"
openssl pkey -in "$tmp/key" -pubout -out "$tmp/pub"
openssl pkeyutl -sign -rawin -inkey "$tmp/key" -in "$out/SHA256SUMS" -out "$out/SHA256SUMS.sig"
verify() { "$release" verify "$out" "$tmp/pub"; }
verify
mv "$out/$arm.spdx.json" "$tmp/sbom"
reject verify
mv "$tmp/sbom" "$out/$arm.spdx.json"
printf X | dd of="$out/$arm" conv=notrunc status=none
reject verify
cp "$in/debian13-aarch64/$arm" "$out/"
mv "$out/SHA256SUMS.sig" "$tmp/sig"
reject verify
printf 'invalid' >"$out/SHA256SUMS.sig"
reject verify
mv "$tmp/sig" "$out/SHA256SUMS.sig"
openssl genpkey -algorithm ED25519 | openssl pkey -pubout -out "$tmp/wrong"
reject "$release" verify "$out" "$tmp/wrong"
verify
echo 'Offline release checks passed'
