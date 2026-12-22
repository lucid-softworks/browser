# Desktop browser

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

### Chrome extensions

The Rust desktop app supports a subset of Manifest V2 and V3. Use only trusted packages.
Store installs and updates require approval in the browser window. The developer flag
`--load-extension` trusts the local package immediately, including permission to read and
change matching pages. The Swift shell has no extension controls.

#### Load or install

Pass a directory containing `manifest.json`, a ZIP with that file at its root, or a signed
CRX3 file. Repeat the flag for multiple extensions. Omit it on the next launch to stop
loading a local package.

```sh
cargo run --locked -p browser-desktop -- \
  --load-extension=/path/to/extension --url https://example.com
```

To install from the Chrome Web Store, set `ID` to the 32-letter extension ID from its
listing. The install and uninstall flags also accept a quoted Chrome Web Store listing URL.
Review the store ID, version and access list in the browser. Choose **Allow and install**
to activate a new package, then reload any open pages where it should run. **Cancel**
discards the candidate. An approved update takes effect on the next launch.

```sh
cargo run --locked -p browser-desktop -- --install-extension="$ID"
cargo run --locked -p browser-desktop -- --uninstall-extension="$ID"
cargo run --locked -p browser-desktop -- --disable-extensions
```

- Store downloads use HTTPS without page cookies. The loader checks the CRX3 developer
  signature and matches its ID to the requested ID before executing any scripts. This
  checks package identity only. Directories and plain ZIPs have no signature checks.
- Installed CRXs reload on startup. The app stores packages and per-extension settings
  under `lucid-browser/extensions` in the user's data directory (XDG data home, macOS
  Application Support, or Windows LocalAppData). Uninstall keeps settings. After successful
  removal, a saved `runtime.setUninstallURL` opens in a new tab. Only HTTP(S)
  addresses without embedded credentials are accepted. Local directory
  and ZIP IDs depend on the canonical path. `--disable-extensions` skips all extensions for
  that launch, including update checks. Watch the status bar and stderr for errors.
- On startup the browser checks installed store IDs for updates if the last successful
  check was at least 24 hours ago. This requests the full signed package from Google.
  Run the install command again to force a check. Same or older versions are skipped.
  There is no in-page “Add to Chrome” integration. The download request uses a fixed
  Chrome compatibility version. Some store packages are
  unavailable, use unsupported signing keys, or require APIs this browser lacks.
- Archives are limited to 32 MiB and 16,384 entries. The manifest and initially declared
  scripts and styles must be UTF-8 and fit in a combined 32 MiB. Package paths must stay
  inside the extension. Restart after editing local files.

#### Optional access and native applications

An extension can request optional `tabs`, `activeTab`, `webNavigation`, `cookies`,
`sessions`, `contextMenus`, `notifications`, `management`, `contentSettings`,
`browsingData`, `pageCapture` and HTTP(S) host permissions declared in its manifest. Use the toolbar action or a bound command to start
the request. The browser accepts one request within five seconds of that gesture. Choose
**Allow access** or **Cancel** in the browser panel. Approved grants persist in the profile.
Revocation through `permissions.remove` takes effect immediately for subsequent checks.
Reload an existing page to create a new scripting context after adding host access.

Native messaging is opt-in per launch. Only register a trusted host because the browser
can start its executable with your operating-system privileges. Pass the path to the
host's JSON manifest separately from the extension package.

```sh
cargo run --locked -p browser-desktop -- \
  --native-host=/absolute/path/to/host.json --load-extension=/path/to/extension
```

The host manifest must specify a `name`, `"type": "stdio"`, an absolute executable
`path` and an exact `chrome-extension://ID/` entry in `allowed_origins`. Unpacked IDs
depend on the canonical path. Windows hosts require an EXE. The browser does not scan
Chrome profiles or registry entries. Each message can carry up to 1 MiB of UTF-8 JSON.
An extension can open eight connections. One-shot requests time out after 30 seconds.

#### Extension data and desktop controls

Extensions with `bookmarks` share a profile tree in `bookmarks.json` under the extension
profile directory. The tree starts with a bookmarks bar and an Other bookmarks folder.
There is no separate bookmark editor in the desktop window.

With `downloads` and a matching host grant, extensions can save HTTP(S) GET and POST responses to
`downloads/<extension-id>/` under that directory. A name collision adds a numeric suffix.
The downloads permission can also save generated `data:` URLs, including URLs created
from Blobs, without a host grant. The encoded payload is limited to 12 MiB
and the decoded file to 8 MiB. History stores the media type and omits
the payload. The browser never launches these files. The transfer uses a separate client without page
cookies. Downloads support custom headers, text POST bodies and up to ten redirects,
with each destination checked against the host grant. Authorization is stripped on
cross-origin redirects. Only a single filename is accepted. The limit is 64 MiB per
file, four active jobs per extension and 1,000 retained job records per session. Pausing and
cancelling take effect between chunks. Closing the browser during a transfer can leave a
partial file. Erasing a history record leaves the downloaded file in place.

