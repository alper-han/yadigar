#!/usr/bin/env bash
source scripts/common.sh
[[ $# == 1 ]]
target=$1
jq -e --arg t "$target" --arg a "$arch" 'any(.[]; .target==$t and .arch==$a)' packaging/targets.json >/dev/null || fail 'unknown target'
engine=${CONTAINER_ENGINE:-podman}
if [[ ${GITHUB_ACTIONS:-} == true ]]; then engine=docker; fi
[[ $engine == podman || $engine == docker ]] || fail 'unknown engine'
if [[ $engine == podman ]]; then [[ $(podman info --format '{{.Host.Security.Rootless}}') == true ]]; fi
v=$(version)
export VERSION=$v TARGET=$target STABLE=${STABLE:-$(jq -er .stable packaging/inputs.lock)}
export SUITE=${SUITE:-packages} BACKEND=${BACKEND:-wayland}
[[ $STABLE == "$(jq -er .stable packaging/inputs.lock)" ]]
if [[ -z ${SOURCE_DATE_EPOCH:-} ]]; then SOURCE_DATE_EPOCH=$(git show -s --format=%ct HEAD); fi
export SOURCE_DATE_EPOCH
tmp=$(mktemp -d)
out=$PWD/target/dist/$target/$arch
mkdir -p "$out"
[[ -z $(ls -A "$out") ]] || fail 'non-empty output directory'
ids=()
containers=()
cleanup() {
  if (( ${#containers[@]} )); then "$engine" rm -f "${containers[@]}" >/dev/null || :; fi
  if (( ${#ids[@]} )); then "$engine" rmi "${ids[@]}" >/dev/null || :; fi
  rm -rf "$tmp"
}
trap cleanup EXIT
archive=yadigar-$v.tar.gz
if [[ -n ${SOURCE_ARCHIVE:-} ]]; then cp "$SOURCE_ARCHIVE" "$tmp/$archive"; else scripts/package.sh source "$tmp"; fi
scripts/verify.sh source "$tmp/$archive"
mkdir "$tmp/check"
cp -r tests scripts "$tmp/check/"
get_image() {
  if [[ $1 == arch* && $arch == aarch64 ]]; then
    if [[ -z ${alarm:-} ]]; then
      fetch .alarm.rootfs "$tmp/rootfs.tar.gz"
      fetch .alarm.signature "$tmp/rootfs.sig"
      mkdir -m700 "$tmp/keys"
      fpr=$(jq -er .alarm.fingerprint packaging/inputs.lock)
      curl -fsSL --retry 3 "https://keyserver.ubuntu.com/pks/lookup?op=get&search=0x$fpr" | gpg --homedir "$tmp/keys" --dearmor >"$tmp/keys/key.gpg"
      gpgv --homedir "$tmp/keys" --keyring "$tmp/keys/key.gpg" --status-fd 1 "$tmp/rootfs.sig" "$tmp/rootfs.tar.gz" | grep -F "VALIDSIG $fpr "
      alarm=$("$engine" import "$tmp/rootfs.tar.gz")
      ids+=("$alarm")
    fi
    image=$alarm
  else
    image=$(jq -er --arg os "$1" '.images[$os]' packaging/inputs.lock)
    "$engine" pull "$image" >/dev/null
  fi
}
# Commit the fetched dependencies, never a bind mount. Offline steps start a new namespace.
setup() {
  local name=yadigar-${tmp##*.}-${#containers[@]}
  local -a security=()
  if [[ $1 == arch && $arch == aarch64 ]]; then
    # The ARM rootfs applies Landlock before pacman sets no_new_privs.
    # Set it at container start so the download sandbox needs no extra privileges.
    security+=(--security-opt=no-new-privileges)
  fi
  name=${name,,}
  containers+=("$name")
  "$engine" run -i --name "$name" "${security[@]}" "${mounts[@]}" -e YADIGAR_CONTAINER=1 -e SOURCE_ARCHIVE="/input/$archive" -e STABLE -e SUITE "$image" bash -s -- "$@" <scripts/container.sh
  if [[ $1 == debian12 && $2 == build && ! -e $cache ]]; then
    "$engine" cp "$name:/home/tester/gtk.tar" "$cache"
  fi
  image=$("$engine" commit "$name")
  ids=("$image" "${ids[@]}")
  "$engine" rm "$name" >/dev/null
  containers=()
}
case $target in
  debian13|ubuntu2604) format=deb;;
  fedora*|tumbleweed) format=rpm;;
  *) format=$target;;
esac
os=$target
mounts=(-v "$tmp/$archive:/input/$archive:ro")
if [[ $target == appimage ]]; then
  os=debian12
  mounts+=(-v "$PWD/packaging/appimage:/recipe:ro")
  key=$(sha256sum packaging/inputs.lock packaging/appimage/*.sh scripts/{container,tool}.sh | sha256sum | cut -d' ' -f1)
  cache=$PWD/target/gtk/$arch-$key.tar
  mkdir -p target/gtk
  if [[ -f $cache ]]; then mounts+=(-v "$cache:/input/gtk.tar:ro"); fi
fi
get_image "$os"
setup "$os" build
builder=yadigar-build-${tmp##*.}
builder=${builder,,}
containers+=("$builder")
"$engine" run -i --name "$builder" --network none --user tester -w /home/tester/work "${mounts[@]}" -e HOME=/home/tester -e VERSION -e TARGET -e SOURCE_DATE_EPOCH -e SOURCE_ARCHIVE="/input/$archive" -e CARGO_BUILD_JOBS=2 -e CARGO_INCREMENTAL=0 "$image" bash -es -- "$format" <<'BUILD'
  export PATH="$HOME/.cargo/bin:$PATH"
  if [[ $1 == appimage ]]; then source packaging/appimage/env.sh; fi
  pkg-config --modversion gtk4 | sed "s/^/GTK /"
  if [[ $TARGET == ubuntu2604 ]]; then cargo test --frozen; fi
  scripts/package.sh "$1" "$HOME/out"
BUILD
"$engine" cp "$builder:/home/tester/out/." "$out/"
"$engine" rm "$builder" >/dev/null
containers=()
files=("$out"/yadigar*)
[[ ${#files[@]} == 1 && -s ${files[0]} ]]
file=/input/${files[0]##*/}
oses=("$target")
case $target in
  debian13) oses+=(ubuntu2604);;
  appimage) oses=(debian12 ubuntu2404 debian13 ubuntu2604);;
esac
scripts/tool.sh crossmacro "$tmp/bin"
for os in "${oses[@]}"; do
  echo "Checking $os $arch $file"
  base=$os
  if [[ $os == arch ]]; then base=archbase; fi
  get_image "$base"
  mounts=(-v "${files[0]}:$file:ro")
  setup "$os" install "$format" "$file"
  for phase in minimum gui; do
    if [[ $phase == gui ]]; then
      setup "$os" gui "$format"
      mounts+=(-v "$tmp/bin/crossmacro:/usr/local/bin/crossmacro:ro")
    fi
    name=check-${tmp##*.}
    name=${name,,}
    containers+=("$name")
    if ! "$engine" run --name "$name" --network none --user tester -w /check -e YADIGAR_CONTAINER=1 -e HOME=/home/tester -e VERSION -e SUITE -e BACKEND -e PHASE="$phase" -e YADIGAR_E2E_OUT=/home/tester/screens "${mounts[@]}" -v "$tmp/check:/check:ro" "$image" scripts/verify.sh "$format" "$file"; then
      if [[ -n ${RUNNER_TEMP:-} && $phase == gui ]]; then
        mkdir -p "$RUNNER_TEMP/screens"
        "$engine" cp "$name:/home/tester/screens/." "$RUNNER_TEMP/screens/" || echo 'No synthetic screenshots available'
      fi
      fail "$os $phase verification failed"
    fi
    "$engine" rm "$name" >/dev/null
    containers=()
  done
  if [[ $format != appimage ]]; then
    "$engine" run --rm -i --network none -e YADIGAR_CONTAINER=1 "$image" bash -s -- "$os" remove <scripts/container.sh
  fi
done
sha256sum "${files[0]}"
