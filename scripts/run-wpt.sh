#!/usr/bin/env bash
#
# Run the Web Platform Tests against our engine the way other browsers are tested:
# `wpt run` driving our WebDriver server (crates/webdriver) over the standard WebDriver protocol.
#
# Usage:
#   scripts/run-wpt.sh <test-path> [<test-path> ...] [-- <extra wpt run args>]
#   scripts/run-wpt.sh fetch/api/headers
#   scripts/run-wpt.sh dom/nodes -- --log-mach-level=info
#
# Prerequisites (one-time): a WPT checkout at ./wpt with the serve infrastructure, and the WPT
# subdomains mapped to loopback. This script ensures the sparse checkout includes the needed dirs;
# the hosts mapping needs sudo and is left to you (it prints the command if resolution fails):
#   ( cd wpt && python3 ./wpt make-hosts-file | sudo tee -a /etc/hosts )
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
WPT="$ROOT/wpt"
PRODUCT="lucid"

if [ ! -d "$WPT" ]; then
  echo "error: WPT checkout not found at $WPT" >&2
  echo "clone it first, e.g.: git clone --depth 1 --filter=blob:none --sparse https://github.com/web-platform-tests/wpt.git $WPT" >&2
  exit 1
fi

# Split args into test paths (before `--`) and extra `wpt run` args (after `--`).
TESTS=(); EXTRA=(); SEEN_DD=0
for a in "$@"; do
  if [ "$a" = "--" ]; then SEEN_DD=1; continue; fi
  if [ "$SEEN_DD" -eq 1 ]; then EXTRA+=("$a"); else TESTS+=("$a"); fi
done
if [ "${#TESTS[@]}" -eq 0 ]; then
  echo "usage: scripts/run-wpt.sh <test-path> [...] [-- <extra wpt run args>]" >&2
  exit 2
fi

# 1. Ensure the serve/runner infrastructure is in the sparse checkout. `css/support` holds shared
#    CSS test helpers (e.g. interpolation-testcommon.js) that testharness tests under css/ load via
#    /css/support/*; `fonts` holds the Ahem test font + ahem.css for exact glyph metrics; `quirks`
#    holds reference pages that quirks-mode css/ reftests link to (e.g.
#    /quirks/reference/*.html via ../../quirks/...); `interfaces` holds the Web IDL fragments that
#    every `idlharness` test fetches as `/interfaces/<spec>.idl` (without it idl_test setup fails
#    with "Failed to fetch" / times out across every area). Without these those resources 404
#    (helper scripts report no subtests; Ahem tests use the fallback font; reftest refs fail to load
#    and the comparison can't run).
#    The requested test paths ("${TESTS[@]}") are added too, so running an area that isn't yet in the
#    sparse checkout pulls it into the working tree instead of silently finding 0 tests.
#    `images` holds shared raster test images (e.g. /images/blue.png) that reftests load as CSS
#    backgrounds / `<img>` / `<object>` sources.
# Cone mode with a file path includes sibling files but omits sibling resource directories.
# Check out each selected file's containing directory so ./resources fixtures are available.
CHECKOUT=()
for test in "${TESTS[@]}"; do
  path="${test%%\?*}"
  path="${path#/}"
  case "$path" in
    *.html|*.htm|*.xhtml|*.svg|*.js|*.xml|*.py) path="$(dirname "$path")" ;;
  esac
  CHECKOUT+=("$path")
done
if [ "$(git -C "$WPT" config --get core.sparseCheckout || true)" = true ]; then
  ( cd "$WPT" && git sparse-checkout add --skip-checks tools third_party docs resources common css/support fonts quirks interfaces images "${CHECKOUT[@]}" )
fi

# 2. Install our product into the checkout's wptrunner.browsers package (the checkout is gitignored,
#    so the canonical copy lives in tools/wpt/). Register the product name in BUILTIN_PRODUCTS.
BROWSERS="$WPT/tools/wptrunner/wptrunner/browsers"
cp "$ROOT/tools/wpt/$PRODUCT.py" "$BROWSERS/$PRODUCT.py"
PRODUCTS_PY="$WPT/tools/wptrunner/wptrunner/products.py"
if ! grep -q "\"$PRODUCT\"" "$PRODUCTS_PY"; then
  # Register right after the "ladybird" entry in the BUILTIN_PRODUCTS frozenset.
  python3 - "$PRODUCTS_PY" "$PRODUCT" <<'PY'
import sys
path, product = sys.argv[1], sys.argv[2]
src = open(path).read()
needle = '        "ladybird",\n'
assert needle in src, "could not find insertion point in products.py"
src = src.replace(needle, needle + f'        "{product}",\n', 1)
open(path, "w").write(src)
PY
fi

# 3. The WebDriver server. Use a prebuilt binary when `$WEBDRIVER_BIN` is set and executable (CI
#    builds it once and shares it across all WPT legs); otherwise build it here.
if [ -n "${WEBDRIVER_BIN:-}" ] && [ -x "$WEBDRIVER_BIN" ]; then
  WD="$WEBDRIVER_BIN"
  echo "using prebuilt webdriver: $WD" >&2
else
  echo "building webdriver…" >&2
  cargo build --release -p webdriver --manifest-path "$ROOT/Cargo.toml" >&2
  WD="$ROOT/target/release/webdriver"
fi

# 4. Run. The webdriver binary disables the net disk-cache itself (automation must not serve stale
#    resources). `--no-pause-after-test` keeps it non-interactive.
# Trust the local WPT server without disabling certificate validation for other sites.
export WPT_CA_FILE="${WPT_CA_FILE:-$WPT/tools/certs/cacert.pem}"
cd "$WPT"
exec python3 ./wpt run \
  --webdriver-binary="$WD" \
  --no-pause-after-test \
  "${EXTRA[@]}" \
  "$PRODUCT" \
  "${TESTS[@]}"