Right-click an HTTP(S) page, link or selection to see matching extension menu items below
the page. Opening **Console** loads packaged DevTools pages for the active tab. Select a
registered panel to open it in the extension view. Closing the console unloads its tools.

Extensions with the `history` permission share `history.json` in the extension profile.
While at least one is loaded, the browser records up to 5,000 completed HTTP(S) visits,
including page titles and URLs. URLs with embedded credentials are excluded. The history
survives restarts and uninstalling an extension. Deleting visits affects every extension
using that profile. This history is separate from each tab’s back and forward list.

Extensions can communicate within one profile. The receiving extension must have a
background script and list the sender’s extension ID in `externally_connectable.ids`.
A wildcard permits all extensions in the profile. Web pages cannot initiate connections.

Proxy settings affect covered page requests in the profile. The most recently applied
active setting wins. Fixed HTTP, SOCKS4 and SOCKS5 proxies support per-scheme routing,
a fallback server, scheme and port filters, hostname patterns, IPv4 and IPv6 CIDR
ranges and `<local>`. The browser selects a route
for the initial URL and keeps it across automatic redirects. Page WebSockets, store downloads,
extension downloads and extension-owned fetches bypass these settings. A proxy extension
cannot guarantee that all browser traffic goes through its server.

For `pac_script`, supply inline `pacScript.data` or an HTTP(S) `pacScript.url` with a
matching host grant. Setting the URL fetches the script without credentials or
redirects. The profile keeps that copy until the setting changes. The isolated
`FindProxyForURL(url, host)` context supports hostname and glob matching,
`weekdayRange`, `dateRange`, `timeRange`, `dnsResolve`, `isResolvable`, `isInNet`
and their extended DNS and address variants. Each evaluation allows eight DNS
lookups within a 500 ms total budget. HTTPS lookups receive the origin and a
trailing slash. PAC errors can trigger `onProxyError`.

Bodyless GET and HEAD requests can try up to four routes in order after a DNS,
connection or proxy connection failure. A direct fallback requires an explicit
`DIRECT` route. Automatic proxy discovery is unavailable.

For HTTP proxies, the controlling extension can answer Basic authentication
challenges on bodyless GET and HEAD requests. Use a background
`webRequest.onAuthRequired` listener with `webRequest`, host access,
`webRequestAuthProvider` and the `asyncBlocking` callback option. MV2 backgrounds
with `webRequestBlocking` can also return credentials synchronously. The browser
waits up to two seconds for a decision and retries once. The credentials apply to
that request only. For HTTPS the proxy receives them on CONNECT and the listener
gets an empty realm because the transport omits the tunnel challenge headers.
Automatic redirects stop after authentication. SOCKS authentication and
origin-server credential prompts are unsupported.

Extensions with `privacy` can get, set, clear and observe regular-profile
`websites.doNotTrackEnabled`, `websites.referrersEnabled` and
`network.webRTCIPHandlingPolicy`. Network prediction and hyperlink auditing report
`false` and `not_controllable` because the engine implements neither feature.
For writable settings the last setting applied per key wins. Do Not
Track adds a DNT header to covered page requests and sets `navigator.doNotTrack`
on the next page load. Turning off referrers strips application-supplied Referer
headers on those requests. The WebRTC policy accepts `default` or
`disable_non_proxied_udp`. The latter blocks external UDP traffic while allowing
data and media between documents of the same loaded extension.

Content settings support regular-profile allow and block rules for JavaScript,
images and sound. Each extension can store 1,024 rules per type. The most
specific matching primary and secondary patterns win within each extension.
Across extensions the last loaded matching extension wins. JavaScript and sound
settings apply on navigation. Blocking JavaScript preserves static markup and
skips page and content scripts. Image rules check the initial network request.

The desktop shell can open packaged options HTML through `runtime.openOptionsPage`,
or directly from the toolbar for an options-only extension. The options view shares
the popup slot. Toolbar icons accept packaged raster images up to 1024 × 1024 or
`ImageData` up to 256 × 256. When decoding fails, the default action shows its title.

