# AGENTS.md

Conventions for AI coding agents (and humans driving them) working in this repo. This file is the
quick, actionable contract; see `README.md` for architecture and the PR template for the checklist.

## Implement browser behaviour in Rust

- Before coding, identify the Rust crate that owns the behaviour and how to expose it through
  native Lumen bindings if needed. Implement browser and engine functionality in Rust.
- Never implement browser behaviour with JavaScript bootstrap scripts, polyfills, injected
  scripts, embedded strings or generated JavaScript. Treat existing implementations as migration
  debt. Do not extend them or copy their approach.
- JavaScript is allowed in tests, fixtures, benchmarks, vendored conformance suites and
  user-provided content. Any other exception requires explicit repository owner approval.

## When Browser needs a Lumen change

Confirm the bug or missing capability belongs in [Lumen](https://github.com/lucid-softworks/lumen).
Check for existing issues and fixes first. Reuse matching work and follow these steps in order.

1. Open an issue in `lucid-softworks/browser` describing the blocked behaviour and how to verify
   the eventual fix. Keep it open through the upstream release.
2. Open an issue in `lucid-softworks/lumen` with a minimal reproduction or API use case and the
   expected behaviour. Link the two issues in both directions.
3. Open a Lumen PR with the Rust change and a regression test. Use `Fixes #<lumen-issue>` to
   close the Lumen issue on merge. Reference the Browser issue without closing it.
4. Before updating Browser, verify that the Lumen PR merged, that its merge closed the Lumen
   issue, and that a published Lumen release includes the change. While blocked, record the
   upstream links and pending step on the Browser issue. Do not substitute a JavaScript workaround,
   local path, branch or unreleased commit.
5. Update all Lumen pins in `crates/js/Cargo.toml` to the released tag and refresh `Cargo.lock`.
   Integrate and test the behaviour in Browser. Use `Fixes #<browser-issue>` in the Browser PR.

## Code authorship

Browser accepts only LLM-generated changes. LLMs must write all code and tests. Human review
is optional. Having an LLM review human-written code does not satisfy this requirement.

## Pull requests

- **The PR title MUST be a [Conventional Commit](https://www.conventionalcommits.org/).** PRs are
  **squash-merged**, so the title *becomes* the commit message and drives automatic versioning
  (release-plz). A non-conforming title fails CI (`amannn/action-semantic-pull-request`).
  - Format: `type(scope): summary` — e.g. `feat(css): support aspect-ratio`,
    `fix(url): strip tab/newline before parsing`, `ci: cache the prebuilt V8 static lib`.
  - **Allowed types:** `feat`, `fix`, `docs`, `style`, `refactor`, `perf`, `test`, `build`, `ci`,
    `chore`, `revert`.
  - **Scope** is optional but preferred; use the crate name (`engine`, `dom`, `css`, `url`, …).
  - Keep one PR to one logical change so the squashed title describes it honestly.
- Under `## Disclosure`, check the template’s authorship confirmation and list every model
  used on a single `**Model used:**` line. Include versions when available and update the
  disclosure if another model contributes later.

## Before you open a PR

Run, from the workspace root:

```sh
cargo fmt --all
cargo clippy --workspace        # must be clean (warnings are denied in CI)
cargo test --workspace          # CI runs this on macOS / Linux / Windows
```

## Guiding constraint

The long-term goal is to replace reused components with our own Rust implementations. Every
reused crate is walled off behind *our own* module boundary (`net::fetch`, `paint::GlyphRasterizer`,
`js::Runtime`, …) so swapping it for a hand-written implementation later is a localized change. When
adding a dependency, keep it behind such a boundary and prefer pure-Rust crates.

## Web Platform Tests (conformance)

- **Never edit WPT tests to make them pass — fix the engine.** The vendored tests are the spec
  oracle; changing them defeats the purpose. (Engine *unit* tests may change freely.)
- CI runs WPT smoke tests on relevant PRs. Contributors do not need to run WPT locally or
  provide a report. For optional local debugging, see [Running WPT](docs/running-wpt.md).

## Layout

Engine crates live under `crates/` (`net`, `html`, `css`, `dom`, `js`, `style`, `layout`, `paint`,
`engine`, `ffi`, `webdriver`). The Rust/Rune desktop shell is under `crates/desktop/`. Keep
platform-agnostic engine code free of OS/shell concerns.
