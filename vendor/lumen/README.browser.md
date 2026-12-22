# Browser embedding patches

This is the `crates/lumen` core crate from
[lucid-softworks/lumen](https://github.com/lucid-softworks/lumen), version 0.1.10,
commit `1930ab989c770bfee3721f81d509a3964cdb17f2`. The upstream MIT license is
included in `LICENSE`. The `js` crate depends directly on this directory so external
workspaces such as cargo-semver-checks also use the browser patches.
Workspace-inherited package metadata is made explicit here.

Local changes support the browser embedding:

- `execution.rs`, `interpreter.rs`, `eval.rs`, `bytecode.rs`, and `lib.rs` add a
  thread-safe, sticky cancellation token and nested deadlines. Interpreter entry,
  statement, call, property-access, bytecode-dispatch, and microtask safe points enforce
  cancellation, including native array methods iterating sparse array-like objects.
  Install execution control before compiling any scripts. The x86-64 and ARM64
  emitters in `jit_x64.rs` and `jit.rs` poll at native entry and backward branch
  targets. Controlled code uses ordinary native templates for loops whose fused
  versions would bypass polling. Cancellation skips JavaScript catch handlers in
  native frames. Blocking `Atomics.wait` stays disabled. Browser sessions set a
  20-second command deadline.
  This is cooperative interruption, not process isolation or a JavaScript heap limit;
  native host I/O retains its own timeouts.
- `interpreter.rs`, `eval.rs`, and `lib.rs` give realms traced host slots, retire
  detached realms, account for side-table ownership edges during cycle collection,
  and collect the final engine graph on teardown. Escaped JavaScript references keep
  their original realm alive until released, including its DOM host resources.
- `coroutine.rs` transfers the browser symbol registry alongside the upstream GC
  context. The collector visits browser host edges in both counting and marking.
- `modules.rs` preserves failed module preparation/link states across subsequent
  imports and cycles, preventing missing dependency records from panicking.

Regression coverage lives in the browser's `crates/js` and desktop worker tests.
Upstream now retains property names in its shared cache. The browser's cache tests
check that read, absence, and write entries keep the original name allocation alive.
The two region benchmarks in `tests/fixtures/bench-*.js` come from the same release's
`scripts/` directory and are included by `src/bytecode/region/tests.rs`.
The upstream crate's own test module also references fixtures outside this vendored
subdirectory; it is excluded from the browser workspace. The Linux CI job fetches
`v8-v7/base.js` and `v8-v7/richards.js` from the pinned upstream benchmark mirror
before running `cargo test --locked -p lumen --lib -- stub_cache_ native_interrupt`
for the shared-cache and interruption regressions. See `.github/workflows/ci.yml` for the fixture URLs.
The full Lumen library suite also reads `vendor/lumen-web/src/js/` from the
matching upstream `crates/lumen-web/src/js/` directory.
Do not edit vendored WPT tests to accommodate these patches.
