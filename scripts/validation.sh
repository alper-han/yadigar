#!/usr/bin/env bash
source scripts/common.sh
[[ $arch == "${ARCH:?}" ]]
name=$SUITE-$TARGET-$ARCH${BACKEND:+-$BACKEND}
log=$RUNNER_TEMP/$name.log
report=$RUNNER_TEMP/$name.md
summary() {
  local rc=$? result=passed
  if (( rc )); then result="FAILED (exit $rc at $phase)"; fi
  {
    printf '### %s: %s (%ss)\n\n' "$name" "$result" "$SECONDS"
    awk '/^Checking [a-z0-9]+ (x86_64|aarch64) / || /^rustc [0-9]/ || /^host: / || /^GTK / || /^capture=/ || /^ok   .*capture=/ || /^passed=/ || /failed=0$/ || /^FAIL / || /^metrics / || /^manual-required/ || /cleared anonymous growth:/ {print "    " $0}' "$log"
    if (( rc )); then
      awk '/^(FAIL |FAILED|error[:[]|Error:|E: |yadigar: |fatal: |test result: FAILED|.*: error while loading shared libraries:)/ {
        print "    " substr($0,1,240)
      }' "$log" | tail -5
    fi
  } | tee "$report" >>"$GITHUB_STEP_SUMMARY"
}
phase=platform
touch "$log"
trap summary EXIT
scripts/platform.sh "$TARGET" 2>&1 | tee "$log"
if [[ $SUITE == desktop ]]; then
  phase=protocols
  for protocol in ext-data-control wlr-data-control x11 focus-only; do
    if ! grep -Fq "capture=$protocol " "$log"; then
      echo "FAIL missing capture=$protocol" | tee -a "$log"
      exit 1
    fi
  done
  phase=msrv
  TOOLCHAIN=1.95.0 scripts/ci.sh setup 2>&1 | tee -a "$log"
  rustc +1.95.0 -vV | tee -a "$log"
  RUSTUP_TOOLCHAIN=1.95.0 scripts/ci.sh msrv 2>&1 | tee -a "$log"
  phase=systemd
  sudo apt-get install -y --no-install-recommends ./target/dist/debian13/"$arch"/*.deb 2>&1 | tee -a "$log"
  sudo env YADIGAR_DISPOSABLE_VM=1 tests/systemd.sh 2>&1 | tee -a "$log"
  phase=desktops
  scripts/tool.sh crossmacro "$RUNNER_TEMP/bin"
  export PATH="$RUNNER_TEMP/bin:$PATH"
  for desktop in sway hyprland niri plasma gnome; do tests/desktops.sh "$desktop" /usr/bin/yadigar 2>&1 | tee -a "$log"; done
  if [[ $arch == x86_64 ]]; then
    echo 'manual-required: clean offline CachyOS, EndeavourOS and Manjaro (Arch package); Mint 22 (AppImage); physical GPU and global shortcuts' | tee -a "$log"
  fi
fi
