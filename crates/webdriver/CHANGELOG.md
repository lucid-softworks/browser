# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.0](https://github.com/lucid-softworks/browser/compare/v0.1.0...v0.2.0) - 2026-12-22

### Added

- *(engine)* run Speedometer workloads with iframe rendering ([#150](https://github.com/lucid-softworks/browser/pull/150))
- *(browser)* migrate to Lumen and add cross-platform Rune shell ([#139](https://github.com/lucid-softworks/browser/pull/139))
- *(webdriver)* implement history traversal
- *(cookies)* Cookie Store API + assorted WPT fixes (cookiestore 0 → 70/74) ([#123](https://github.com/lucid-softworks/browser/pull/123))
- *(cookies)* shared jar with prefix/Secure/SameSite rules and window.open contexts ([#117](https://github.com/lucid-softworks/browser/pull/117))
- *(webdriver)* implement pointer Actions and fix testdriver input round-trip
- *(wpt)* run conformance via real wpt serve + WebDriver (like other browsers) ([#80](https://github.com/lucid-softworks/browser/pull/80))

### Fixed

- *(js)* keep outer window dimensions in sync with the viewport ([#161](https://github.com/lucid-softworks/browser/pull/161))
- *(webdriver)* fall back to bundled Inter when system fonts are unavailable ([#160](https://github.com/lucid-softworks/browser/pull/160))
- *(engine)* support TodoMVC framework interactions ([#149](https://github.com/lucid-softworks/browser/pull/149))
- *(engine)* propagate viewport changes to the live JS context ([#133](https://github.com/lucid-softworks/browser/pull/133))
- *(engine)* support tested real-site navigation and controls ([#142](https://github.com/lucid-softworks/browser/pull/142))

### Other

- *(deps)* bump base64 from 0.22.1 to 0.23.1 ([#152](https://github.com/lucid-softworks/browser/pull/152))
- *(webdriver)* stop polling readyState for 20s on failed navigations; resumable report runs
