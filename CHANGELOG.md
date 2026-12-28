# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).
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