The debugger requires the `debugger` permission and a matching host grant. It accepts
tab targets by `tabId` or numeric string `targetId` and protocol versions 1.0 through 1.3.
`Runtime.enable` reports the main execution context (ID 1). Evaluation can return
values or up to 1,024 object handles per attachment. Use `getProperties`,
`callFunctionOn`, `awaitPromise`, `releaseObject` and `releaseObjectGroup` to work
with those handles. Promise evaluation times out after 30 seconds.
Page commands include `Page.bringToFront`, `Page.getFrameTree`, `Page.reload`,
`Page.getLayoutMetrics`, PNG, JPEG or lossless WebP `Page.captureScreenshot` with scaled clips and full-height capture at viewport width (up to 16 megapixels),
MHTML `Page.captureSnapshot`, `Page.getResourceTree`, `Page.getResourceContent`,
`Page.searchInResource`, `Network.searchInResponseBody` and `Network.getResponseBody`.
The resource tree includes the main document and collected same-origin resources.
The original document source is retained up to 4 MiB and the subresource budget is
another 4 MiB. Searches return up to 4,096 lines and 1 MiB of matched text.
DOM commands include getDocument, describeNode, getAttributes, getOuterHTML,
querySelector, querySelectorAll, getBoxModel, getContentQuads and getNodeForLocation.
Use `DOM.resolveNode` and `DOM.requestNode` to convert between nodes and handles.
DOM supports text and selector searches, paged results and discard, backend node
ID conversion, class collection, computed style filtering and editing multiple
attributes as text. Each attachment can keep 16 searches with 8,192 hits each.
`Target.getTargetInfo` describes the attached tab. `Network.setBlockedURLs`
accepts up to 128 wildcard patterns for covered, granted requests in that tab.
`Network.getRequestPostData` reads captured text uploads up to 256 KiB per
request, with a 128-request and 1 MiB total limit. Disabling network inspection
clears the filters and retained bodies.
The debugger can set and remove attributes, edit node values and outer HTML,
focus and scroll elements, and remove, move or copy nodes. Input commands
support synthetic pointer and keyboard events and text insertion.
`Storage.getStorageKeyForFrame` and DOMStorage reads, writes, removals and
clears are scoped to the inspected main frame's local and session storage.
The Runtime, Page, DOM, CSS and Network domains support enable and disable. Enable DOM
before CSS to use `CSS.getComputedStyleForNode` and `CSS.getInlineStylesForNode`. DOM snapshots are
limited to depth 64, 8,192 nodes and a 2 MiB serialized response.
Navigation outside granted hosts detaches the debugger. A client can retain up to
256 bodies of 256 KiB each within a 2 MiB encoded budget per inspected tab.
Redirected responses with a different final URL omit bodies and headers.

An extension with `storage` can read an optional, read-only `storage.managed` policy
from `managed/<extension-id>.json` in the extension profile. The JSON object can be
up to 1 MiB. Restart to load changes. The `unlimitedStorage` permission exempts
`storage.local` from the 10 MiB profile quota. The session quota still applies.

`tabs.captureVisibleTab` captures the active page viewport as PNG or JPEG. It requires
a user-granted `activeTab` or `<all_urls>`. Captures exclude browser controls, other
tabs and the desktop. The limit is one request every 500 ms per extension, with a
16-megapixel viewport and 11 MiB encoded image limit.

Extensions with `pageCapture` can use `saveAsMHTML` with granted host access or
a toolbar-granted activeTab. The result is a Blob with the current DOM and up to
256 same-origin subresources collected during loading, capped at 4 MiB before
encoding. Saving never refetches the page. Frames and cross-origin resources
are omitted. Reload after enabling the extension to collect resource bodies.

For `tabCapture`, use the toolbar or a bound shortcut on an HTTP(S) tab. Within
five seconds the extension can request audio, video or both or reserve a single-use
stream ID for its own `navigator.mediaDevices.getUserMedia` tab source. The ID
expires after five seconds. **Stop sharing** ends capture, as do tab
deactivation, document navigation, and closing the consuming context. A
`MediaStreamTrackProcessor` reader pulls RGBA frames up to 640 × 360 at up to
10 fps. The default bounds are 320 × 180. `getCapabilities`, `getSettings`
and `applyConstraints` expose the source and adjust size and frame rate limits.
Exact dimensions are unavailable. The capture contains page content
only.

Extensions declaring `desktopCapture` can request a native chooser with
`chooseDesktopMedia` or `navigator.mediaDevices.getDisplayMedia` after a toolbar
action or shortcut. The user can cancel or select the active tab. Linux X11
also offers the current browser window through XComposite and the entire
X11 screen, subject to the requested sources. The latter includes other visible
applications. Display capture supports 32-bit BGRX visuals up to 16 megapixels.
Unsupported sources never fall back to broader capture. Choices expire after
60 seconds. `cancelChooseDesktopMedia` dismisses a pending request.
The resulting stream ID can be used once by the same extension within five seconds.

Extensions can filter `tabs.query` by `audible` and `muted`, listen for
`tabs.onUpdated` changes and use `tabs.update` to mute speaker output.
Muting preserves the signal sent to an authorized capture.

Tab audio comes from the top-level document's 48 kHz Web Audio mix. A track
processor returns mono PCM in 20 ms blocks. Desktop capture can include audio
when the extension requests audio and the user selects the tab. Microphones,
subframe audio, system audio and other applications' sound are excluded.

