# Untitled Browser desktop

The `browser-desktop` crate provides one Rust desktop shell for Windows, Linux, and macOS.
[Rune](https://github.com/anomalyco/rune) owns its window, controls, text input, and GPU
presentation. The browser's existing Rust engine renders page content; Lumen runs page
JavaScript. Rune is contained within the desktop crate so another toolkit can replace it
without changing the browser engine.

## Build and launch

Use **Rust 1.99.1 or newer** for the desktop crate. Rune is pinned to revision
`1dba3423fd1f1904553422e7814700f817abe8af`; the workspace's Rune-related dependency patches
must use the same revision when updating it.

From the repository root:

```sh
cargo run --locked -p browser-desktop
cargo run --locked -p browser-desktop -- --url https://example.com
cargo build --locked --release -p browser-desktop
```

The release executable is `target/release/browser` on Linux/macOS and
`target/release/browser.exe` on Windows. Launch scripts accept the same app arguments:

```sh
# Linux or macOS
./scripts/run-browser.sh --url https://example.com
```

```powershell
# Windows PowerShell
.\scripts\run-browser.ps1 --url https://example.com
```

### Page compositing

The engine rasterizes page content on the CPU. It can return a base image and
ordered surfaces for fixed, transformed or translucent groups. The desktop
draws them in Rune's page slot with GPU textures. Scrolling changes the sampling
origin in the base texture. The shell checks the actual pixels against its last
upload, so skipped frames, newly exposed strips and changes within the visible
area all use the same damage tracking.

The cache belongs to the current device and viewport. A resize repopulates it.
Groups that depend on an ancestor's saved backdrop, exceed the surface budget
or contain nested effects can still paint together on the CPU. Video capture
and backdrop filters keep the flattened page. Set `BROWSER_SOFTWARE_COMPOSITOR=1`
before launching to use the original framebuffer and Rune Pixels path throughout.
Rune still handles window presentation.

Run these checks on a machine with a working graphics adapter.

```sh
cargo test -p browser-desktop gpu_page_readback -- --ignored
cargo test --release -p browser-desktop gpu_page_benchmark -- --ignored --nocapture
```

The benchmark scrolls a 1024 × 640 viewport by 13 pixels per frame over 200
coloured rows, with a fixed header and a moving, fading blue square. It alternates
the order of the old and new paths, discards five warm-up pairs and prints 60
pairs as CSV. Bytes count RGBA texture payloads, excluding uniforms and driver
padding. Times run from engine rendering through Rune submission and GPU
completion in microseconds. They exclude script setup, readback, window chrome
and display refresh. The readback test separately checks zero texture uploads
for cached movement, opacity and stacking changes, plus clipping and resize.

### Workspace

Use the sidebar button to hide or show tabs. The sidebar closes automatically below
800 points and restores its previous state when the window widens. The sliders beside
**Recently closed** switch between light and dark for this session. The toolbar menu
can restore the system appearance and open developer tools.

- Pin the current tab with the star in the address bar. Pinned tabs stay above groups.
- Select **Studio** above the tab list to create a named group or move the current tab
  into an existing group. Select a group heading to collapse or expand it.
- Press **Ctrl+K** (**Command+K** on macOS) to search titles and addresses, including
  tabs in collapsed groups. Enter chooses the first result. Escape dismisses the panel.
- Choose **Recently closed** or press **Ctrl+Shift+T** (**Command+Shift+T** on macOS)
  to reopen a page. The browser keeps the last 25 eligible destinations in memory
  (HTTP, HTTPS, file, IPFS and IPNS). Reopening loads the URL in a fresh tab and
  restores its section. Page history, form values and scroll position are discarded.

Pins, groups and recently closed pages last until the window closes.

### Immersive mode

Choose **Immersive mode** in the toolbar menu or press **Ctrl+Shift+F**
(**Command+Shift+F** on macOS). The page fills the window. Rest the pointer at
the top edge for navigation or the left edge for tabs. Both panels float over the
page and fade away when you move back to the document.

**Ctrl+L** (**Command+L** on macOS) opens the address field and keeps it visible
while you type. Press **Escape** to cancel editing. Use the same mode shortcut or
**Exit immersive mode** to restore the previous sidebar layout.

**F11** toggles native fullscreen independently. Window controls follow the host
platform in windowed mode. Errors and gateway notices can still appear over the page.

### Page loading

Each desktop tab prepares one fresh JavaScript environment in the background when
the tab opens and after navigation. Preparation runs browser code only. The next
page gets its own document, URL, cookies and settings when it starts. The spare
thread and its heap expire after 30 seconds of inactivity, so a navigation after
a long pause may spend more time on setup.

For small HTML pages with inline styles, the worker can publish a frame from the
parsed document while scripts run. The page may change as scripts and resources
finish. Frame availability measures CPU rendering and excludes display presentation.

### Inspect requests

Press **F12** and choose **Network**. Each tab keeps its latest 256 requests for the
current page, even while the panel is closed. Reload starts a fresh capture. Filter by
URL, method, status code or content type. Select a row to see its URL, timing, error
category and available response headers. Choose **Response** to read up to 16 KiB of decoded text or a hexadecimal preview of
the first 256 bytes of binary data. Previews never execute page code or repeat a request.
The panel omits Set-Cookie.

The waterfall shows when each request started relative to navigation and how long it
took. Size counts decoded body bytes. Widen the window to show all columns.

### User agent

Untitled Browser sends a platform-specific desktop string with an `UntitledBrowser/<version>`
product token and Chrome compatibility tokens. HTTP, WebSocket handshakes and
`navigator.userAgent` share the same default.

For compatibility testing, set `UNTITLED_BROWSER_USER_AGENT` before launching the desktop app
or WebDriver. For example, on Linux or macOS run
`UNTITLED_BROWSER_USER_AGENT='Example/1.0' ./scripts/run-browser.sh`.
The override accepts nonempty printable ASCII and leaves `navigator.platform` unchanged.
An explicit request header still takes precedence for that request.

### Windows

Install Rust's default **MSVC** toolchain and the **Desktop development with C++** workload
from Visual Studio Build Tools. Rune uses Direct3D 12 for presentation and can use Windows'
WARP software adapter when no suitable hardware adapter is present. A normal desktop login
is required to open a window.

The GNU Rust target is not the CI target. Building it additionally requires MinGW-w64
binutils; Rune's [installation notes](https://github.com/anomalyco/rune#add-it) describe the
`dlltool` setup.

### Linux

Install the Wayland, XKB and udev development libraries before building. For Debian/Ubuntu:

```sh
sudo apt-get install pkg-config libudev-dev libxkbcommon-dev libwayland-dev \
  libxkbcommon-x11-0 mesa-vulkan-drivers fonts-dejavu-core
```

Fedora uses `systemd-devel`, `libxkbcommon-devel` and `wayland-devel`. Arch uses `systemd-libs`, `libxkbcommon` and `wayland`.
Run the window from an X11 or Wayland desktop session. Rune presents through Vulkan, so
install the Vulkan driver appropriate to your GPU, or Mesa's software Vulkan driver.
The desktop app bundles Inter as its default page font. Installed fonts still provide
fallback glyphs. DejaVu Sans also supports the standalone engine test suite.

For Chinese, Japanese and Korean text, install Noto Sans CJK (Debian/Ubuntu
`fonts-noto-cjk`). Untitled Browser also looks for `NotoSansCJK-Regular.ttc` and
`NotoSansCJK-VF.otf.ttc` under `$XDG_DATA_HOME/fonts` (default `~/.local/share/fonts`).
For a Nix package containing `share/fonts/opentype/noto-cjk/NotoSansCJK-VF.otf.ttc`,
include its `share` directory in `XDG_DATA_DIRS` when launching Untitled Browser.
Restart Untitled Browser after adding fonts.

A missing `DISPLAY` and `WAYLAND_DISPLAY` means there is no desktop for a window. SSH,
containers, and CI can still run the headless tools below when a Vulkan adapter is available.

### macOS

To test without installing Rust, download a build from
[Desktop Actions on main](https://github.com/lucid-softworks/browser/actions/workflows/desktop.yml?query=branch%3Amain):

1. Open the newest successful **push to main** run.
2. Under **Artifacts**, download `untitled-browser-macos-arm64` for an Apple Silicon Mac
   (M1 or later) running macOS 13 or newer. GitHub requires you to sign in to download Actions artifacts.
3. Extract the artifact ZIP, open its `.dmg`, and drag **Untitled Browser.app** onto **Applications**.
   The installer window places Untitled Browser on the left and Applications on the right, with a drag arrow.
4. Eject the disk image and open Untitled Browser from Applications. To update, quit Untitled Browser and
   replace the existing app with the newer build.

These are ad-hoc signed development builds, **not Apple-notarized releases**. If macOS blocks
the first launch and you trust the build you downloaded from this repository, use
**System Settings → Privacy & Security → Open Anyway**, following
[Apple's instructions](https://support.apple.com/en-us/102445). Do not disable Gatekeeper.
Each filename includes its version, architecture, and source commit. A SHA-256 checksum is
included beside the DMG. Artifacts are retained for 30 days; every push to `main` builds new ones.

For a local build instead:

Install the Xcode command-line tools (`xcode-select --install`) and Rust. The shared desktop
app is a Rust executable and uses Rune's Metal presentation.

## Passkeys

On a top-level HTTPS page or HTTP localhost, choose the site's passkey registration
or sign-in action. Windows uses the Windows WebAuthn picker, including Windows Hello
and supported security keys. The browser must be in the foreground.

On macOS 14.4 or later, a provisioned build can use iCloud Keychain and other
passkey providers through Apple's system sheet. Allow browser access when macOS
asks, then follow the system prompt to verify with Touch ID or another available
method. macOS controls verification and keeps biometric data outside Browser.
The system sheet can also offer a security key at sign-in.

Linux, ad-hoc macOS builds and explicit USB registrations on macOS use a USB FIDO2
security key with discoverable credential support. Install a graphical Pinentry
executable on the browser's PATH (`pinentry` on Linux, `pinentry-mac` or `pinentry`
on macOS). Linux also needs permission to access the key's hidraw device.
Confirm the site and relying party in the native prompt, then touch the key
and enter its PIN in Pinentry if asked.

This implementation supports interactive registration and sign-in. It does not
provide conditional autofill, WebAuthn extensions, direct attestation or iframe
requests. Headless clients have no provider by default.

### Provisioning a macOS build for passkeys

The organization's Apple Developer Account Holder must request Apple's
[browser public-key credential entitlement](https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.developer.web-browser.public-key-credential)
for `com.lucidsoftworks.browser`. After approval, generate a Developer ID
provisioning profile with that capability. Set `BROWSER_MACOS_PASSKEY_PROFILE`
to the profile path and `BROWSER_MACOS_SIGN_IDENTITY` to the matching Developer ID
Application signing identity when running `scripts/package-macos.sh`.
The script embeds the profile, checks the bundle ID and capability, and signs
the app with the managed entitlement. Notarization is separate. Leave both
settings unset for the usual ad-hoc test build.

To verify a provisioned build, use a test account on an HTTPS site. Register a
platform passkey, sign out, then sign back in with Touch ID. Cancel a second
attempt and confirm that no USB prompt follows. Repeat sign-in with a previously
registered USB key to check the security-key option.

## Experimental decentralized navigation

Set either gateway before starting Browser. Both are disabled by default. For example,
with a local IPFS subdomain gateway on port 8080, use

```sh
BROWSER_IPFS_GATEWAY=http://localhost:8080 cargo run --locked -p browser-desktop -- --url ipns://docs.ipfs.tech/
```

- `BROWSER_IPFS_GATEWAY` accepts a subdomain gateway origin such as `https://dweb.link`.
  Enter `ipfs://<CID>/path` or `ipns://<key-or-DNSLink-name>/path` in the address bar.
  IPFS supports CIDv0 and CIDv1. IPNS keys must be libp2p-key CIDs.
- `BROWSER_ENS_GATEWAY` accepts a suffix origin such as `https://eth.limo`.
  Entering `alice.eth/docs/` opens `https://alice.eth.limo/docs/`. The gateway resolves ENS.
  Explicit HTTP and HTTPS URLs keep their ordinary meaning.

Use HTTPS for remote gateways. Only `localhost` accepts HTTP. Names must use ASCII DNS
labels. Gateway operators see the requests and control the returned content. Browser
does not verify it independently. The gateway’s HTTP(S) URL is the document origin for scripts,
cookies and storage. The address bar and history keep the decentralized address for
same-origin links and redirects. A **Gateway** label identifies these pages, and the
status bar names the provider. Cross-origin redirects show the actual destination.
This experiment covers top-level navigation.
Use relative or HTTP(S) URLs for embedded resources.

### Native IPFS and signed IPNS

Set `BROWSER_IPFS_PEER` before launch to select the experimental Rust client for
`ipfs://` and `ipns://`. Use a TCP multiaddress with a literal IPv4 or IPv6 address
and the peer's ID. For example, replace `PEER_ID` below with the ID of a local node
that already has the site’s blocks.

```sh
BROWSER_IPFS_PEER=/ip4/127.0.0.1/tcp/4001/p2p/PEER_ID cargo run --locked -p browser-desktop
```

The peer sees your network address and the names and block identifiers you request.
Browser uses a fresh identity for each connection, opens no listener, serves no
blocks and contacts only the configured peer by default. There is no automatic gateway fallback.
Unset `BROWSER_IPFS_PEER` to return to configured gateways. Bare ENS names still
use their separately configured gateway.

- Set `BROWSER_IPFS_DISCOVERY=1` to allow one-hop provider discovery. If the
  configured peer cannot supply a block, Browser asks it for providers over
  Kademlia and tries up to four public TCP addresses on ports 1024 and above.
  These peers can see your IP address and requested block IDs. Browser may
  reuse a provider for subsequent blocks of that file. IPNS lookups still go
  only to the configured peer. Offline mode always disables discovery.
- **Verified IPFS** means Browser checked the document’s blocks against the requested
  CID. It does not authenticate the author or verify external HTTP(S) resources.
  Browser supports SHA-256 raw blocks and UnixFS files and directories, including
  `index.html`. Each resource has a 15-second budget and limits of 64 blocks,
  2 MiB per block and 16 MiB of assembled content.
- For `ipns://`, use an Ed25519 libp2p-key CID. The peer must support Kademlia
  and have a signed record pointing directly to `/ipfs/<CID>`. Browser verifies
  the name, signature and expiry and rejects older records than those it has
  retained. One peer can withhold a newer record. Navigation commits the resolved
  `ipfs://` address so relative resources and reload stay on that snapshot.
  Re-enter the name for a fresh lookup. DNSLink and chained names require a gateway.
- Set `BROWSER_IPFS_PEER=offline` to use cached blocks and unexpired signed records
  without contacting a peer. This affects IPFS and IPNS only. External URLs can
  still use the network. Browser rechecks cached data on every read. The cache
  under `NET_CACHE_DIR` holds up to 1,024 blocks (128 MiB total) and 256 signed
  records. Browser evicts the oldest stored blocks first when space runs out.
  Set `NET_CACHE_DIR=off` to disable disk caching.

## Headless inspection

The desktop crate enables Rune's `tooling` feature, including in release builds. Rune can
render the shell without opening a window:

```sh
cargo run --locked -p browser-desktop -- --wait-for-page --snap /tmp/browser.png --size 1200x800
cargo run --locked -p browser-desktop -- --wait-for-page --tree /tmp/browser-tree.json
```

Use paths appropriate to the host OS, for example `browser.png` on Windows. A snapshot still
needs a GPU backend or software Vulkan adapter on Linux. Rune's `--script` tooling can drive
controls before taking a snapshot; see the [Rune tooling documentation](https://github.com/anomalyco/rune/blob/dev/crates/rune/README.md#agent-tooling-headless-no-window-same-renderer-fixed-virtual-clock).
The page engine performs real asynchronous work. Use `--wait-for-page` for snapshots and
scripted inspection: it waits for the worker to finish queued page operations, with a
30-second timeout. It cannot guarantee that a page will never start more network work later.
Omit this flag during ordinary interactive browsing so the UI never waits for a page.

## Validation and scope

`.github/workflows/desktop.yml` runs workspace tests on Windows, Linux and Apple Silicon Macs
for PRs that change workspace inputs or the workflow itself. PR runs do
not produce desktop packages. To build a package before merging, manually run the Desktop
workflow on the branch.

On pushes to `main`, tagged releases and manual runs, packaging runs alongside tests on
each platform using the release profile with optimization level 3 and thin LTO.
Check both jobs before using a build, since an artifact can be uploaded while tests are still
running. macOS jobs create and verify an app bundle and a drag-to-Applications
DMG. Windows and Linux jobs upload portable executables.

These build checks do not replace manual checks of windowing, GPU drivers, input methods, and display scaling on each
OS. macOS packaging verifies the executable architecture, bundle metadata, ad-hoc signature,
and disk-image integrity on native runners. It then mounts the finished image read-only,
checks the Finder layout and Applications shortcut, and verifies/launches a copy of the app
extracted from that image. Signing does not provide Apple notarization.
After downloading an artifact on Linux, restore its executable bit with
`chmod +x browser` before launching.
Each artifact includes the browser MIT license and the bundled Inter font's SIL Open Font
License (`Inter-LICENSE.txt`). Retain those license files when redistributing the binary.
Font provenance is recorded in `crates/desktop/assets/README.md`.

JavaScript execution has a 20-second deadline, including timer and promise
callbacks. Closing a tab interrupts its running JavaScript without blocking the desktop UI.
After a deadline, reload the page to resume scripting; the last rendered document remains
visible. Native host operations use their own timeouts, and JavaScript heap-byte limits
are not yet available. See the [engine memory model](development.md#memory-model).

Engine-only builds can omit the desktop toolkit and its system libraries:

```sh
cargo build --locked --workspace --exclude browser-desktop
cargo test --locked --workspace --exclude browser-desktop
```
