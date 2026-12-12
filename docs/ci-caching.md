# CI build caches

CI uses [Kache](https://github.com/kunobi-ninja/kache-action) to reuse Rust compiler outputs.
Kache checks the inputs to each compilation. Restoring an archive still runs Cargo, the
tests, and the packaging and verification steps.

- Desktop tests and release builds run in parallel. Each job gets its own cache per OS
  and architecture so restoring a test build avoids downloading release artifacts.
- Linux lint and release tests have separate caches. Release tests keep optimization level 3
  but disable link-time optimization for test executables. The Linux desktop packaging job
  builds the full release workspace with the usual thin LTO.
- Both WPT smoke jobs restore the nightly WebDriver cache before checking out the second
  source tree. This keeps the extra lockfile out of the archive key. Each job still builds
  the selected engine revision and runs the full smoke selection.

PR jobs restore caches without uploading private copies on each PR. Pushes to `main` populate
the lint, release-test and desktop caches. The nightly workflow populates the WebDriver cache.
The first run after a cache change or eviction can be cold. The Kache size limits apply to
individual local stores. GitHub manages the repository's total cache storage separately.

## Checking whether caching helped

Check **Cache Rust compilations** for the archive key and restore result. Then look at the
Kache job summary for compiler hits, misses and evictions. An archive hit can still leave
work to compile, especially after source, dependency or toolchain changes. Compare the
individual Cargo step durations and the time spent restoring the archive across runs.
