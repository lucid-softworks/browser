# CI build caches

Desktop tests and packaging run in parallel, with separate caches per job, OS and
architecture. Restoring an archive still runs Cargo, the tests and the packaging checks.

## macOS desktop

[Rust Cache](https://github.com/Swatinem/rust-cache) restores Cargo downloads and compiled
dependencies directly into Cargo's directories. This avoids wrapping every compiler invocation
and archiving large test binaries. A PR can populate a missing cache for later pushes to that
PR. The two macOS architectures each have separate caches for tests, PR installers and
fully optimized installers.

Rust Cache removes local path dependencies before saving. The desktop workflow separately
caches Lumen's compiled library, build script and Cargo fingerprints by architecture, build
profile, compiler and the Git tree of `vendor/lumen`. Only an exact match backdates the
checked-out Lumen files so Cargo can reuse them. A change anywhere in that tree starts
with a fresh Lumen build. Cargo still validates the active features and compiler settings.

Test caches from `main` can serve other PRs. The lighter macOS installer profile runs
only on PRs, so the first installer build on a new PR starts cold. Subsequent pushes to
that PR can reuse the saved dependencies.

## Linux and Windows

[Kache](https://github.com/kunobi-ninja/kache-action) checks the inputs to each compilation.

- Linux lint and release tests have separate caches. Release tests keep optimization level 3
  but disable link-time optimization for test executables. The Linux desktop packaging job
  builds the full release workspace with the usual thin LTO.
- Desktop tests have a 4 GiB local store and packaging has 3 GiB. Windows waits for MSVC
  runtime hashes so the first compilations are eligible for caching.
- Both WPT smoke jobs restore the nightly WebDriver cache before checking out the second
  source tree. This keeps the extra lockfile out of the archive key. Each job still builds
  the selected engine revision and runs the full smoke selection.

PR jobs restore Kache archives without uploading copies on each PR. Pushes to `main` populate
the lint, release-test and desktop caches. The nightly workflow populates the WebDriver cache.
The workflows stop the Kache daemon before archiving so pending writes can finish.
The first run after a cache change or eviction can be cold. The Kache size limits apply to
individual local stores. GitHub manages the repository's total cache storage separately.

## Checking whether caching helped

On macOS, check **Cache macOS dependencies** and the crates Cargo rebuilds after a restore.
For Kache, check **Cache Rust compilations** for the archive key and restore result. Then look at the
Kache job summary for compiler hits, misses and evictions. An archive hit can still leave
work to compile, especially after source, dependency or toolchain changes. Compare the
individual Cargo step durations and the time spent restoring the archive across runs.

## Finding slow compilations

Download the relevant `cargo-timings-*` artifact from the workflow run and open the HTML
file locally. CI, desktop tests and packages, and WebDriver builds publish separate reports
for seven days. The upload also runs after a failure if Cargo produced a report.

The report shows which crates took longest to compile and which dependencies blocked other
work. It covers compilation only. For test execution time, check the `test result` lines in
the job log after Cargo's `Finished` line.