Desktop playback uses the default output device when available. Headless
sessions render silently. Supported sources include oscillators, constant
sources, gain nodes, audio buffers and short audio clips via `new Audio()`
or `<audio>`. Decoding accepts up to 512 KiB of WAV, MP3, FLAC or Ogg
input and up to 30 seconds of mono or stereo samples. Each document supports
four contexts with 256 nodes and 16 MiB of source samples per context.

`MediaRecorder` in capture-enabled extension contexts produces WebM with
Opus audio, AV1 video or both. Streams and tracks support cloning. Clones share
a source and can be disabled or stopped individually. Up to four audio recorders
can share one source. Recording supports pause, resume, requestData, stop and
timed chunks. Chunks
also flush at 4 MiB. Concatenate them in order to play a recording. The
minimum encoded dimensions are 16 × 16.

Privileged extension documents, including offscreen documents opened for
`WEB_RTC`, support `RTCPeerConnection`. With no ICE servers, communication
stays on loopback between documents of the same extension. In-band data channels
carry strings or binary data using ICE, DTLS and SCTP. Each document can open
four peers, with 16 peers per extension, 16 channels per peer and 64 KiB per
message.

To reach another peer, specify up to four UDP `stun:` or `turn:` URLs.
The browser tries them in order and uses the first successful server. TURN
accepts a username and password credential. With `iceTransportPolicy: "relay"`
only TURN allocations are eligible, and failure never falls back to direct UDP.
Hostnames resolve over IPv4. Bracketed IPv6 literals select IPv6 transport.
Use one address family per connection.

The server hostname and remote candidate IPs need matching HTTPS host grants.
Loopback and private IPs also require an explicit address in the manifest.
Ports below 1024, link-local addresses and multicast are unavailable. Fixed
proxy or PAC settings disable external UDP. Tests use separate extensions,
local STUN servers and an isolated coturn relay. Public NAT traversal and
interoperability with other browsers have yet to be verified.

Use `addTrack` for one audio and one video sender. The offering peer can use
`offerToReceiveAudio` and `offerToReceiveVideo` in `createOffer` to request
media from the answering peer. Add the corresponding tracks before answering.
The receiving peer gets `track` events and can read samples and pictures
through `MediaStreamTrackProcessor`. Audio uses mono 48 kHz Opus in 20 ms
packets. Video uses 8-bit AV1 at up to 640 × 360. Sources can be authorized
capture tracks or `MediaStreamTrackGenerator` streams of signed 16-bit
`AudioData` or packed RGBA `VideoFrame` objects. Senders can replace tracks
with others of the same kind. TURN over TCP or TLS, renegotiation and automatic
remote playback remain unavailable.

To use a manifest `omnibox.keyword`, type the keyword followed by a space in
the address bar. Only the following query goes to the extension. Use the arrow
keys and Enter or click a suggestion. Escape cancels and Shift+Delete removes
a deletable suggestion.

#### Compatibility

