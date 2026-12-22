<!--
PR title MUST be a Conventional Commit, e.g.:
  feat(css): support `aspect-ratio`
  fix(url): strip tab/newline before parsing
  ci: cache the prebuilt V8 static lib
Allowed types: feat, fix, docs, style, refactor, perf, test, build, ci, chore, revert.
The title becomes the squash-merge commit and drives automatic versioning (release-plz).
-->

## Summary

<!-- Explain the problem, resulting behavior, and rationale. -->

## Validation

<!-- List exact commands, results, and skipped checks. Include labeled Before and After screenshots for UI changes. -->

- [ ] PR title is a Conventional Commit
- [ ] `cargo test --workspace` passes (CI runs it on macOS / Linux / Windows)
- [ ] `cargo fmt --all` + `cargo clippy` clean
- [ ] WPT report (auto-commented below) shows no conformance regressions

## Risks and follow-ups

<!-- Note rollout requirements, deviations, and remaining work, or write None. -->

## Disclosure

<!-- Browser strongly prefers changes authored primarily by an LLM and reviewed by a human.
Check the box if applicable and list the models and tools used, or write "None". -->

- [ ] An LLM authored most of this change.

**Models and tools used:** <!-- Include model names and versions when available. -->
