#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
script="$PWD/scripts/release-pr-config.sh"
cp release-plz.toml "$tmp/"
cd "$tmp"
git init -q
git -c user.name=test -c user.email=test@example.com commit -qm initial --allow-empty

# Only crates missing from the latest release get a temporary tag pattern.
git tag v0.1.0
bash "$script" > config
grep -Fx 'git_tag_name = "wurl-v{{ version }}"' config
grep -Fx 'git_tag_name = "browser-desktop-v{{ version }}"' config

git tag v0.1.3
bash "$script" > config
cat release-plz.toml - > expected <<'CONFIG'

[[package]]
name = "browser-identity"
git_tag_name = "browser-identity-v{{ version }}"
CONFIG
diff -u expected config

git tag v0.1.4
bash "$script" > config
diff -u release-plz.toml config