| Area | What works | Limits |
|---|---|---|
| Content scripts | HTTP(S) match patterns, include/exclude globs, CSS, isolated and MAIN worlds, matching `all_frames` subframes | Inherited about:blank and srcdoc frames require match_about_blank or match_origin_as_fallback. No file URLs or sandboxed opaque frames. Isolated scripts can use same-origin fetch and WebSocket connections. The DOM is already parsed at `document_start`. Same-document worlds exchange JSON-compatible `postMessage` data and synthetic window/document Event and CustomEvent payloads asynchronously. Each recipient queues up to 64 events of 64 KiB each. No cross-world port transfer or synchronous cancellation. |
| Background | MV3 classic and module service worker entry points, local module imports, MV2 background scripts and HTML pages, startup and install events | MV3 workers and nonpersistent MV2 pages release their JS heap after 30 idle seconds and restart on events, including alarms. Open connections and pending work can keep them alive. The runtime fires `onSuspend` before unloading and `onSuspendCanceled` if queued work prevents suspension. Persistent MV2 pages stay loaded. Inline background scripts are unsupported. |
| Runtime | Manifest, ID, resource URLs, one-shot messages, promise and callback replies, ports, MV2 extension messaging aliases including sendRequest and onRequest | Privileged contexts can use `getPackageDirectoryEntry` to enumerate files in batches of 100 and read package data. Supports `getPlatformInfo`, `sendNativeMessage` and `connectNative` with registered hosts. Privileged extension contexts can send messages and open ports to allowlisted backgrounds. Contexts include document IDs and origins where available, with filters for both. Senders include document IDs where available. Runtime messages go to the background. Background messages can reach the offscreen document. |
| Bookmarks | Tree, subtree, children, get, recent, search, create, update, move, remove, removeTree and change events | HTTP(S) URLs, protected root folders and a 16 MiB profile file limit. |
| Cookies | get, getAll, set, remove and getAllCookieStores, including HttpOnly cookies | Requires cookies and a matching host grant. One unpartitioned store. Host-only and domain cookies. Domain writes require access to the parent domain and reject public suffixes. onChanged covers HTTP, script and extension writes or removals, with bounded queues and lazy expiry. |
| Downloads | download, search, pause, resume, cancel, erase and lifecycle events | Per-extension session records. Search and erase support exact fields, positive and negative terms, byte limits, URL and filename regexes and sorting. No Save As dialog, opening files or resuming interrupted transfers. |
| Context menus | Create, update, remove, removeAll and click events for page, link, selection and all contexts, with URL filters | Normal items, checkboxes, grouped radio buttons and separators. Child items show their parent path. Use the background script for click handlers. |
| Offscreen | createDocument, hasDocument, closeDocument, runtime.getContexts, DOM and runtime messaging | One packaged document for DOM parsing, DOM scraping, local storage, blobs, workers, WebRTC media and data channels, media capture, audio playback or testing. Documents opened solely for `AUDIO_PLAYBACK` close after 30 seconds of silence. |
| DevTools | devtools_page, inspectedWindow.tabId, getResources, getContent, main-frame eval, reload, panels.create, visibility events, network.getHAR, onRequestFinished and onNavigated | Inspection requires matching host access. Each open context retains up to 256 requests including filtered headers, timing, status and getContent. Partial HAR and debugger protocol. No evaluation options or sidebar. |
| Management | getSelf, get and getAll | Read-only details for loaded extensions in this profile. |
| Sessions | getRecentlyClosed, restore and onChanged | Up to 25 HTTP(S) tabs per running extension. Restores the address. No remote sessions. |
| Reading list | addEntry, updateEntry, removeEntry, query and change events | HTTP(S) entries shared in a profile, up to 2 MiB. |
| Top sites | topSites.get | Up to ten URLs ranked by visit count then recency from the last 5,000 local visits. History events require separate history access. |
| Content settings | get, set and clear for javascript, images and sound | Regular profiles only. Rules and timing are described above. |
| History | search, getVisits, addUrl, deleteUrl, deleteRange, deleteAll, onVisited and onVisitRemoved | Profile-local visits with link transitions. No imported history. |
| Notifications | create, update, clear, getAll, getPermissionLevel, clicks, buttons and close events | Basic, list and progress notifications in the browser window with up to two buttons. No OS notification service. |
| Side panels | Manifest default_path, per-tab options, panel behavior, open, close and visibility events | Shares the 320 × 360 extension view with popups. Switching tabs closes the view. Programmatic opening requires a user gesture. |
| Privacy | get, set, clear and onChange for Do Not Track, referrers and WebRTC IP handling | The supported regular-profile settings and request coverage are described above. |
| WebRTC | UDP STUN and TURN, data channels, Opus and AV1 tracks, senders, receivers and data channel stats | Privileged documents only. See the transport and media limits above. |
| Proxy | settings.get, set, clear, onChange and onProxyError for regular profiles | System and direct use the default transport. Fixed HTTP, SOCKS4, SOCKS5 and inline or hosted PAC with the limits above. |
| Identity | getRedirectURL constructs a URL locally | No account information, Google sign-in, OAuth token service or launchWebAuthFlow. |
| Web requests | Filtered onAuthRequired for proxy challenges, onBeforeRequest, onBeforeSendHeaders, onSendHeaders, onHeadersReceived, onResponseStarted, onCompleted and onErrorOccurred | Requires webRequest and host grants for target and initiating page. Listeners can request application headers and up to 256 KiB of text XHR or Fetch upload data. Cookie and authorization headers are redacted. No per-hop events. MV2 background listeners with webRequestBlocking can cancel synchronously in onBeforeRequest, onBeforeSendHeaders and onHeadersReceived. The header stages can replace or remove the editable fields described below. Cancellation decisions time out after 250 ms per extension and allow the request to proceed. Proxy challenges use the separate timeout above. |
| Storage | `local`, `sync`, `session`, read-only `managed`, change events, get/set/remove/clear, getKeys, getBytesInUse and setAccessLevel with the storage permission | Sync data stays on this machine. Session storage defaults to trusted contexts. Access levels last for the session. Reload to expose a newly granted storage area to existing scripts. |
| Permissions and alarms | `permissions.getAll`, wildcard-aware `contains`, `request`, `remove`, grant change events, named and repeating alarms, get/list/clear and onAlarm | Optional grants may narrow declared schemes, hosts and path prefixes. Only the optional permissions listed above. Alarms persist in the profile unless persistAcrossSessions is false. Repeats run at most once every 30 seconds. |
| Toolbar | Action buttons, tab badges and titles, click listeners, popup HTML with local JS and CSS, get/set popup, enable/disable and isEnabled | Manifest icons, setIcon, badge background and text colors, openPopup and a fixed 320 × 360 panel. Disabled actions are hidden. |
| System information | system.cpu.getInfo and system.memory.getInfo with matching permissions | Linux desktop reads processor usage and physical memory from procfs, plus CPU temperature sensors where available. |
| Storage devices | `system.storage.getInfo`, `getAvailableCapacity`, `onAttached` and `onDetached` | Linux desktop reports mounted local block devices. Device IDs use major and minor numbers. No ejection. |
| Displays and idle | system.display.getInfo, onDisplayChanged, idle.queryState, setDetectionInterval and onStateChanged | Linux X11 with RandR and ScreenSaver. Read-only monitor bounds and DPI. Work area uses full bounds. Reports active and idle, without lock detection. |
| Address bar | omnibox default suggestion, input start, change, entry, cancellation and deletion events | Up to five suggestions, plain text descriptions and currentTab disposition. |
| Commands | getAll and onCommand, including action shortcuts | Ctrl or Ctrl+Shift plus an ASCII letter or digit, with Command on macOS. Browser shortcuts take precedence. |
| Windows | create, update, remove, get, getAll, getCurrent, getLastFocused, populated tabs, creation, removal, focus and bounds events | Native Rune windows. Popup windows retain browser controls. Placement depends on the window manager. No incognito or native window creation in headless mode. |
| Navigation | Filtered webNavigation lifecycle events, DOMContentLoaded, top-level fragment and History API updates, getFrame and getAllFrames | Frame lookup supports document IDs. Child events include frame, document and parent IDs for HTTP(S) frames with non-opaque origins. Child IDs currently identify a document lifetime. |
| Capture | tabCapture.capture, getMediaStreamId, getCapturedTabs, onStatusChanged, pageCapture.saveAsMHTML, desktopCapture chooser and cancellation, MediaRecorder | Tab audio and video. Native window and screen sources require Linux X11. MHTML and recording limits are described above. |
| Tab groups | tabs.group, tabs.ungroup, tabGroups.get, query, update, move and lifecycle events, color and collapse controls | Groups stay within one window. The active tab remains visible in a collapsed group. Pinned tabs stay outside groups. |
| Browsing data | browsingData.remove, removeCache, removeCookies, removeHistory | Supports since in milliseconds, origin filters on cache entries and exact cookie domains, and time ranges for local history. Unsupported data types reject the request before deletion. |
| User scripts | `userScripts.register`, `update`, `getScripts`, `unregister` and `execute` for code and packaged files, named worlds and explicit MAIN execution. Supports `configureWorld`, `getWorldConfigurations` and `resetWorldConfiguration` | Requires the userScripts permission and host access. Registrations persist. User worlds share the DOM. Up to 16 world configurations can opt into messaging on subsequent matching documents through `runtime.onUserScriptMessage` and `onUserScriptConnect`. Resetting a world revokes messaging. New worlds accept `connect-src 'self'` or `connect-src 'none'` for fetch and WebSocket connections. Other custom directives are rejected. |
| Registered scripts | registerContentScripts, updateContentScripts, getRegisteredContentScripts and unregisterContentScripts | Requires scripting and matching host access. Changes apply on navigation. Persistence defaults to on. Origin fallback covers inherited about:blank and srcdoc frames. |
| Tabs and scripting | Query by active state, group, title, pinned state, index, URL pattern, window, last focused window, audible state, mute state or status, get, create, pin, mute, update URL or activate, move within and between windows, duplicate, getZoom, setZoom, onZoomChange, captureVisibleTab, reload, goBack, goForward, remove, messaging, lifecycle events, executeScript and insert/remove CSS | Programmatic injection accepts frameIds, documentIds or allFrames and awaits script promises. Tab messages and ports can target a document ID. Child frames require their own matching grants. Duplicate opens the same address with fresh page state. Requires `scripting` plus a host match or a toolbar-granted `activeTab` until navigation. Zoom is per tab from 25% to 500%. Extension navigation accepts HTTP(S) URLs without credentials. New tabs default to about:blank. |
| Network | Packaged ruleset selection, updateStaticRules, getDisabledRuleIds, isRegexSupported, persistent dynamic and session declarativeNetRequest rules, block/allow, upgradeScheme, fixed, regex substitution and URL transform redirects, selected header changes, priorities, URL and regex filters, HTTP methods, tab IDs, top-level initiator domains, first-party and third-party matching, response header conditions, request domains and resource types | Limited request coverage. WebSocket handshakes support block and allow rules. No server redirect-hop filtering. URL rewrites apply to navigation and supported GET subresources. XHR and Fetch retain their own CORS redirect handling. Regex filters use Rust regex syntax with size limits. Unsupported conditions reject the package or rule update. |
| Language detection | `i18n.detectLanguage` and `tabs.detectLanguage` | Local detection samples up to 64 KiB. Language percentages estimate the share of letters by line. Tab detection uses initial document text and needs tab or host access. |
| Resources | Package text and binary fetches, declared web-accessible resources for matching HTTP(S) content scripts, localized manifest labels and i18n messages with en_US, en and package fallback | Matching top-level HTTP(S) documents can load listed scripts, stylesheets, images and fonts via `chrome-extension://`. No general page Fetch or top-level extension navigation. |
| Extension WebSockets | Credential-free ws and wss connections with the extension origin | Requires a matching HTTP or HTTPS host grant respectively. Revocation closes the connection. Eight sockets per extension. Connections requiring a proxy are rejected. |
| Web fetch | Credential-free GET, HEAD, POST, PUT, PATCH, DELETE and OPTIONS with custom headers, request bodies, binary responses and up to ten redirects | Every hop requires a matching host grant. Eight concurrent requests, 2 MiB per request body and response. No browser cookie jar. |

