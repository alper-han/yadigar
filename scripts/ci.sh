#!/usr/bin/env bash
source scripts/common.sh
case $1 in
  setup)
    [[ $arch == "${ARCH:?}" ]]
    sudo apt-get update
    sudo apt-get install -y --no-install-recommends build-essential pkg-config libglib2.0-dev-bin libgtk-4-dev libgtk4-layer-shell-dev \
      webp-pixbuf-loader librsvg2-common desktop-file-utils shellcheck patchelf dbus-daemon fonts-dejavu-core \
      sway swaybg wl-clipboard grim wayland-utils xvfb xauth xclip libxtst6 python3-xlib icu-devtools zstd x11-xkb-utils x11-apps ffmpeg weston xwayland \
      gnome-keyring libglib2.0-bin
    ffmpeg -hide_banner -protocols | grep -Ex '[[:space:]]+fd'
    rustup toolchain install "$TOOLCHAIN" --profile minimal --component clippy,rustfmt
    export RUSTUP_TOOLCHAIN=$TOOLCHAIN
    rustc -vV | grep -Fx "host: $arch-unknown-linux-gnu"
    echo "RUSTUP_TOOLCHAIN=$TOOLCHAIN" >>"$GITHUB_ENV"
    { rustc -vV; jq -r .images.ubuntu2604 packaging/inputs.lock; sha256sum Cargo.{toml,lock} build.rs scripts/*.sh; } | sha256sum | awk '{print "key=" $1}' >>"$GITHUB_OUTPUT";;
  quality)
    for tool in actionlint cargo-deny cargo-machete; do scripts/tool.sh "$tool" "$RUNNER_TEMP/bin"; done
    export PATH="$RUNNER_TEMP/bin:$PATH"
    cargo fmt --check
    cargo clippy --locked --all-targets -- -D warnings
    cargo machete
    cargo deny --locked check advisories bans licenses sources
    shellcheck -x tests/*.sh scripts/*.sh data/runtime.sh packaging/appimage/{*.sh,AppRun}
    actionlint
    desktop-file-validate data/*.desktop
    tests/packaging.sh
    tests/release.sh;;
  native|msrv)
    cargo test --locked
    if [[ $1 == msrv ]]; then exit 0; fi
    scripts/tool.sh crossmacro "$RUNNER_TEMP/bin"
    export PATH="$RUNNER_TEMP/bin:$PATH"
    cargo build --locked
    check_elf target/debug/yadigar
    stage=$(mktemp -d)
    trap 'rm -rf "$stage"' EXIT
    scripts/install.sh target/debug/yadigar "$stage" /usr
    for check in runtime e2e x11 keyring; do
      YADIGAR_E2E_OUT="$RUNNER_TEMP/screens/$check" "tests/$check.sh" "$stage/usr/bin/yadigar"
    done;;
  *) exit 2;;
esac
