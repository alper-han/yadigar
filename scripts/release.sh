#!/usr/bin/env bash
source scripts/common.sh
export LC_ALL=C
v=$(version)
case $1 in
  tag) [[ $2 == "refs/tags/v$v" ]] || fail "expected refs/tags/v$v";;
  preflight)
    [[ $GITHUB_REPOSITORY == alper-han/yadigar ]] || fail 'releases are only allowed from alper-han/yadigar'
    [[ $(git rev-parse HEAD) == "$GITHUB_SHA" ]]
    if [[ $2 == true ]]; then
      "$0" tag "$GITHUB_REF"
      git merge-base --is-ancestor HEAD origin/main
      [[ $(gh api "repos/$GITHUB_REPOSITORY/commits/$GITHUB_REF" --jq .sha) == "$GITHUB_SHA" ]]
      gh api --paginate --slurp "repos/$GITHUB_REPOSITORY/releases?per_page=100" |
        jq -e --arg t "v$v" 'all(.[][]; .tag_name != $t)' >/dev/null || fail 'release already exists or cannot list releases'
    else
      [[ $2 == false ]]
    fi
    matrix=$(scripts/matrix.sh release both)
    printf 'version=%s\nmatrix=%s\n' "$v" "$matrix";;
  merge|verify) python3 scripts/release.py "$v" "$@";;
  prepare)
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    scripts/tool.sh syft "$tmp"
    SYFT_CHECK_FOR_APP_UPDATE=false PATH="$tmp:$PATH" python3 scripts/release.py "$v" prepare "$2";;
  *) fail 'unknown release operation';;
esac
