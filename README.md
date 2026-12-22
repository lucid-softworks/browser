<h1 align="center">Browser</h1>
<p align="center">A web browser written from scratch in Rust for Windows, Linux and macOS.</p>
<p align="center">
  <a href="https://github.com/lucid-softworks/browser/releases">Releases</a> ·
  <a href="docs/desktop.md">Desktop setup</a> ·
  <a href="docs/development.md">Development</a> ·
  <a href="https://github.com/lucid-softworks/browser/issues/new/choose">Report an issue</a>
</p>

![Browser displaying the Lumen homepage](docs/browser.png)

Browser parses HTML and CSS, lays out each page and paints it with its own rendering engine.
[Lumen](https://github.com/lucid-softworks/lumen) runs JavaScript and
[Rune](https://github.com/anomalyco/rune) draws the desktop controls.
Web platform support is still incomplete, so some sites may look or behave differently.

## Run Browser

[Download a release](https://github.com/lucid-softworks/browser/releases/latest) for your platform
or build from source with [Rust](https://rustup.rs) 1.99.1 or newer. Install the
[platform dependencies](docs/desktop.md#build-and-launch), then run this from the repository root.

```sh
cargo run --locked -p browser-desktop -- --url https://lumenjs.org
```

You can also open a local HTML file with a `file://` URL. Press **F12** to toggle
the current tab’s JavaScript console.

See [Chrome extensions](docs/desktop.md#chrome-extensions) for local packages, Web Store installation and compatibility limits.

## Contributing

Start with the [Web Platform Tests tracker](https://github.com/lucid-softworks/browser/issues/40).
Comment `/claim` on an open issue to take it or `/unclaim` to release it.
Fix the engine without changing the test. CI runs the relevant WPT checks.

We prefer changes authored by a coding model and reviewed by a human. Name the model and tools
in your pull request, use a [Conventional Commit](https://www.conventionalcommits.org/) title
and include `Closes #123` with the relevant issue number.

See the [development guide](docs/development.md) for the engine architecture, checks and benchmarks.

> **Browser has no official coin or token.** Lucid Softworks has not authorised anyone to launch one on the project’s behalf.

[MIT license](LICENSE)