Redirects and header changes require a matching host grant. With
`declarativeNetRequestWithHostAccess`, blocking also requires destination access.
HTTP(S) redirects reject embedded credentials and recheck rewritten URLs. URL
transforms support `queryTransform.removeParams` and `addOrReplaceParams`, including
`replaceOnly`. Unpacked extensions can simulate a request with `testMatchOutcome`.
The `declarativeNetRequestFeedback` permission enables `getMatchedRules` over the
latest 1,000 rule applications. Unpacked extensions with this permission and matching
host access can listen for `onRuleMatchedDebug`. Request and response header
applications are recorded separately.
For supported GET subresources, `extensionPath` can serve a packaged file listed
in web-accessible resources for the initiating tab. Individual disabled rule IDs
persist for the installed version.

For blocking MV2 listeners, request editable headers using `requestHeaders`
or `responseHeaders` alongside `blocking`. Return the modified array to set or
remove Accept, Accept-Language, Cache-Control and Pragma on requests, or
Content-Language, Cache-Control, Expires and Last-Modified on responses.
Redacted and protected fields survive array replacement. A cancelled response
does not commit its cookies.

Response conditions can block, allow or modify headers on the final response.
The browser accepts set, append and remove operations for request
headers Accept, Accept-Language, Cache-Control and Pragma, and response headers
Content-Language, Cache-Control, Expires and Last-Modified. Rules can also remove
Set-Cookie before cookie storage, remove Location or Refresh, and append
Content-Security-Policy and Permissions-Policy. Policy enforcement depends on
the engine's support for each directive. The transport can still
supply its own defaults. Other header operations reject the rule set.

