#!/usr/bin/env bash
# Build a CPU-specific release WebDriver. Use llvm-profdata from the same
# LLVM major version as rustc (rustc -vV), e.g. from llvm-tools-preview.
set -euo pipefail
cd "$(dirname "$0")/.."
target=$(rustc -vV | awk '/^host:/ {print $2}')
profdata=${LLVM_PROFDATA:-llvm-profdata}
if ! command -v "$profdata" >/dev/null; then
    echo "Set LLVM_PROFDATA to the llvm-profdata executable for this Rust toolchain." >&2
    exit 1
fi
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-"$PWD/target/pgo"}
mkdir -p "$CARGO_TARGET_DIR"
CARGO_TARGET_DIR=$(cd "$CARGO_TARGET_DIR" && pwd)
release="$CARGO_TARGET_DIR/$target/release"
profiles="$CARGO_TARGET_DIR/profiles"
mkdir -p "$profiles"
raw=$(mktemp -d "$profiles/run.XXXXXXXX")
trap 'rm -rf "$raw"' EXIT

# Keep the instrumentation flags stable across runs, but isolate the counters.
flags="${RUSTFLAGS:+$RUSTFLAGS }-Ctarget-cpu=native"
# Retain relocations on Linux x86-64 for optional post-link profiling.
if [[ $target == x86_64-unknown-linux-gnu ]]; then
    flags+=" -Clink-arg=-Wl,--emit-relocs"
fi
build=(cargo build --locked --target "$target" --release)
RUSTFLAGS="$flags -Cprofile-generate" "${build[@]}" -p engine --example profile
LLVM_PROFILE_FILE="$raw/%m.profraw" "$release/examples/profile" \
    "file://$PWD/scripts/benchmarks/activity-feed.html"

# Cargo fingerprints the path in RUSTFLAGS, so change it when the data changes.
"$profdata" merge -o "$raw/feed.profdata" "$raw"/*.profraw
digest=$(git hash-object "$raw/feed.profdata")
profile="$profiles/$digest.profdata"
mv "$raw/feed.profdata" "$profile"
RUSTFLAGS="$flags -Cprofile-use=$profile" "${build[@]}" -p webdriver
echo "$release/webdriver"
