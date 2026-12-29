#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
script="$PWD/scripts/release-pr-config.sh"
cp release-plz.toml "$tmp/"
cd "$tmp"
git init -q

crate() {
  mkdir -p "crates/$1/src"
  touch "crates/$1/src/lib.rs"
  printf '[package]\nname = "%s"\nversion = "0.1.0"\n' "$2" > "crates/$1/Cargo.toml"
}

release() {
  git add Cargo.toml crates
  git -c user.name=test -c user.email=test@example.com commit -qm "$1"
  git tag "$1"
}

printf '[workspace]\nmembers = ["crates/*"]\nresolver = "2"\n' > Cargo.toml
crate engine engine
crate existing existing
release v2.0.9

# Two new packages, including a name that differs from its directory.
crate network browser-network
crate storage storage
bash "$script" > config
cat release-plz.toml - > expected <<'CONFIG'
changelog_include = ["browser-network","existing","storage"]

[[package]]
name = "browser-network"
git_tag_name = "browser-network-v{{ version }}"

[[package]]
name = "storage"
git_tag_name = "storage-v{{ version }}"
CONFIG
diff -u expected config

# Once tagged, both use the shared tag and still contribute to the changelog.
release v2.0.10
git tag v3.0.0-rc.1 v2.0.9
bash "$script" > config
cat release-plz.toml - > expected <<'CONFIG'
changelog_include = ["browser-network","existing","storage"]
CONFIG
diff -u expected config
