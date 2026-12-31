# Untitled Browser development

Follow the [desktop setup guide](desktop.md) for platform dependencies, launch scripts,
headless screenshots and engine-only builds.

## Architecture

The [engine](../crates/engine) renders each page into an RGBA framebuffer. The
[desktop app](../crates/desktop) presents it through Rune and handles tabs, navigation
and input. Page work runs off the UI thread. The [C API](../include/browser.h) exposes
the engine to other hosts.

| Stage | Crates | Responsibility |
| --- | --- | --- |
| Load | `wurl`, `net` | Resolve URLs and fetch documents and subresources |
| Parse | `html`, `dom` | Tokenize HTML and build the document tree |
| Script | `js` | Run JavaScript with Lumen and expose DOM and browser APIs |
| Style | `css`, `style` | Parse stylesheets and compute styles for each element |
| Render | `layout`, `paint` | Position boxes and draw text, backgrounds and images |
| Integrate | `ffi`, `webdriver` | Generate the C header and drive the browser in automated tests |

The goal is to implement the browser in Rust, one component at a time. Keep dependencies
behind project interfaces so we can replace them independently. For example, `net::fetch`
wraps HTTP requests and `paint::GlyphRasterizer` abstracts font rendering. Keep OS and
toolkit code out of the engine.

## Memory model

Each tab owns a Lumen engine on its JavaScript thread within the browser process.
The browser uses Lumen's execution controls to enforce a 20-second deadline for scripts,
including timer and promise callbacks. Closing a tab cancels running JavaScript.
After a timeout, the last rendered document stays visible and scripting stops until reload.
Hot functions use Lumen's native JIT by default on
supported x86-64 and ARM64 desktops. Compiled code checks for interruption on entry
and at loop headers. Set `LUMEN_TIER=bytecode` to disable native compilation. Synchronous
host I/O still relies on its own timeouts. Retired iframe and worker realms are collected
when no live JavaScript references retain them.
Heap telemetry reports 0 because heap-byte accounting and heap limits are unavailable.
The DOM arena uses `usize`. The network body limit is 16 GiB.

## Before opening a pull request

Enable the optional pre-push checks once per clone with `git config core.hooksPath .githooks`.
Run these commands from the repository root.

```sh
cargo fmt --all
cargo clippy --workspace
cargo test --workspace
```

CI runs Web Platform Tests (WPT) smoke checks on relevant PRs. Local runs and reports are optional.
For help reproducing a failure locally, see [Running WPT](running-wpt.md).
Fix the engine and leave the vendored tests unchanged.

Use the [site compatibility runner](site-compatibility.md) to exercise live pages and
save screenshots and page source. The [Speedometer guide](running-speedometer.md)
covers repeatable workloads and comparisons with Chrome and Firefox.

## Profile-guided WebDriver builds

For local performance work, run `scripts/build-webdriver-pgo.sh`. Set
`LLVM_PROFDATA` to the path to `llvm-profdata` if it isn't on your PATH. Its
LLVM major version should match `rustc -vV`. The script trains an instrumented
engine on a local [activity feed](../scripts/benchmarks/activity-feed.html)
and prints the path to a CPU-specific release binary. Keep that binary on
compatible CPUs. The default output directory is `target/pgo`.

Use an independent workload for measurements and report which build you used.

## Releases

The release-plz pull request updates the workspace version and [changelog](../CHANGELOG.md).
Merging it tags the release and starts desktop testing and packaging for Linux, Windows
and macOS.

Install the release GitHub App with write access to contents and pull requests. Set the Actions
variable `RELEASE_APP_CLIENT_ID` and secret `RELEASE_APP_PRIVATE_KEY` (PEM). The app opens and
updates release PRs. Only same-repository PRs from `lumen-releases[bot]` targeting `main` from
a `release-plz-*` branch skip PR checks. After merge, the workflow uses `GITHUB_TOKEN` to create
the tag and dispatch Release at that tag. To retry, rerun Release on the same tag.