The browser runs page scripts and modules before `document_end`. It runs `document_idle`
after initial load events. CSS is visible in the DOM and resolves relative URLs against
the document. DOM event forwarding is partial. Unsupported APIs can cause an otherwise
valid extension to fail at runtime.

The legacy `chrome.extension` namespace supports getURL and reports false for
file-scheme and incognito access. MV2 scripts can use `extension.connect`,
`extension.sendMessage`, `extension.sendRequest` and `tabs.sendRequest`. Their
message, request and connection listeners share the runtime events, including
external messages subject to the receiver's allowlist. Callback errors are
available on `extension.lastError` during the callback.

Google account services and Chrome Sync are intentionally excluded. The `storage.sync` namespace uses local profile storage and never uploads data.

#### Extension tests

```sh
cargo test --locked -p engine extensions::
cargo test --locked -p browser-desktop extension
```

On Linux, run `scripts/test-extension-turn.sh` with coturn, Python 3, iproute2
and util-linux installed. The script builds the engine test binary, starts a
temporary authenticated TURN server in an isolated network namespace and
runs the ignored `rtc_turn_relay_only` test. It checks both descriptions for
relay-only candidates and exchanges a message between two extensions.

On Linux, build with `cargo build --locked -p browser-desktop` and run
`python3 scripts/test-extension-windows.py` on a desktop display or under Xvfb.
It uses a temporary profile to exercise native window creation, tab transfers,
zoom, mute state, grouping and closure events. In an isolated Xvfb server, run
`cargo test --locked -p browser-desktop window_excludes_other_apps -- --ignored`
to check screen capture against a window covered by a second window.
Run `cargo test --locked -p browser-desktop read_x11_metrics -- --ignored`
on the same display to exercise monitor and idle queries.

The capture test generates a 440 Hz tone, clones a stream, mutes the tab and
records audio and video. Set `TEST_AUDIO_OUTPUT` to an existing directory
to keep both WebM files for an independent playback check.

```sh
out=$(mktemp -d)
TEST_AUDIO_OUTPUT="$out" cargo test --locked -p engine tab_audio_produces_opus_and_independent_tracks
ffmpeg -v error -i "$out/audio.webm" -f null -
ffmpeg -v error -i "$out/combined.webm" -f null -
```

