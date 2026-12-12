# CI build caches

Desktop tests and packaging run in parallel, with separate caches per job, OS and
architecture. Restoring an archive still runs Cargo, the tests and the packaging checks.

## macOS desktop

[Rust Cache](https://github.com/Swatinem/rust-cache) restores Cargo downloads and compiled
dependencies directly into Cargo's directories. This avoids wrapping every compiler invocation
and archiving large test binaries. A PR can populate a missing cache for later pushes to that
PR. The two macOS architectures each have separate caches for tests, PR installers and
fully optimized installers.

## Linux and Windows

[Kache](https://github.com/kunobi-ninja/kache-action) checks the inputs to each compilation.

- Linux lint and release tests have separate caches. Release tests keep optimization level 3
  but disable link-time optimization for test executables. The Linux desktop packaging job
  builds the full release workspace with the usual thin LTO.
- Both WPT smoke jobs restore the nightly WebDriver cache before checking out the second
  source tree. This keeps the extra lockfile out of the archive key. Each job still builds
  the selected engine revision and runs the full smoke selection.

PR jobs restore Kache archives without uploading copies on each PR. Pushes to `main` populate
the lint, release-test and desktop caches. The nightly workflow populates the WebDriver cache.
The first run after a cache change or eviction can be cold. The Kache size limits apply to
individual local stores. GitHub manages the repository's total cache storage separately.

## Checking whether caching helped

On macOS, check **Cache macOS dependencies** and the crates Cargo rebuilds after a restore.
For Kache, check **Cache Rust compilations** for the archive key and restore result. Then look at the
Kache job summary for compiler hits, misses and evictions. An archive hit can still leave
work to compile, especially after source, dependency or toolchain changes. Compare the
individual Cargo step durations and the time spent restoring the archive across runs.
