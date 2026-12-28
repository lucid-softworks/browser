#!/usr/bin/env bash
# release-plz looks up every current crate in the last tagged workspace.
# Give crates added since that tag a separate tag pattern for their first
# release PR only. The release command still creates one shared tag.
set -euo pipefail
cat release-plz.toml

new_crate() {
  printf '\n[[package]]\nname = "%s"\ngit_tag_name = "%s-v{{ version }}"\n' "$1" "$1"
}

case $(git tag --list 'v[0-9]*' --sort=-version:refname | sed -n '1p') in
  v0.1.0)
    new_crate wurl
    new_crate browser-desktop
    ;;
  v0.1.3)
    new_crate browser-identity
    ;;
esac