With the [WPT harness](running-wpt.md) installed, check audio state changes
through the browser's WebDriver integration.

```sh
scripts/run-wpt.sh \
  webaudio/the-audio-api/the-audiocontext-interface/audiocontext-state-after-creation-suspend-resume.html \
  webaudio/the-audio-api/the-audiocontext-interface/audiocontext-state-change-after-close.http.window.js
```

Use an unmodified checkout of Google's [Chrome extension samples](https://github.com/GoogleChrome/chrome-extensions-samples/tree/main/functional-samples)
to exercise Reading Time and Focus Mode with local page fixtures.

```sh
READING_TIME_DIR=/path/to/functional-samples/tutorial.reading-time \
  cargo test --locked -p engine chrome_reading_time_sample -- --ignored
FOCUS_MODE_DIR=/path/to/functional-samples/tutorial.focus-mode \
  cargo test --locked -p engine chrome_focus_mode_sample -- --ignored
```

Full [uBlock Origin 1.78.0](https://github.com/gorhill/uBlock/releases/tag/1.78.0)
uses Manifest V2. It currently fails during background startup. To reproduce,
extract the Chromium ZIP and run this opt-in compatibility test. It checks
the request policy locally against an EasyList match and an allowed control URL.

```sh
UBLOCK_ORIGIN_DIR=/path/to/uBlock0.chromium \
  cargo test --locked -p engine ublock_origin_full -- --ignored
```

To check a signed store package without starting its background scripts, supply the
expected ID independently of the CRX. This verifies its signature and runs the same
manifest and default ruleset checks used during install review. It does not exercise
the extension's JavaScript.

```sh
CRX_FILE=/path/to/download.crx CRX_ID="$ID" \
  cargo test --locked -p engine signed_store_package -- --ignored
```

### Windows

Install Rust's default **MSVC** toolchain and the **Desktop development with C++** workload
from Visual Studio Build Tools. Rune uses Direct3D 12 for presentation and can use Windows'
WARP software adapter when no suitable hardware adapter is present. A normal desktop login
is required to open a window.

The GNU Rust target is not the CI target. Building it additionally requires MinGW-w64
binutils; Rune's [installation notes](https://github.com/anomalyco/rune#add-it) describe the
`dlltool` setup.

### Linux

Install the ALSA, Wayland and XKB development libraries before building. For Debian/Ubuntu:

```sh
sudo apt-get install pkg-config libasound2-dev libxkbcommon-dev libwayland-dev \
  libxkbcommon-x11-0 mesa-vulkan-drivers fonts-dejavu-core
```

Fedora uses `alsa-lib-devel`, `libxkbcommon-devel` and `wayland-devel`. Arch uses `alsa-lib`, `libxkbcommon` and `wayland`.
Run the window from an X11 or Wayland desktop session. Rune presents through Vulkan, so
install the Vulkan driver appropriate to your GPU, or Mesa's software Vulkan driver.
The desktop app bundles Inter as its default page font. Installed fonts still provide
fallback glyphs; DejaVu Sans also supports the standalone engine test suite.

A missing `DISPLAY` and `WAYLAND_DISPLAY` means there is no desktop for a window. SSH,
containers, and CI can still run the headless tools below when a Vulkan adapter is available.

### macOS

To test without installing Rust, download a build from
[Desktop Actions on main](https://github.com/lucid-softworks/browser/actions/workflows/desktop.yml?query=branch%3Amain):

1. Open the newest successful **push to main** run. PR runs contain unmerged code.
2. Under **Artifacts**, download `browser-macos-arm64` for an Apple Silicon Mac
   (M1 or later), or `browser-macos-x86_64` for an Intel Mac. GitHub requires you to sign in
   to download Actions artifacts. Both require macOS 13 or newer.
3. Extract the artifact ZIP, open its `.dmg`, and drag **Browser.app** onto **Applications**.
   The installer window places Browser on the left and Applications on the right, with a drag arrow.
4. Eject the disk image and open Browser from Applications. To update, quit Browser and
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

`.github/workflows/desktop.yml` checks, tests, and builds the desktop package on Windows,
Linux, Apple Silicon macOS, and Intel macOS. It runs on PRs that change workspace or packaging inputs,
every push to `main`, version tags and manual dispatch.
Workspace tests and release packaging run in parallel on each platform.
Check both jobs before using a build, since an artifact can be uploaded while tests are still
running. macOS jobs create and verify an app bundle and a drag-to-Applications
DMG. Windows and Linux jobs upload portable executables.

macOS PR installers use the release profile without link-time optimization. The workspace
and Lumen use optimization level 1. Other dependencies, including the graphics and image
libraries, use level 0 to reduce compilation time. These previews can be larger and slower.
Use a manual build of the same commit for performance measurements.
Manual, main and tagged builds retain optimization level 3 and thin LTO.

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
