#!/usr/bin/env bash
# release-plz looks up every current crate in the last tagged workspace.
# These two crates were added after v0.1.0. Treat them as new for the first
# release PR only, without changing the shared tag used by the release command.
set -euo pipefail
cat release-plz.toml
if [[ $(git tag --list 'v[0-9]*' --sort=-version:refname | sed -n '1p') == v0.1.0 ]]; then
  for crate in wurl browser-desktop; do
    printf '\n[[package]]\nname = "%s"\ngit_tag_name = "%s-v{{ version }}"\n' "$crate" "$crate"
  done
fi
