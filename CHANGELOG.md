# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).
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
