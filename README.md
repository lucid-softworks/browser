<h1 align="center">Untitled Browser</h1>
<p align="center">A web browser written from scratch in Rust for Windows, Linux and macOS.</p>
<p align="center">
  <a href="https://untitledbrowser.com">untitledbrowser.com</a> ·
  <a href="https://github.com/lucid-softworks/browser/releases">Releases</a> ·
  <a href="docs/desktop.md">Desktop setup</a> ·
  <a href="docs/development.md">Development</a> ·
  <a href="docs/website-gauntlet.md">Website gauntlet</a> ·
  <a href="https://github.com/lucid-softworks/browser/issues/new/choose">Report an issue</a>
</p>

![Untitled Browser new tab page](docs/browser.png)

Untitled Browser parses HTML and CSS, lays out each page and paints it with its own rendering engine.
[Lumen](https://github.com/lucid-softworks/lumen) runs JavaScript and
[Rune](https://github.com/anomalyco/rune) draws the desktop controls.
Default builds render [WebGL 1](docs/experimental-webgl.md) on the CPU.
The `experimental-webgl` feature enables [WebGL 2](docs/webgl2.md).
Web platform support is still incomplete, so some sites may look or behave differently.

## Run Untitled Browser

[Download a release](https://github.com/lucid-softworks/browser/releases/latest) for your platform
or build from source with [Rust](https://rustup.rs) 1.99.1 or newer. Install the
[platform dependencies](docs/desktop.md#build-and-launch), then run this from the repository root.

```sh
cargo run --locked -p browser-desktop
```

You can also open a local HTML file with a `file://` URL. Press **F12** to toggle
developer tools. Choose **Console** to run JavaScript or **Network** to inspect requests.

## Contributing

Start with the [Web Platform Tests tracker](https://github.com/lucid-softworks/browser/issues/40).
Comment `/claim` on an open issue to take it or `/unclaim` to release it.
Fix the engine without changing the test. CI runs the relevant WPT checks.

We prefer changes authored by a coding model and reviewed by a human. Name the model and tools
in your pull request, use a [Conventional Commit](https://www.conventionalcommits.org/) title
and include `Closes #123` with the relevant issue number.

See the [development guide](docs/development.md) for the engine architecture, checks and benchmarks.

> **Untitled Browser has no official coin or token.** Lucid Softworks has not authorised anyone to launch one on the project’s behalf.

[MIT license](LICENSE)
