# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).
## [0.1.12](https://github.com/lucid-softworks/browser/compare/v0.1.11...v0.1.12) - 2027-01-02

### Added

- *(layout)* improve Grid sizing, subgrid placement and lane alignment ([#1960](https://github.com/lucid-softworks/browser/pull/1960))
- *(overflow)* improve line clamping, clipping and scroll controls ([#1953](https://github.com/lucid-softworks/browser/pull/1953))
- *(layout)* improve CSS Writing Modes conformance ([#1954](https://github.com/lucid-softworks/browser/pull/1954))
- *(layout)* improve CSS Grid sizing, placement and subgrid support ([#1952](https://github.com/lucid-softworks/browser/pull/1952))
- *(net)* add proxy, Accept-Language, HTTP Basic Auth, and streaming download hooks ([#1715](https://github.com/lucid-softworks/browser/pull/1715))
- *(js)* support native WebGL 2 rendering contexts ([#1945](https://github.com/lucid-softworks/browser/pull/1945))
- *(js)* enable native WebGL 1 in default builds ([#1849](https://github.com/lucid-softworks/browser/pull/1849))
- *(desktop)* display and cache site favicons across tabs and restarts ([#1835](https://github.com/lucid-softworks/browser/pull/1835))
- *(desktop)* support WebAuthn passkey registration and sign-in ([#1833](https://github.com/lucid-softworks/browser/pull/1833))
- *(js)* implement HTMLFormControlsCollection and RadioNodeList ([#1950](https://github.com/lucid-softworks/browser/pull/1950))
- *(net)* negotiate and decode Brotli responses ([#1839](https://github.com/lucid-softworks/browser/pull/1839))

### Build & CI

- *(js)* update Lumen to v0.3.0 ([#1943](https://github.com/lucid-softworks/browser/pull/1943))

### Fixed

- *(engine)* draw SVG stroke caps, joins and dashes ([#1959](https://github.com/lucid-softworks/browser/pull/1959))
- *(js)* accept clamp() for sizes in CSSOM ([#1951](https://github.com/lucid-softworks/browser/pull/1951))
- *(engine)* kern text with GPOS pair adjustments ([#1957](https://github.com/lucid-softworks/browser/pull/1957))
- *(engine)* honor every preserveAspectRatio alignment in SVG viewports ([#1958](https://github.com/lucid-softworks/browser/pull/1958))
- *(js)* apply ImageBitmap alpha options to WebGL 2 uploads ([#1946](https://github.com/lucid-softworks/browser/pull/1946))
- *(engine)* improve CSS2 layout, text rendering and cascade conformance ([#1944](https://github.com/lucid-softworks/browser/pull/1944))
- *(engine)* restore Bing homepage content and search navigation ([#1836](https://github.com/lucid-softworks/browser/pull/1836))
- *(css)* resolve Acid Cat 1.0 and 1.1 conformance failures ([#1852](https://github.com/lucid-softworks/browser/pull/1852))
- *(layout)* fit auto-sized block buttons to their contents ([#1840](https://github.com/lucid-softworks/browser/pull/1840))
- *(style)* serialize computed border shorthands from their longhands ([#1949](https://github.com/lucid-softworks/browser/pull/1949))
- *(js)* support binary IndexedDB keys and snapshot their bytes ([#1948](https://github.com/lucid-softworks/browser/pull/1948))
- *(layout)* stretch grid editors inside minimum-height flex columns ([#1832](https://github.com/lucid-softworks/browser/pull/1832))
- *(layout)* honor iframe aspect ratios after percentage sizing ([#1829](https://github.com/lucid-softworks/browser/pull/1829))

### Performance

- *(engine)* decode fallback font glyphs on demand ([#1955](https://github.com/lucid-softworks/browser/pull/1955))
- *(css)* share parsed linked stylesheet rules with script sessions ([#1850](https://github.com/lucid-softworks/browser/pull/1850))
- *(engine)* overlap async and blocking classic script downloads ([#1847](https://github.com/lucid-softworks/browser/pull/1847))
- *(engine)* reuse image batch connections for CSS backgrounds ([#1846](https://github.com/lucid-softworks/browser/pull/1846))
- *(engine)* reuse page connections for CSS font requests ([#1845](https://github.com/lucid-softworks/browser/pull/1845))
- *(engine)* defer geometry after a complete scripted page preview ([#1841](https://github.com/lucid-softworks/browser/pull/1841))
- *(style)* reuse compiled selectors on the script thread ([#1848](https://github.com/lucid-softworks/browser/pull/1848))
- *(js)* adopt Lumen v0.2.1 for shallow object release ([#1843](https://github.com/lucid-softworks/browser/pull/1843))
- *(js)* index custom element constructors within each realm ([#1842](https://github.com/lucid-softworks/browser/pull/1842))
- *(js)* reuse prepared external classic scripts across navigations ([#1838](https://github.com/lucid-softworks/browser/pull/1838))
- *(net)* reuse fresh immutable assets and large web fonts ([#1834](https://github.com/lucid-softworks/browser/pull/1834))
- *(paint)* skip fully inset pixels in rounded rectangle strokes ([#1844](https://github.com/lucid-softworks/browser/pull/1844))
- *(style)* skip pseudo-elements without content ([#1956](https://github.com/lucid-softworks/browser/pull/1956))
- *(style)* reuse repeated media query results within a selector build ([#1851](https://github.com/lucid-softworks/browser/pull/1851))
- *(style)* reuse recent :has() matches across nested ancestors ([#1837](https://github.com/lucid-softworks/browser/pull/1837))

## [0.1.11](https://github.com/lucid-softworks/browser/compare/v0.1.10...v0.1.11) - 2027-01-01

### Added

- *(desktop)* composite retained page surfaces on the GPU ([#1821](https://github.com/lucid-softworks/browser/pull/1821))
- *(paint)* rasterize page primitives on the GPU ([#1824](https://github.com/lucid-softworks/browser/pull/1824))
- *(js)* accelerate experimental WebGL draws with wgpu ([#1822](https://github.com/lucid-softworks/browser/pull/1822))
- *(engine)* add pluggable AudioFactory and CSS/JS media preference emulation ([#1716](https://github.com/lucid-softworks/browser/pull/1716))
- *(desktop)* add a themed tab workspace with groups, search and recovery ([#1756](https://github.com/lucid-softworks/browser/pull/1756))

### Changed

- *(webdriver)* replace generated JavaScript with native Rust commands ([#1796](https://github.com/lucid-softworks/browser/pull/1796))

### Fixed

- *(engine)* respect active rounded clips when collecting page layers ([#1828](https://github.com/lucid-softworks/browser/pull/1828))
- *(engine)* render MediaWiki language indicators and overlap icon requests ([#1810](https://github.com/lucid-softworks/browser/pull/1810))
- *(engine)* improve Acid2 and Acid3 rendering and DOM conformance ([#1761](https://github.com/lucid-softworks/browser/pull/1761))
- *(engine)* paint CSS content images on img elements ([#1777](https://github.com/lucid-softworks/browser/pull/1777))
- *(engine)* paint adjacent CSS color filters on generated backgrounds ([#1775](https://github.com/lucid-softworks/browser/pull/1775))
- *(engine)* close gaps between SVG stroke segments on curl.se ([#1769](https://github.com/lucid-softworks/browser/pull/1769))
- *(gauntlet)* restore Redis menu targeting and speed up HTML revisits ([#1764](https://github.com/lucid-softworks/browser/pull/1764))
- *(engine)* redraw enlarged SVG images at layout resolution ([#1747](https://github.com/lucid-softworks/browser/pull/1747))
- *(layout)* align crates.io subgrids and reduce SVG scanline work ([#1742](https://github.com/lucid-softworks/browser/pull/1742))
- *(engine)* render and interact with multi-row select controls on Arch Linux ([#1726](https://github.com/lucid-softworks/browser/pull/1726))
- *(engine)* size Apache search thumbnails and reuse decoded images after script updates ([#1720](https://github.com/lucid-softworks/browser/pull/1720))
- *(engine)* show horizontal scroll position inside nested scrollports ([#1719](https://github.com/lucid-softworks/browser/pull/1719))
- *(engine)* preserve PNG dimensions when frame decoding fails ([#1712](https://github.com/lucid-softworks/browser/pull/1712))
- *(engine)* restore Slackware table headers and reuse permanent HTTP redirects ([#1733](https://github.com/lucid-softworks/browser/pull/1733))
- *(js)* evaluate dedicated module worker entries in their own realm ([#1754](https://github.com/lucid-softworks/browser/pull/1754))
- *(js)* expose complete readiness on initial blank and detached documents ([#1713](https://github.com/lucid-softworks/browser/pull/1713))
- *(layout)* preserve zero font size when measuring inline runs ([#1748](https://github.com/lucid-softworks/browser/pull/1748))

### Maintenance

- *(js)* update Lumen to v0.2.0 ([#1801](https://github.com/lucid-softworks/browser/pull/1801))

### Performance

- *(engine)* reuse UTF-8 script downloads during decoding ([#1827](https://github.com/lucid-softworks/browser/pull/1827))
- *(engine)* skip redundant pre-script layout after a streamed preview ([#1814](https://github.com/lucid-softworks/browser/pull/1814))
- *(engine)* avoid early full layouts for lazy frames and web fonts ([#1813](https://github.com/lucid-softworks/browser/pull/1813))
- *(engine)* defer redundant layout and restore the Wikivoyage panorama ([#1809](https://github.com/lucid-softworks/browser/pull/1809))
- *(engine)* keep CSS imports downloading as earlier requests finish ([#1808](https://github.com/lucid-softworks/browser/pull/1808))
- *(engine)* paint script-built pages sooner and reduce Internet Archive revisit time ([#1802](https://github.com/lucid-softworks/browser/pull/1802))
- *(engine)* overlap background and font loads and preserve Inkscape navigation spacing ([#1795](https://github.com/lucid-softworks/browser/pull/1795))
- *(engine)* sample horizontal gradients once per visible column ([#1794](https://github.com/lucid-softworks/browser/pull/1794))
- *(js)* reuse cached HTTP scripts in child frames ([#1783](https://github.com/lucid-softworks/browser/pull/1783))
- *(engine)* overlap ordered script downloads across inline scripts ([#1779](https://github.com/lucid-softworks/browser/pull/1779))
- *(engine)* overlap image revalidation with blocking stylesheets ([#1773](https://github.com/lucid-softworks/browser/pull/1773))
- *(engine)* reduce blocking resource requests on OpenSSL.org ([#1771](https://github.com/lucid-softworks/browser/pull/1771))
- *(engine)* simplify sampling for two-stop gradients ([#1763](https://github.com/lucid-softworks/browser/pull/1763))
- *(engine)* reuse decoded raster backgrounds across page visits ([#1762](https://github.com/lucid-softworks/browser/pull/1762))
- *(engine)* overlap script-added images with a pending parser image ([#1760](https://github.com/lucid-softworks/browser/pull/1760))
- *(engine)* retain smaller images alongside a dominant raster on revisits ([#1757](https://github.com/lucid-softworks/browser/pull/1757))
- *(engine)* decode independent web fonts on download threads ([#1755](https://github.com/lucid-softworks/browser/pull/1755))
- *(engine)* share web font downloads across weights on Elixir ([#1753](https://github.com/lucid-softworks/browser/pull/1753))
- *(engine)* fetch adjacent blocking scripts concurrently on Erlang.org ([#1752](https://github.com/lucid-softworks/browser/pull/1752))
- *(engine)* overlap parser downloads and scope flex measurements on Haskell.org ([#1751](https://github.com/lucid-softworks/browser/pull/1751))
- *(engine)* speed up fresh Lua.org visits and align inline logos ([#1750](https://github.com/lucid-softworks/browser/pull/1750))
- *(engine)* reuse document connections for parallel stylesheets ([#1746](https://github.com/lucid-softworks/browser/pull/1746))
- *(engine)* overlap module downloads with layout and fix RubyGems button wrapping ([#1741](https://github.com/lucid-softworks/browser/pull/1741))
- *(engine)* reuse large images and web fonts and reduce CSS allocations on PyPI ([#1740](https://github.com/lucid-softworks/browser/pull/1740))
- *(engine)* reuse the stylesheet connection for a lone image on Linux From Scratch ([#1735](https://github.com/lucid-softworks/browser/pull/1735))
- *(engine)* prioritize blocking stylesheets during NetBSD image loads ([#1732](https://github.com/lucid-softworks/browser/pull/1732))
- *(net)* reuse page image connections for conditional requests on OpenBSD ([#1731](https://github.com/lucid-softworks/browser/pull/1731))
- *(engine)* restrict SVG blur to painted bounds on FreeBSD ([#1730](https://github.com/lucid-softworks/browser/pull/1730))
- *(engine)* reuse unchanged preview styles and overlap script startup ([#1729](https://github.com/lucid-softworks/browser/pull/1729))
- *(net)* reuse navigation connections for blocking stylesheets on Arch Linux ([#1728](https://github.com/lucid-softworks/browser/pull/1728))
- *(engine)* reuse fresh redirect destinations and cache larger images on Debian revisits ([#1724](https://github.com/lucid-softworks/browser/pull/1724))
- *(layout)* isolate absolute measurement probes and localize VideoLAN carousel restyles ([#1800](https://github.com/lucid-softworks/browser/pull/1800))
- *(engine)* overlap import discovery and reuse canonical redirects on Audacity ([#1798](https://github.com/lucid-softworks/browser/pull/1798))
- *(engine)* reduce DOM and style overhead in Acid3 ([#1780](https://github.com/lucid-softworks/browser/pull/1780))
- *(layout)* reuse inline child storage on long documents ([#1823](https://github.com/lucid-softworks/browser/pull/1823))
- *(layout)* reuse grid measurements and table widths on the Unicode list ([#1812](https://github.com/lucid-softworks/browser/pull/1812))
- *(layout)* share word styles and move inline runs into line boxes ([#1789](https://github.com/lucid-softworks/browser/pull/1789))
- *(engine)* speed up RFC Editor revisits and restore clipped banner artwork ([#1718](https://github.com/lucid-softworks/browser/pull/1718))
- *(net)* reuse fresh image targets and empty redirect connections ([#1767](https://github.com/lucid-softworks/browser/pull/1767))
- *(engine)* speed up IETF revisits and avoid repainting backgrounds on overlays ([#1711](https://github.com/lucid-softworks/browser/pull/1711))
- *(style)* index attribute selectors by subject name for the tmux wiki ([#1787](https://github.com/lucid-softworks/browser/pull/1787))
- *(style)* avoid rescanning and copying ordinary CSS declarations on cppreference ([#1745](https://github.com/lucid-softworks/browser/pull/1745))

## [0.1.10](https://github.com/lucid-softworks/browser/compare/v0.1.9...v0.1.10) - 2026-12-30

### Added

- *(ipfs)* load and verify IPFS sites and signed IPNS names from peers ([#1501](https://github.com/lucid-softworks/browser/pull/1501))
- *(net)* load ENS, IPFS and IPNS sites through configurable gateways ([#1499](https://github.com/lucid-softworks/browser/pull/1499))
- *(engine)* bundle color emoji and fix Craigslist browsing ([#1490](https://github.com/lucid-softworks/browser/pull/1490))
- *(desktop)* let users wait for or stop unresponsive page scripts ([#1485](https://github.com/lucid-softworks/browser/pull/1485))
- *(cssom)* expose box quads and relative geometry for rendered elements ([#1379](https://github.com/lucid-softworks/browser/pull/1379))
- *(cssom)* expose and serialize registered property rules ([#1406](https://github.com/lucid-softworks/browser/pull/1406))
- *(canvas)* add opt-in software WebGL triangle rendering ([#1475](https://github.com/lucid-softworks/browser/pull/1475))
- *(js)* implement live seekable ranges for MediaSource ([#1473](https://github.com/lucid-softworks/browser/pull/1473))
- *(js)* support FontFace construction and document font loading ([#1393](https://github.com/lucid-softworks/browser/pull/1393))
- *(js)* initialize DOMPoint coordinates and support matrix transforms ([#1373](https://github.com/lucid-softworks/browser/pull/1373))
- *(js)* normalize and validate Sanitizer configurations ([#1371](https://github.com/lucid-softworks/browser/pull/1371))
- *(js)* create links around editable selections ([#1374](https://github.com/lucid-softworks/browser/pull/1374))
- *(js)* render offline audio with configurable quantum sizes ([#1360](https://github.com/lucid-softworks/browser/pull/1360))
- *(js)* resolve typed ClipboardItem representations in secure contexts ([#1359](https://github.com/lucid-softworks/browser/pull/1359))
- *(js)* expose ToggleEvent state and source for popovers ([#1357](https://github.com/lucid-softworks/browser/pull/1357))
- *(js)* insert images at editable selections and collapse the caret ([#1350](https://github.com/lucid-softworks/browser/pull/1350))
- *(js)* construct and sanitize contextual fragments for Element.setHTML ([#1342](https://github.com/lucid-softworks/browser/pull/1342))
- *(js)* expose accessibility defaults on ElementInternals ([#1341](https://github.com/lucid-softworks/browser/pull/1341))
- *(js)* expose the RTCIceCandidate constructor and candidate metadata ([#1323](https://github.com/lucid-softworks/browser/pull/1323))
- *(js)* insert horizontal rules at editable selections ([#1315](https://github.com/lucid-softworks/browser/pull/1315))
- *(js)* expose live validity state for form controls ([#1318](https://github.com/lucid-softworks/browser/pull/1318))
- *(dom)* attach declarative shadow roots during parsing ([#1308](https://github.com/lucid-softworks/browser/pull/1308))
- *(js)* expose DOMMatrix components and two-dimensional aliases ([#1325](https://github.com/lucid-softworks/browser/pull/1325))
- *(js)* expose beforeinput target ranges for keyboard deletion ([#1321](https://github.com/lucid-softworks/browser/pull/1321))
- *(js)* convert date and numeric inputs through valueAsNumber ([#1317](https://github.com/lucid-softworks/browser/pull/1317))
- *(js)* dispatch button commands to targeted dialogs ([#1316](https://github.com/lucid-softworks/browser/pull/1316))
- *(js)* report live constraint validation eligibility ([#1309](https://github.com/lucid-softworks/browser/pull/1309))
- *(js)* toggle subscript and superscript in editable selections ([#1307](https://github.com/lucid-softworks/browser/pull/1307))
- *(js)* expose form constraint validation methods ([#1304](https://github.com/lucid-softworks/browser/pull/1304))
- *(js)* insert HTML fragments into editable selections ([#1305](https://github.com/lucid-softworks/browser/pull/1305))
- *(canvas)* decode and draw color-managed image bitmaps from blobs ([#1303](https://github.com/lucid-softworks/browser/pull/1303))
- *(js)* remove formatting within editable selections ([#1301](https://github.com/lucid-softworks/browser/pull/1301))
- *(style)* evaluate inline CSS if conditions during substitution ([#1300](https://github.com/lucid-softworks/browser/pull/1300))
- *(style)* interpolate color mixes in HSL ([#1288](https://github.com/lucid-softworks/browser/pull/1288))
- *(style)* resolve relative RGB channels and expressions ([#1284](https://github.com/lucid-softworks/browser/pull/1284))
- *(cssom)* expose live position try rules and apply named fallbacks ([#1281](https://github.com/lucid-softworks/browser/pull/1281))
- *(js)* validate WebSocketStream connections and settle stream promises ([#1256](https://github.com/lucid-softworks/browser/pull/1256))
- *(webdriver)* clear editable elements in the selected document ([#1226](https://github.com/lucid-softworks/browser/pull/1226))
- *(webdriver)* dispatch keyboard actions and release held keys ([#1220](https://github.com/lucid-softworks/browser/pull/1220))
- *(webdriver)* switch between live child and parent frames ([#1218](https://github.com/lucid-softworks/browser/pull/1218))
- *(js)* expose CSS Typed OM values and live inline style maps ([#1255](https://github.com/lucid-softworks/browser/pull/1255))
- *(canvas)* trace rounded rectangles with validated corner radii ([#1251](https://github.com/lucid-softworks/browser/pull/1251))
- *(layout)* size and pack explicit grid-lanes rows ([#1243](https://github.com/lucid-softworks/browser/pull/1243))
- *(webdriver)* return stable shadow roots for live hosts ([#1227](https://github.com/lucid-softworks/browser/pull/1227))
- *(webdriver)* negotiate session-bound BiDi WebSockets ([#1215](https://github.com/lucid-softworks/browser/pull/1215))

### Build & CI

- *(js)* update Lumen to v0.1.21 ([#1488](https://github.com/lucid-softworks/browser/pull/1488))

### Fixed

- *(engine)* restore button focus and responsive menu styling on W3C ([#1710](https://github.com/lucid-softworks/browser/pull/1710))
- *(engine)* composite layered CSS gradients and skip transparent rows ([#1703](https://github.com/lucid-softworks/browser/pull/1703))
- *(webdriver)* follow click navigation before outgoing page timers ([#1690](https://github.com/lucid-softworks/browser/pull/1690))
- *(layout)* resolve max-content minima in fractional grid tracks ([#1687](https://github.com/lucid-softworks/browser/pull/1687))
- *(js)* route document scrolling through the viewport in quirks and standards mode ([#1677](https://github.com/lucid-softworks/browser/pull/1677))
- *(js)* paint completed document writes in blank iframes ([#1671](https://github.com/lucid-softworks/browser/pull/1671))
- *(css)* preserve media conditions through nested stylesheet imports ([#1663](https://github.com/lucid-softworks/browser/pull/1663))
- *(engine)* load web fonts when stylesheets change after navigation ([#1659](https://github.com/lucid-softworks/browser/pull/1659))
- *(js)* edit native control values when contenteditable is present ([#1658](https://github.com/lucid-softworks/browser/pull/1658))
- *(layout)* preserve grid minima and paint Fox News past the document head ([#1654](https://github.com/lucid-softworks/browser/pull/1654))
- *(layout)* size CNN carousel cards and paint large pages before scripts ([#1652](https://github.com/lucid-softworks/browser/pull/1652))
- *(layout)* restore Wikipedia citation clicks and wrap consecutive references ([#1649](https://github.com/lucid-softworks/browser/pull/1649))
- *(engine)* collapse Unicode navigation rows and defer lazy iframe loads ([#1644](https://github.com/lucid-softworks/browser/pull/1644))
- *(layout)* position fixed sidebars and inline targets and lay out inline tables ([#1643](https://github.com/lucid-softworks/browser/pull/1643))
- *(engine)* restore multipage HTML Standard navigation and start styles earlier ([#1638](https://github.com/lucid-softworks/browser/pull/1638))
- *(engine)* support Wikipedia table sorting and reuse styles on image reflow ([#1634](https://github.com/lucid-softworks/browser/pull/1634))
- *(engine)* bundle script fallbacks for Wikipedia language names ([#1632](https://github.com/lucid-softworks/browser/pull/1632))
- *(engine)* select responsive pictures and keep Wikiversity sidebar links clickable ([#1628](https://github.com/lucid-softworks/browser/pull/1628))
- *(engine)* wrap Wikiquote captions and restore section reading positions ([#1627](https://github.com/lucid-softworks/browser/pull/1627))
- *(engine)* render Wikibooks Shan labels and keep book search usable ([#1626](https://github.com/lucid-softworks/browser/pull/1626))
- *(layout)* preserve Wiktionary language buttons and position search suggestions below the field ([#1625](https://github.com/lucid-softworks/browser/pull/1625))
- *(layout)* wrap Wikisource language links and preserve dark wordmarks ([#1624](https://github.com/lucid-softworks/browser/pull/1624))
- *(layout)* render Gutenberg book cards, result columns and chapter anchors ([#1623](https://github.com/lucid-softworks/browser/pull/1623))
- *(engine)* restore Internet Archive search layout and reuse module preloads ([#1622](https://github.com/lucid-softworks/browser/pull/1622))
- *(layout)* restore VideoLAN carousels, download menus and fragment scrolling ([#1620](https://github.com/lucid-softworks/browser/pull/1620))
- *(engine)* size Audacity thumbnails, reveal menu links and overlap imports ([#1619](https://github.com/lucid-softworks/browser/pull/1619))
- *(engine)* restore Git search with Lumen v0.1.25 and render modal backdrops ([#1618](https://github.com/lucid-softworks/browser/pull/1618))
- *(engine)* align Inkscape cards, target transformed links and skip unused fonts ([#1616](https://github.com/lucid-softworks/browser/pull/1616))
- *(layout)* align GIMP download buttons and inherit root font sizing ([#1615](https://github.com/lucid-softworks/browser/pull/1615))
- *(engine)* render ImageMagick gradient text and respond to viewport scrolling ([#1614](https://github.com/lucid-softworks/browser/pull/1614))
- *(engine)* render FFmpeg AVIF photos and align download icons ([#1613](https://github.com/lucid-softworks/browser/pull/1613))
- *(engine)* correct tmux wiki layout and speed up repeat first renders ([#1612](https://github.com/lucid-softworks/browser/pull/1612))
- *(engine)* restore Neovim controls and search backdrop and streamline frame scripts ([#1611](https://github.com/lucid-softworks/browser/pull/1611))
- *(engine)* restore Mercurial sidebar layout and overlap deferred script downloads ([#1609](https://github.com/lucid-softworks/browser/pull/1609))
- *(layout)* restore Git’s navigation grid, responsive illustration and backgrounds ([#1608](https://github.com/lucid-softworks/browser/pull/1608))
- *(engine)* speed up OpenSSH revisits and restore inline manual text ([#1606](https://github.com/lucid-softworks/browser/pull/1606))
- *(paint)* render drop shadows on opaque rounded cards ([#1605](https://github.com/lucid-softworks/browser/pull/1605))
- *(engine)* respect curl.se disclosure menus and reuse fresh HTML ([#1604](https://github.com/lucid-softworks/browser/pull/1604))
- *(style)* honor center alignment on HTML tables ([#1603](https://github.com/lucid-softworks/browser/pull/1603))
- *(layout)* paint fixed menus above later in-flow content ([#1602](https://github.com/lucid-softworks/browser/pull/1602))
- *(js)* expose live collections on parsed documents for Elixir navigation ([#1586](https://github.com/lucid-softworks/browser/pull/1586))
- *(engine)* restore Lua logo playback and named anchor navigation ([#1579](https://github.com/lucid-softworks/browser/pull/1579))
- *(engine)* restore cplusplus.com article links and search controls ([#1572](https://github.com/lucid-softworks/browser/pull/1572))
- *(engine)* restore cppreference header links and overlap web font requests ([#1570](https://github.com/lucid-softworks/browser/pull/1570))
- *(engine)* restore Go Packages controls and align documentation links ([#1566](https://github.com/lucid-softworks/browser/pull/1566))
- *(engine)* restore crates.io news, search spacing and theme menu interaction ([#1564](https://github.com/lucid-softworks/browser/pull/1564))
- *(engine)* render RubyGems SVG sprites and align search controls ([#1561](https://github.com/lucid-softworks/browser/pull/1561))
- *(engine)* restore PyPI web fonts and dropdown positioning ([#1558](https://github.com/lucid-softworks/browser/pull/1558))
- *(engine)* render inverted images and wrap hyphenated package names on CPAN ([#1555](https://github.com/lucid-softworks/browser/pull/1555))
- *(engine)* rasterize visible regions of oversized SVG backgrounds ([#1552](https://github.com/lucid-softworks/browser/pull/1552))
- *(js)* preserve inline handlers and activate script links in place ([#1551](https://github.com/lucid-softworks/browser/pull/1551))
- *(engine)* render FreeBSD themes and downloads and speed up revisits ([#1543](https://github.com/lucid-softworks/browser/pull/1543))
- *(engine)* wrap Gentoo news, align download tabs and speed up revisits ([#1541](https://github.com/lucid-softworks/browser/pull/1541))
- *(engine)* restore Debian artwork and responsive layout and reuse fresh assets ([#1537](https://github.com/lucid-softworks/browser/pull/1537))
- *(layout)* size positioned menus and cards and paint generated artwork ([#1535](https://github.com/lucid-softworks/browser/pull/1535))
- *(layout)* preserve responsive table rows and horizontal scrolling ([#1532](https://github.com/lucid-softworks/browser/pull/1532))
- *(engine)* restore RFC Editor text, sidebars and article navigation ([#1530](https://github.com/lucid-softworks/browser/pull/1530))
- *(layout)* restore IETF navigation wrapping and generated icons ([#1527](https://github.com/lucid-softworks/browser/pull/1527))
- *(engine)* render W3C language links and position navigation menus ([#1525](https://github.com/lucid-softworks/browser/pull/1525))
- *(webdriver)* route wheel actions and reveal offscreen click targets ([#1523](https://github.com/lucid-softworks/browser/pull/1523))
- *(layout)* size floated form labels and speed up Neocities font loading ([#1522](https://github.com/lucid-softworks/browser/pull/1522))
- *(engine)* support Zombo playback, progress timing and Join navigation ([#1517](https://github.com/lucid-softworks/browser/pull/1517))
- *(engine)* restore Tree Octopus web fonts and embedded video previews ([#1516](https://github.com/lucid-softworks/browser/pull/1516))
- *(engine)* restore legacy HTML images and avoid unused font requests on Suzanne Collins ([#1514](https://github.com/lucid-softworks/browser/pull/1514))
- *(layout)* honor nowrap cells and repeat backgrounds across tall pages ([#1513](https://github.com/lucid-softworks/browser/pull/1513))
- *(engine)* scroll wide pages and restore viewport offsets on Back ([#1512](https://github.com/lucid-softworks/browser/pull/1512))
- *(engine)* load dense image catalogs and avoid retrying unresolved hosts ([#1510](https://github.com/lucid-softworks/browser/pull/1510))
- *(engine)* scope shadow styles and submit LINGsCARS searches ([#1508](https://github.com/lucid-softworks/browser/pull/1508))
- *(engine)* render Space Jam framesets and follow image-map links ([#1507](https://github.com/lucid-softworks/browser/pull/1507))
- *(layout)* match Berkshire Hathaway table spacing and news navigation ([#1505](https://github.com/lucid-softworks/browser/pull/1505))
- *(engine)* restore Drudge Report layout, consent and navigation ([#1504](https://github.com/lucid-softworks/browser/pull/1504))
- *(engine)* restore Slashdot navigation, search and early styled paint ([#1498](https://github.com/lucid-softworks/browser/pull/1498))
- *(engine)* preserve legacy formatting and image columns on textfiles.com ([#1489](https://github.com/lucid-softworks/browser/pull/1489))
- *(engine)* prefer proportional default fonts on Linux and Windows ([#364](https://github.com/lucid-softworks/browser/pull/364))
- *(js)* block file:// requests from non-file origins ([#1470](https://github.com/lucid-softworks/browser/pull/1470))
- *(engine)* wrap long messages and yield between WebSocket bursts ([#1461](https://github.com/lucid-softworks/browser/pull/1461))
- *(engine)* preserve layered backgrounds and named worker startup on Google Earth ([#1478](https://github.com/lucid-softworks/browser/pull/1478))
- *(layout)* resolve character width constraints using font metrics ([#1416](https://github.com/lucid-softworks/browser/pull/1416))
- *(cssom)* simplify constant clamp lengths in specified values ([#1467](https://github.com/lucid-softworks/browser/pull/1467))
- *(cssom)* expose computed float values through cssFloat and float ([#1422](https://github.com/lucid-softworks/browser/pull/1422))
- *(css)* validate box-shadow components before accepting a list ([#1408](https://github.com/lucid-softworks/browser/pull/1408))
- *(js)* restore document initialization and update Lumen to v0.1.20 ([#1480](https://github.com/lucid-softworks/browser/pull/1480))
- *(js)* share bounded module preloads with dynamic imports ([#1432](https://github.com/lucid-softworks/browser/pull/1432))
- *(cssom)* expand layered background values into complete longhand lists ([#1445](https://github.com/lucid-softworks/browser/pull/1445))
- *(style)* serialize text decoration lines in canonical order ([#1382](https://github.com/lucid-softworks/browser/pull/1382))
- *(layout)* measure preformatted text in hidden terminal probes ([#1454](https://github.com/lucid-softworks/browser/pull/1454))
- *(layout)* size nested flex announcements from child line heights ([#1433](https://github.com/lucid-softworks/browser/pull/1433))
- *(engine)* avoid prefetching partial dynamic import paths ([#1428](https://github.com/lucid-softworks/browser/pull/1428))
- *(layout)* fit centered flex column items and account for inline padding ([#1399](https://github.com/lucid-softworks/browser/pull/1399))
- *(engine)* accept repeated AVC parameter sets on live keyframes ([#1460](https://github.com/lucid-softworks/browser/pull/1460))
- *(layout)* size implicit grid columns under max-content constraints ([#1414](https://github.com/lucid-softworks/browser/pull/1414))
- *(svg)* restore enumeration defaults for invalid attributes ([#1363](https://github.com/lucid-softworks/browser/pull/1363))
- *(layout)* carry float clearance into nested menu blocks ([#1423](https://github.com/lucid-softworks/browser/pull/1423))
- *(layout)* align column contents within inherited minimum heights ([#1439](https://github.com/lucid-softworks/browser/pull/1439))
- *(cssom)* preserve generated content keywords and reject malformed lists ([#1383](https://github.com/lucid-softworks/browser/pull/1383))
- *(engine)* ignore unreachable skip links when settling navigation ([#1443](https://github.com/lucid-softworks/browser/pull/1443))
- *(js)* sanitize streamed HTML before inserting elements ([#1448](https://github.com/lucid-softworks/browser/pull/1448))
- *(js)* preserve binary XHR responses and expose realtime audio nodes ([#1453](https://github.com/lucid-softworks/browser/pull/1453))
- *(engine)* tolerate timestamp rounding at the live media gap threshold ([#1476](https://github.com/lucid-softworks/browser/pull/1476))
- *(layout)* preserve definite cell width minima in automatic table layout ([#1405](https://github.com/lucid-softworks/browser/pull/1405))
- *(cssom)* preserve scope blocks and selector boundaries ([#1386](https://github.com/lucid-softworks/browser/pull/1386))
- *(engine)* keep ordinary links usable after script execution stops ([#1412](https://github.com/lucid-softworks/browser/pull/1412))
- *(engine)* preserve external SVG proportions within font-relative constraints ([#1409](https://github.com/lucid-softworks/browser/pull/1409))
- *(layout)* preserve adjacent inline text across comments ([#1417](https://github.com/lucid-softworks/browser/pull/1417))
- *(layout)* align inline blocks on their last line baseline ([#1413](https://github.com/lucid-softworks/browser/pull/1413))
- *(style)* resolve custom properties in SVG presentation attributes ([#1366](https://github.com/lucid-softworks/browser/pull/1366))
- *(layout)* accumulate fractional text advances consistently in flex sizing ([#1418](https://github.com/lucid-softworks/browser/pull/1418))
- *(layout)* include flex item image widths in automatic grid tracks ([#1410](https://github.com/lucid-softworks/browser/pull/1410))
- *(js)* apply math-auto to selected text without changing range offsets ([#1424](https://github.com/lucid-softworks/browser/pull/1424))
- *(layout)* reserve auto grid column content before distributing flex space ([#1426](https://github.com/lucid-softworks/browser/pull/1426))
- *(js)* route AAC-only video/mp4 source buffers to audio ([#1474](https://github.com/lucid-softworks/browser/pull/1474))
- *(style)* evaluate inverse trig functions as angles ([#1466](https://github.com/lucid-softworks/browser/pull/1466))
- *(style)* resolve background size calculations and retain intrinsic ratios ([#1449](https://github.com/lucid-softworks/browser/pull/1449))
- *(engine)* run data URL scripts in order with currentScript ([#1447](https://github.com/lucid-softworks/browser/pull/1447))
- *(engine)* resolve URL-like import keys before module fetching ([#1446](https://github.com/lucid-softworks/browser/pull/1446))
- *(layout)* place dropdowns at their block static position ([#1421](https://github.com/lucid-softworks/browser/pull/1421))
- *(layout)* keep sticky navigation within its containing block on scroll ([#1419](https://github.com/lucid-softworks/browser/pull/1419))
- *(js)* restore SVG length defaults when attributes are invalid ([#1351](https://github.com/lucid-softworks/browser/pull/1351))
- *(engine)* rotate inline SVG image pixels with CSS transforms ([#1415](https://github.com/lucid-softworks/browser/pull/1415))
- *(css)* validate and serialize cursor fallback lists ([#1407](https://github.com/lucid-softworks/browser/pull/1407))
- *(engine)* preserve SVG gradients and aspect ratio at the raster limit ([#1402](https://github.com/lucid-softworks/browser/pull/1402))
- *(js)* support sandbox token and escaped type selector probes ([#1401](https://github.com/lucid-softworks/browser/pull/1401))
- *(layout)* preserve atomic sizing and paint for inline search controls ([#1400](https://github.com/lucid-softworks/browser/pull/1400))
- *(cssom)* combine absolute lengths and order calc dimensions ([#1384](https://github.com/lucid-softworks/browser/pull/1384))
- *(layout)* keep complementary percentage columns on the same flex line ([#1396](https://github.com/lucid-softworks/browser/pull/1396))
- *(cssom)* validate comma-separated transition property names ([#1390](https://github.com/lucid-softworks/browser/pull/1390))
- *(style)* compute individual scale values for each axis ([#1389](https://github.com/lucid-softworks/browser/pull/1389))
- *(style)* resolve logical and physical scroll padding after cascade ([#1388](https://github.com/lucid-softworks/browser/pull/1388))
- *(selectors)* validate slotted arguments and pseudo-element suffixes ([#1387](https://github.com/lucid-softworks/browser/pull/1387))
- *(cssom)* validate font-size-adjust metrics and values ([#1378](https://github.com/lucid-softworks/browser/pull/1378))
- *(dom)* respect foreign element casing in tag name queries ([#1372](https://github.com/lucid-softworks/browser/pull/1372))
- *(svg)* hit-test rectangle fills and strokes in local coordinates ([#1367](https://github.com/lucid-softworks/browser/pull/1367))
- *(js)* reflect meter defaults and clamp values to the live range ([#1355](https://github.com/lucid-softworks/browser/pull/1355))
- *(cssom)* expand grid placement shorthands into start and end lines ([#1381](https://github.com/lucid-softworks/browser/pull/1381))
- *(style)* evaluate progress functions and serialize constant inputs ([#1375](https://github.com/lucid-softworks/browser/pull/1375))
- *(layout)* resolve positioned widget percentages against the padding box ([#1391](https://github.com/lucid-softworks/browser/pull/1391))
- *(cssom)* parse intrinsic bases and scoped size terms in calc-size() ([#1369](https://github.com/lucid-softworks/browser/pull/1369))
- *(cssom)* validate clip-path shapes before storing declarations ([#1385](https://github.com/lucid-softworks/browser/pull/1385))
- *(cssom)* validate font variation ranges in font-face descriptors ([#1380](https://github.com/lucid-softworks/browser/pull/1380))
- *(style)* reject malformed min and max expressions across numeric types ([#1377](https://github.com/lucid-softworks/browser/pull/1377))
- *(cssom)* reset mask-border longhands when expanding mask ([#1376](https://github.com/lucid-softworks/browser/pull/1376))
- *(style)* evaluate exponential and logarithmic CSS functions ([#1368](https://github.com/lucid-softworks/browser/pull/1368))
- *(style)* preserve list-item when computing display values ([#1370](https://github.com/lucid-softworks/browser/pull/1370))
- *(js)* evaluate length constraints after user edits ([#1364](https://github.com/lucid-softworks/browser/pull/1364))
- *(css)* validate complete An+B tokens in positional selectors ([#1352](https://github.com/lucid-softworks/browser/pull/1352))
- *(svg)* synchronize anchor URL components with live href values ([#1365](https://github.com/lucid-softworks/browser/pull/1365))
- *(css)* validate custom property syntax and initial values before registration ([#1353](https://github.com/lucid-softworks/browser/pull/1353))
- *(js)* track live muted state on audio and video elements ([#1358](https://github.com/lucid-softworks/browser/pull/1358))
- *(js)* serialize DOMMatrix values as CSS transforms ([#1361](https://github.com/lucid-softworks/browser/pull/1361))
- *(js)* preserve focus across focusable input type changes ([#1356](https://github.com/lucid-softworks/browser/pull/1356))
- *(js)* apply passive listener defaults to document-level event targets ([#1338](https://github.com/lucid-softworks/browser/pull/1338))
- *(style)* inherit MathML depth and resolve relative script levels ([#1344](https://github.com/lucid-softworks/browser/pull/1344))
- *(js)* normalize option text from live descendants ([#1345](https://github.com/lucid-softworks/browser/pull/1345))
- *(dom)* preserve checkedness and indeterminate state when cloning inputs ([#1349](https://github.com/lucid-softworks/browser/pull/1349))
- *(js)* reject invalid Location protocol assignments before navigation ([#1346](https://github.com/lucid-softworks/browser/pull/1346))
- *(cssom)* validate image-set candidates and serialize resolutions ([#1354](https://github.com/lucid-softworks/browser/pull/1354))
- *(js)* validate XHR request headers before mutating the header list ([#1347](https://github.com/lucid-softworks/browser/pull/1347))
- *(js)* compute missing values from live control and radio group state ([#1348](https://github.com/lucid-softworks/browser/pull/1348))
- *(js)* validate matrix dictionaries before applying transforms ([#1340](https://github.com/lucid-softworks/browser/pull/1340))
- *(style)* preserve predefined list counter styles ([#1332](https://github.com/lucid-softworks/browser/pull/1332))
- *(js)* delegate dialog focus across shadow boundaries ([#1343](https://github.com/lucid-softworks/browser/pull/1343))
- *(js)* validate input stepping and align values to allowed steps ([#1339](https://github.com/lucid-softworks/browser/pull/1339))
- *(css)* parse and serialize unicode ranges across CSS comments ([#1336](https://github.com/lucid-softworks/browser/pull/1336))
- *(style)* evaluate pow hypot and sqrt in numeric declarations ([#1330](https://github.com/lucid-softworks/browser/pull/1330))
- *(layout)* resolve percentage rows against intrinsic grid height ([#1337](https://github.com/lucid-softworks/browser/pull/1337))
- *(layout)* recompute intrinsic grid track contributions after item changes ([#1335](https://github.com/lucid-softworks/browser/pull/1335))
- *(cssom)* reject invalid will-change lists ([#1333](https://github.com/lucid-softworks/browser/pull/1333))
- *(cssom)* parse and serialize font feature value rules ([#1334](https://github.com/lucid-softworks/browser/pull/1334))
- *(js)* reflect animated SVG numbers with element-specific defaults ([#1326](https://github.com/lucid-softworks/browser/pull/1326))
- *(style)* validate filter lists and expose computed values ([#1331](https://github.com/lucid-softworks/browser/pull/1331))
- *(style)* match heading selectors against effective levels ([#1329](https://github.com/lucid-softworks/browser/pull/1329))
- *(style)* apply HTML unicode-bidi isolation rules ([#1328](https://github.com/lucid-softworks/browser/pull/1328))
- *(js)* preserve the effective MIME type on XHR blob responses ([#1320](https://github.com/lucid-softworks/browser/pull/1320))
- *(style)* map MathML presentation attributes to CSS ([#1327](https://github.com/lucid-softworks/browser/pull/1327))
- *(js)* preserve customized built-in identity during construction and cloning ([#1322](https://github.com/lucid-softworks/browser/pull/1322))
- *(js)* preserve fractional pointer event coordinates ([#1319](https://github.com/lucid-softworks/browser/pull/1319))
- *(js)* serialize outerHTML in XML documents with namespaces ([#1313](https://github.com/lucid-softworks/browser/pull/1313))
- *(js)* deliver custom element reactions for ARIA attributes ([#1312](https://github.com/lucid-softworks/browser/pull/1312))
- *(js)* forward body and frameset handlers to the owning window ([#1314](https://github.com/lucid-softworks/browser/pull/1314))
- *(js)* require transient activation for input showPicker ([#1311](https://github.com/lucid-softworks/browser/pull/1311))
- *(js)* resolve form ownership against the current tree ([#1310](https://github.com/lucid-softworks/browser/pull/1310))
- *(js)* honor cancellation and close state in dialog requestClose ([#1306](https://github.com/lucid-softworks/browser/pull/1306))
- *(style)* evaluate abs and sign across CSS dimensions ([#1302](https://github.com/lucid-softworks/browser/pull/1302))
- *(js)* preserve editable whitespace when inserting text ([#1299](https://github.com/lucid-softworks/browser/pull/1299))
- *(cssom)* validate and serialize corner shape declarations ([#1297](https://github.com/lucid-softworks/browser/pull/1297))
- *(style)* compute round, mod and rem with typed CSS values ([#1296](https://github.com/lucid-softworks/browser/pull/1296))
- *(style)* normalize absolute color function channels ([#1295](https://github.com/lucid-softworks/browser/pull/1295))
- *(js)* rebalance whitespace when deleting editable text ([#1294](https://github.com/lucid-softworks/browser/pull/1294))
- *(style)* recognize named colors across CSS comment boundaries ([#1293](https://github.com/lucid-softworks/browser/pull/1293))
- *(style)* preserve missing HSL channels through relative colors ([#1292](https://github.com/lucid-softworks/browser/pull/1292))
- *(cssom)* simplify constant trigonometric expressions during serialization ([#1291](https://github.com/lucid-softworks/browser/pull/1291))
- *(style)* compute shape-outside inset lengths and corner radii ([#1290](https://github.com/lucid-softworks/browser/pull/1290))
- *(cssom)* validate and serialize gradient interpolation methods ([#1289](https://github.com/lucid-softworks/browser/pull/1289))
- *(selectors)* validate view transition pseudo-element classes ([#1287](https://github.com/lucid-softworks/browser/pull/1287))
- *(cssom)* preserve font families and omit shorthand defaults ([#1286](https://github.com/lucid-softworks/browser/pull/1286))
- *(style)* canonicalize omitted circle and ellipse center coordinates ([#1285](https://github.com/lucid-softworks/browser/pull/1285))
- *(style)* serialize zero alpha without a trailing decimal point ([#1283](https://github.com/lucid-softworks/browser/pull/1283))
- *(style)* reject malformed unquoted font family names ([#1282](https://github.com/lucid-softworks/browser/pull/1282))
- *(css)* reject media modifiers without a media type ([#1280](https://github.com/lucid-softworks/browser/pull/1280))
- *(style)* parse and canonicalize position-area values ([#1279](https://github.com/lucid-softworks/browser/pull/1279))
- *(cssom)* serialize anchor names before inset sides ([#1278](https://github.com/lucid-softworks/browser/pull/1278))
- *(layout)* resolve anchor coordinates across writing modes ([#1277](https://github.com/lucid-softworks/browser/pull/1277))
- *(layout)* size inline SVG from viewport dimensions and intrinsic ratios ([#1276](https://github.com/lucid-softworks/browser/pull/1276))
- *(js)* measure scroll extents from the correct edge with negative margins ([#1275](https://github.com/lucid-softworks/browser/pull/1275))
- *(css)* parse comments and case flags in attribute selectors ([#1274](https://github.com/lucid-softworks/browser/pull/1274))
- *(style)* apply HTML dimensions as presentational hints ([#1273](https://github.com/lucid-softworks/browser/pull/1273))
- *(wurl)* encode hyperlink queries using the document charset ([#1271](https://github.com/lucid-softworks/browser/pull/1271))
- *(js)* hide popovers until they enter the showing state ([#1272](https://github.com/lucid-softworks/browser/pull/1272))
- *(js)* sanitize live input values when the type changes ([#1269](https://github.com/lucid-softworks/browser/pull/1269))
- *(html)* resolve currentSrc from valid image candidates ([#1270](https://github.com/lucid-softworks/browser/pull/1270))
- *(dom)* distinguish empty and whitespace-only script types ([#1268](https://github.com/lucid-softworks/browser/pull/1268))
- *(js)* restrict shadow roots to eligible HTML hosts ([#1267](https://github.com/lucid-softworks/browser/pull/1267))
- *(dom)* validate required ParentNode selectors before matching ([#1264](https://github.com/lucid-softworks/browser/pull/1264))
- *(html)* parse processing instructions and expose their attributes ([#1266](https://github.com/lucid-softworks/browser/pull/1266))
- *(js)* resolve popover targets as controls and IDs change ([#1263](https://github.com/lucid-softworks/browser/pull/1263))
- *(html)* decode named references with longest matching prefixes ([#1262](https://github.com/lucid-softworks/browser/pull/1262))
- *(js)* count child nodes for selectAllChildren boundaries ([#1261](https://github.com/lucid-softworks/browser/pull/1261))
- *(js)* preserve selections when collapsing to detached nodes ([#1260](https://github.com/lucid-softworks/browser/pull/1260))
- *(dom)* track selectedness and disabled state for wrapped options ([#1254](https://github.com/lucid-softworks/browser/pull/1254))
- *(editing)* insert paragraph breaks at contenteditable carets ([#1253](https://github.com/lucid-softworks/browser/pull/1253))
- *(canvas)* measure ink bounds from positioned glyphs ([#1250](https://github.com/lucid-softworks/browser/pull/1250))
- *(canvas)* read pending drawing commands synchronously ([#1247](https://github.com/lucid-softworks/browser/pull/1247))
- *(svg)* transform patterned fills with six-component matrices ([#1246](https://github.com/lucid-softworks/browser/pull/1246))
- *(engine)* preserve SVG aspect ratios when sizing background images ([#1240](https://github.com/lucid-softworks/browser/pull/1240))
- *(engine)* position fitted images within the content box ([#1242](https://github.com/lucid-softworks/browser/pull/1242))
- *(layout)* fit the line-clamp ellipsis at a word boundary ([#1238](https://github.com/lucid-softworks/browser/pull/1238))
- *(layout)* resolve vertical static positions after wrapped inline text ([#1233](https://github.com/lucid-softworks/browser/pull/1233))
- *(webdriver)* validate window rectangles before resizing or moving ([#1230](https://github.com/lucid-softworks/browser/pull/1230))
- *(webdriver)* scope element searches to the selected shadow root ([#1224](https://github.com/lucid-softworks/browser/pull/1224))
- *(webdriver)* validate and enforce session timeouts ([#1219](https://github.com/lucid-softworks/browser/pull/1219))
- *(js)* reuse stylesheet loads discovered before frame scripts ([#1213](https://github.com/lucid-softworks/browser/pull/1213))
- *(engine)* break recursive SVG clip references on the active branch ([#1195](https://github.com/lucid-softworks/browser/pull/1195))
- *(desktop)* skip queued navigations and late refreshes after tab close ([#1500](https://github.com/lucid-softworks/browser/pull/1500))
- *(desktop)* coalesce viewport updates while preserving input order ([#1458](https://github.com/lucid-softworks/browser/pull/1458))
- *(css)* bound string escapes at end of input ([#1193](https://github.com/lucid-softworks/browser/pull/1193))
- *(html)* decode numeric character references per spec ([#153](https://github.com/lucid-softworks/browser/pull/153))
- *(html)* honor legacy body margins and recover nested rows on Vim ([#1610](https://github.com/lucid-softworks/browser/pull/1610))
- *(js)* decode iframe responses from the original HTML bytes ([#1199](https://github.com/lucid-softworks/browser/pull/1199))
- *(html)* scan XML comment endings after the opener ([#1194](https://github.com/lucid-softworks/browser/pull/1194))
- *(js)* exclude shadow roots from parentElement ([#1707](https://github.com/lucid-softworks/browser/pull/1707))
- *(js)* dispatch browser-created postMessage events natively ([#1706](https://github.com/lucid-softworks/browser/pull/1706))
- *(js)* report the embedding origin on messages sent to frames ([#1702](https://github.com/lucid-softworks/browser/pull/1702))
- *(js)* allocate a DOM node for constructed document fragments ([#1693](https://github.com/lucid-softworks/browser/pull/1693))
- *(js)* expose select accessors on HTMLSelectElement.prototype ([#1692](https://github.com/lucid-softworks/browser/pull/1692))
- *(js)* stop descendant load events at the document ([#1675](https://github.com/lucid-softworks/browser/pull/1675))
- *(css)* serialize lab() colors with canonical alpha and coordinates ([#304](https://github.com/lucid-softworks/browser/pull/304)) ([#362](https://github.com/lucid-softworks/browser/pull/362))
- *(engine)* support native Option construction and inherited gaps on MariaDB ([#1600](https://github.com/lucid-softworks/browser/pull/1600))
- *(engine)* lay out responsive Erlang grids and reuse fresh canonical redirects ([#1583](https://github.com/lucid-softworks/browser/pull/1583))
- *(js)* restore Python documentation switchers and wrap index links ([#1568](https://github.com/lucid-softworks/browser/pull/1568))
- *(layout)* size Homestar Runner’s entry link and accept shadow host rules ([#1520](https://github.com/lucid-softworks/browser/pull/1520))
- *(js)* validate element and event receivers on native prototypes ([#367](https://github.com/lucid-softworks/browser/pull/367))
- *(js)* implement live document.all and restore YouTube search results ([#1482](https://github.com/lucid-softworks/browser/pull/1482))
- *(js)* deliver posted messages while animation frames are pending ([#1429](https://github.com/lucid-softworks/browser/pull/1429))
- *(js)* queue child frame navigation without disrupting parent requests ([#1450](https://github.com/lucid-softworks/browser/pull/1450))
- *(js)* release object URLs when their worker realm retires ([#1464](https://github.com/lucid-softworks/browser/pull/1464))
- *(js)* expose native DOM and storage descriptors for consent scripts ([#1437](https://github.com/lucid-softworks/browser/pull/1437))
- *(js)* advance worker timers across live event loop turns ([#1465](https://github.com/lucid-softworks/browser/pull/1465))
- *(js)* expose screen orientation as an event target ([#1431](https://github.com/lucid-softworks/browser/pull/1431))
- *(js)* isolate worker startup and deliver same-origin broadcast messages ([#1455](https://github.com/lucid-softworks/browser/pull/1455))
- *(svg)* preserve list item identity across attribute updates ([#1362](https://github.com/lucid-softworks/browser/pull/1362))
- *(js)* expose global event handlers on the correct prototypes ([#1324](https://github.com/lucid-softworks/browser/pull/1324))
- *(canvas)* sample radial gradients from both defining circles ([#1265](https://github.com/lucid-softworks/browser/pull/1265))
- *(js)* validate TextDecoder labels before decoding bytes ([#1259](https://github.com/lucid-softworks/browser/pull/1259))
- *(canvas)* composite copy and xor within the active clip ([#1258](https://github.com/lucid-softworks/browser/pull/1258))
- *(layout)* wrap preserved spaces individually for break-spaces ([#1236](https://github.com/lucid-softworks/browser/pull/1236))
- *(webdriver)* resolve script arguments before invoking callbacks ([#1232](https://github.com/lucid-softworks/browser/pull/1232))
- *(dom)* relocate live ranges before character data observers run ([#1214](https://github.com/lucid-softworks/browser/pull/1214))
- *(js)* deactivate IndexedDB transactions at task checkpoints ([#1211](https://github.com/lucid-softworks/browser/pull/1211))
- *(js)* navigate frames to revocable HTML blob URLs ([#1210](https://github.com/lucid-softworks/browser/pull/1210))
- *(fetch)* settle CORS preflights through the request transport ([#1209](https://github.com/lucid-softworks/browser/pull/1209))
- *(webdriver)* stop waiting for callbacks on interrupted pages ([#1207](https://github.com/lucid-softworks/browser/pull/1207))
- *(js)* check queued scripts after document adoption ([#1206](https://github.com/lucid-softworks/browser/pull/1206))
- *(js)* complete blank iframe loads after document writes ([#1202](https://github.com/lucid-softworks/browser/pull/1202))
- *(engine)* reserve IANA sidebar space and speed up repeat navigation and row matching ([#1647](https://github.com/lucid-softworks/browser/pull/1647))
- *(layout)* shrink column scrollports around measured content ([#1641](https://github.com/lucid-softworks/browser/pull/1641))
- *(layout)* keep words and punctuation together across inline styles ([#1639](https://github.com/lucid-softworks/browser/pull/1639))
- *(layout)* avoid floats and anchor nested menu footers on MediaWiki ([#1631](https://github.com/lucid-softworks/browser/pull/1631))
- *(layout)* preserve padding and borders on text-only inline fragments ([#1596](https://github.com/lucid-softworks/browser/pull/1596))
- *(layout)* avoid wrapping exact-fit lines on fractional rounding ([#1592](https://github.com/lucid-softworks/browser/pull/1592))
- *(layout)* clear floats with generated tables and size single-line flex tracks ([#1581](https://github.com/lucid-softworks/browser/pull/1581))
- *(layout)* correct float containment and inline offsets on perl.org ([#1577](https://github.com/lucid-softworks/browser/pull/1577))
- *(layout)* restore php.net text contrast and prevent release date overlap ([#1575](https://github.com/lucid-softworks/browser/pull/1575))
- *(layout)* account for one-sided insets in absolute shrink-to-fit widths ([#1550](https://github.com/lucid-softworks/browser/pull/1550))
- *(layout)* size and align nested tables on Slackware ([#1549](https://github.com/lucid-softworks/browser/pull/1549))
- *(net)* revalidate OpenBSD resources and align table cells ([#1545](https://github.com/lucid-softworks/browser/pull/1545))
- *(layout)* keep package suggestions on screen and reuse fresh anonymous pages ([#1539](https://github.com/lucid-softworks/browser/pull/1539))
- *(engine)* keep Lobsters tags inline and preserve cookies during navigation ([#1494](https://github.com/lucid-softworks/browser/pull/1494))
- *(layout)* preserve table row heights and inline spacing on Hacker News ([#1491](https://github.com/lucid-softworks/browser/pull/1491))
- *(layout)* balance wrapped text while preserving line count ([#1435](https://github.com/lucid-softworks/browser/pull/1435))
- *(layout)* size grid poster rows and percentage children from aspect ratios ([#1425](https://github.com/lucid-softworks/browser/pull/1425))
- *(layout)* avoid wrapping fractional floats that fit the row ([#1403](https://github.com/lucid-softworks/browser/pull/1403))
- *(layout)* reserve flex content height before distributing column auto margins ([#1149](https://github.com/lucid-softworks/browser/pull/1149))
- *(layout)* balance column sets around fragmented spanners ([#1257](https://github.com/lucid-softworks/browser/pull/1257))
- *(layout)* continue grid items across column breaks ([#1252](https://github.com/lucid-softworks/browser/pull/1252))
- *(layout)* resolve intrinsic flex row widths before distributing space ([#1249](https://github.com/lucid-softworks/browser/pull/1249))
- *(layout)* stretch grid items only on auto-sized axes ([#1248](https://github.com/lucid-softworks/browser/pull/1248))
- *(layout)* preserve grid lane auto-placement order across definite items ([#1245](https://github.com/lucid-softworks/browser/pull/1245))
- *(layout)* continue wrapped flex rows across column breaks ([#1244](https://github.com/lucid-softworks/browser/pull/1244))
- *(layout)* split inline continuations around in-flow blocks ([#1234](https://github.com/lucid-softworks/browser/pull/1234))
- *(layout)* include surrounding punctuation in first-letter styling ([#1231](https://github.com/lucid-softworks/browser/pull/1231))
- *(net)* use AWS-LC for rustls connections ([#1669](https://github.com/lucid-softworks/browser/pull/1669))
- *(net)* adapt native IPFS delivery to the navigation callback ([#1502](https://github.com/lucid-softworks/browser/pull/1502))
- *(webdriver)* return UUID session IDs and negotiated capabilities ([#1223](https://github.com/lucid-softworks/browser/pull/1223))
- *(style)* interpolate color mixes in OKLCH before conversion to paint colors ([#1427](https://github.com/lucid-softworks/browser/pull/1427))
- *(css)* preserve nested references inside quoted image URLs ([#1420](https://github.com/lucid-softworks/browser/pull/1420))
- *(webdriver)* yield after one event loop tick for synchronous scripts ([#1430](https://github.com/lucid-softworks/browser/pull/1430))

### Performance

- *(js)* fetch static dependencies of runtime imports in parallel ([#1699](https://github.com/lucid-softworks/browser/pull/1699))
- *(engine)* overlap classic script downloads with styling and reuse linked CSS ([#1698](https://github.com/lucid-softworks/browser/pull/1698))
- *(engine)* reuse decoded static images across navigations ([#1694](https://github.com/lucid-softworks/browser/pull/1694))
- *(webdriver)* advance document loads without draining unrelated frames ([#1688](https://github.com/lucid-softworks/browser/pull/1688))
- *(engine)* overlap static backgrounds and skip redundant layout after preview ([#1682](https://github.com/lucid-softworks/browser/pull/1682))
- *(engine)* load nearby lazy images off the navigation path ([#1664](https://github.com/lucid-softworks/browser/pull/1664))
- *(engine)* paint large HTML documents earlier and render inline SVG diagrams ([#1636](https://github.com/lucid-softworks/browser/pull/1636))
- *(engine)* defer offscreen images and paint large Wikivoyage guides earlier ([#1629](https://github.com/lucid-softworks/browser/pull/1629))
- *(engine)* overlap stylesheet requests and paint styled text before fonts arrive ([#1598](https://github.com/lucid-softworks/browser/pull/1598))
- *(engine)* reuse unchanged external stylesheet parses across navigations ([#1595](https://github.com/lucid-softworks/browser/pull/1595))
- *(engine)* speed up OCaml package lists and cached first paint ([#1589](https://github.com/lucid-softworks/browser/pull/1589))
- *(style)* restyle edited branches and retain geometry across scrolls ([#1487](https://github.com/lucid-softworks/browser/pull/1487))
- *(engine)* present video independently of page rendering and reduce frame work ([#1483](https://github.com/lucid-softworks/browser/pull/1483))
- *(engine)* parse large author stylesheets in bounded parallel jobs ([#1462](https://github.com/lucid-softworks/browser/pull/1462))
- *(engine)* move desktop media decoding off the tab thread ([#1463](https://github.com/lucid-softworks/browser/pull/1463))
- *(engine)* bound fetch completion work during editor startup ([#1452](https://github.com/lucid-softworks/browser/pull/1452))
- *(js)* transfer HTTP response bytes directly to asynchronous Fetch ([#1479](https://github.com/lucid-softworks/browser/pull/1479))
- *(engine)* share bounded text measurements across page layouts ([#1477](https://github.com/lucid-softworks/browser/pull/1477))
- *(desktop)* publish the initial frame before draining pending tasks ([#1459](https://github.com/lucid-softworks/browser/pull/1459))
- *(js)* avoid forced garbage collection for new frames ([#1667](https://github.com/lucid-softworks/browser/pull/1667))
- *(js)* keep startup tasks deferred until the first host tick ([#1666](https://github.com/lucid-softworks/browser/pull/1666))
- *(js)* index event listeners by type, callback and capture ([#1601](https://github.com/lucid-softworks/browser/pull/1601))
- *(style)* accelerate :has() matching, query snapshots and class updates ([#1493](https://github.com/lucid-softworks/browser/pull/1493))
- *(js)* share node properties on native interface prototypes ([#368](https://github.com/lucid-softworks/browser/pull/368))
- *(js)* define reflected attributes on interface prototypes ([#366](https://github.com/lucid-softworks/browser/pull/366))
- *(js)* avoid full layouts for explicit styles and isolated size probes ([#1392](https://github.com/lucid-softworks/browser/pull/1392))
- *(js)* reuse unaffected styles during news page metadata updates ([#1442](https://github.com/lucid-softworks/browser/pull/1442))
- *(layout)* reuse measured table cells during row placement ([#1661](https://github.com/lucid-softworks/browser/pull/1661))
- *(net)* briefly reuse anonymous subresource misses on repeat visits ([#1679](https://github.com/lucid-softworks/browser/pull/1679))
- *(net)* reuse explicitly public HTML for identical navigation cookies ([#1657](https://github.com/lucid-softworks/browser/pull/1657))
- *(net)* share the request timeout across subresource retries ([#1553](https://github.com/lucid-softworks/browser/pull/1553))
- *(wurl)* skip Unicode normalization for plain ASCII hostnames ([#1484](https://github.com/lucid-softworks/browser/pull/1484))

### Testing

- *(engine)* benchmark gauntlet load and first render against Chromium ([#1492](https://github.com/lucid-softworks/browser/pull/1492))
- *(engine)* cover announcement dismissal through nested SVG targets ([#1438](https://github.com/lucid-softworks/browser/pull/1438))
- *(engine)* verify media playback across a WebAssembly worker boundary ([#1456](https://github.com/lucid-softworks/browser/pull/1456))
- *(engine)* check MariaDB navigation under the default script budget ([#1404](https://github.com/lucid-softworks/browser/pull/1404))
- *(engine)* cover homepage banner clearance and centered action cards ([#1411](https://github.com/lucid-softworks/browser/pull/1411))
- *(engine)* cover async category navigation and thread link hit testing ([#1444](https://github.com/lucid-softworks/browser/pull/1444))
- *(engine)* cover localized navigation mounted by startup modules ([#1451](https://github.com/lucid-softworks/browser/pull/1451))
- *(engine)* preserve testimonial widths inside clipped flex tracks ([#1441](https://github.com/lucid-softworks/browser/pull/1441))
- *(engine)* cover signed-out project picker startup and navigation ([#1440](https://github.com/lucid-softworks/browser/pull/1440))
- *(engine)* cover product menu clicks after module startup ([#1436](https://github.com/lucid-softworks/browser/pull/1436))
- *(engine)* verify server markup and storage restoration order during hydration ([#1434](https://github.com/lucid-softworks/browser/pull/1434))
- *(engine)* check SourceForge directory navigation under the default budget ([#1398](https://github.com/lucid-softworks/browser/pull/1398))
- *(engine)* verify deferred header navigation after a routed click ([#1397](https://github.com/lucid-softworks/browser/pull/1397))
- *(engine)* cover desktop navigation and sidebar visibility ([#1394](https://github.com/lucid-softworks/browser/pull/1394))
- *(engine)* exercise footer navigation after startup gallery measurements ([#1395](https://github.com/lucid-softworks/browser/pull/1395))
- *(engine)* cover nested selector invalidation inside :has() ([#1298](https://github.com/lucid-softworks/browser/pull/1298))
- *(js)* cover multiword ARIA attribute reflection ([#365](https://github.com/lucid-softworks/browser/pull/365))
- *(js)* verify worker memory visibility across WebAssembly imports ([#1457](https://github.com/lucid-softworks/browser/pull/1457))
- *(js)* preserve interruption across DOM array allocation ([#1198](https://github.com/lucid-softworks/browser/pull/1198))
- *(webdriver)* cover backdrop filters at screenshot edges ([#1208](https://github.com/lucid-softworks/browser/pull/1208))

## [0.1.9](https://github.com/lucid-softworks/browser/compare/v0.1.8...v0.1.9) - 2026-12-26

### Build & CI

- *(js)* update Lumen to v0.1.19 ([#1189](https://github.com/lucid-softworks/browser/pull/1189))

### Fixed

- *(layout)* clip image fallback text to the resolved box ([#1186](https://github.com/lucid-softworks/browser/pull/1186))
- *(engine)* paint sharp inset shadows along the rounded padding edge ([#1185](https://github.com/lucid-softworks/browser/pull/1185))
- *(layout)* center single-line editors inside flex and grid inputs ([#1182](https://github.com/lucid-softworks/browser/pull/1182))
- *(engine)* keep loaded images when earlier requests fill the page budget ([#1166](https://github.com/lucid-softworks/browser/pull/1166))
- *(js)* preserve the creator origin of blob worker scripts ([#1174](https://github.com/lucid-softworks/browser/pull/1174))
- *(js)* update Lumen to v0.1.18 for reentrant worker WebAssembly ([#1187](https://github.com/lucid-softworks/browser/pull/1187))
- *(js)* route dedicated worker messages through their owning realm ([#1171](https://github.com/lucid-softworks/browser/pull/1171))
- *(js)* initialize WebAssembly in dedicated worker realms ([#1169](https://github.com/lucid-softworks/browser/pull/1169))
- *(layout)* measure auto-height flex items before resolving percentage children ([#1178](https://github.com/lucid-softworks/browser/pull/1178))
- *(layout)* reserve fixed-width block content in flex item automatic minima ([#1177](https://github.com/lucid-softworks/browser/pull/1177))
- *(layout)* size block images and honor nowrap in channel rows ([#1165](https://github.com/lucid-softworks/browser/pull/1165))
- *(style)* reset border width when shorthands omit the line style ([#1183](https://github.com/lucid-softworks/browser/pull/1183))

### Maintenance

- update Cargo.lock dependencies

## [0.1.8](https://github.com/lucid-softworks/browser/compare/v0.1.7...v0.1.8) - 2026-12-26

### Added

- *(media)* play fragmented AAC-LC on the MediaSource clock ([#1162](https://github.com/lucid-softworks/browser/pull/1162))
- *(engine)* stream fragmented AVC video through MediaSource ([#1161](https://github.com/lucid-softworks/browser/pull/1161))
- *(desktop)* support video Picture-in-Picture ([#1138](https://github.com/lucid-softworks/browser/pull/1138))
- *(js)* enable WebAssembly and Web Audio contexts for browser startup ([#1148](https://github.com/lucid-softworks/browser/pull/1148))

### Fixed

- *(layout)* stack nested overlays within positioned overflow clips ([#1159](https://github.com/lucid-softworks/browser/pull/1159))
- *(engine)* load startup scripts after large split bundles ([#1144](https://github.com/lucid-softworks/browser/pull/1144))
- *(engine)* route mouse input into rendered iframe documents ([#1143](https://github.com/lucid-softworks/browser/pull/1143))
- *(engine)* let cooperative startup tasks reach first content ([#1140](https://github.com/lucid-softworks/browser/pull/1140))
- *(webdriver)* restore History API entries on Back and Forward ([#1135](https://github.com/lucid-softworks/browser/pull/1135))
- *(js)* expose media playback ranges as TimeRanges snapshots ([#1158](https://github.com/lucid-softworks/browser/pull/1158))
- *(js)* give audio and video their shared media element interface ([#1156](https://github.com/lucid-softworks/browser/pull/1156))
- *(js)* preserve the page realm and iframe sender origin during startup ([#1142](https://github.com/lucid-softworks/browser/pull/1142))
- *(engine)* render the signed-out GeForce NOW startup prompt ([#1139](https://github.com/lucid-softworks/browser/pull/1139))
- *(js)* keep layout-heavy pages responsive after initial scripts ([#1137](https://github.com/lucid-softworks/browser/pull/1137))
- *(layout)* preserve nowrap controls in auto-sized flex columns ([#1160](https://github.com/lucid-softworks/browser/pull/1160))
- *(layout)* flatten display contents wrappers before grouping child boxes ([#1146](https://github.com/lucid-softworks/browser/pull/1146))

### Performance

- *(layout)* avoid placing descendants during flex measurement ([#1145](https://github.com/lucid-softworks/browser/pull/1145))

## [0.1.7](https://github.com/lucid-softworks/browser/compare/v0.1.6...v0.1.7) - 2026-12-26

### Added

- *(js)* support Web Locks across same-origin sessions ([#1130](https://github.com/lucid-softworks/browser/pull/1130))
- *(js)* expose desktop visual viewport metrics and resize events ([#1106](https://github.com/lucid-softworks/browser/pull/1106))
- *(js)* support reusable Path2D geometry in canvas drawing ([#1107](https://github.com/lucid-softworks/browser/pull/1107))
- *(js)* expose FileList and the files property on inputs ([#1103](https://github.com/lucid-softworks/browser/pull/1103))

### Fixed

- *(js)* deliver load events to document-created images ([#1127](https://github.com/lucid-softworks/browser/pull/1127))
- *(style)* resolve small, large and dynamic viewport lengths ([#1121](https://github.com/lucid-softworks/browser/pull/1121))
- *(layout)* paint absolute descendants above earlier fixed backdrops ([#1120](https://github.com/lucid-softworks/browser/pull/1120))
- *(engine)* deliver stylesheet events for links added after navigation ([#1119](https://github.com/lucid-softworks/browser/pull/1119))
- *(engine)* keep the response URL separate from the resource base ([#1118](https://github.com/lucid-softworks/browser/pull/1118))
- *(layout)* honor z-index on static flex and grid items ([#1112](https://github.com/lucid-softworks/browser/pull/1112))
- *(layout)* let absolute descendants escape intervening overflow clips ([#1111](https://github.com/lucid-softworks/browser/pull/1111))
- *(engine)* load late startup scripts in split bundles ([#1104](https://github.com/lucid-softworks/browser/pull/1104))
- *(js)* read viewport client dimensions without forcing layout ([#1096](https://github.com/lucid-softworks/browser/pull/1096))
- *(webdriver)* click the first client rectangle of wrapped links ([#1092](https://github.com/lucid-softworks/browser/pull/1092))
- *(layout)* include visible in-flow overflow in viewport scrolling and painting ([#1091](https://github.com/lucid-softworks/browser/pull/1091))
- *(html)* decode navigation bytes using the declared character encoding ([#1090](https://github.com/lucid-softworks/browser/pull/1090))
- *(html)* exit foreign content on HTML breakout tags ([#1128](https://github.com/lucid-softworks/browser/pull/1128))
- *(js)* inherit EventTarget methods on XMLHttpRequest and upload objects ([#1126](https://github.com/lucid-softworks/browser/pull/1126))
- *(js)* preserve URL and URLSearchParams state for subclasses ([#1123](https://github.com/lucid-softworks/browser/pull/1123))
- *(js)* return and record User Timing marks and measures ([#1122](https://github.com/lucid-softworks/browser/pull/1122))
- *(js)* share media query listeners through MediaQueryList.prototype ([#1117](https://github.com/lucid-softworks/browser/pull/1117))
- *(js)* expose history methods through History.prototype ([#1116](https://github.com/lucid-softworks/browser/pull/1116))
- *(js)* expose native plugin and MIME type collections on navigator ([#1115](https://github.com/lucid-softworks/browser/pull/1115))
- *(js)* expose nodeName and nodeType getters on Node.prototype ([#1113](https://github.com/lucid-softworks/browser/pull/1113))
- *(js)* evaluate dynamically inserted module scripts ([#1108](https://github.com/lucid-softworks/browser/pull/1108))
- *(js)* run deferred classics after parsing in page sessions ([#1105](https://github.com/lucid-softworks/browser/pull/1105))
- *(js)* expose native IntersectionObserverEntry instances ([#1102](https://github.com/lucid-softworks/browser/pull/1102))
- *(js)* traverse template contents through their document fragment ([#1094](https://github.com/lucid-softworks/browser/pull/1094))
- *(js)* expose live element children on Document ([#1088](https://github.com/lucid-softworks/browser/pull/1088))
- *(js)* collapse ASCII whitespace in document.title ([#1087](https://github.com/lucid-softworks/browser/pull/1087))
- *(layout)* preserve nested flex row minimum widths ([#1109](https://github.com/lucid-softworks/browser/pull/1109))
- *(style)* remove default block margins from nested lists ([#1093](https://github.com/lucid-softworks/browser/pull/1093))
- *(webdriver)* advance active pages between commands ([#1110](https://github.com/lucid-softworks/browser/pull/1110))

### Performance

- *(js)* retain layout when class changes leave CSS matches unchanged ([#1133](https://github.com/lucid-softworks/browser/pull/1133))
- *(js)* cache small groups of rendered text reads between mutations ([#1132](https://github.com/lucid-softworks/browser/pull/1132))
- *(js)* reuse parsed author sheets across unrelated DOM mutations ([#1125](https://github.com/lucid-softworks/browser/pull/1125))
- *(js)* stop CSS namespace lookup at the first style rule ([#1124](https://github.com/lucid-softworks/browser/pull/1124))
- *(js)* limit isolated rendered text queries to the requested subtree ([#1099](https://github.com/lucid-softworks/browser/pull/1099))
- *(js)* skip parent layout when sizing hidden frames ([#1097](https://github.com/lucid-softworks/browser/pull/1097))
- *(style)* limit isolated computed style reads to the inheritance chain ([#1095](https://github.com/lucid-softworks/browser/pull/1095))
- *(style)* reuse the selector index across compatible root passes ([#1134](https://github.com/lucid-softworks/browser/pull/1134))
- *(style)* share inherited custom properties until a value changes ([#1131](https://github.com/lucid-softworks/browser/pull/1131))
- *(style)* reuse :has() results for repeated anchors within a cascade ([#1129](https://github.com/lucid-softworks/browser/pull/1129))
- *(style)* reuse compiled selectors across cascade passes ([#1100](https://github.com/lucid-softworks/browser/pull/1100))

### Testing

- *(js)* accept zero in the first performance clock interval ([#1098](https://github.com/lucid-softworks/browser/pull/1098))

## [0.1.6](https://github.com/lucid-softworks/browser/compare/v0.1.5...v0.1.6) - 2026-12-25

### Added

- *(desktop)* inspect network responses and speed up page loads ([#1031](https://github.com/lucid-softworks/browser/pull/1031))
- *(engine)* decode short H.264 MP4 clips and report video capability ([#968](https://github.com/lucid-softworks/browser/pull/968))
- *(style)* match relative selectors in :has() ([#1023](https://github.com/lucid-softworks/browser/pull/1023))

### Changed

- *(js)* finish native browser initialization and remove bootstrap snapshots ([#1035](https://github.com/lucid-softworks/browser/pull/1035))
- *(js)* migrate browser APIs, DOM traversal and SVG geometry to Rust ([#1032](https://github.com/lucid-softworks/browser/pull/1032))

### Fixed

- *(style)* carry legacy centering through blocks to tables ([#1030](https://github.com/lucid-softworks/browser/pull/1030))
- *(engine)* render plain text navigations as literal text ([#1028](https://github.com/lucid-softworks/browser/pull/1028))
- *(engine)* respect hidden viewport overflow for wheel input and scrollbars ([#1019](https://github.com/lucid-softworks/browser/pull/1019))
- *(engine)* resolve bare module names from inline import maps ([#1015](https://github.com/lucid-softworks/browser/pull/1015))
- *(engine)* clip replaced images to rounded corners ([#1014](https://github.com/lucid-softworks/browser/pull/1014))
- *(js)* deliver iframe intersections and decoded image loads ([#984](https://github.com/lucid-softworks/browser/pull/984))
- *(layout)* stack absolute controls above lower sibling layers ([#969](https://github.com/lucid-softworks/browser/pull/969))
- *(html)* clear stray wrappers before starting a table row ([#1029](https://github.com/lucid-softworks/browser/pull/1029))
- *(js)* expose ByteLengthQueuingStrategy to page scripts ([#1016](https://github.com/lucid-softworks/browser/pull/1016))
- *(layout)* preserve character sizing in nonwrapping command lines ([#1018](https://github.com/lucid-softworks/browser/pull/1018))
- *(style)* inherit color when a CSS variable is missing ([#1021](https://github.com/lucid-softworks/browser/pull/1021))
- *(style)* inherit currentColor and visibility over earlier declarations ([#994](https://github.com/lucid-softworks/browser/pull/994))

### Maintenance

- update Cargo.lock dependencies

## [0.1.5](https://github.com/lucid-softworks/browser/compare/v0.1.4...v0.1.5) - 2026-12-24

### Fixed

- *(js)* send explicit origin referrers on iframe navigation ([#962](https://github.com/lucid-softworks/browser/pull/962))
- *(engine)* respect non-repeating gradient size and position ([#956](https://github.com/lucid-softworks/browser/pull/956))
- *(layout)* size positioned images against their containing block ([#959](https://github.com/lucid-softworks/browser/pull/959))
- *(js)* rearm iframe intervals on each event-loop turn ([#964](https://github.com/lucid-softworks/browser/pull/964))
- *(layout)* size text inputs independently of their content ([#961](https://github.com/lucid-softworks/browser/pull/961))

## [0.1.4](https://github.com/lucid-softworks/browser/compare/v0.1.3...v0.1.4) - 2026-12-24

### Added

- *(engine)* render video poster images before playback ([#867](https://github.com/lucid-softworks/browser/pull/867))
- rebrand as Untitled Browser and unify the user agent ([#722](https://github.com/lucid-softworks/browser/pull/722))

### Fixed

- *(layout)* order sticky navigation alongside fixed overlays ([#944](https://github.com/lucid-softworks/browser/pull/944))
- *(engine)* paint foreground gradients over background images ([#943](https://github.com/lucid-softworks/browser/pull/943))
- *(engine)* follow immediate top-level meta refresh redirects ([#936](https://github.com/lucid-softworks/browser/pull/936))
- *(engine)* select web font faces by declared weight before matching subsets ([#911](https://github.com/lucid-softworks/browser/pull/911))
- *(css)* respect media attributes on linked and inline stylesheets ([#850](https://github.com/lucid-softworks/browser/pull/850))
- *(paint)* honor percentage ellipse radii and centers in radial gradients ([#845](https://github.com/lucid-softworks/browser/pull/845))
- *(net)* distinguish certificate failures from connection errors ([#836](https://github.com/lucid-softworks/browser/pull/836))
- *(layout)* include reachable absolute content in document scroll height ([#834](https://github.com/lucid-softworks/browser/pull/834))
- *(paint)* join mixed border colors along diagonal edges ([#825](https://github.com/lucid-softworks/browser/pull/825))
- *(layout)* align single flex lines within constrained auto heights ([#824](https://github.com/lucid-softworks/browser/pull/824))
- *(engine)* propagate legacy body background images to the canvas ([#820](https://github.com/lucid-softworks/browser/pull/820))
- *(engine)* share decoded external images across duplicate sources ([#819](https://github.com/lucid-softworks/browser/pull/819))
- *(layout)* resolve absolute SVG viewport percentages before hit testing ([#805](https://github.com/lucid-softworks/browser/pull/805))
- *(layout)* resolve logical text alignment against block direction ([#806](https://github.com/lucid-softworks/browser/pull/806))
- *(layout)* resolve percentage translations against the border box ([#807](https://github.com/lucid-softworks/browser/pull/807))
- *(js)* expose submission methods on HTMLFormElement.prototype ([#796](https://github.com/lucid-softworks/browser/pull/796))
- *(js)* activate the default submit button on Enter ([#793](https://github.com/lucid-softworks/browser/pull/793))
- *(layout)* resolve relative calc insets only with definite heights ([#790](https://github.com/lucid-softworks/browser/pull/790))
- *(layout)* keep positioned pseudo-elements out of normal flow ([#788](https://github.com/lucid-softworks/browser/pull/788))
- *(layout)* preserve inline siblings of positioned form widgets ([#785](https://github.com/lucid-softworks/browser/pull/785))
- *(engine)* paint absolute descendants through offscreen wrappers ([#784](https://github.com/lucid-softworks/browser/pull/784))
- *(engine)* focus initial autofocus controls without hiding empty hints ([#782](https://github.com/lucid-softworks/browser/pull/782))
- *(layout)* respect atomic inline margins and nowrap in navigation ([#776](https://github.com/lucid-softworks/browser/pull/776))
- *(layout)* include atomic minimum widths and block margins in intrinsic sizing ([#774](https://github.com/lucid-softworks/browser/pull/774))
- *(layout)* resolve horizontal auto margins in grid cells ([#772](https://github.com/lucid-softworks/browser/pull/772))
- *(engine)* paint fixed descendants of offscreen ancestors ([#770](https://github.com/lucid-softworks/browser/pull/770))
- *(engine)* load constructed images within the page image budget ([#767](https://github.com/lucid-softworks/browser/pull/767))
- *(layout)* collapse adjoining margins through nested empty blocks ([#762](https://github.com/lucid-softworks/browser/pull/762))
- *(layout)* paint input and textarea hints independently of field values ([#761](https://github.com/lucid-softworks/browser/pull/761))
- *(layout)* align positioned flex items using the resolved height ([#753](https://github.com/lucid-softworks/browser/pull/753))
- *(layout)* preserve grid tracks with automatic minima and length caps ([#752](https://github.com/lucid-softworks/browser/pull/752))
- *(layout)* center constrained positioned boxes and apply margins once ([#751](https://github.com/lucid-softworks/browser/pull/751))
- *(layout)* enforce row flex width bounds during space distribution ([#746](https://github.com/lucid-softworks/browser/pull/746))
- *(style)* blockify inline flex and grid items ([#747](https://github.com/lucid-softworks/browser/pull/747))
- *(layout)* vertically center block children in buttons ([#741](https://github.com/lucid-softworks/browser/pull/741))
- *(layout)* size spanning grid rows from their combined height ([#739](https://github.com/lucid-softworks/browser/pull/739))
- *(paint)* preserve overflow clips through quarter turns ([#733](https://github.com/lucid-softworks/browser/pull/733))
- *(style)* give center elements a block formatting width ([#731](https://github.com/lucid-softworks/browser/pull/731))
- *(style)* hide ordinary hidden elements by default ([#726](https://github.com/lucid-softworks/browser/pull/726))
- *(layout)* reserve min-content columns before expanding capped grid tracks ([#725](https://github.com/lucid-softworks/browser/pull/725))
- *(layout)* resolve viewport heights and measure column items before growth ([#724](https://github.com/lucid-softworks/browser/pull/724))
- *(layout)* size nested SVG viewports against their containers ([#723](https://github.com/lucid-softworks/browser/pull/723))
- *(layout)* constrain flex item heights and resolve percentage spacers ([#715](https://github.com/lucid-softworks/browser/pull/715))
- *(style)* place named grid areas in flexible desktop columns ([#711](https://github.com/lucid-softworks/browser/pull/711))
- *(engine)* anchor fixed controls to the viewport during page scroll ([#709](https://github.com/lucid-softworks/browser/pull/709))
- *(css)* skip escaped punctuation when scanning rule boundaries ([#862](https://github.com/lucid-softworks/browser/pull/862))
- *(css)* skip unsupported vendor conditions in Bing and Yandex styles ([#759](https://github.com/lucid-softworks/browser/pull/759))
- *(html)* preserve paragraphs across misnested formatting end tags ([#821](https://github.com/lucid-softworks/browser/pull/821))
- *(js)* propagate browser environment setup failures without panicking ([#891](https://github.com/lucid-softworks/browser/pull/891))
- *(js)* include imported stylesheets in script layout queries ([#868](https://github.com/lucid-softworks/browser/pull/868))
- *(layout)* resolve mixed percentage widths against the containing block ([#837](https://github.com/lucid-softworks/browser/pull/837))
- *(layout)* honor minimum lengths in flexible grid tracks ([#778](https://github.com/lucid-softworks/browser/pull/778))
- *(js)* expose live IndexedDB name lists ([#768](https://github.com/lucid-softworks/browser/pull/768))
- *(js)* give idle callbacks a bounded work deadline ([#738](https://github.com/lucid-softworks/browser/pull/738))
- *(layout)* measure ch widths and margins with the selected font ([#953](https://github.com/lucid-softworks/browser/pull/953))
- *(layout)* resolve percentage padding before inline shrink-to-fit ([#945](https://github.com/lucid-softworks/browser/pull/945))
- *(layout)* include preserved line breaks in intrinsic flex height ([#938](https://github.com/lucid-softworks/browser/pull/938))
- *(style)* honor percentage width hints on HTML images ([#910](https://github.com/lucid-softworks/browser/pull/910))
- *(layout)* keep inline-block auto margins at zero ([#924](https://github.com/lucid-softworks/browser/pull/924))
- *(layout)* size flex images from definite percentage heights ([#921](https://github.com/lucid-softworks/browser/pull/921))
- *(layout)* prevent sticky start offsets from moving boxes backwards ([#912](https://github.com/lucid-softworks/browser/pull/912))
- *(layout)* preserve ordinary children and direct cells in CSS tables ([#909](https://github.com/lucid-softworks/browser/pull/909))
- *(layout)* constrain column flex widths before wrapping and alignment ([#908](https://github.com/lucid-softworks/browser/pull/908))
- *(layout)* reserve space for text and cell edges in nested tables ([#884](https://github.com/lucid-softworks/browser/pull/884))
- *(layout)* account for collapsed spaces after leading inline icons ([#885](https://github.com/lucid-softworks/browser/pull/885))
- *(layout)* reserve nonwrapping inline content in table columns ([#882](https://github.com/lucid-softworks/browser/pull/882))
- *(layout)* distribute free row space across flex auto margins ([#880](https://github.com/lucid-softworks/browser/pull/880))
- *(layout)* retain computed dimensions on generated flex items ([#879](https://github.com/lucid-softworks/browser/pull/879))
- *(layout)* share float placement across plain inline wrappers ([#878](https://github.com/lucid-softworks/browser/pull/878))
- *(layout)* use table layout for positioned tables ([#876](https://github.com/lucid-softworks/browser/pull/876))
- *(layout)* distribute table width across percentage columns ([#894](https://github.com/lucid-softworks/browser/pull/894))
- *(layout)* respect inline display resets around block children ([#877](https://github.com/lucid-softworks/browser/pull/877))
- *(style)* preserve percentage and calc offsets in logical inset shorthands ([#853](https://github.com/lucid-softworks/browser/pull/853))
- *(layout)* resolve inline image percentage widths before line wrapping ([#851](https://github.com/lucid-softworks/browser/pull/851))
- *(layout)* collapse both margins of an empty first block ([#866](https://github.com/lucid-softworks/browser/pull/866))
- *(layout)* preserve inline padding across line breaking ([#865](https://github.com/lucid-softworks/browser/pull/865))
- *(layout)* constrain replaced block images before margin alignment ([#859](https://github.com/lucid-softworks/browser/pull/859))
- *(layout)* measure consecutive floats together for shrink-to-fit sizing ([#847](https://github.com/lucid-softworks/browser/pull/847))
- *(layout)* respect border box widths on grid items ([#835](https://github.com/lucid-softworks/browser/pull/835))
- *(layout)* preserve fixed length minmax grid tracks ([#831](https://github.com/lucid-softworks/browser/pull/831))
- *(layout)* size textarea controls from rows and columns ([#808](https://github.com/lucid-softworks/browser/pull/808))
- *(layout)* constrain inline pictures to grid item bounds ([#720](https://github.com/lucid-softworks/browser/pull/720))
- *(layout)* wrap paragraph lines beside sibling floats ([#713](https://github.com/lucid-softworks/browser/pull/713))
- *(layout)* measure stretched column flex items at their final width ([#712](https://github.com/lucid-softworks/browser/pull/712))
- *(layout)* keep atomic search controls inline and honor border-box limits ([#708](https://github.com/lucid-softworks/browser/pull/708))
- *(net)* render HTML error documents during navigation ([#952](https://github.com/lucid-softworks/browser/pull/952))
- *(net)* surface forbidden responses without automatic retries ([#931](https://github.com/lucid-softworks/browser/pull/931))
- *(net)* complete missing Let’s Encrypt YR2 chains with untrusted issuers ([#839](https://github.com/lucid-softworks/browser/pull/839))
- *(style)* inherit table row alignment in cells ([#937](https://github.com/lucid-softworks/browser/pull/937))
- *(style)* reset background color for initial and unset ([#913](https://github.com/lucid-softworks/browser/pull/913))
- *(style)* negate the full media query conjunction ([#920](https://github.com/lucid-softworks/browser/pull/920))
- *(style)* honor legacy paragraph and heading alignment ([#822](https://github.com/lucid-softworks/browser/pull/822))
- *(style)* evaluate legacy device dimensions in media queries ([#809](https://github.com/lucid-softworks/browser/pull/809))
- *(style)* handle multiline media query conjunctions ([#804](https://github.com/lucid-softworks/browser/pull/804))
- *(style)* resolve var fallbacks outside custom property cycles ([#779](https://github.com/lucid-softworks/browser/pull/779))
- *(style)* match forced-colors queries against the active mode ([#744](https://github.com/lucid-softworks/browser/pull/744))
- *(style)* inherit fixed and percentage border radii ([#735](https://github.com/lucid-softworks/browser/pull/735))
- *(style)* evaluate CSS math in media breakpoints ([#730](https://github.com/lucid-softworks/browser/pull/730))
- *(style)* inherit background layers from the parent ([#727](https://github.com/lucid-softworks/browser/pull/727))

## [0.1.3](https://github.com/lucid-softworks/browser/compare/v0.1.2...v0.1.3) - 2026-12-24

### Added

- *(engine)* explain navigation failures and offer a retry action ([#706](https://github.com/lucid-softworks/browser/pull/706))
- *(engine)* paint end ellipses for clipped text runs ([#697](https://github.com/lucid-softworks/browser/pull/697))
- *(desktop)* open new tabs with local search and shortcuts ([#707](https://github.com/lucid-softworks/browser/pull/707))

### Build & CI

- *(js)* update Lumen to v0.1.13 ([#686](https://github.com/lucid-softworks/browser/pull/686))

### Fixed

- *(layout)* keep single-line inputs one line tall when empty or narrow ([#700](https://github.com/lucid-softworks/browser/pull/700))
- *(style)* suppress layout for hidden HTML inputs ([#701](https://github.com/lucid-softworks/browser/pull/701))
- *(paint)* clip outer shadows to the outside of rounded borders ([#695](https://github.com/lucid-softworks/browser/pull/695))
- *(engine)* refresh author styles after post-load CSSOM edits ([#693](https://github.com/lucid-softworks/browser/pull/693))
- *(engine)* refresh image bitmaps after script changes ([#692](https://github.com/lucid-softworks/browser/pull/692))
- *(js)* preserve innerText row breaks in blockified table groups ([#683](https://github.com/lucid-softworks/browser/pull/683))
- *(engine)* decode embedded web font data URLs ([#681](https://github.com/lucid-softworks/browser/pull/681))
- *(engine)* dispatch external stylesheet events after navigation layout ([#672](https://github.com/lucid-softworks/browser/pull/672))
- *(engine)* apply static font kerning in text measurement and painting ([#670](https://github.com/lucid-softworks/browser/pull/670))
- *(html)* preserve quirks table paragraphs and trim cell text edges ([#667](https://github.com/lucid-softworks/browser/pull/667))
- *(desktop)* hand off user-activated email links to the mail handler ([#666](https://github.com/lucid-softworks/browser/pull/666))
- *(layout)* trim trailing default paragraph margins in quirks cells ([#663](https://github.com/lucid-softworks/browser/pull/663))
- *(layout)* align table cell contents within the final row height ([#662](https://github.com/lucid-softworks/browser/pull/662))
- *(layout)* resolve percentage table heights through quirks blocks ([#659](https://github.com/lucid-softworks/browser/pull/659))
- *(layout)* size auto tables from columns before centering ([#656](https://github.com/lucid-softworks/browser/pull/656))
- *(style)* default HTML tables to two-pixel border spacing ([#652](https://github.com/lucid-softworks/browser/pull/652))
- *(engine)* measure synthetic bold with the painted glyph advances ([#642](https://github.com/lucid-softworks/browser/pull/642))
- *(layout)* collapse positive margins at standards block edges ([#641](https://github.com/lucid-softworks/browser/pull/641))
- *(layout)* stretch short auto-height quirks bodies to the viewport ([#636](https://github.com/lucid-softworks/browser/pull/636))
- *(layout)* suppress leading default margins in quirks bodies ([#635](https://github.com/lucid-softworks/browser/pull/635))
- *(engine)* measure normal line height from the selected font ([#634](https://github.com/lucid-softworks/browser/pull/634))
- *(style)* apply the default eight-pixel body margin ([#633](https://github.com/lucid-softworks/browser/pull/633))
- *(html)* derive document compatibility mode from the initial doctype ([#629](https://github.com/lucid-softworks/browser/pull/629))
- *(html)* hide title metadata through the default stylesheet ([#627](https://github.com/lucid-softworks/browser/pull/627))
- *(engine)* sync clamped viewport scroll with cached script geometry ([#621](https://github.com/lucid-softworks/browser/pull/621))
- *(style)* resolve light-dark backgrounds against the cascaded scheme ([#613](https://github.com/lucid-softworks/browser/pull/613))
- *(engine)* shape Arabic text for layout and painting ([#618](https://github.com/lucid-softworks/browser/pull/618))
- *(engine)* discover Linux CJK fallback fonts and render variable outlines ([#616](https://github.com/lucid-softworks/browser/pull/616))
- *(html)* hide style source through the default stylesheet ([#620](https://github.com/lucid-softworks/browser/pull/620))
- *(input)* traverse page controls with Tab and activate links on Enter ([#615](https://github.com/lucid-softworks/browser/pull/615))
- *(layout)* honor pointer-events and visibility in hit testing ([#604](https://github.com/lucid-softworks/browser/pull/604))
- *(layout)* distribute auto margins after block width constraints ([#612](https://github.com/lucid-softworks/browser/pull/612))
- *(style)* resolve explicit display inheritance from the parent ([#605](https://github.com/lucid-softworks/browser/pull/605))
- *(html)* edit text controls at the caret and replace selections ([#595](https://github.com/lucid-softworks/browser/pull/595))
- *(js)* run due animation frames despite timer backlogs ([#590](https://github.com/lucid-softworks/browser/pull/590))
- *(layout)* resolve percentage widths for auto flex bases ([#599](https://github.com/lucid-softworks/browser/pull/599))
- *(layout)* position the text control caret at the active selection ([#596](https://github.com/lucid-softworks/browser/pull/596))
- *(html)* dispatch beforeinput and InputEvent for keyboard edits ([#594](https://github.com/lucid-softworks/browser/pull/594))
- *(js)* request a host navigation for location.reload() ([#589](https://github.com/lucid-softworks/browser/pull/589))
- *(cssom)* reflect element scrolling in client rects before paint ([#586](https://github.com/lucid-softworks/browser/pull/586))
- *(html)* synchronize programmatic element focus with keyboard input ([#579](https://github.com/lucid-softworks/browser/pull/579))
- *(net)* distinguish transport failures from HTTP errors in network logs ([#561](https://github.com/lucid-softworks/browser/pull/561))
- *(layout)* use page fonts for synchronous geometry reads ([#572](https://github.com/lucid-softworks/browser/pull/572))
- *(cssom)* preserve layout offsets when ancestors scroll ([#575](https://github.com/lucid-softworks/browser/pull/575))
- *(cssom)* reveal targets inside nested scroll containers ([#568](https://github.com/lucid-softworks/browser/pull/568))
- *(cssom)* keep scroll ranges stable across writes and paints ([#567](https://github.com/lucid-softworks/browser/pull/567))
- *(fetch)* preserve non-UTF-8 response bytes across the host boundary ([#563](https://github.com/lucid-softworks/browser/pull/563))
- *(fetch)* decode data URLs locally for inline responses ([#554](https://github.com/lucid-softworks/browser/pull/554))
- *(style)* let SVG presentation paint override inherited colors ([#548](https://github.com/lucid-softworks/browser/pull/548))
- *(layout)* resolve inline SVG dimensions during synchronous layout ([#547](https://github.com/lucid-softworks/browser/pull/547))
- *(cssom)* exclude clipped descendants from ancestor scroll ranges ([#539](https://github.com/lucid-softworks/browser/pull/539))
- *(dom)* hit-test CSSOM points in layout paint order ([#541](https://github.com/lucid-softworks/browser/pull/541))
- *(desktop)* route wheel scrolling to the container under the pointer ([#538](https://github.com/lucid-softworks/browser/pull/538))
- *(layout)* stack positive fixed overlays in the nearest stacking context ([#524](https://github.com/lucid-softworks/browser/pull/524))
- *(layout)* propagate document overflow to the viewport ([#520](https://github.com/lucid-softworks/browser/pull/520))
- *(fetch)* preserve binary request bodies across the host boundary ([#521](https://github.com/lucid-softworks/browser/pull/521))
- *(html)* activate buttons with Enter and Space ([#580](https://github.com/lucid-softworks/browser/pull/580))
- *(html)* close omitted table cell and row end tags ([#657](https://github.com/lucid-softworks/browser/pull/657))
- *(html)* keep block end tags within element scope ([#653](https://github.com/lucid-softworks/browser/pull/653))
- *(html)* retain doctype identifiers and recognize legacy W3C modes ([#649](https://github.com/lucid-softworks/browser/pull/649))
- *(js)* avoid advertising touch handlers on pointer-only desktops ([#685](https://github.com/lucid-softworks/browser/pull/685))
- *(js)* reflect draggable on HTMLElement ([#673](https://github.com/lucid-softworks/browser/pull/673))
- *(cssom)* check element visibility using layout and computed styles ([#584](https://github.com/lucid-softworks/browser/pull/584))
- *(dom)* derive tabIndex defaults from the element ([#582](https://github.com/lucid-softworks/browser/pull/582))
- *(cssom)* expose the layout ancestor through offsetParent ([#576](https://github.com/lucid-softworks/browser/pull/576))
- *(cssom)* exclude element borders from scroll ranges ([#571](https://github.com/lucid-softworks/browser/pull/571))
- *(fetch)* read byte streams before dispatching uploads ([#551](https://github.com/lucid-softworks/browser/pull/551))
- *(js)* preserve response bytes across body readers ([#556](https://github.com/lucid-softworks/browser/pull/556))
- *(fetch)* use stored Request state when getters are shadowed ([#553](https://github.com/lucid-softworks/browser/pull/553))
- *(dom)* expose child and sibling getters on DOM prototypes ([#543](https://github.com/lucid-softworks/browser/pull/543))
- *(dom)* expose textContent on Node.prototype ([#536](https://github.com/lucid-softworks/browser/pull/536))
- *(dom)* reflect hidden on HTMLElement.prototype ([#532](https://github.com/lucid-softworks/browser/pull/532))
- *(dom)* upgrade imported custom elements before returning the copy ([#529](https://github.com/lucid-softworks/browser/pull/529))
- *(dom)* respect Node prototype insertion hooks on elements and fragments ([#526](https://github.com/lucid-softworks/browser/pull/526))
- *(dom)* expose subtree queries on Element and DocumentFragment prototypes ([#516](https://github.com/lucid-softworks/browser/pull/516))
- *(dom)* expose matches and webkitMatchesSelector on Element.prototype ([#513](https://github.com/lucid-softworks/browser/pull/513))
- *(dom)* upgrade unwrapped custom elements in inserted subtrees ([#512](https://github.com/lucid-softworks/browser/pull/512))
- *(fetch)* preserve Request options when applying fetch overrides ([#510](https://github.com/lucid-softworks/browser/pull/510))
- *(dom)* respect appendChild overrides on document fragments ([#505](https://github.com/lucid-softworks/browser/pull/505))
- *(dom)* expose attribute operations on Element.prototype ([#507](https://github.com/lucid-softworks/browser/pull/507))
- *(dom)* expose tree traversal methods on Node.prototype ([#504](https://github.com/lucid-softworks/browser/pull/504))
- *(style)* hide script source from rendered text by default ([#501](https://github.com/lucid-softworks/browser/pull/501))
- *(dom)* support live template insertion and nested template documents ([#500](https://github.com/lucid-softworks/browser/pull/500))
- *(layout)* justify flex columns using laid-out item heights ([#679](https://github.com/lucid-softworks/browser/pull/679))
- *(layout)* preserve table grids in flex row groups ([#678](https://github.com/lucid-softworks/browser/pull/678))
- *(layout)* size flex columns by their widest item ([#675](https://github.com/lucid-softworks/browser/pull/675))
- *(layout)* exclude outside markers from list item client rects ([#628](https://github.com/lucid-softworks/browser/pull/628))
- *(layout)* preserve negative space for centered and end-aligned flex items ([#601](https://github.com/lucid-softworks/browser/pull/601))
- *(layout)* include wrapped images in intrinsic width ([#546](https://github.com/lucid-softworks/browser/pull/546))
- *(layout)* preserve collapsed spaces before atomic inline boxes ([#540](https://github.com/lucid-softworks/browser/pull/540))
- *(layout)* suppress soft line breaks in nowrap text ([#531](https://github.com/lucid-softworks/browser/pull/531))
- *(net)* bypass the body-only disk cache for Fetch and XHR ([#689](https://github.com/lucid-softworks/browser/pull/689))
- *(style)* honor legacy font face lists ([#668](https://github.com/lucid-softworks/browser/pull/668))
- *(style)* honor hashless HTML colors and body link hints ([#648](https://github.com/lucid-softworks/browser/pull/648))
- *(style)* map legacy font size attributes to CSS sizes ([#650](https://github.com/lucid-softworks/browser/pull/650))
- *(style)* scale default headings with inherited font size ([#639](https://github.com/lucid-softworks/browser/pull/639))

### Performance

- *(engine)* reuse stylesheets loaded during font discovery ([#560](https://github.com/lucid-softworks/browser/pull/560))
- *(dom)* defer element wrappers and share snapshots during list replacement ([#492](https://github.com/lucid-softworks/browser/pull/492))
- *(js)* reuse linked CSS across document style refreshes ([#557](https://github.com/lucid-softworks/browser/pull/557))
- *(js)* skip the named-property rescan for unrelated DOM changes ([#363](https://github.com/lucid-softworks/browser/pull/363))
- *(layout)* reuse nested flex measurements within one layout pass ([#688](https://github.com/lucid-softworks/browser/pull/688))

### Testing

- *(js)* account for elapsed time when checking performance.timeOrigin ([#494](https://github.com/lucid-softworks/browser/pull/494))

## [0.1.2](https://github.com/lucid-softworks/browser/compare/v0.1.1...v0.1.2) - 2026-12-22

### Added

- *(desktop)* add collapsible vertical tabs and compact navigation ([#394](https://github.com/lucid-softworks/browser/pull/394))

### Fixed

- *(engine)* preserve CSS font weights and render variable web fonts ([#421](https://github.com/lucid-softworks/browser/pull/421))
- *(paint)* honor underline color, thickness and offset ([#409](https://github.com/lucid-softworks/browser/pull/409))
- *(engine)* select web font subsets by unicode range ([#408](https://github.com/lucid-softworks/browser/pull/408))
- *(paint)* clip descendants at rounded overflow corners ([#416](https://github.com/lucid-softworks/browser/pull/416))
- *(paint)* preserve translucent border colors and rounded outlines ([#407](https://github.com/lucid-softworks/browser/pull/407))
- *(paint)* split line leading around text baselines ([#412](https://github.com/lucid-softworks/browser/pull/412))
- *(layout)* honor row flex heights and center button contents ([#405](https://github.com/lucid-softworks/browser/pull/405))
- *(layout)* center nested flex and grid controls within their tracks ([#417](https://github.com/lucid-softworks/browser/pull/417))
- *(paint)* apply gradient masks to painted subtrees ([#396](https://github.com/lucid-softworks/browser/pull/396))
- *(selectors)* decode escapes in class and ID selectors ([#380](https://github.com/lucid-softworks/browser/pull/380))
- *(css)* distinguish empty custom properties from initial values ([#381](https://github.com/lucid-softworks/browser/pull/381))
- *(layout)* avoid painting ancestor effects twice on text runs ([#413](https://github.com/lucid-softworks/browser/pull/413))
- *(layout)* wrap pre-wrap text after preserved space runs ([#406](https://github.com/lucid-softworks/browser/pull/406))
- *(layout)* sum in-flow item widths and gaps for nested flex rows ([#389](https://github.com/lucid-softworks/browser/pull/389))
- *(layout)* resolve logical auto margins and padding math ([#388](https://github.com/lucid-softworks/browser/pull/388))
- *(layout)* size text and replaced items in flex containers ([#390](https://github.com/lucid-softworks/browser/pull/390))
- *(layout)* resolve absolute layers against stretched container heights ([#391](https://github.com/lucid-softworks/browser/pull/391))
- *(style)* resolve em letter spacing against the computed font size ([#420](https://github.com/lucid-softworks/browser/pull/420))
- *(css)* inherit unitless line heights as ratios ([#404](https://github.com/lucid-softworks/browser/pull/404))
- *(css)* evaluate viewport ranges in media queries ([#382](https://github.com/lucid-softworks/browser/pull/382))
- *(css)* reset omitted background colors on valid shorthands ([#383](https://github.com/lucid-softworks/browser/pull/383))

### Maintenance

- *(desktop)* retire the legacy Swift app shell ([#395](https://github.com/lucid-softworks/browser/pull/395))

## [0.1.1](https://github.com/lucid-softworks/browser/compare/v0.1.0...v0.1.1) - 2026-12-22

### Added

- *(engine)* run Speedometer workloads with iframe rendering ([#150](https://github.com/lucid-softworks/browser/pull/150))
- *(browser)* migrate to Lumen and add cross-platform Rune shell ([#139](https://github.com/lucid-softworks/browser/pull/139))
- *(engine)* support nested scroll containers
- *(perf)* Navigation Timing 2 + iframe/object navigation infrastructure ([#120](https://github.com/lucid-softworks/browser/pull/120))
- *(svg)* SVG IDL conformance — idlharness.window.html to 100% ([#119](https://github.com/lucid-softworks/browser/pull/119))
- honor the CORS credentials mode for cookies
- *(js)* follow redirects in the CORS layer with per-hop checks
- *(net)* return 4xx/5xx as responses and don't follow preflight redirects
- *(net)* expose response headers and status text to fetch/XHR
- *(cookies)* shared jar with prefix/Secure/SameSite rules and window.open contexts ([#117](https://github.com/lucid-softworks/browser/pull/117))
- *(engine)* CSS Custom Highlight API + ::highlight(name) painting
- *(engine)* paint ::selection for programmatic getSelection() highlights
- *(engine)* forced-colors backplate spans the line box (pre-pass)
- *(style)* forced color inherits + SVG/visited currentColor mapping
- *(engine)* render uniform SVG gradients as solid fills
- *(engine)* force non-system SVG gradient stop-colors in forced colors
- SVG fill/stroke currentColor follows the forced color
- background-image viewport propagation + SVG forced-color-adjust:none default
- *(engine)* SVG reads CSS fill/stroke + forces them in forced colors
- *(style)* :visited privacy — keep LinkText computed, map to VisitedText at paint
- *(engine)* viewport background uses only <html> in forced colors
- self.crossOriginIsolated from COOP+COEP response headers
- *(js)* dedicated Web Workers (per-realm) and OffscreenCanvas
- *(engine)* reconstruct WOFF2 glyf/loca/hmtx table transforms
- *(engine)* render @font-face web fonts, including WOFF2 decoding
- *(css)* clip overflow:hidden content
- *(svg)* linear/radial gradient fills
- *(svg)* nested <svg> viewports and <use> references
- *(css)* pixel background-position and background-size (CSS sprites)
- *(engine)* render direct image navigations as images
- *(css)* render background-image url() (size/repeat/position)
- *(engine)* font fallback for non-Latin glyphs
- *(engine)* decode SVG images in img tags
- *(engine)* site favicons in the tab and address bar
- *(net)* URL fixup, HSTS, and http fallback in the engine (not the shell)
- *(css)* pass all css/CSS2/positioning via scroll-clamp, text-indent, inline static position, and @font-face web fonts ([#107](https://github.com/lucid-softworks/browser/pull/107))
- *(layout)* CSS floats plus Wikipedia rendering and cascade-perf fixes ([#105](https://github.com/lucid-softworks/browser/pull/105))
- *(dom)* CharacterData methods, CDATASection, and arena-backed off-documents ([#3](https://github.com/lucid-softworks/browser/pull/3))
- *(engine)* add JPEG XL (.jxl) image decoding ([#4](https://github.com/lucid-softworks/browser/pull/4))
- *(js)* implement Range surroundContents
- *(js)* implement Range insertNode
- *(js)* expose web animations effects
- *(css)* support contain intrinsic sizing
- *(css)* support the overlay property
- *(js)* implement stateful platform APIs
- *(js)* from-scratch JS engine (lumen) + V8/lumen backend switch + test262 loop
- *(cookies)* Cookie Store API + assorted WPT fixes (cookiestore 0 → 70/74) ([#123](https://github.com/lucid-softworks/browser/pull/123))
- *(js)* client-hint safelisting + loop-clock preflight-cache TTL
- *(js)* add XMLHttpRequest.upload EventTarget
- *(js)* CORS-preflight result cache
- *(js)* precise CORS request-header safelisting and expose-header parsing
- *(js)* implement CORS for XMLHttpRequest and fetch
- *(style)* computedStyleMap reports computed (pre-forced) colors + extra color props
- *(js)* minimal Element.computedStyleMap() (CSS Typed OM)
- *(js)* decode data: URLs in the iframe loader
- *(url)* legacy text-encoding query encoding (Encoding Standard)
- *(js)* from-scratch WHATWG URL parser; drop the url and idna crates
- *(js)* iframe src navigation + contentDocument exposes the loaded realm
- *(js)* DOMException legacy code constants + branding-checked attributes
- *(js)* make URL & URLSearchParams proper WebIDL interfaces
- *(js)* execute javascript: URLs on <a>/<area> activation
- *(js)* srcless iframes get an about:blank realm; contentWindow.location throws
- *(js)* parse URLs in Rust via the url crate
- *(js)* URLSearchParams + URL conformance fixes
- *(js)* real iframe browsing contexts (nested realms)
- *(js)* Performance as a real interface; defClass IDL conformance
- *(js)* DocumentTimeline + frame-time rAF, window.viewport segments
- *(js)* route async fetch/WebSocket inside dedicated workers
- *(js)* performance EventTarget + toJSON, inline data:/blob: workers
- *(js)* real performance.timeOrigin/now() + crossOriginIsolated
- *(js)* ParentNode insertion, form-control, media, SVG-anim, storage stubs
- *(js)* give iframe contentWindow the common window facade members
- *(js)* implement Range.extractContents / deleteContents
- *(js)* Selection caret API (collapse/extend/selectAllChildren/…)
- *(js)* stub TextEvent.initTextEvent, attachInternals, Animation.commitStyles
- *(js)* legacy Event init* methods + document getRootNode/isSameNode
- *(js)* fill in DOM/crypto APIs flagged "is not a function" by WPT
- *(js)* Web Crypto AES-CBC / AES-CTR encrypt+decrypt
- *(js)* Web Crypto subtle digest + HMAC
- *(js)* in-memory IndexedDB
- *(js)* custom element disconnected/attributeChanged lifecycle callbacks
- *(js)* implement a real structuredClone
- *(js)* Resource Timing + PerformanceObserver, with CORS-aware CSS subresource fetching
- *(js)* add minimal Element.animate (Web Animations lifecycle)
- *(webdriver)* implement pointer Actions and fix testdriver input round-trip
- *(js)* implement window.postMessage (same-window delivery)
- *(dom)* implement ARIA element reflection (aria*Element/aria*Elements) ([#68](https://github.com/lucid-softworks/browser/pull/68))
- *(dom)* implement Range.prototype.cloneContents ([#65](https://github.com/lucid-softworks/browser/pull/65))
- *(dom)* implement Selection API and live Range mutations ([#62](https://github.com/lucid-softworks/browser/pull/62))
- *(dom)* implement XMLDocument for createDocument and fix QName validation ([#61](https://github.com/lucid-softworks/browser/pull/61))
- *(sw)* implement the Service Worker API ([#56](https://github.com/lucid-softworks/browser/pull/56)) ([#57](https://github.com/lucid-softworks/browser/pull/57))
- *(fetch)* support FormData bodies and fix Request URL percent-encoding ([#54](https://github.com/lucid-softworks/browser/pull/54))
- *(dom)* implement innerText/outerText getter and setters ([#50](https://github.com/lucid-softworks/browser/pull/50))
- *(style)* parse grid-area and legacy grid gap aliases ([#137](https://github.com/lucid-softworks/browser/pull/137))
- *(layout)* break lines within CJK runs and support word-break ([#134](https://github.com/lucid-softworks/browser/pull/134))
- *(layout)* nested-flex-wrap baselines — line-aware descent + inline-block cross height
- *(layout)* grid cross-axis align-items (incl. baseline) — grid-001 green
- *(style,layout)* grid-template shorthand + grid flex baseline
- *(style,layout)* table flex baseline, caption-side, dispatch (table-001 green)
- *(style,layout)* multi-column layout (multicol-001 green)
- *(style,layout)* -webkit-line-clamp last baseline from the Nth line (line-clamp-001 green)
- *(layout)* central baseline for parallel vertical flex items (006/007 green)
- *(layout)* writing-mode-aware flex main axis
- *(layout)* orthogonal-flow flex baseline + vertical item cross-sizing (005 green)
- *(style,layout)* logical sizes + scroll-container baseline clamp (overflow-001 green)
- *(layout)* fieldset legend rendering (first green flex-baseline file)
- *(layout)* abspos flex children take their static position from justify-content/align-self
- *(layout)* vertical writing-mode box geometry (stage 1)
- *(style,layout)* resolve em in width/height against the element font-size; flex baseline alignment
- *(css)* support box-sizing: border-box
- *(wpt)* run conformance via real wpt serve + WebDriver (like other browsers) ([#80](https://github.com/lucid-softworks/browser/pull/80))
- *(style)* implement the CSS font shorthand ([#135](https://github.com/lucid-softworks/browser/pull/135))
- *(style)* forced colors maps <mark> to Mark/MarkText + currentColor backgrounds
- *(style)* inherited color follows forced ancestor under forced-color-adjust:none
- *(style)* match :visited for same-page links
- *(style)* forced colors uses VisitedText for visited links
- *(style)* preserve background alpha in forced colors (RGB->Canvas)
- *(style)* no forced-colors backplate behind visibility:hidden/collapse text
- *(style)* preserve author system colors in forced colors mode
- *(style)* forced colors computes accent-color to auto
- *(style)* keep url() backgrounds without text in forced colors
- *(style)* drop background images in forced colors (except root/body)
- *(style)* forced colors resolves color-scheme to 'light dark'
- *(style)* forced colors computes scrollbar-color:auto, font-variant-emoji:text
- *(style)* force ::before/::after pseudo-element colors in forced colors
- *(style)* real forced colors mode — backplate, link/border mapping, gated activation
- *(style)* forced colors mode — system colors + cascade override
- *(style)* parse logical margin/padding longhands (margin-block-start etc.)
- *(css)* resolve rem against the root font-size
- *(webdriver)* implement history traversal
- *(wurl)* Unicode 17.0 tables (CJK Ext J) — IdnaTestV2 fully passes
- *(wurl)* IDNA CheckBidi rule (RFC 5893) + Bidi_Class/Mark tables
- *(wurl)* full UTS-46 IDNA from generated Unicode 16 tables (no idna crate)

### Build & CI

- green up the cross-platform matrix (exclude ffi on Linux/Windows; clippy 1.96) ([#2](https://github.com/lucid-softworks/browser/pull/2))
- *(desktop)* package main builds as macOS installers
- *(js)* replace vendored Lumen with the v0.1.11 release ([#369](https://github.com/lucid-softworks/browser/pull/369))
- run cargo test on PRs (Linux only) ([#86](https://github.com/lucid-softworks/browser/pull/86))

### Changed

- extract the URL parser into a shared `wurl` crate; drop url from all crates
- split monolithic lib.rs files into focused modules ([#59](https://github.com/lucid-softworks/browser/pull/59))
- consume lumen from its own repo

### Fixed

- *(webdriver)* fall back to bundled Inter when system fonts are unavailable ([#160](https://github.com/lucid-softworks/browser/pull/160))
- *(engine)* support TodoMVC framework interactions ([#149](https://github.com/lucid-softworks/browser/pull/149))
- *(engine)* propagate viewport changes to the live JS context ([#133](https://github.com/lucid-softworks/browser/pull/133))
- *(engine)* collect CDATA children of style and script elements ([#132](https://github.com/lucid-softworks/browser/pull/132))
- *(engine)* support tested real-site navigation and controls ([#142](https://github.com/lucid-softworks/browser/pull/142))
- *(paint)* satisfy fixed-size pixel chunk lint
- *(engine)* avoid duplicate click activation
- *(css)* resolve percentage and gradient geometry
- *(style)* fully-transparent background-color is no background
- *(engine)* SVG currentColor resolves to the element color, not inherited fill/stroke
- *(js)* fire <body onload> on the window (Window-reflecting body handlers)
- *(svg)* parse packed path numbers; prefer url() background layer
- *(engine)* default to a proportional sans-serif font, not monospace
- *(engine)* scale page layout by the backing scale on HiDPI/Retina ([#88](https://github.com/lucid-softworks/browser/pull/88))
- *(html)* treat text-only element contents as text per spec ([#148](https://github.com/lucid-softworks/browser/pull/148))
- *(html)* ignore the self-closing flag on non-void HTML elements ([#143](https://github.com/lucid-softworks/browser/pull/143))
- *(dom)* add DocumentFragment getElementById ([#83](https://github.com/lucid-softworks/browser/pull/83))
- *(js)* keep outer window dimensions in sync with the viewport ([#161](https://github.com/lucid-softworks/browser/pull/161))
- *(js)* use vendored Lumen in release checks ([#156](https://github.com/lucid-softworks/browser/pull/156))
- *(js)* apply replacement mutations to identical children
- *(js)* validate existing document children before moves
- *(js)* adjust ranges when moving inserted nodes
- *(js)* expose structural equality on all nodes
- *(js)* inherit splitText on CDATA sections
- *(js)* bridge same-origin iframe globals
- *(js)* preserve HTML sections during imports
- *(js)* preserve iframe documents across realms
- *(css)* serialize resolved grid track sizes
- *(layout)* apply sticky position constraints
- *(css)* canonicalize text property values
- *(css)* canonicalize flex computed values
- *(css)* preserve content alignment computed values
- *(css)* preserve self alignment computed values
- *(dom)* run a single click activation behavior
- *(dom)* preserve selection base and extent
- *(dom)* enforce node mutation validity
- *(dom)* preserve namespaced attribute identity
- *(dom)* normalize adjacent text nodes
- *(dom)* expose document base urls on nodes
- *(dom)* report node connectivity across documents
- *(dom)* implement element attribute presence check
- *(dom)* implement node identity across wrappers
- *(html/dom)* implement document named properties ([#125](https://github.com/lucid-softworks/browser/pull/125))
- *(js)* DOMParser documents now have URL/readyState + XML fixes ([#122](https://github.com/lucid-softworks/browser/pull/122))
- *(js)* structuredClone a cross-realm plain object
- *(js)* redirect method/body/redirected-flag correctness
- *(js)* fire load on <link rel=preload> so reftest-wait clears
- *(url)* empty/fragment ref resolution, port whitespace no-op, blob origin scheme
- *(js)* normalize file: drive-letter X| to X: for absolute file URLs
- *(js)* pathname setter is a no-op for an opaque-path URL
- *(js)* collapse 3+ leading slashes when resolving against a special base
- *(js)* encode opaque-path trailing space at serialization; WorkerLocation
- *(js)* window.open() throws SyntaxError on an invalid URL
- *(js)* URLSearchParams coerces strings to USVString; record init semantics
- *(js)* hyperlink protocol getter returns ":" for an unparseable URL
- *(js)* reject port-bearing host on file URLs; split host:port via IPv6-aware
- *(js)* keep opaque-path trailing spaces when removing the query
- *(js)* sendBeacon URL validation, port leading-digit parse
- *(js)* URL setter stripping/no-op, empty frag, form-decode UTF-8, XHR.open
- *(js)* live URLSearchParams iterators
- *(js)* URLSearchParams set/search-setter + lenient form decode
- *(js)* DOMParser text/html parses into an independent document
- *(js)* correct TextEncoder.encodeInto and harden the UTF-8 TextDecoder
- *(css)* bound grid track expansion and de-quadratic-ify CSS value parsing
- *(css)* reject invalid font-family lists and serialize escapes idempotently
- *(js)* don't call matches() on non-element ancestors in closest()
- *(url)* coerce reflected URLs to USVString ([#84](https://github.com/lucid-softworks/browser/pull/84))
- *(html)* reflect hyperlink username and password ([#82](https://github.com/lucid-softworks/browser/pull/82))
- *(dom)* make Document.body live and settable ([#81](https://github.com/lucid-softworks/browser/pull/81))
- *(dom)* add WebKit event handler aliases ([#79](https://github.com/lucid-softworks/browser/pull/79))
- *(dom)* initialize StaticRange constructor ([#71](https://github.com/lucid-softworks/browser/pull/71))
- *(url)* don't add spurious // authority to non-special-scheme URLs ([#69](https://github.com/lucid-softworks/browser/pull/69))
- *(dom)* initialize Text and Comment constructors ([#67](https://github.com/lucid-softworks/browser/pull/67))
- *(dom)* make NodeIterator/TreeWalker spec-compliant ([#63](https://github.com/lucid-softworks/browser/pull/63))
- *(dom)* throw required DOMExceptions for Range/Node operations ([#53](https://github.com/lucid-softworks/browser/pull/53))
- *(js)* implement live DOM collections ([#52](https://github.com/lucid-softworks/browser/pull/52))
- *(js)* expose createRange on all documents ([#49](https://github.com/lucid-softworks/browser/pull/49))
- *(js)* scope Node.contains to its tree ([#48](https://github.com/lucid-softworks/browser/pull/48))
- *(js)* enforce dispatchEvent contract ([#45](https://github.com/lucid-softworks/browser/pull/45))
- *(dom)* implement ParentNode.childElementCount ([#43](https://github.com/lucid-softworks/browser/pull/43))
- *(js)* canonicalize DOM node wrappers so identity is stable ([#12](https://github.com/lucid-softworks/browser/pull/12))
- *(js)* stable node identity for arena documents and doctype ([#11](https://github.com/lucid-softworks/browser/pull/11))
- *(layout)* honour definite grid rows with automatic columns ([#138](https://github.com/lucid-softworks/browser/pull/138))
- *(layout)* honour line-height in the intrinsic cross size ([#136](https://github.com/lucid-softworks/browser/pull/136))
- *(layout)* collapse adjoining block margins
- *(layout)* derive sizes from aspect ratios
- *(layout)* honor table width contributions
- *(layout)* use grid-area containing blocks for abspos grid children ([#115](https://github.com/lucid-softworks/browser/pull/115))
- *(layout)* <br> between block siblings creates a line box
- *(layout)* resolve percentage height + fill width:100%/height-constrained tables
- *(layout)* count inline-block atomics in intrinsic width
- *(layout)* exclude table captions from a table's flex baseline
- *(layout)* cross size of vertical-container flex items from laid-out width
- *(layout)* weighted flex-shrink + percentage flex-basis
- *(layout)* resolve explicit/percentage width on inline-blocks
- *(layout)* flow inline-level content beside floats
- *(net)* don't let default Accept/Accept-Language shadow caller headers
- *(net)* preserve post-redirect final_url across disk-cache hits ([#109](https://github.com/lucid-softworks/browser/pull/109))
- *(net)* report the post-redirect URL as final_url
- *(css)* preserve item alignment computed values
- *(style)* satisfy strict clippy gate
- *(wurl)* reject ACE label that decodes to another xn-- label

### Maintenance

- satisfy rustfmt and clippy (-D warnings)
- *(deps)* bump cbindgen from 0.27.0 to 0.29.4 ([#130](https://github.com/lucid-softworks/browser/pull/130))
- *(deps)* bump getrandom from 0.3.4 to 0.4.2 ([#145](https://github.com/lucid-softworks/browser/pull/145))
- *(lumen)* rustfmt the crate to satisfy the CI fmt gate
- cargo fmt
- *(deps)* bump base64 from 0.22.1 to 0.23.1 ([#152](https://github.com/lucid-softworks/browser/pull/152))
- *(deps)* bump tungstenite from 0.24.0 to 0.30.0 ([#131](https://github.com/lucid-softworks/browser/pull/131))
- *(deps)* bump webpki-roots from 0.26.11 to 1.0.8 ([#128](https://github.com/lucid-softworks/browser/pull/128))
- cargo fmt

### Performance

- *(engine)* cap concurrent image fetches at 5
- *(js)* update Lumen to 0.1.5 and enable interruptible JIT by default ([#154](https://github.com/lucid-softworks/browser/pull/154))
- *(webdriver)* stop polling readyState for 20s on failed navigations; resumable report runs

### Testing

- *(url)* self-contained wurl unit tests + data: iframe test; skip-if-no-wpt
- *(layout)* guard vertical grid termination
- *(style)* forced-colors override maps author colors to system colors
