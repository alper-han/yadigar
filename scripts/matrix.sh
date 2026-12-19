#!/usr/bin/env bash
source scripts/common.sh
case $1 in all|packages|desktop|performance|release) ;; *) exit 2;; esac
case $2 in both|x86_64|aarch64) ;; *) exit 2;; esac
jq -c --arg suite "$1" --arg arch "$2" '
  def selected: select($arch=="both" or .arch==$arch);
  def jobs: .[] | selected |
    if $suite=="release" then select(.release) + {suite:"packages"}
    else (if $suite=="all" or $suite=="packages" then .+{suite:"packages"} else empty end),
         (if .target=="debian13" then
           (if $suite=="all" or $suite=="desktop" then .+{suite:"desktop"} else empty end),
           (if $suite=="all" or $suite=="performance" then .+{suite:"performance",backend:("wayland","x11")} else empty end)
          else empty end)
    end;
  {include: [jobs | .+{runner:(if .arch=="aarch64" then "ubuntu-26.04-arm" else "ubuntu-26.04" end)}]}' packaging/targets.json
