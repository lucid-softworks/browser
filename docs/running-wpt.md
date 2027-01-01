# Running the Web Platform Tests

We run [web-platform-tests](https://github.com/web-platform-tests/wpt) the same way other browsers
do: the real **`wpt run`** harness drives our engine over **WebDriver**. Our WebDriver server lives
in [`crates/webdriver`](../crates/webdriver/README.md); a small wptrunner "product"
([`tools/wpt/lucid.py`](../tools/wpt/lucid.py)) tells `wpt run` how to launch and drive it.

> **Never edit WPT tests to make them pass — fix the engine.** The vendored tests are the spec
> oracle. (Engine *unit* tests may change freely.)

## One-time setup

```sh
# 1. A WPT checkout at ./wpt (gitignored). Blobless + sparse keeps it small.
git clone --depth 1 --filter=blob:none --sparse https://github.com/web-platform-tests/wpt.git wpt
( cd wpt && git sparse-checkout set tools third_party docs resources common )

# 2. Map the WPT subdomains to loopback (wpt serve binds them; the engine resolves them).
#    System-level + needs sudo; reversible by deleting the appended block from /etc/hosts.
( cd wpt && python3 ./wpt make-hosts-file | sudo tee -a /etc/hosts )
```

`wpt run` needs `python3`; it manages its own virtualenv under `wpt/_venv3`.

## Run

```sh
# Build the WebDriver server, install the product into the checkout, and run an area / dir / file.
scripts/run-wpt.sh fetch/api/headers
scripts/run-wpt.sh url
scripts/run-wpt.sh dom/nodes/Node-isEqualNode.html

# Pass extra `wpt run` flags after `--`, e.g. a machine-readable report and verbose logs:
scripts/run-wpt.sh fetch/api/headers -- \
  --test-types testharness --log-wptreport="$PWD/report.json" --log-mach=- --log-mach-level=info
```

`scripts/run-wpt.sh` ensures the sparse checkout has the serve infrastructure, copies the `lucid`
product into the checkout's `wptrunner.browsers` package, builds `crates/webdriver`, and runs
`wpt run lucid <tests>`.

### CSS2 font prerequisites

The CSS2 reftest `fonts/font-family-rule-002a.xht` requires the **White Space** family
to be installed locally. WPT supplies the font in `fonts/ahem-extra`. Include `fonts`
in the sparse checkout. On Linux, use a temporary user font directory for the run
so the family is available only to the test processes.

```sh
(
  set -e
  font_data=$(mktemp -d)
  trap 'rm -rf "$font_data"' EXIT
  mkdir "$font_data/fonts"
  cp wpt/fonts/ahem-extra/AHEM_WhiteSpace.TTF "$font_data/fonts/"
  XDG_DATA_HOME="$font_data" scripts/run-wpt.sh css/CSS2
)
```

## CI

[`.github/workflows/wpt-run.yml`](../.github/workflows/wpt-run.yml) runs the complete upstream WPT
suite nightly. It generates weighted shards from the current WPT tree, sparse-checks out each
shard, and runs them in parallel through `wpt run`; every shard uploads its raw report and writes a
pass-rate summary to the job summary.

[`.github/workflows/wpt-smoke.yml`](../.github/workflows/wpt-smoke.yml) runs a bounded
regression comparison on relevant PRs. It builds the PR base and head, then runs the same
20 DOM, module, worker, and iframe test files from
[`tools/wpt/smoke-tests.txt`](../tools/wpt/smoke-tests.txt) against one pinned WPT revision.
The **WPT regression gate** fails on newly failing assertions, worse harness outcomes
(including timeouts and crashes), lost tests/subtests, and incomplete or empty reports.
Existing failures are allowed only when the base reproduces them; there is no manually
maintained pass-rate threshold. Both raw reports and harness logs are uploaded, and the
comparison appears in the job summary. Add `WPT regression gate` to required branch checks
if repository protection should enforce it. The workflow also supports manual dispatch
with a baseline revision.

The same gate also requires **660/660 on Acid Cat 1.1**. The head job runs the
[pinned offline fixture](../tools/acid-cat/acid-cat-1.1.html) at 1280 × 800 and DPR 1
using its release WebDriver. The first 309 checks cover 1.0. All 351 additions must
also pass regardless of the base score. The 137 syntax probes are informational.
The job summary shows up to 50 failures with expected and actual values. The
`wpt-smoke-head` artifact includes `acid-cat.json` and `acid-cat-driver.log`.

To run the Acid Cat check independently from the repository root, use

```sh
cargo build --locked --release -p webdriver
WEBDRIVER_BIN="$PWD/target/release/webdriver" python3 tools/acid-cat/run.py /tmp/acid-cat
python3 tools/acid-cat/check.py /tmp/acid-cat/acid-cat.json
```

For a benchmark upgrade, review the new fixture, its SHA-256 pin in `run.py`,
the scored IDs and the gate tests together. Keep the benchmark file unchanged.

To reproduce the comparison with separately built binaries and the same WPT checkout:

```sh
ENGINE_REVISION=BASE_COMMIT_SHA WEBDRIVER_BIN=/absolute/path/to/base/webdriver \
  scripts/run-wpt-smoke.sh /tmp/wpt-base
ENGINE_REVISION=HEAD_COMMIT_SHA WEBDRIVER_BIN=/absolute/path/to/head/webdriver \
  scripts/run-wpt-smoke.sh /tmp/wpt-head
python3 scripts/compare-wpt.py /tmp/wpt-base /tmp/wpt-head --output /tmp/wpt-comparison.md
```

The smoke harness schedules each file independently across four processes. Set
`WPT_SMOKE_PROCESSES=1` to reproduce a failure serially. Each process runs its own WebDriver.
The default wall limit is 900 seconds per engine (`WPT_SMOKE_TIMEOUT` can override it
locally). A cutoff fails validation rather than treating a partial report as success.
The smoke selection is a merge-time check, not a replacement for the broad nightly suite.

## Known limitations

- Worker variants are supported progressively; shared-worker and worker-specific platform APIs
  still have conformance gaps, so use report data rather than assuming all variants behave alike.
- Because `wpt run` launches a session per test, large areas can be slow; CI legs are time-bounded
  and report whatever completed (an area may show as `incomplete`).
