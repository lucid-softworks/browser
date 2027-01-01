# Website gauntlet

Track desktop compatibility across 1,086 numbered website checks. The list preserves the original order, including repeated sites with different tasks.

| Status | Entries | Meaning |
| --- | ---: | --- |
| ✅ 100% passing | 66 | All checks for this entry passed on the main branch. |
| 🟡 Partial | 934 | Testing started, but a problem, access restriction or missing check prevents a full pass. |
| ⚪ Untested | 86 | No recorded test of this entry yet. |

## Desktop sweep at [9bd13b69](https://github.com/lucid-softworks/browser/commit/9bd13b694c4386202c5f097b505ee490317552e8)

We attempted entries 1–1000 signed out on Linux at 1280 × 800 using Browser’s release WebDriver and Chromium 158. Both browsers returned page data for 763 entries. We recorded the outcome of clicking the same link in both browsers for 192 entries. The sweep produced **50 bug reports across 68 entries**, linked in the affected rows.

The three full passes retain their earlier tested commits. The sweep established no new full passes. A page can return data even when it shows a challenge, an error or a blank screen. A timeout means the test client stopped waiting. A script deadline means Browser stopped JavaScript execution.

In the notes, **Links** gives the number of anchors with an `href` in the top document, in **Browser / Chromium** order. Counts can vary with live content and timing. A matching count or URL alone does not establish that the page works.

## How to update the table

Compare the page with Chromium at the same desktop viewport. Check visible content, layout, navigation and the site’s main interactions. Include any challenge listed for that entry. A homepage screenshot alone cannot establish a full pass.

Update the row and totals together. For a full pass, record the tested commit and the actions verified in the notes. Link open issues for failures and retest fixes after they merge. The [WebDriver smoke suite](site-compatibility.md) covers a smaller set of repeatable journeys.

## Reading the timings

Both columns report repeat visits and show **Untitled / Chromium** in milliseconds. Lower is faster. 🟢 means Untitled had the lower median, 🟠 means Chromium did, and ⚪ means a tie. Blank cells have no validated comparison. Functionality and speed are scored separately.

- **Load** runs from navigation start until Untitled’s desktop engine returns from `load_page` or Chromium finishes the load event (`loadEventEnd`).
- **First render** runs from the same start until Untitled produces a frame with more than one pixel color or Chromium reports first contentful paint. Untitled measures frame availability before display. A background or placeholder can appear before useful content. Treat this comparison as an estimate.

Before opening a site PR, compare first render and full load against standalone Chromium and investigate slower results. Use a Linux release build at 1280 × 800, signed out, with a separate Chromium profile outside the preview browser. Warm each site once in each browser, then record five paired revisits, alternating which browser goes first each round. Keep the tab and caches open and cycle through the sites. Check the URL, title and visible content. Exclude errors and challenges. Report the median for each browser and metric, rounded to 0.1 ms. Investigate slower results with fresh requests before attributing a gap to the engine.

Run `cargo build --release -p engine --example gauntlet` and feed one URL per line to `target/release/examples/gauntlet` with `NET_CACHE_DIR` set to a new temporary directory. Use `load_ms` and `first_ms` for the table. Record missing frames as unmeasured. Read the corresponding navigation and paint entries from Chromium’s Performance API. Use the same URLs in both browsers.

Entries 1–8 were timed on 2026-12-28 at [f397fb1e](https://github.com/lucid-softworks/browser/commit/f397fb1e020fdbb8bfc40d69b8edb846050809bd) against standalone headless Chromium 146.0.7680.80. Entry 5 used [London](https://www.craigslist.org/area/london). A network change interrupted warm-up for entries 6 and 7, so we restarted those two together. Entry 8 includes five additional pairs on the homepage, for ten in total.

Untitled reused cached Hacker News HTML and Chromium fetched the document again. On Craigslist, Untitled spent about 86 ms on the document request alone. These results include cache policy and live network variability. On Slashdot, navigation text can appear before stories, web fonts and images.

Earlier diagnostics with the preview browser are separate from the standalone timings. Fresh requests can reverse the result. On entry 3, Untitled’s first request took 241 ms of a 249 ms load. The server advertised a five-second keep-alive timeout. With the connection open, five more distinct document URLs loaded in a median 83.8 ms in Untitled and 95.3 ms in Chromium. Chromium used HTTP/3. These diagnostics are separate from the cached results below.

On Neocities, reusing decoded fonts and skipping unsupported font formats reduced repeat first render from 85.7 to 39.5 ms and load from 261.8 to 211.8 ms. Across three separate empty-cache pairs, first render took 261.6 / 96.0 ms and load took 739.3 / 297.3 ms. Untitled restarted for each pair. Chromium cleared its cache and cookies in the running process and could reuse connections.

On Space Jam, reusing static responses with their original headers cut repeat-visit median first render from 236.3 to 1.8 ms and load from 548.6 to 166.5 ms. Chromium finished loading sooner. Across three separate empty-cache pairs, the medians were 550.1 / 184.0 ms for first render and 1026.2 / 411.6 ms for load. Untitled started a new process each time. Chromium cleared its cache and cookies in the running process and could reuse connections.

## Tiers

| Entries | Focus |
| --- | --- |
| [1–100](#tier-1) | Legacy HTML, Quirks Mode & Massive Static DOMs |
| [101–200](#tier-2) | Ad-Tech, Trackers & Script-Heavy News/Media |
| [201–300](#tier-3) | Modern E-Commerce & Heavy Retail SPAs |
| [301–400](#tier-4) | International, RTL, CJK & Complex Typography |
| [401–500](#tier-5) | Enterprise SaaS, Dashboards & Complex Auth/Data Grids |
| [501–600](#tier-6) | Social Media, Infinite Scroll & Virtualized DOMs |
| [601–700](#tier-7) | Mapping, GIS, Canvas 2D & Interactive Data Viz |
| [701–800](#tier-8) | Cloud Productivity, Rich Text Editors & Collaborative Apps |
| [801–900](#tier-9) | WebGL, WebGPU, WebAssembly & Browser Games |
| [901–1000](#tier-10) | Real-Time Comms, DRM Streaming & The Final Bosses |
| [1001–1086](#tier-11) | Native Web3 TLDs & Decentralized Protocols |

## Tier 1

**Legacy HTML, Quirks Mode & Massive Static DOMs**

HTML5 parser error recovery, Quirks Mode, table layouts, gigantic DOM trees, and non-standard markup.

| # | Website | Status | Load (ms) | First render (ms) | Notes |
| ---: | --- | --- | ---: | ---: | --- |
| 1 | [example.com](https://example.com) | ✅ 100% passing | 🟢 4.7 / 17.5 | 🟢 2.1 / 28 | [df4997c5](https://github.com/lucid-softworks/browser/commit/df4997c5bd19fb62db2526e2d88353401bc7b486) · Checked all six languages including CJK, the title, document element count, Learn more to IANA and Back. |
| 2 | [info.cern.ch](http://info.cern.ch/) | ✅ 100% passing | 🟢 1.9 / 10.4 | 🟢 1.2 / 20 | [be1d52be](https://github.com/lucid-softworks/browser/commit/be1d52be33407b00a5cc443a40e3600741826cf0) · Verified all four links and Back, including CERN’s history 404. In the line-mode simulator, checked wheel input, paged to the end and entered 1 followed by Enter. Both browsers opened What is Hypertext? |
| 3 | [motherfuckingwebsite.com](https://motherfuckingwebsite.com) | ✅ 100% passing | 🟢 4.8 / 23.8 | 🟢 3.3 / 28 | [df4997c5](https://github.com/lucid-softworks/browser/commit/df4997c5bd19fb62db2526e2d88353401bc7b486) · Compared the headings, five list items and closing quote. Both documents measured 1,204 px at 1280 × 800. Scrolled to the end and back. |
| 4 | [textfiles.com](http://textfiles.com/) | ✅ 100% passing | 🟢 5.1 / 23 | 🟢 3.3 / 32 | [df4997c5](https://github.com/lucid-softworks/browser/commit/df4997c5bd19fb62db2526e2d88353401bc7b486) · Opened all five HTTP homepage image links and checked Back. Followed the directory through Adventure to 221baker.txt, scrolled to the end and returned through all three pages. |
| 5 | [craigslist.org](https://craigslist.org) | ✅ 100% passing | 🟢 116.6 / 240.5 | 🟢 6.4 / 48 | [29e9ea0e](https://github.com/lucid-softworks/browser/commit/29e9ea0e2db8046ee9fce76819d2fd35deb9748c) · London showed the logo, location, post and search icons on initial load, revisit and Back from About. Checked seven calendar columns and color emoji. Searched for “bike”, filtered by title, opened the same listing as Chromium, selected the second thumbnail and checked the map pin. Back preserved the filter. Spacing above the photo differed slightly. |
| 6 | [news.ycombinator.com](https://news.ycombinator.com) | ✅ 100% passing | 🟢 176.6 / 176.9 | 🟢 154.4 / 184 | [fa605d09](https://github.com/lucid-softworks/browser/commit/fa605d095fcffe708a7cfcf3385279d8ffdfa2a9) · Compared front page and discussion with Chromium 146. Checked New, the first external article, Back, comment folding and reopening, and More starting at story 31. First render won five pairs. Load was effectively tied, with two wins in five. On a saved front page the layout change cut median load from 21.9 to 17.1 ms across 21 pairs with identical screenshots. |
| 7 | [lobste.rs](https://lobste.rs) | 🟡 Partial | 🟢 36.3 / 39.9 | 🟢 10.6 / 52 | [08bf1d95](https://github.com/lucid-softworks/browser/commit/08bf1d95d0efedbb6e1ff7a8227f6bb94f5cc64f) · Verified the light theme, all 25 single-line tag lists, Linux, Recent, discussion folding and Back against Chromium 146. Untitled searched “linux” and switched from newest comments to stories by score. Chromium denied access to Search. All 25 avatars loaded after navigation. With lazy downloads off the load path, fresh load fell from 1,690 to 1,181 ms vs Chromium’s 1,229 ms (3/3 wins). Fresh first render was 949 / 1,180 ms (3/3) [#1662](https://github.com/lucid-softworks/browser/issues/1662). |
| 8 | [slashdot.org](https://slashdot.org) | 🟡 Partial | 🟠 558.2 / 424.2 | 🟢 232.5 / 304 | [5392ff96](https://github.com/lucid-softworks/browser/commit/5392ff9620b9818252eddfe56f697d5cadeb601c) · Compared the homepage and consent dialog. Untitled declined cookies, opened All, went Back, viewed comments and searched for “linux”. Cloudflare blocked Chromium on those subpages. Untitled won all five repeat first renders and no repeat loads. Fresh load was 983 / 1,327 ms and first render was 261 / 852 ms (3/3 wins each). [Remaining load gap #1665](https://github.com/lucid-softworks/browser/issues/1665). |
| 9 | [drudgereport.com](https://drudgereport.com) | 🟡 Partial | 🟢 362.5 / 523.7 | 🟢 6.3 / 104 | [e3b781d9](https://github.com/lucid-softworks/browser/commit/e3b781d9f15856b72168a771e5169b651ffced10) · Declined consent in both browsers, compared three columns, nine images and 200 links, opened earthquake and weather tabs and found 922 archive results for “weather”. Untitled won 5/5 loads and 3/5 first renders. Three cached document requests took 5–6 ms. Consent appeared after load. Written iframe content now paints in a controlled test, but a [blank 270 px ad slot](https://github.com/lucid-softworks/browser/issues/1670) persisted only in Untitled. |
| 10 | [berkshirehathaway.com](https://berkshirehathaway.com) | ✅ 100% passing | 🟢 74.0 / 77.9 | 🟢 3.9 / 44 | [8d9f7003](https://github.com/lucid-softworks/browser/commit/8d9f700353624afb9da24430dcdce85b03cc5493) · Verified the two-line News Releases link ([#1038](https://github.com/lucid-softworks/browser/issues/1038)), 2025 archive, Back, Annual & Interim Reports and first-quarter 2026 report index against Chromium 146. The first five loads were close (72.0 / 70.4 ms). Including ten more pairs, Untitled won 10/15 loads and 15/15 first renders. Fresh load was 170.3 / 729.2 ms and first render was 42 / 180 ms (3/3 wins each). |
| 11 | [spacejam.com/1996](https://spacejam.com/1996) | ✅ 100% passing | 🟠 308.8 / 196.7 | 🟢 9.2 / 128.0 | [37fa6e7c](https://github.com/lucid-softworks/browser/commit/37fa6e7cfdeabc59e5b8333c6f5a284390e3d992) · Both browsers showed 15 links without the [expired notice](https://github.com/lucid-softworks/browser/issues/1506). Rechecked all ten internal sections, three Jam Central frames, Production Notes via the image map, Back and the corner logo. Against Chromium 146 on a busy host, Untitled won 5/5 repeat first renders and [0/5 loads](https://github.com/lucid-softworks/browser/issues/1673). Fresh load 948.2 / 843.9 ms (0/3) and first render 398.3 / 420.0 ms (2/3). In 60 separate paired revisits, Lumen v0.2.1 and v0.2.0 had similar median loads (196.6 / 197.9 ms, 31/60 wins). |
| 12 | [lingeries.com](https://lingeries.com) | 🟡 Partial |  |  | Untitled and standalone Chromium 146 failed DNS resolution for the apex and www hostnames. Google and Cloudflare DNS both reported unreachable authoritative nameservers. No page timings. |
| 13 | [lingscars.com](https://lingscars.com) | 🟡 Partial |  |  | [a983179b](https://github.com/lucid-softworks/browser/commit/a983179bab9230323a0cd306daf949bf575d9bd6) · Image load events no longer reach window capture listeners and trigger a script timeout. Verified the carousel, make menu, Abarth search, 500 model, convertible offer and Back in Untitled. Windowed Chromium 146 opened the homepage but returned HTTP 403 for the make options and a Cloudflare challenge on the first revisit. No valid timing pairs. |
| 14 | [arngren.net](https://arngren.net) | ✅ 100% passing | 🟢 85.0 / 255.0 | 🟢 6.4 / 120.0 | [cc64583c](https://github.com/lucid-softworks/browser/commit/cc64583c6ebc853d2668e55da017d47463f84c6e) · Both loaded 416 of 417 images, missing only the visitor counter. Verified the 3,495 px catalog, bottom-right background, Akvarium and tricycle link. Both used the body as the scrolling element and restored (950, 600) via Back ([#1509](https://github.com/lucid-softworks/browser/issues/1509)). All three search forms reached the same 404. Separate script API gap tracked in [#1676](https://github.com/lucid-softworks/browser/issues/1676). Untitled won 5/5 loads and 5/5 first renders against Chromium 146. |
| 15 | [yvettesbridalformal.p1r8.net](https://yvettesbridalformal.p1r8.net) | ✅ 100% passing | 🟢 60.4 / 115.3 | 🟢 14.3 / 92.0 | [9dc5c5bd](https://github.com/lucid-softworks/browser/commit/9dc5c5bddc4696f1c228445e152e0c3eaa48fd4f) · Verified the 1,666 × 11,703 px archive, table labels, floral background at 10,500 px, bridal page, tuxedo rentals, Pink Links and Back. Both loaded 51 of 53 images. Briefly caching the two 404s cut repeat load from 120.5 to 60.4 ms. Untitled won 5/5 repeat loads and first renders against Chromium 146. [Fresh load](https://github.com/lucid-softworks/browser/issues/1678) was 1847.6 / 1232.7 ms (0/3), first render 512.8 / 804 ms (3/3). |
| 16 | [suzannecollinsbooks.com](https://suzannecollinsbooks.com) | ✅ 100% passing | 🟢 86.6 / 132.3 | 🟢 14.2 / 104.0 | [3338f380](https://github.com/lucid-softworks/browser/commit/3338f38033f0e71033ac0c8740c5719d0aa620dd) · Verified ten homepage images through the final cover, About, Books and Interviews, Audio Books, HG Illustrated, Educational Resources and Back. Chromium reserved 15 px for its scrollbar. The resources heading wrapped identically at equal content widths. Untitled won both metrics in 5/5 revisits and 3/3 fresh pairs against Chromium 146. Fresh load was 2015.8 / 3331.6 ms and first render was 1144.5 / 1980.0 ms. |
| 17 | [pennyjuice.com](https://pennyjuice.com) | 🟡 Partial |  |  | Both browsers reached a parked domain at `/lander` with related searches. The www host also serves the parking redirect. No original storefront to verify or time. |
| 18 | [pacificnorthwesttreeoctopus.com](https://pacificnorthwesttreeoctopus.com) | 🟡 Partial | 🟢 65.6 / 309.8 | 🟢 38.8 / 344.0 | [3a00a5a4](https://github.com/lucid-softworks/browser/commit/3a00a5a4bbd8bf4def1dc6a2bc671bd1ccb0c809) · Listed domain fails DNS. **Timings and checks use [Zapatopi](https://zapatopi.net/treeoctopus/)**. Verified header, backgrounds, six menu destinations, Back and FAQ video preview. Playback untested. Against Chromium 146 on a busy host, Untitled won 15/15 repeat loads and renders. [Fresh load](https://github.com/lucid-softworks/browser/issues/1681) 1594.9 / 1767.2 ms (6/10), fresh render 1054.9 / 1548.0 ms (10/10). In eight separate fresh build pairs, reusing image connections for CSS backgrounds reduced median load from 1388.9 to 1244.8 ms (6/8 wins). |
| 19 | [zombo.com](https://zombo.com) | 🟡 Partial | 🟢 105.4 / 109.8 | 🟢 94.8 / 128.0 | [5aad07e3](https://github.com/lucid-softworks/browser/commit/5aad07e350d8d6eed103f3919a2edfdc505617e1) · Verified the live message delay, full countdown to 100%, Join in a new tab and logo return to 0%. Both browsers played, looped and reset a silent MP3 in a local fixture. Original audio unverified. Timed live with Chromium audio requests blocked and Untitled playback off. Untitled won 5/5 repeat first renders and 3/5 loads. Three fresh pairs gave 242.7 / 536.0 ms for first render and 379.1 / 789.1 ms for load. |
| 20 | [homestarrunner.com](https://homestarrunner.com) | 🟡 Partial | 🟢 410.9 / 422.3 | 🟢 348.1 / 420.0 | [662e25d8](https://github.com/lucid-softworks/browser/commit/662e25d828509d7bf83ce84c7dd5e53a14917401) · Verified carousel selection, entry ribbon, Toons, Games and Back. [Ruffle fails on Main and Games](https://github.com/lucid-softworks/browser/issues/1518). The Toons list wraps differently and extends past its panel. Untitled won 15/15 repeat first renders and 9/15 loads. Three fresh pairs gave 1263.7 / 1324.0 ms for first render and 2428.1 / 1999.0 ms for [load](https://github.com/lucid-softworks/browser/issues/1519). |
| 21 | [neocities.org](https://neocities.org) | 🟡 Partial | 🟠 533.1 / 508.1 | 🟢 54.4 / 502.0 | [364e6fb4](https://github.com/lucid-softworks/browser/commit/364e6fb49dc79b2912bf4c5d3550b8b8dab6a833) · Rechecked both themes, 1280 → 600 → 1280 px, Browse, Back, Learn and Sign In. Previously verified gardening tag and text searches. [CAPTCHA label clips](https://github.com/lucid-softworks/browser/issues/1697), registration untested. Against Chromium 146 on a busy host, won 30/30 repeat renders and [16/30 loads](https://github.com/lucid-softworks/browser/issues/1521). Fresh render 392.8 / 864.0 ms (6/6), load 1221.1 / 988.2 ms (1/6). On a local iframe fixture using the site stylesheet, media query reuse reduced median load from 88.6 to 76.2 ms (28/40). Live build comparison mixed. |
| 22 | [geocities.ws](https://geocities.ws) | 🟡 Partial |  |  | [d1b878c6](https://github.com/lucid-softworks/browser/commit/d1b878c643d3b832235a8d9f7dfd60be54946853) · Rechecked the layered sky, scrolling, both help links and Back in Untitled. Cloudflare returned 403 to standalone Chromium 146 on both hostnames. No live timing pairs. Saved page without third-party scripts only — load 6.8 / 13.3 ms and first render 17.9 / 40.0 ms (5/5 wins each). |
| 23 | [angelfire.com](https://angelfire.com) | 🟡 Partial |  |  | Untitled and standalone Chromium 146 could not reach the site. Public DNS returned no A or AAAA record for the apex and NXDOMAIN for www. No timing pairs. |
| 24 | [tripod.com](https://tripod.com) | 🟡 Partial |  |  | Untitled and standalone Chromium 146 could not reach the site. Public DNS returned no A or AAAA record for the apex and NXDOMAIN for www. No timing pairs. |
| 25 | [w3.org](https://w3.org) | 🟡 Partial |  |  | [98f9672b](https://github.com/lucid-softworks/browser/commit/98f9672b6aac471d2a9bfe916af5d4695aa04817) · Rechecked About, Back, Japanese, Simplified Chinese and search submission. [Button focus, close icon and dividers](https://github.com/lucid-softworks/browser/issues/1524) verified at 1280 and 600 px on a saved homepage. Saved replay only — load 31.6 / 61.3 ms, first render 33.9 / 72.0 ms (5/5 wins each). Cloudflare blocked live Chromium 146 and DuckDuckGo challenged search. No live timing pairs. |
| 26 | [ietf.org](https://ietf.org) | ✅ 100% passing | 🟠 174.0 / 106.9 | 🟢 17.7 / 92.0 | [c9558fba](https://github.com/lucid-softworks/browser/commit/c9558fba856d91d6fe95fc7e6af794837fa34a80) · Rechecked homepage contrast, About → Introduction, IETF 128, News & blog, Back, HTTP search and the 600 px menu. Won 5/5 repeat renders and [0/5 loads](https://github.com/lucid-softworks/browser/issues/1526) vs Chromium 146. Fresh load 472.6 / 1129.8 ms and render 174.2 / 804.0 ms (3/3 each). Separate 11-pair comparison with the previous build reduced repeat load from 150.8 to 103.7 ms. |
| 27 | [rfc-editor.org](https://rfc-editor.org) | 🟡 Partial | 🟠 207.9 / 121.9 | 🟢 29.0 / 108.0 | [babe315d](https://github.com/lucid-softworks/browser/commit/babe315dcce559fb86685544979e51773ecf4aa9) · Verified banner artwork, About → RSWG, What Is an RFC?, Back, search → RFC 1149 → Plain Text. [RFC 9110 from search hit the script deadline](https://github.com/lucid-softworks/browser/issues/1529). Against Chromium 146, won 5/5 repeat first renders and [0/5 repeat loads](https://github.com/lucid-softworks/browser/issues/1528). Fresh load 1065.3 / 1163.6 (2/3), first render 310.9 / 1080.0 (3/3). |
| 28 | [gnu.org](https://gnu.org) | 🟡 Partial |  |  | Retest blocked. Untitled could not connect and standalone Chromium 146 reported a network change. HTTP and HTTPS probes to both gnu.org and www.gnu.org received no response. No valid timings. Earlier sweep reached Software. |
| 29 | [kernel.org](https://kernel.org) | ✅ 100% passing | 🟢 20.8 / 50.6 | 🟢 9.2 / 56.0 | [f7e97471](https://github.com/lucid-softworks/browser/commit/f7e97471d35743a0a3a192aa387adac643690635) · Rechecked striped release rows, FAQ, Releases, Back and the 600 px menu. The horizontal indicator tracked wheel scrolling to the changelog column and back to the identical starting frame. Won 5/5 repeat loads and 5/5 first renders against Chromium 146. |
| 30 | [apache.org](https://apache.org) | ✅ 100% passing | 🟠 152.3 / 109.4 | 🟢 17.4 / 68.0 | [1b6e186c](https://github.com/lucid-softworks/browser/commit/1b6e186cfb89219a7e1c59b207edee91610427dc) · Verified artwork, Projects menu, See Projects, Sponsor, Back, 600 px menu and hadoop → Board history. Both browsers returned 374 results with 96 × 64 thumbnail boxes. Won 5/5 repeat first renders and [0/5 loads](https://github.com/lucid-softworks/browser/issues/1534) vs Chromium 146. Fresh load 260.4 / 537.7 ms and first render 71.1 / 172.0 ms (3/3 each). |
| 31 | [debian.org](https://debian.org) | ✅ 100% passing | 🟢 47.2 / 63.2 | 🟢 19.5 / 100.0 | [6a4a8e0e](https://github.com/lucid-softworks/browser/commit/6a4a8e0e825f48ab557f58959690aeb2d1517c34) · Rechecked banner, icons, carousel, People, Why Debian, Other downloads, installer target, Back, bookworm search and 600 px layout. Won 4/5 repeat loads and 5/5 first renders against Chromium 146. Fresh load 252.1 / 777.3 ms and first render 194.2 / 824.0 ms (3/3 each). |
| 32 | [archlinux.org](https://archlinux.org) | ✅ 100% passing | 🟢 21.9 / 36.0 | 🟢 9.7 / 44.0 | [4d535174](https://github.com/lucid-softworks/browser/commit/4d5351745eede2cabd3120e9a036efe0ebe58e14) · Verified About, News, Download, Back, pacman suggestions, Enter, sorting, package details, 600 px layout, list scrolling and keyboard selection. [66bca7f4](https://github.com/lucid-softworks/browser/commit/66bca7f413e3f0ac436a538070804747cee7ee7a) · Rechecked search and Ctrl-click submission of Core and Extra. Won 5/5 repeat loads and first renders against Chromium 146. Fresh load 297.8 / 373.6 ms (4/12 wins), first render 246.8 / 364.0 ms (9/12). Includes [three stalled loads](https://github.com/lucid-softworks/browser/issues/1727). |
| 33 | [gentoo.org](https://gentoo.org) | ✅ 100% passing | 🟠 70.9 / 66.0 | 🟢 12.4 / 72.0 | [79e542ac](https://github.com/lucid-softworks/browser/commit/79e542ac3a34246b6ecec849abd39ad969cd2903) · Rechecked About, Get started, FOSDEM, Downloads, all five amd64 tabs and fragment scrolling, Back, site dropdown and 600 px menu. Won 3/5 repeat loads and 5/5 first renders against Chromium 146. Including 20 extra pairs, [load](https://github.com/lucid-softworks/browser/issues/1540) was 66.2 / 66.0 (12/25) and first render 12.2 / 64.0 (25/25). Fresh medians were 212.9 / 993.9 and 122.3 / 980.0 (3/3 each). |
| 34 | [freebsd.org](https://freebsd.org) | 🟡 Partial | 🟢 29.3 / 55.5 | 🟢 5.0 / 52.0 | [423512a8](https://github.com/lucid-softworks/browser/commit/423512a8fc8487cd6223f4afcb1b8f2436cb8244) · Rechecked About, 15.2 announcement and notes, download anchor and columns, Back, 600 px menu and theme persistence. DuckDuckGo challenged both scoped handbook searches. Won 5/5 on both metrics against Chromium 146 with an intervening site and [5/5 on direct revisits](https://github.com/lucid-softworks/browser/issues/1542) (28.6 / 38.5 load, 5.4 / 48.0 first render). Fresh load 613.3 / 677.7 (2/3), first render 368.5 / 412.0 (3/3). |
| 35 | [openbsd.org](https://openbsd.org) | ✅ 100% passing | 🟢 249.7 / 282.3 | 🟢 244.9 / 300.0 | [8e22d3bf](https://github.com/lucid-softworks/browser/commit/8e22d3bf9036429e1985ac12d0ea17a6f575ffcd) · Rechecked Project Goals, FAQ, Download fragment, 8.0 release, Hardware Platforms, Back, dark mode, banner, footer image and 600 px layout. Won 5/5 repeat pairs on both metrics against Chromium 146. Fresh load 3390.9 / 3697.4 and first render 1391.2 / 1996.0 (3/3 each). [First revisit](https://github.com/lucid-softworks/browser/issues/1544) fell from 635.0 to 246.4 ms in five paired old/new runs. |
| 36 | [netbsd.org](https://netbsd.org) | ✅ 100% passing | 🟢 14.1 / 35.2 | 🟢 6.7 / 44.0 | [02c759e6](https://github.com/lucid-softworks/browser/commit/02c759e63849f8f0902e3bfeb49fcc68ac2d3d8a) · Rechecked About, Recent Changes, Documentation, The NetBSD Guide, 11.1 release notes, amd64, Back, dark mode, desktop menu and independent sidebar scrolling at 600 px. Won both metrics in 5/5 repeats against Chromium 146. Fresh load 1413.2 / 1689.5 and first render 1000.8 / 1132.0 (3/3 each). |
| 37 | [slackware.com](https://slackware.com) | 🟡 Partial | 🟠 25.7 / 21.7 | 🟢 21.8 / 40.0 | [74ce508b](https://github.com/lucid-softworks/browser/commit/74ce508b0bc81c54383da2c8703e5a2ec4752c21) · HTTPS refused connections in both browsers. Rechecked [HTTP](http://slackware.com/) only, including General Information, release announcement, About, Security Advisories, Back, header spacing, logo frame and date wrapping at 1280 and 600 px. Won [1/5 repeat loads](https://github.com/lucid-softworks/browser/issues/1547) and 5/5 first renders against Chromium 146. Fresh load 373.9 / 20385.7 and first render 346.1 / 11384.0 (3/3 each), with long Chromium network waits. |
| 38 | [linuxfromscratch.org](https://linuxfromscratch.org) | 🟡 Partial | 🟢 6.4 / 161.4 | 🟢 4.4 / 176.0 | [5259f563](https://github.com/lucid-softworks/browser/commit/5259f563ece43618c02e192df1b7b1f336b5f413) · Rechecked News, Back, LFS, Read Online, stable systemd book, Foreword and navigation at 600 px. Google challenged both site searches. Won both metrics in 5/5 repeat pairs against Chromium 146. [Fresh load](https://github.com/lucid-softworks/browser/issues/1734) 1021.6 / 722.6 (1/3), first render 598.6 / 724.0 (3/3). |
| 39 | [distrowatch.com](https://distrowatch.com) | 🟡 Partial |  |  | [3b0d6eee](https://github.com/lucid-softworks/browser/commit/3b0d6eeebe53e085969a25a06111167ca0b322e7) · Rechecked all six menus, light and dark themes, Packages, Search, Back and the 600 px menu in Untitled. Five HTTP 200 revisits gave Untitled-only medians of 510.4 ms load and 34.4 ms first render. Chromium 146 returned HTTP 403 in existing and fresh profiles, so paired timings remain blank. Both browsers opened all six menus in the isolated fixture. |
| 40 | [sourceforge.net](https://sourceforge.net) | 🟡 Partial |  |  | [8c0b86ae](https://github.com/lucid-softworks/browser/commit/8c0b86ae0dd6fccbf35719fd01ba7d4c8db19331) · Declined optional cookies and rechecked For Vendors and Back at 1280 and 600 px, including the mobile menu. The isolated wide SVG banner matched Chromium visually. One fresh Untitled run loaded in 1068.1 ms and first rendered in 540.2 ms. Cloudflare blocked Chromium 146 in existing and fresh profiles, preventing paired timings. |
| 41 | [savannah.gnu.org](https://savannah.gnu.org) | 🟡 Partial |  |  | [63c72103](https://github.com/lucid-softworks/browser/commit/63c721032a42cb85c82f982c96b5b6baf223f1e8) · Earlier FAQ and Back navigation worked. On recheck, Untitled timed out on initial navigation and retry, and Chromium 146 reported a network change twice. Independent homepage, FAQ and hosting requirements requests timed out. No paired timings. The [shared retry timeout](https://github.com/lucid-softworks/browser/commit/bb8eb862449706d5e4031164cdc24800571a9cdc) regression test passed locally. |
| 42 | [cpan.org](https://cpan.org) | 🟡 Partial | 🟠 262.3 / 260.0 | 🟢 24.5 / 236.0 | [d624c3bb](https://github.com/lucid-softworks/browser/commit/d624c3bb646663c53e67c9293423bff124b31634) · Rechecked Modules, Ports, Perl Source, FAQ, Mirrors, INSTALL, Back and 600 px JSON search through to documentation. MetaCPAN challenged Chromium 146. With prepared scripts, Untitled won [1/5 repeat loads](https://github.com/lucid-softworks/browser/issues/1554) and 5/5 first renders on a busy host. Fresh load 414.9 / 931.1 and first render 77.1 / 572.0 (3/3 each). |
| 43 | [pypi.org](https://pypi.org) | 🟡 Partial | 🟢 98.8 / 99.5 | 🟢 12.9 / 68.0 | [dcf3b0b6](https://github.com/lucid-softworks/browser/commit/dcf3b0b6bbeb0ba68a29c3fe60df4e2bcc205524) · Rechecked language and 600 px menus, Back, requests search, details, history and files. Both browsers faced a Browse challenge, Chromium 146 also on search. Heading and input dimensions match. [Menu and campaign differences](https://github.com/lucid-softworks/browser/issues/1557) remain. Two five-pair sets gave [4/10 repeat load wins](https://github.com/lucid-softworks/browser/issues/1556) and 10/10 first renders. Fresh load 249.7 / 1020.1 and first render 102.8 / 400.0 (3/3 each). |
| 44 | [rubygems.org](https://rubygems.org) | ✅ 100% passing | 🟠 105.6 / 87.1 | 🟢 14.3 / 76.0 | [22d1c97c](https://github.com/lucid-softworks/browser/commit/22d1c97c2ecb8815ad31093861f61e9f6b2e4b34) · Rechecked Explore, Back, Rails autocomplete, Enter and button search, gem details, versions, installation instructions, Stats, dark mode and the 600 px menu. Install RubyGems now fits on one line. [Cosmetic differences](https://github.com/lucid-softworks/browser/issues/1560) remain. Untitled won 5/5 repeat first renders and [1/5 repeat loads](https://github.com/lucid-softworks/browser/issues/1559) against Chromium 146. Fresh loads were 231.9 / 646.5 ms and first renders 86.6 / 652.0 ms (3/3 each). |
| 45 | [crates.io](https://crates.io) | 🟡 Partial | 🟠 472.9 / 374.6 | 🟠 533.3 / 504.0 | [330a558a](https://github.com/lucid-softworks/browser/commit/330a558a50960dc2cfe46ad4b1481f6b2eb9d8fd) · Rechecked News, both themes, the 600 px menu and outside dismissal, Serde search, README, versions, dependencies and Back. Snow now clears the headline and version numbers no longer overlap metadata. [Metadata still wraps early and winter decorations differ](https://github.com/lucid-softworks/browser/issues/1562). Against Chromium 146, Untitled won [0/5 repeat loads and 2/5 repeat first renders](https://github.com/lucid-softworks/browser/issues/1563). Fresh loads were 646.0 / 680.9 ms and first renders 702.7 / 872.0 ms (2/3 each). |
| 46 | [pkg.go.dev](https://pkg.go.dev) | ✅ 100% passing | 🟢 33.9 / 181.2 | 🟢 9.0 / 60.0 | [0737fef5](https://github.com/lucid-softworks/browser/commit/0737fef53d6a2d1a1e23c89a88c79faeeed8256b) · Rechecked cookie dismissal, the 600 px menu, carousel, Search Help in a new tab, Unmarshal example, typed search and Back. Both browsers reached the same search URL and highlighted encoding/json’s Unmarshal 70 px from the top. [Minor styling differences](https://github.com/lucid-softworks/browser/issues/1565) remain. Untitled won 5/5 repeat loads and first renders against Chromium 146. Fresh loads were 192.4 / 787.9 ms and first renders 65.7 / 88.0 ms (3/3 each). |
| 47 | [docs.python.org](https://docs.python.org) | ✅ 100% passing | 🟢 51.9 / 67.5 | 🟢 18.2 / 80.0 | [02c13718](https://github.com/lucid-softworks/browser/commit/02c13718df80c782394dac333cde246c16107f42) · Rechecked the Python 3.15.3 Tutorial, introduction, Back, index through Z, asyncio search and module, and 600 px menu. Switched to dark mode, Python 3.14 and French via DOM events. [Header and form styling differences](https://github.com/lucid-softworks/browser/issues/1567) remain. Untitled won 5/5 repeat loads and first renders against Chromium 146. Fresh loads were 149.4 / 402.5 ms and first renders 97.8 / 412.0 ms (3/3 each). |
| 48 | [cppreference.com](https://cppreference.com) | ✅ 100% passing | 🟢 106.4 / 115.4 | 🟢 34.0 / 84.0 | [e768f4d9](https://github.com/lucid-softworks/browser/commit/e768f4d93c154d4a1396605a01ca8ab93e483970) · Rechecked the account link hit target at 1280 and 600 px, Comments, Back, std::vector, C++20 selection via DOM events, push_back and std::sort search through to the article. [Search icon and code spacing differences](https://github.com/lucid-softworks/browser/issues/1569) remain. Untitled won 3/5 repeat loads and 5/5 first renders against Chromium 146. Fresh loads were 233.2 / 780.8 ms and first renders 128.1 / 420.0 ms (3/3 each). |
| 49 | [cplusplus.com](https://cplusplus.com) | ✅ 100% passing | 🟢 81.4 / 366.1 | 🟢 9.1 / 132.0 | [6de84f21](https://github.com/lucid-softworks/browser/commit/6de84f217a2cb4e00e07ead1f1cb7c356f688dd7) · Rechecked Articles, first article and Back, vector search to the reference, Tutorials, C++ Language and Forum. [Column widths and input styling](https://github.com/lucid-softworks/browser/issues/1571) differ. Untitled won 5/5 repeat loads and first renders against Chromium 146. Reusing the document connection cut fresh first render from 613.0 to 454.8 ms vs Chromium’s 456.0 (2/3 wins). The first frame precedes search widget initialization. |
| 50 | [php.net](https://php.net) | ✅ 100% passing | 🟢 71.7 / 228.8 | 🟢 10.6 / 144.0 | [fe812696](https://github.com/lucid-softworks/browser/commit/fe81269679e0afd1e4b735913a4f600bcdad057b) · Rechecked Documentation, English manual, Back, strlen suggestions, Enter, first result, French via DOM change and the 600 px menu. The enlarged SVG logo is sharp. [Search URL and styling differences](https://github.com/lucid-softworks/browser/issues/1574) remain. Untitled won [5/5 repeat loads](https://github.com/lucid-softworks/browser/issues/1573) and first renders and 3/3 fresh pairs on both metrics against Chromium 146. |
| 51 | [perl.org](https://perl.org) | ✅ 100% passing | 🟢 84.6 / 113.4 | 🟢 10.7 / 56.0 | [a5d767b2](https://github.com/lucid-softworks/browser/commit/a5d767b24ce21772535561928312d238e69675c9) · Rechecked About, Back, Learn, Docs, CPAN, Community, Download, Windows section and the 600 px menu. Hidden footer text no longer causes horizontal overflow at 600 or 1280 px. Untitled won [5/5 repeat pairs](https://github.com/lucid-softworks/browser/issues/1576) and 3/3 fresh pairs on both metrics against Chromium 146. |
| 52 | [lua.org](https://lua.org) | ✅ 100% passing | 🟢 10.5 / 15.8 | 🟢 9.4 / 36.0 | [a66676fc](https://github.com/lucid-softworks/browser/commit/a66676fc2e42c0fdb0cffb6d8e14979b6d3dff09) · Rechecked logo animation, About, Back, Getting Started, Download, Documentation, Community, Site Map, Português and the Lua 5.5 index by click and direct URL. Headings align with the logo. Both repeat metrics won 5/5 against Chromium 146. Fresh first render won 3/3 (124.9 / 136.0 ms), [fresh load](https://github.com/lucid-softworks/browser/issues/1749) 1/3 (227.4 / 203.1 ms). |
| 53 | [haskell.org](https://haskell.org) | ✅ 100% passing | 🟠 197.5 / 95.9 | 🟢 14.0 / 76.0 | [5b715da0](https://github.com/lucid-softworks/browser/commit/5b715da0d4ef0dc882e71786dfd64caaf3674428) · Rechecked four visible testimonials, 1170 px carousel paging, code expansion and collapse, the 600 px menu, Documentation, Get Started, Downloads, Community, Security, Donate and Back. Untitled won [0/5 repeat loads](https://github.com/lucid-softworks/browser/issues/1580) and 5/5 first renders against Chromium 146. Resizing and measuring 17 slides fell from 105.5 to 77.5 ms across eight pairs. |
| 54 | [erlang.org](https://erlang.org) | 🟡 Partial | 🟠 99.9 / 77.6 | 🟢 45.6 / 84.0 | [cf3f95b6](https://github.com/lucid-softworks/browser/commit/cf3f95b690a8104762b1dae266d0c5918f2a6c43) · Rechecked eight navigation links, Back, both guides, carousel controls, themes, footer and 600 px menu. DuckDuckGo challenged both browsers on the scoped gen_server search. Untitled won [1/5 repeat loads](https://github.com/lucid-softworks/browser/issues/1582) and 5/5 first renders against Chromium 146. In a separate 20-pair comparison, parallel script downloads reduced median repeat load from 102.4 to 83.5 ms. |
| 55 | [elixir-lang.org](https://elixir-lang.org) | 🟡 Partial | 🟠 200.4 / 114.8 | 🟢 41.7 / 104.4 | [1832c513](https://github.com/lucid-softworks/browser/commit/1832c5138c6b6c635aa8150d385200ad6a28acb8) · Rechecked Docs, Back, Install, Learning, Case studies, Blog, the 600 px menu and example switching. [Run fails to start Elixir](https://github.com/lucid-softworks/browser/issues/1584). Untitled won [0/5 repeat loads](https://github.com/lucid-softworks/browser/issues/1585) and 5/5 first renders against Chromium 146. Sharing font downloads reduced median repeat load from 212.3 to 198.8 ms in a separate 20-pair comparison. |
| 56 | [ocaml.org](https://ocaml.org) | 🟡 Partial | 🟠 213.9 / 134.7 | 🟢 15.3 / 132.0 | [acadb943](https://github.com/lucid-softworks/browser/commit/acadb9430c19dd2dab19f73b6fcdae9391c597d0) · Rechecked News, Back, Learn, Tools, Packages, Community, Install, Get Started, About, release notes, the 600 px menu and Dune autocomplete, results and package page. Both playgrounds returned fib(20) = 10946. [Theme confirmation](https://github.com/lucid-softworks/browser/issues/1587) remains unavailable. Untitled won [0/5 repeat loads](https://github.com/lucid-softworks/browser/issues/1588) and 5/5 first renders against Chromium 146. Fresh visits took 413.2 / 201.5 ms to load and 105.0 / 156.0 ms to first render (0/3 and 3/3 wins). |
| 57 | [racket-lang.org](https://racket-lang.org) | ✅ 100% passing | 🟠 174.4 / 155.8 | 🟢 118.6 / 156.0 | [50f631b3](https://github.com/lucid-softworks/browser/commit/50f631b34c7f35d01f0f37702fc1494cb699e0e6) · Reverified header and logo at 1280 and 600 px, all 20 tabs, Books deep link, Donate, Docs, Packages, Download and Back. Retaining a large photo alongside smaller images cut median load from 211.2 to 177.4 ms in 20 paired runs. Against Chromium 146, Untitled won [2/5 repeat loads](https://github.com/lucid-softworks/browser/issues/1590), 4/5 first renders and all three fresh pairs on both metrics. |
| 58 | [fortran-lang.org](https://fortran-lang.org) | 🟡 Partial | 🟠 181.0 / 106.2 | 🟢 23.9 / 68.0 | [d1925c2e](https://github.com/lucid-softworks/browser/commit/d1925c2e12736cf8091c0e6bb00683eed43c24c1) · Reverified More → Roadmap, Back, dark and light themes, the 600 px menu, Learn and search results for “array”. [Header alignment and social icons](https://github.com/lucid-softworks/browser/issues/1594) still differ. Untitled won [0/5 repeat loads](https://github.com/lucid-softworks/browser/issues/1593#issuecomment-8253523717), 5/5 first renders and all three fresh pairs on both metrics against Chromium 146. |
| 59 | [sqlite.org](https://sqlite.org) | ✅ 100% passing | 🟢 10.8 / 45.8 | 🟢 6.3 / 52.0 | [911a19da](https://github.com/lucid-softworks/browser/commit/911a19daa4cf934e43fc1e231a4820d288fd2fa0) · Reverified tagline, all four sponsor logos, About, Documentation, Download, License, Support, Purchase, Prior Releases, Back, the 480 px menu and 83 results for “window”. Untitled won 5/5 repeat loads and first renders against Chromium 146. Overlapping image requests cut median fresh load from 1305.6 to 1127.7 ms in five paired runs. [Fresh loads still trail Chromium](https://github.com/lucid-softworks/browser/issues/1759). |
| 60 | [postgresql.org](https://postgresql.org) | ✅ 100% passing | 🟢 167.3 / 599.0 | 🟢 100.8 / 520.0 | [82d6e273](https://github.com/lucid-softworks/browser/commit/82d6e273b13e68b22ad6f4c6e0f58eef9ae3dc43) · Reverified both hero links, eight header destinations, Back, theme switching, the 600 px menu, “vacuum” search, page two and Routine Vacuuming. Untitled won all five repeat loads and first renders against Chromium 146 on a busy host. Main-thread CPU fell from 58.6 to 48.4 ms in 40 pairs, with mixed elapsed times. [Fresh load](https://github.com/lucid-softworks/browser/issues/1597) 1765.0 / 1518.5 (0/3), first render 1083.8 / 888.0 (1/3). |
| 61 | [mysql.com](https://mysql.com) | 🟡 Partial |  |  | [a48a989d](https://github.com/lucid-softworks/browser/commit/a48a989d93f3b34773ef2f7b1c702a872313daec) · Both the bare and www URLs returned [HTTP 403](https://github.com/lucid-softworks/browser/issues/922) in Untitled. Chromium 146 received the homepage and consent dialog. No comparable timings. |
| 62 | [mariadb.org](https://mariadb.org) | ✅ 100% passing | 🟠 246.2 / 244.1 | 🟢 40.2 / 132.0 | [b690b953](https://github.com/lucid-softworks/browser/commit/b690b953a0732c28b9de20d9299a871bb2deedfb) · Reverified consent rejection, dark mode, “replication” search, 600 px Releases and Events tabs, Documentation, Get Involved, Back, Download and Linux to Windows selection via the desktop engine. Untitled won [2/5 repeat loads](https://github.com/lucid-softworks/browser/issues/1599) and 5/5 first renders against Chromium 146. Fresh load was 792.7 / 736.3 ms and first render was 507.6 / 564.0 ms across three pairs. |
| 63 | [redis.io](https://redis.io) | 🟡 Partial | 🟠 306.9 / 106.4 | 🟢 16.5 / 140.0 | [4033bd2f](https://github.com/lucid-softworks/browser/commit/4033bd2f2ff4f38e75083f7561386abf28705b51) · Verified the Inconsistent answers tab and the 600 px Deploy submenu before consent appeared. Desktop labels still wrap, the consent overlay can delay clicks and the slowest of 30 ticks took 1074 ms. [#930](https://github.com/lucid-softworks/browser/issues/930) · Untitled won 1/5 repeat loads and 4/5 first renders against Chromium 146. Fresh load was 1217.5 / 1566.2 ms and first render was 313.2 / 524.0 ms across three pairs. |
| 64 | [nginx.org](https://nginx.org) | ✅ 100% passing | 🟢 7.0 / 26.6 | 🟢 5.2 / 40.0 | [03d33614](https://github.com/lucid-softworks/browser/commit/03d3361432116423f6f603232fc56800d7612561) · Reverified News, Documentation, Beginner’s Guide, Russian and Back. At 600 px the menu opened, closed and reopened, and Download received the click above article text. Untitled won both metrics in 5/5 repeat and 2/3 fresh pairs against Chromium 146. Fresh load was 214.6 / 478.4 ms and first render was 104.8 / 416.0 ms. |
| 65 | [haproxy.org](https://haproxy.org) | ✅ 100% passing | 🟠 173.0 / 110.2 | 🟢 28.8 / 64.0 | [47b84dcd](https://github.com/lucid-softworks/browser/commit/47b84dcd1d11b4f21e208d4d585fe68224bf4b38) · Reverified the 194 px sidebar, Recent News, Back, Performance, Download sources / doc, showing and hiding 19 unmaintained releases and the table at 600 px. Untitled won [0/5 repeat loads](https://github.com/lucid-softworks/browser/issues/1766) and 5/5 first renders against Chromium 146. Fresh load was 292.8 / 513.7 ms and first render was 114.9 / 192.0 ms across three pairs. |
| 66 | [curl.se](https://curl.se) | ✅ 100% passing | 🟢 18.9 / 58.3 | 🟢 11.4 / 80.0 | [034148d2](https://github.com/lucid-softworks/browser/commit/034148d23924f6ef92d0f515f587cb234a2bece7) · Reverified the 900 × 278 px logo ([before](gauntlet/curl-before.png) and [after](gauntlet/curl-after.png) the SVG join fix), Download overview, Back and switching from Download to Documentation to open FAQ at 600 px. Untitled won 5/5 repeat loads and 5/5 first renders against Chromium 146. Fresh load was 61.1 / 375.7 ms and first render was 50.6 / 376.0 ms across three pairs. |
| 67 | [openssl.org](https://openssl.org) | ✅ 100% passing | 🟠 672.1 / 536.5 | 🟢 309.2 / 408.0 | [4dfe3c25](https://github.com/lucid-softworks/browser/commit/4dfe3c25eed581f58e4c7ff587ff16869e0b6a3f) · Reverified the title, four 36 px mission lines, cards at 1280 and 600 px, FAQ, About and Back. The columns show the last five pairs against Chromium 146 (2/5 load and 3/5 first render wins). Across [both runs](https://github.com/lucid-softworks/browser/issues/1770), load was 446.9 / 524.5 ms (5/10) and first render was 280.9 / 412.0 ms (8/10). Three fresh pairs measured 608.2 / 888.0 ms load and 357.4 / 788.0 ms first render. |
| 68 | [openssh.com](https://openssh.com) | ✅ 100% passing | 🟢 238.2 / 252.2 | 🟢 234.8 / 276.0 | [7d11e66f](https://github.com/lucid-softworks/browser/commit/7d11e66ff39d5a6990c8070726d3124ea8c2f7b6) · Reverified the redirect to www.openssh.org, Features, Manuals, ssh(1) and Back. The synopsis measured 963.2 px in both browsers. Untitled won 4/5 repeat loads and 5/5 first renders against Chromium 146, with a [slower first revisit](https://github.com/lucid-softworks/browser/issues/1772). Three fresh pairs measured 1846.1 / 1836.9 ms load and 1348.3 / 1380.0 ms first render. |
| 69 | [git-scm.com](https://git-scm.com) | ✅ 100% passing | 🟢 64.5 / 70.6 | 🟢 5.4 / 72.0 | [f31c4948](https://github.com/lucid-softworks/browser/commit/f31c4948836c66323bc348133824017ca99b8e16) · Verified the 110 × 46 logo ([before](gauntlet/git-logo-before.png) and [after](gauntlet/git-logo-after.png)), light and dark themes, banner ([before](gauntlet/git-before.png) and [after](gauntlet/git-after.png)), 600 px illustration, Reference, Learn, About, Tools, Community and Back. Both browsers found 285 results for `commit`. Opened git-commit and returned home. Untitled won 5/5 repeat loads and 5/5 first renders against Chromium 146. Three fresh pairs measured 285.4 / 713.9 ms load and 119.8 / 416.0 ms first render (2/3 wins each). |
| 70 | [mercurial-scm.org](https://mercurial-scm.org) | ✅ 100% passing | 🟠 103.1 / 58.1 | 🟢 14.8 / 52.0 | [72991f5a](https://github.com/lucid-softworks/browser/commit/72991f5a0d2026bbd2b26c14087ec18c7fd5def9) · Reverified both Quick Start examples, Release Notes expansion and collapse, the 600 px menu, theme switch, banner dismissal, About, Installation, Guide and Back. Both browsers found 82 matches for `clone`. Opened clonebundles. Untitled won 5/5 repeat first renders and [0/5 loads](https://github.com/lucid-softworks/browser/issues/1778) against Chromium 146. Three fresh pairs measured 2144.4 / 1648.7 ms load and 1151.3 / 1064.0 ms first render. In five separate fresh pairs, overlapping downloads across inline scripts reduced Untitled’s median load from 1874.9 to 1480.1 ms. |
| 71 | [vim.org](https://vim.org) | 🟡 Partial | 🟢 27.1 / 323.5 | 🟢 11.3 / 52.0 | [2c7f8f83](https://github.com/lucid-softworks/browser/commit/2c7f8f83b293c040a0893dc6416ba614e8efaf69) · Both browsers still failed DNS resolution for the bare host. On [www.vim.org](https://www.vim.org/), rechecked the homepage at 1280 and 600 px, Documentation, Download, Back and Advanced search. Both returned 23 scripts for `fugitive`. Ads varied and a consent dialog covered part of Download in Untitled. Timings cover www only. Untitled won 5/5 repeat loads and 5/5 first renders against Chromium 146. Three fresh pairs measured 259.7 / 1410.0 ms load and 100.6 / 104.0 ms first render (3/3 and 1/3 wins). |
| 72 | [neovim.io](https://neovim.io) | ✅ 100% passing | 🟠 462.6 / 276.3 | 🟢 13.8 / 92.0 | [4178a660](https://github.com/lucid-softworks/browser/commit/4178a66008ad717a5f175d9d8e2c233341dcdefe) · Reverified Documentation, Install, Back, the 600 px menu and Lua search through to the manual. The footer is reachable at 2727 px document height (Chromium 2762 px) and the donation field fits its 335 px track. Caching player scripts cut median repeat load from 492.6 to 446.5 ms across 15 alternating build pairs. Against Chromium 146, Untitled won 5/5 repeat first renders and [0/5 loads](https://github.com/lucid-softworks/browser/issues/1782). Three fresh pairs measured 672.8 / 1409.3 ms load and 122.6 / 712.0 ms first render. |
| 73 | [emacs.org](https://emacs.org) | 🟡 Partial |  |  | [bb766b30](https://github.com/lucid-softworks/browser/commit/bb766b3029d873eb2098c4589aadfe247486d7e0) · The homepage and download page previously opened on retry. Both browsers loaded example.com, but Untitled reported a connection error and Chromium 146 reported ERR_NETWORK_CHANGED on emacs.org and the [GNU page](https://www.gnu.org/software/emacs/). Direct connections to both hosts and www.emacs.org timed out after 8 seconds. No valid timing pairs. |
| 74 | [tmux.github.io](https://tmux.github.io) | ✅ 100% passing | 🟠 572.6 / 284.6 | 🟢 92.4 / 156.0 | [e9d8f8ef](https://github.com/lucid-softworks/browser/commit/e9d8f8ef450d62153433b5766cc8e655f86da2f5) · Reverified the redirect, Getting Started, Back, Pages filtering and footer scrolling. Document height was 1080 / 1072 px. Indexing attribute selectors cut median [wiki](https://github.com/tmux/tmux/wiki) load from 553.9 to 536.1 ms across 15 alternating build pairs. Untitled won 5/5 repeat first renders and [0/5 loads](https://github.com/lucid-softworks/browser/issues/1786) against Chromium 146. Three fresh pairs measured 731.1 / 664.5 ms load and 162.5 / 588.0 ms first render. |
| 75 | [ffmpeg.org](https://ffmpeg.org) | ✅ 100% passing | 🟠 79.0 / 74.0 | 🟢 16.9 / 100.0 | [c8baba15](https://github.com/lucid-softworks/browser/commit/c8baba150cfbce2c96d652b2f180eac9229314ab) · Reverified the [title](https://github.com/lucid-softworks/browser/issues/1039), Download, all three platform tabs, Documentation, Back, the 600 px menu and both AVIF news photos. The introduction wraps to three lines vs four in Chromium 146. Sharing inline styles reduced median load from 73.5 to 71.7 ms in 15 alternating build pairs. Untitled won 3/5 repeat loads and 5/5 repeat first renders. Three [fresh pairs](https://github.com/lucid-softworks/browser/issues/1788) measured 547.3 / 381.3 ms load and 440.6 / 380.0 ms first render. |
| 76 | [imagemagick.org](https://imagemagick.org) | ✅ 100% passing | 🟢 222.3 / 277.0 | 🟢 42.8 / 88.0 | [37500cd5](https://github.com/lucid-softworks/browser/commit/37500cd56b43570717a499338ce1ffc6823c1be2) · Reverified [Tools](https://github.com/lucid-softworks/browser/issues/942), Back, dark and light themes, the [600 px menu](https://github.com/lucid-softworks/browser/issues/1790), sidebar pinned at 84 px, both “blur” matches and Back to Top. Untitled won 5/5 repeat loads and first renders against Chromium 146. Three fresh pairs measured 437.1 / 1874.3 ms load and 140.2 / 740.0 ms first render. Chromium showed an additional privacy prompt. |
| 77 | [blender.org](https://blender.org) | 🟡 Partial |  |  | [3c50ab6b](https://github.com/lucid-softworks/browser/commit/3c50ab6b45f158f09f5c4732ec5401db2664eaaf) · Both browsers received HTTP 403 after the redirect and on a direct visit to [www.blender.org](https://www.blender.org/). Both rendered the navigation header. Chromium 146 showed a verification checkbox, while Untitled left the [Turnstile panel](https://github.com/lucid-softworks/browser/issues/1700) empty. Neither reached the homepage. No valid timing pairs. |
| 78 | [gimp.org](https://gimp.org) | ✅ 100% passing | 🟠 91.8 / 70.2 | 🟢 18.5 / 64.0 | [220afefc](https://github.com/lucid-softworks/browser/commit/220afefc8befe03642d0e6ef94962a9fd205d3b5) · Reverified [tagline clearance](https://github.com/lucid-softworks/browser/issues/947), side-by-side buttons at 1280 and 600 px, Downloads, Release Notes, News, Docs, Back and the narrow menu. Horizontal gradient reuse cut repeat load from 94.8 to 87.9 ms and first render from 21.2 to 17.4 ms (14/15 wins each against the previous build). Against Chromium, Untitled won 1/5 [repeat loads](https://github.com/lucid-softworks/browser/issues/1793), 5/5 repeat renders and 3/3 fresh pairs on both metrics (189.7 / 684.4 ms load, 80.9 / 672.0 ms render). |
| 79 | [inkscape.org](https://inkscape.org) | ✅ 100% passing | 🟢 81.3 / 305.2 | 🟢 23.3 / 296.0 | [92228e83](https://github.com/lucid-softworks/browser/commit/92228e830f92cb9f653464265ca88a989b5dbf64) · Reverified [banner and cards](https://github.com/lucid-softworks/browser/issues/946), About dropdown and page, Back, Download, Features, Gallery, Learn and corrected 600 px label spacing. The 390 px menu is readable on direct entry. Resizing a desktop window to 390 px gives tiny labels in both browsers. Under heavy host load, Untitled won 5/5 repeat pairs on both metrics, 2/3 fresh loads and 3/3 fresh renders. Treat margins as noisy. Overlapping backgrounds with fonts cut median fresh load from 187.2 to 164.6 ms in 15 paired runs before the layout change. |
| 80 | [audacityteam.org](https://audacityteam.org) | ✅ 100% passing | 🟢 101.0 / 126.4 | 🟢 29.0 / 112.0 | [5dbf6932](https://github.com/lucid-softworks/browser/commit/5dbf693236d24f4deb0b0dbb28d9abfa94ae45c1) · Reverified cookie rejection, release thumbnail, Features, Cut Audio, Back, Downloads and Features through the 600 px menu. Earlier import dependency discovery and redirect reuse cut median repeat load from 115.4 to 94.5 ms and fresh load from 972.1 to 871.7 ms across 15 pairs each. Against Chromium, Untitled won 5/5 repeats on both metrics, 0/3 [fresh loads](https://github.com/lucid-softworks/browser/issues/1797) (853.6 / 363.3 ms) and 1/3 fresh renders (255.5 / 288.0 ms). |
| 81 | [videolan.org](https://videolan.org) | ✅ 100% passing | 🟠 154.6 / 98.0 | 🟢 8.2 / 84.0 | [f987b4f5](https://github.com/lucid-softworks/browser/commit/f987b4f577764f594fefa8a275bc6700ba188483) · Reverified the VideoLAN menu, Team & Organization, Back, carousel advance, sponsor sizing, eight platform targets, Download VLC landing at the Downloads heading and 600 px navigation. Repeat load fell from 158.2 to 137.9 ms in 15 alternating build pairs (11 wins). Against Chromium 146, Untitled won 0/5 repeat loads and 5/5 first renders. Fresh load 545.0 / 821.3 ms and first render 161.6 / 464.0 ms (3/3 each). Remaining repeat-load gap [#1799](https://github.com/lucid-softworks/browser/issues/1799). |
| 82 | [archive.org](https://archive.org) | 🟡 Partial | 🟠 633.0 / 482.9 | 🟠 639.2 / 512.0 | [ade5959d](https://github.com/lucid-softworks/browser/commit/ade5959db4d92a2c738079d6005d5b34db9fba44) · Rechecked the homepage at 1280 and 600 px, including all nine category icons. Against Chromium 146 on a busy host, Untitled won 2/5 repeat loads and 2/5 first renders. Fresh load 8724.4 / 2270.8 and first render 7300.2 / 2332.0 (0/3 each). “alice in wonderland” submitted correctly, then connection failures blocked results and Back, [previously verified](https://github.com/lucid-softworks/browser/commit/3238bceeb108c55c8d8593472f710dd24f0423e6). [Overflow, narrow controls and timing follow-up](https://github.com/lucid-softworks/browser/issues/1621). |
| 83 | [gutenberg.org](https://gutenberg.org) | ✅ 100% passing | 🟢 27.2 / 57.6 | 🟢 11.1 / 72.0 | [51f6f2b7](https://github.com/lucid-softworks/browser/commit/51f6f2b72b4b0ec1a690db637f3a3150bfb47302) · Reverified About, Search Options and Back, 600 px navigation, “Pride and Prejudice” search, 11 results in three columns, book details, online reader and Chapter I jump. On www.gutenberg.org Untitled won 5/5 repeat and 3/3 fresh visits on both metrics against Chromium 146. Fresh load 77.5 / 92.9 ms and first render 60.5 / 104.0 ms. |
| 84 | [wikisource.org](https://wikisource.org) | ✅ 100% passing | 🟢 136.9 / 177.0 | 🟢 33.1 / 180.0 | [60314cb5](https://github.com/lucid-softworks/browser/commit/60314cb54edd85140f83bd3cd6bab5180cd8198d) · Reverified the main menu, night and day wordmarks, language directory at 1280 and 600 px, Ancient Egyptian link and Back, “Antigone” search and opening the same first text. Both browsers lacked some glyphs. Untitled won 5/5 repeat and 3/3 fresh visits on both metrics against Chromium 146. Fresh load 363.5 / 553.0 ms and first render 126.2 / 440.0 ms. |
| 85 | [wiktionary.org](https://wiktionary.org) | ✅ 100% passing | 🟢 74.8 / 209.4 | 🟢 32.1 / 200.0 | [1489eec9](https://github.com/lucid-softworks/browser/commit/1489eec92f2c7bdd0e0faec5ce38f8dfa2630be6) · Reverified the language menu at 1280 and 600 px, French dictionary and Back. Submitting “serendipity” and choosing its first suggestion opened the same English entry. Pronunciation controls appear narrower. Untitled won both metrics in 5/5 repeat and 3/3 fresh pairs against Chromium 146. Fresh medians were 229.4 / 547.9 ms for load and 153.9 / 536.0 ms for first render. |
| 86 | [wikibooks.org](https://wikibooks.org) | ✅ 100% passing | 🟢 58.4 / 116.4 | 🟢 30.2 / 120.0 | [18652b24](https://github.com/lucid-softworks/browser/commit/18652b2427891976ff2544d4c31e05d21f974f44) · Reverified the language menu at 1280 and 600 px, Shan lettering, dark portal, Python Programming suggestion, Overview and Back at 330 px. Both browsers found 26 matches for “loops” with the same first result. The results field remains narrower. Untitled won both metrics in 5/5 repeat and 3/3 fresh pairs against Chromium 146. Fresh medians were 210.7 / 462.0 ms for load and 142.3 / 464.0 ms for first render. |
| 87 | [wikiquote.org](https://wikiquote.org) | ✅ 100% passing | 🟢 58.7 / 128.4 | 🟢 30.4 / 140.0 | [ea03cdc2](https://github.com/lucid-softworks/browser/commit/ea03cdc2fca0b0d3802f6a7871d0a337461d1560) · Reverified the language menu, dark portal, Ada Lovelace suggestion, portrait captions at 1280 and 600 px, Quotes jump, exact Back and Forward scroll restoration, Mathematics link and Back. Untitled won both metrics in 5/5 repeat and 3/3 fresh pairs against Chromium 146. Fresh medians were 198.5 / 477.1 ms for load and 136.9 / 476.0 ms for first render. |
| 88 | [wikiversity.org](https://wikiversity.org) | ✅ 100% passing | 🟢 43.8 / 66.9 | 🟢 27.6 / 64.0 | [e97fd358](https://github.com/lucid-softworks/browser/commit/e97fd358a780259768ead3ebfb5897d6cb480046) · Reverified language menu, dark portal, Python suggestion, citation and Back, Loops sidebar link, While Statement and Back, and footer badges at 460 and 1280 px. Python repeat load and render were 🟢 67.5 / 146.5 and 🟢 24.3 / 80.0 ms. Across six fresh pairs per page, portal load and render were 🟠 150.6 / 146.4 and 🟢 116.1 / 150.0 ms, Python 🟢 274.7 / 312.3 and 🟠 183.0 / 160.0 ms. |
| 89 | [wikivoyage.org](https://wikivoyage.org) | ✅ 100% passing | 🟢 47.5 / 83.7 | 🟢 31.5 / 76.0 | [80f1e28c](https://github.com/lucid-softworks/browser/commit/80f1e28c5b80579852370b92acadee2a772f45a3) · Reverified the language menu, dark portal, London autocomplete, restored panorama, Get in and See with images, Go next and Back. London repeat medians in ms were 🟢 413.8 / 579.2 load and 🟢 21.7 / 148.0 first render. Fresh portal load was 🟠 154.9 / 129.3 ms. |
| 90 | [mediawiki.org](https://mediawiki.org) | ✅ 100% passing | 🟢 88.6 / 119.2 | 🟢 42.5 / 96.0 | [a50d4dd7](https://github.com/lucid-softworks/browser/commit/a50d4dd7100557dedd11722b18030340aa924236) · Reverified cards and photo at 1280 and 600 px, Dark and Light, Download, visible installation links, Back and opening Help:Editing from autocomplete. Language names and progress icons align on both pages. Fresh load medians were 253.7 / 258.0 ms with 4/10 paired wins. |
| 91 | [wikipedia.org](https://wikipedia.org) | ✅ 100% passing | 🟢 110.9 / 328.9 | 🟢 25.7 / 304.0 | [2dc1b1ac](https://github.com/lucid-softworks/browser/commit/2dc1b1ac07e653df9d7e614edc074637ee59ba61) · Reverified 386 portal links, banner dismissal, language menu at 1280 and 600 px, dark portal, six London suggestions, London Eye photo and map, and Back. Back reloads the portal with an empty search field, matching Chromium when its back-forward cache is disabled. |
| 92 | [en.wikipedia.org/wiki/List_of_Unicode_characters](https://en.wikipedia.org/wiki/List_of_Unicode_characters) | ✅ 100% passing | 🟢 1110.0 / 1198.3 | 🟢 21.0 / 108.0 | [0df7ffc0](https://github.com/lucid-softworks/browser/commit/0df7ffc073a8e3a1e34635fb88cfd1996de56114) · Reverified 147 tables, all 18 sorters, Decimal ascending (U+0000) and descending (U+009F), Control codes, European scripts, Back, dark mode and 600 px layout. |
| 93 | [html.spec.whatwg.org](https://html.spec.whatwg.org) | ✅ 100% passing | 🟠 6667.4 / 5848.0 | 🟢 30.4 / 132.0 | [6e09adc4](https://github.com/lucid-softworks/browser/commit/6e09adc49b96d68692f6c5e8bd2b0f4a4291355c) · Reverified 69,623 links, both Introduction jumps, the SVG photo and rotated labels, Back, dark mode and 600 px navigation. [Full loads still trail Chromium](https://github.com/lucid-softworks/browser/issues/1635). |
| 94 | [html.spec.whatwg.org/multipage/](https://html.spec.whatwg.org/multipage/) | ✅ 100% passing | 🟢 79.1 / 80.5 | 🟢 17.3 / 96.0 | [faed1544](https://github.com/lucid-softworks/browser/commit/faed15446fe972b46dd77f5533140f067ca5542a) · Reverified 1,274 links, contents, Introduction, diagram, both Back steps, dark mode and 600 px navigation. Untitled won 2/5 repeat loads and 5/5 first renders. [Fresh loads still trail Chromium](https://github.com/lucid-softworks/browser/issues/1637). |
| 95 | [csswg.org](https://csswg.org) | ✅ 100% passing | 🟢 153.0 / 184.2 | 🟢 146.8 / 200.0 | [03c81773](https://github.com/lucid-softworks/browser/commit/03c81773039fb45445e9768bf74810610732c8f5) · Reverified the wiki redirect, About, Back, 600 px menu, dark mode and “grid” search through to CSS3 Grid Layout. Both browsers returned 53 results. Untitled won 4/5 repeat loads and 5/5 first renders. Chromium timings varied under host load. |
| 96 | [tc39.es/ecma262/](https://tc39.es/ecma262/) | ✅ 100% passing | 🟠 24684.3 / 16595.6 | 🟢 162.0 / 720.0 | [42d95c1d](https://github.com/lucid-softworks/browser/commit/42d95c1d44c4a70c7462280f9f598b11450b1208) · Reverified [startup scripts](https://github.com/lucid-softworks/browser/issues/1042), 34,666 links, 14,544 algorithm markers, 50 “Array” results, ArrayCreate, Back, dark mode and the 600 px menu. The sidebar paints first. Host load was high. [Full loads and interactions remain slow](https://github.com/lucid-softworks/browser/issues/1640). |
| 97 | [webassembly.github.io/spec/core/](https://webassembly.github.io/spec/core/) | ✅ 100% passing | 🟠 211.2 / 158.5 | 🟢 7.6 / 76.0 | [32a4b83a](https://github.com/lucid-softworks/browser/commit/32a4b83a0780ef7cf29b18214bca275718dbef6a) · Reverified Introduction, Back, 600 px layout, fixed sidebar and 116 “memory” results through to Memories. Both browsers rendered 40 math containers on the Modules page. [Repeat loads with MathJax still trail Chromium](https://github.com/lucid-softworks/browser/issues/1642). |
| 98 | [unicode.org](https://unicode.org) | ✅ 100% passing | 🟢 53.5 / 314.2 | 🟢 30.9 / 88.0 | [ea2001ca](https://github.com/lucid-softworks/browser/commit/ea2001ca21c2c59a6c4fbe7379267d8dc08feb07) · Reverified “5 Myths of i18n”, Back, the 600 px menu and About submenu, and the 16:9 video preview at both widths. Timed the [HTTPS homepage](https://home.unicode.org/) directly. Chromium requested the embed before scrolling. Untitled fetched it on scroll. |
| 99 | [iana.org](https://iana.org) | ✅ 100% passing | 🟢 63.5 / 159.0 | 🟢 9.9 / 112.0 | [13d1a4ab](https://github.com/lucid-softworks/browser/commit/13d1a4abb477661c5bf5e1546af2468db069788e) · Reverified Learn more, About sidebar, Back, Domain Names at 600 px, 1,603 TLD links, .aaa and filtering to .aero. Reusing fresh immutable assets and large fonts improved [repeat loads](https://github.com/lucid-softworks/browser/issues/1646) in 28/30 paired runs. The [TLD database](https://github.com/lucid-softworks/browser/issues/1645) hit the script deadline during builds but passed at the default limit afterward. |
| 100 | [en.wikipedia.org/wiki/Barack_Obama](https://en.wikipedia.org/wiki/Barack_Obama) | ✅ 100% passing | 🟠 928.9 / 748.4 | 🟢 23.3 / 140.0 | **MINI-BOSS** · [3f3d40cd](https://github.com/lucid-softworks/browser/commit/3f3d40cde81ba8b02e83f68e1426699484ebe108) · Reverified 496 citation markers, 456 notes, 46 tables, portrait, note and backlink, section jump, Dark and 600 px wrapping. Caching nested `:has()` results reduced median load from 1,563.9 to 1,034.6 ms in ten paired visits. Fresh loads took 1,282.3 / 1,896.3 ms across three pairs. [Repeat loads still trail Chromium](https://github.com/lucid-softworks/browser/issues/1648). |

## Tier 2

**Ad-Tech, Trackers & Script-Heavy News/Media**

Third-party JS execution, nested iframes, layout thrashing, sticky positioning, and aggressive ad-bidding scripts.

| # | Website | Status | Load (ms) | First render (ms) | Notes |
| ---: | --- | --- | ---: | ---: | --- |
| 101 | [cnn.com](https://cnn.com) | 🟡 Partial |  |  | Scripts responded and Reject All worked. Four streaming cards fit at 1280 px and the wrapper fits at 600 px. [Video playback](https://github.com/lucid-softworks/browser/issues/1650) and [header overlap](https://github.com/lucid-softworks/browser/issues/1651) remain. Live Chromium returned only “Unknown Error”, so timings are unpaired. |
| 102 | [foxnews.com](https://foxnews.com) | 🟡 Partial | 🟠 1185.8 / 966.8 | 🟢 51.6 / 180.0 | Verified the 520 × 293 lead image, headline, article link and Back. [More and Search remain blocked](https://github.com/lucid-softworks/browser/issues/1653). First render led in all eight pairs. Repeat loads trailed in all five. |
| 103 | [msnbc.com](https://msnbc.com) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 104 | [nbcnews.com](https://nbcnews.com) | 🟡 Partial |  |  | After navigation, even a script returning a constant failed. [#1043](https://github.com/lucid-softworks/browser/issues/1043) |
| 105 | [abcnews.go.com](https://abcnews.go.com) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 106 | [cbsnews.com](https://cbsnews.com) | 🟡 Partial |  |  | Browser navigated via “Local News”. Back restored the original URL in Browser. |
| 107 | [usatoday.com](https://usatoday.com) | 🟡 Partial |  |  | Chromium showed an access or server error. |
| 108 | [nytimes.com](https://nytimes.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 109 | [washingtonpost.com](https://washingtonpost.com) | 🟡 Partial |  |  | Browser reported no live page. Chromium returned page data. |
| 110 | [wsj.com](https://wsj.com) | 🟡 Partial |  |  | Links 0 / 0. |
| 111 | [ft.com](https://ft.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 112 | [economist.com](https://economist.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 113 | [bloomberg.com](https://bloomberg.com) | 🟡 Partial |  |  | The Browser request timed out. A limited check succeeded on retry. Chromium returned page data. |
| 114 | [reuters.com](https://reuters.com) | 🟡 Partial |  |  | Links 0 / 0. |
| 115 | [apnews.com](https://apnews.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 116 | [bbc.com](https://bbc.com) | 🟡 Partial |  |  | Links 233 / 208. Navigation was recorded only in Chromium. |
| 117 | [theguardian.com](https://theguardian.com) | 🟡 Partial |  |  | WebDriver failed during the click or follow-up check. |
| 118 | [telegraph.co.uk](https://telegraph.co.uk) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking the selected link. Chromium navigated. |
| 119 | [independent.co.uk](https://independent.co.uk) | 🟡 Partial |  |  | The Browser request timed out. A limited check succeeded on retry. Chromium returned page data. |
| 120 | [dailymail.co.uk](https://dailymail.co.uk) | 🟡 Partial |  |  | The client timed out. With a longer wait, Browser reported a script deadline. [#1085](https://github.com/lucid-softworks/browser/issues/1085) |
| 121 | [thesun.co.uk](https://thesun.co.uk) | 🟡 Partial |  |  | Browser navigated via “Video”. Back restored the original URL in Browser. |
| 122 | [mirror.co.uk](https://mirror.co.uk) | 🟡 Partial |  |  | An ad-blocking prompt covered the page in Browser. |
| 123 | [express.co.uk](https://express.co.uk) | 🟡 Partial |  |  | Links 3 / 306. The Chromium interaction check failed. |
| 124 | [metro.co.uk](https://metro.co.uk) | 🟡 Partial |  |  | The Browser request timed out. A limited check succeeded on retry. Chromium returned page data. |
| 125 | [sky.com](https://sky.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “More about Sky Sports”. |
| 126 | [cbc.ca](https://cbc.ca) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “MenuMenu”. |
| 127 | [globalnews.ca](https://globalnews.ca) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “Shopping”. Chromium navigated. |
| 128 | [ctvnews.ca](https://ctvnews.ca) | 🟡 Partial |  |  | The Browser request timed out. A limited check succeeded on retry. Chromium returned page data. |
| 129 | [theglobeandmail.com](https://theglobeandmail.com) | 🟡 Partial |  |  | After navigation, even a script returning a constant failed. [#1043](https://github.com/lucid-softworks/browser/issues/1043) |
| 130 | [nationalpost.com](https://nationalpost.com) | 🟡 Partial |  |  | An ad-blocking prompt covered the page in Browser. |
| 131 | [thestar.com](https://thestar.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 132 | [abc.net.au](https://abc.net.au) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 133 | [smh.com.au](https://smh.com.au) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 134 | [news.com.au](https://news.com.au) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 135 | [theaustralian.com.au](https://theaustralian.com.au) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 136 | [nzherald.co.nz](https://nzherald.co.nz) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 137 | [stuff.co.nz](https://stuff.co.nz) | 🟡 Partial |  |  | Browser navigated via “NZ News”. |
| 138 | [aljazeera.com](https://aljazeera.com) | 🟡 Partial |  |  | Both reached the same URL via “News”. Back restored the original URL in Browser. |
| 139 | [dw.com](https://dw.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “Ukraine”. |
| 140 | [france24.com](https://france24.com) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 141 | [lemonde.fr](https://lemonde.fr) | 🟡 Partial |  |  | WebDriver failed while locating the link. |
| 142 | [lefigaro.fr](https://lefigaro.fr) | 🟡 Partial |  |  | Browser navigated via “Le Figaro in English”. Back restored the original URL in Browser. |
| 143 | [spiegel.de](https://spiegel.de) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 144 | [bild.de](https://bild.de) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 145 | [faz.net](https://faz.net) | 🟡 Partial |  |  | Browser returned no body text. Chromium returned text. |
| 146 | [zeit.de](https://zeit.de) | 🟡 Partial |  |  | Browser returned no body text. Chromium returned text. |
| 147 | [elpais.com](https://elpais.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 148 | [elmundo.es](https://elmundo.es) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 149 | [repubblica.it](https://repubblica.it) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 150 | [corriere.it](https://corriere.it) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 151 | [forbes.com](https://forbes.com) | 🟡 Partial |  |  | Links 0 / 0. |
| 152 | [businessinsider.com](https://businessinsider.com) | 🟡 Partial |  |  | Browser navigated via “Video”. Back restored the original URL in Browser. |
| 153 | [cnbc.com](https://cnbc.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 154 | [marketwatch.com](https://marketwatch.com) | 🟡 Partial |  |  | Links 199 / 0. |
| 155 | [fortune.com](https://fortune.com) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 156 | [time.com](https://time.com) | 🟡 Partial |  |  | Links 236 / 236. |
| 157 | [newsweek.com](https://newsweek.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 158 | [theatlantic.com](https://theatlantic.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 159 | [newyorker.com](https://newyorker.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “Newsletter”. |
| 160 | [vox.com](https://vox.com) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 161 | [theverge.com](https://theverge.com) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 162 | [techcrunch.com](https://techcrunch.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 163 | [wired.com](https://wired.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “Newsletters”. |
| 164 | [arstechnica.com](https://arstechnica.com) | 🟡 Partial |  |  | WebDriver failed during Back. |
| 165 | [engadget.com](https://engadget.com) | 🟡 Partial |  |  | Links 298 / 299. |
| 166 | [gizmodo.com](https://gizmodo.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 167 | [mashable.com](https://mashable.com) | 🟡 Partial |  |  | Browser navigated via “Shopping”. Back restored the original URL in Browser. |
| 168 | [cnet.com](https://cnet.com) | 🟡 Partial |  |  | WebDriver failed during Back. |
| 169 | [zdnet.com](https://zdnet.com) | 🟡 Partial |  |  | Browser navigated via “Best Products”. Back restored the original URL in Browser. |
| 170 | [pcmag.com](https://pcmag.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 171 | [tomsguide.com](https://tomsguide.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 172 | [tomshardware.com](https://tomshardware.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 173 | [ign.com](https://ign.com) | 🟡 Partial |  |  | Browser navigated via “Daily Games”. Back restored the original URL in Browser. |
| 174 | [gamespot.com](https://gamespot.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 175 | [kotaku.com](https://kotaku.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 176 | [polygon.com](https://polygon.com) | 🟡 Partial |  |  | WebDriver failed during the click or follow-up check. |
| 177 | [eurogamer.net](https://eurogamer.net) | 🟡 Partial |  |  | Browser navigated via “News”. Back restored the original URL in Browser. |
| 178 | [pcgamer.com](https://pcgamer.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 179 | [rockpapershotgun.com](https://rockpapershotgun.com) | 🟡 Partial |  |  | Browser navigated via “News”. Back restored the original URL in Browser. |
| 180 | [espn.com](https://espn.com) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 181 | [bleacherreport.com](https://bleacherreport.com) | 🟡 Partial |  |  | Links 60 / 139. The Chromium interaction check failed. |
| 182 | [cbssports.com](https://cbssports.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 183 | [nbcsports.com](https://nbcsports.com) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 184 | [foxsports.com](https://foxsports.com) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 185 | [si.com](https://si.com) | 🟡 Partial |  |  | WebDriver failed during the click or follow-up check. |
| 186 | [theathletic.com](https://theathletic.com) | 🟡 Partial |  |  | Links 481 / 0. |
| 187 | [tmz.com](https://tmz.com) | 🟡 Partial |  |  | Browser navigated via “Videos”. Back restored the original URL in Browser. |
| 188 | [people.com](https://people.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “Shopping”. |
| 189 | [eonline.com](https://eonline.com) | 🟡 Partial |  |  | Browser navigated via “News”. Back restored the original URL in Browser. |
| 190 | [variety.com](https://variety.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 191 | [hollywoodreporter.com](https://hollywoodreporter.com) | 🟡 Partial |  |  | An ad-blocking prompt covered the page in Browser. |
| 192 | [deadline.com](https://deadline.com) | 🟡 Partial |  |  | An ad-blocking prompt covered the page in Browser. |
| 193 | [rollingstone.com](https://rollingstone.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 194 | [billboard.com](https://billboard.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 195 | [pitchfork.com](https://pitchfork.com) | 🟡 Partial |  |  | Links 105 / 156. The Chromium interaction check failed. |
| 196 | [buzzfeed.com](https://buzzfeed.com) | 🟡 Partial |  |  | Links 337 / 337. The Chromium interaction check failed. |
| 197 | [huffpost.com](https://huffpost.com) | 🟡 Partial |  |  | Links 311 / 321. |
| 198 | [vice.com](https://vice.com) | 🟡 Partial |  |  | Both browsers opened the lead article, returned with Back and showed the same first result for “games”. The main menu and language picker opened and closed. Click the exposed top edge of Close because the panel covers its center in both browsers. The consent dialog differed. Timings excluded because the benchmark stopped at the root URL while Chromium reached `/en/`. |
| 199 | [fandom.com](https://fandom.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 200 | [dailymail.co.uk](https://dailymail.co.uk) | 🟡 Partial |  |  | **MINI-BOSS** Extreme DOM size, hundreds of third-party ad scripts, and relentless layout shifts. **Sweep** · The client timed out. With a longer wait, Browser reported a script deadline. [#1085](https://github.com/lucid-softworks/browser/issues/1085) |

## Tier 3

**Modern E-Commerce & Heavy Retail SPAs**

Hydration, complex state management, responsive images (`srcset`/`picture`), carousels, and checkout modals.

| # | Website | Status | Load (ms) | First render (ms) | Notes |
| ---: | --- | --- | ---: | ---: | --- |
| 201 | [amazon.com](https://amazon.com) | 🟡 Partial |  |  | The Browser request timed out. A retry returned page data. Chromium returned page data. |
| 202 | [ebay.com](https://ebay.com) | 🟡 Partial |  |  | Links 0 / 0. |
| 203 | [walmart.com](https://walmart.com) | 🟡 Partial |  |  | The script deadline stopped JavaScript before shopping navigation. [#1084](https://github.com/lucid-softworks/browser/issues/1084) |
| 204 | [target.com](https://target.com) | 🟡 Partial |  |  | The script deadline stopped JavaScript before shopping navigation. [#1084](https://github.com/lucid-softworks/browser/issues/1084) |
| 205 | [bestbuy.com](https://bestbuy.com) | 🟡 Partial |  |  | Browser reported no live page. Chromium returned page data. |
| 206 | [costco.com](https://costco.com) | 🟡 Partial |  |  | Browser navigated via “Shop All”. Back restored the original URL in Browser. |
| 207 | [homedepot.com](https://homedepot.com) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 208 | [lowes.com](https://lowes.com) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 209 | [ikea.com](https://ikea.com) | 🟡 Partial |  |  | Both reached the same URL via “Stories”. Back restored the original URL in Browser. |
| 210 | [wayfair.com](https://wayfair.com) | 🟡 Partial |  |  | Links 0 / 0. |
| 211 | [etsy.com](https://etsy.com) | 🟡 Partial |  |  | Browser returned no body text. Chromium returned text. |
| 212 | [shopify.com](https://shopify.com) | 🟡 Partial |  |  | Links 214 / 202. |
| 213 | [aliexpress.com](https://aliexpress.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 214 | [alibaba.com](https://alibaba.com) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 215 | [temu.com](https://temu.com) | 🟡 Partial |  |  | Browser returned no body text. Chromium returned text. |
| 216 | [shein.com](https://shein.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 217 | [wish.com](https://wish.com) | 🟡 Partial |  |  | Browser navigated via the selected link. Back restored the original URL in Browser. |
| 218 | [rakuten.com](https://rakuten.com) | 🟡 Partial |  |  | Both reached the same URL via “Member Services.”. Back restored the original URL in Browser. |
| 219 | [mercadolibre.com](https://mercadolibre.com) | 🟡 Partial |  |  | Links 18 / 18. |
| 220 | [flipkart.com](https://flipkart.com) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 221 | [jd.com](https://jd.com) | 🟡 Partial |  |  | Links 156 / 164. |
| 222 | [taobao.com](https://taobao.com) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 223 | [tmall.com](https://tmall.com) | 🟡 Partial |  |  | Links 1,887 / 1,916. |
| 224 | [pinduoduo.com](https://pinduoduo.com) | 🟡 Partial |  |  | The homepage stayed white without company or product navigation. [#1044](https://github.com/lucid-softworks/browser/issues/1044) |
| 225 | [shopee.com](https://shopee.com) | 🟡 Partial |  |  | Links 14 / 14. |
| 226 | [lazada.com](https://lazada.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “HOME”. |
| 227 | [zalando.com](https://zalando.com) | 🟡 Partial |  |  | Links 0 / 172. Navigation was recorded only in Chromium. |
| 228 | [asos.com](https://asos.com) | 🟡 Partial |  |  | Browser reported no live page. Chromium returned page data. |
| 229 | [zara.com](https://zara.com) | 🟡 Partial |  |  | The location chooser never appeared. [#1050](https://github.com/lucid-softworks/browser/issues/1050) |
| 230 | [hm.com](https://hm.com) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 231 | [uniqlo.com](https://uniqlo.com) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 232 | [nike.com](https://nike.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 233 | [adidas.com](https://adidas.com) | 🟡 Partial |  |  | Links 0 / 0. |
| 234 | [puma.com](https://puma.com) | 🟡 Partial |  |  | Browser navigated via “SHOP NOW”. Back restored the original URL in Browser. |
| 235 | [underarmour.com](https://underarmour.com) | 🟡 Partial |  |  | Browser navigated via “Shop College Playoff Gear”. Back restored the original URL in Browser. |
| 236 | [lululemon.com](https://lululemon.com) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 237 | [gap.com](https://gap.com) | 🟡 Partial |  |  | Both reached the same URL via “Continue to Gap US”. Back restored the original URL in Browser. |
| 238 | [oldnavy.com](https://oldnavy.com) | 🟡 Partial |  |  | Both reached the same URL via “Old Navy”. Back restored the original URL in Browser. |
| 239 | [macys.com](https://macys.com) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 240 | [nordstrom.com](https://nordstrom.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 241 | [bloomingdales.com](https://bloomingdales.com) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 242 | [saksfifthavenue.com](https://saksfifthavenue.com) | 🟡 Partial |  |  | Links 0 / 0. |
| 243 | [sephora.com](https://sephora.com) | 🟡 Partial |  |  | Only the header and placeholder bars appeared. [#1045](https://github.com/lucid-softworks/browser/issues/1045) |
| 244 | [ulta.com](https://ulta.com) | 🟡 Partial |  |  | Links 653 / 147. Navigation was recorded only in Chromium. |
| 245 | [walgreens.com](https://walgreens.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 246 | [cvs.com](https://cvs.com) | 🟡 Partial |  |  | Links 1 / 1. |
| 247 | [kroger.com](https://kroger.com) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 248 | [safeway.com](https://safeway.com) | 🟡 Partial |  |  | Links 0 / 0. |
| 249 | [instacart.com](https://instacart.com) | 🟡 Partial |  |  | Links 153 / 175. |
| 250 | [doordash.com](https://doordash.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 251 | [ubereats.com](https://ubereats.com) | 🟡 Partial |  |  | Links 34 / 218. |
| 252 | [grubhub.com](https://grubhub.com) | 🟡 Partial |  |  | Links 138 / 3. |
| 253 | [postmates.com](https://postmates.com) | 🟡 Partial |  |  | Links 28 / 35. |
| 254 | [deliveroo.co.uk](https://deliveroo.co.uk) | 🟡 Partial |  |  | Links 44 / 44. |
| 255 | [just-eat.co.uk](https://just-eat.co.uk) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 256 | [skipthedishes.com](https://skipthedishes.com) | 🟡 Partial |  |  | Links 323 / 326. |
| 257 | [dominos.com](https://dominos.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “United States”. |
| 258 | [pizzahut.com](https://pizzahut.com) | 🟡 Partial |  |  | A red strip appeared without the UK ordering controls. [#1046](https://github.com/lucid-softworks/browser/issues/1046) |
| 259 | [starbucks.com](https://starbucks.com) | 🟡 Partial |  |  | Both reached the same URL via “Menu”. Back restored the original URL in Browser. |
| 260 | [mcdonalds.com](https://mcdonalds.com) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 261 | [chipotle.com](https://chipotle.com) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 262 | [newegg.com](https://newegg.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 263 | [microcenter.com](https://microcenter.com) | 🟡 Partial |  |  | Links 1 / 1. |
| 264 | [bhphotovideo.com](https://bhphotovideo.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 265 | [adorama.com](https://adorama.com) | 🟡 Partial |  |  | Browser reported no live page. Chromium returned page data. |
| 266 | [gamestop.com](https://gamestop.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 267 | [store.steampowered.com](https://store.steampowered.com) | 🟡 Partial |  |  | Both reached the same URL via “About”. |
| 268 | [store.epicgames.com](https://store.epicgames.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 269 | [gog.com](https://gog.com) | 🟡 Partial |  |  | A gray overlay obscured the storefront. [#1047](https://github.com/lucid-softworks/browser/issues/1047) |
| 270 | [humblebundle.com](https://humblebundle.com) | 🟡 Partial |  |  | Both reached the same URL via “About”. Back restored the original URL in Browser. |
| 271 | [playstation.com](https://playstation.com) | 🟡 Partial |  |  | Only Chromium exposed a video element. |
| 272 | [xbox.com](https://xbox.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 273 | [nintendo.com](https://nintendo.com) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 274 | [apple.com](https://apple.com) | 🟡 Partial |  |  | Browser navigated via “Shop the Latest”. Back restored the original URL in Browser. |
| 275 | [samsung.com](https://samsung.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 276 | [dell.com](https://dell.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 277 | [hp.com](https://hp.com) | 🟡 Partial |  |  | Browser reported no live page. Chromium returned page data. |
| 278 | [lenovo.com](https://lenovo.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “Products”. |
| 279 | [asus.com](https://asus.com) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 280 | [acer.com](https://acer.com) | 🟡 Partial |  |  | Browser reported no live page. Chromium returned page data. |
| 281 | [sony.com](https://sony.com) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 282 | [lg.com](https://lg.com) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 283 | [bose.com](https://bose.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 284 | [dyson.com](https://dyson.com) | 🟡 Partial |  |  | WebDriver failed during the click or follow-up check. |
| 285 | [tesla.com](https://tesla.com) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 286 | [ford.com](https://ford.com) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 287 | [toyota.com](https://toyota.com) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 288 | [honda.com](https://honda.com) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 289 | [bmw.com](https://bmw.com) | 🟡 Partial |  |  | Browser reported no live page. Chromium returned page data. |
| 290 | [mercedes-benz.com](https://mercedes-benz.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 291 | [porsche.com](https://porsche.com) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 292 | [carvana.com](https://carvana.com) | 🟡 Partial |  |  | Links 1 / 1. |
| 293 | [autotrader.com](https://autotrader.com) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 294 | [cars.com](https://cars.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 295 | [kbb.com](https://kbb.com) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 296 | [ticketmaster.com](https://ticketmaster.com) | 🟡 Partial |  |  | Links 125 / 162. Navigation was recorded only in Chromium. |
| 297 | [stubhub.com](https://stubhub.com) | 🟡 Partial |  |  | Links 0 / 0. |
| 298 | [seatgeek.com](https://seatgeek.com) | 🟡 Partial |  |  | Links 0 / 0. |
| 299 | [eventbrite.com](https://eventbrite.com) | 🟡 Partial |  |  | Only Chromium exposed a canvas. |
| 300 | [apple.com/iphone-16-pro/](https://apple.com/iphone-16-pro/) | 🟡 Partial |  |  | **MINI-BOSS** Scroll-linked animations, sticky canvas sequences, high-res video scrubbing, and complex CSS transforms. **Sweep** · Both redirected to the current iPhone page. Neither exposed a canvas or video for the challenge. |

## Tier 4

**International, RTL, CJK & Complex Typography**

Bidirectional (BiDi) text layout, vertical writing modes, CJK font fallback, complex HarfBuzz shaping, and massive webfont subsets.

| # | Website | Status | Load (ms) | First render (ms) | Notes |
| ---: | --- | --- | ---: | ---: | --- |
| 301 | [yahoo.co.jp](https://yahoo.co.jp) | 🟡 Partial |  |  | Links 20 / 20. |
| 302 | [rakuten.co.jp](https://rakuten.co.jp) | 🟡 Partial |  |  | Browser reported no live page. Chromium returned page data. |
| 303 | [amazon.co.jp](https://amazon.co.jp) | 🟡 Partial |  |  | Browser returned no body text. Chromium returned text. |
| 304 | [mercari.com/jp/](https://mercari.com/jp/) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 305 | [kakaku.com](https://kakaku.com) | 🟡 Partial |  |  | The Shift_JIS title contained replacement characters. [#1049](https://github.com/lucid-softworks/browser/issues/1049) |
| 306 | [tabelog.com](https://tabelog.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 307 | [cookpad.com](https://cookpad.com) | 🟡 Partial |  |  | Links 80 / 135. Navigation was recorded only in Chromium. |
| 308 | [hatena.ne.jp](https://hatena.ne.jp) | 🟡 Partial |  |  | Links 0 / 476. |
| 309 | [ameblo.jp](https://ameblo.jp) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “全部教えて！と言われる美容法”. |
| 310 | [livedoor.jp](https://livedoor.jp) | 🟡 Partial |  |  | Browser reported no live page. Chromium reported a TLS error. |
| 311 | [fc2.com](https://fc2.com) | 🟡 Partial |  |  | Both reached the same URL via “FC2 Total Web Solutions”. Back restored the original URL in Browser. |
| 312 | [pixiv.net](https://pixiv.net) | 🟡 Partial |  |  | Links 54 / 42. |
| 313 | [nicovideo.jp](https://nicovideo.jp) | 🟡 Partial |  |  | The Browser request timed out. A retry returned page data. Chromium returned page data. |
| 314 | [dmm.com](https://dmm.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “宅配レンタル”. |
| 315 | [nhk.or.jp](https://nhk.or.jp) | 🟡 Partial |  |  | Browser reported no live page. Chromium could not resolve the hostname. |
| 316 | [asahi.com](https://asahi.com) | 🟡 Partial |  |  | Browser reported no live page. Chromium returned page data. |
| 317 | [yomiuri.co.jp](https://yomiuri.co.jp) | 🟡 Partial |  |  | The Browser request timed out. On retry, JavaScript stopped in Browser. Chromium returned page data. |
| 318 | [mainichi.jp](https://mainichi.jp) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 319 | [nikkei.com](https://nikkei.com) | 🟡 Partial |  |  | WebDriver failed during Back. |
| 320 | [naver.com](https://naver.com) | 🟡 Partial |  |  | The Browser request timed out. A retry returned page data. Chromium returned page data. |
| 321 | [daum.net](https://daum.net) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 322 | [kakao.com](https://kakao.com) | 🟡 Partial |  |  | The Browser request timed out. On retry, JavaScript stopped in Browser. Chromium returned page data. |
| 323 | [coupang.com](https://coupang.com) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 324 | [gmarket.co.kr](https://gmarket.co.kr) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 325 | [11st.co.kr](https://11st.co.kr) | 🟡 Partial |  |  | Browser reported no live page. Chromium reported a network change. |
| 326 | [namu.wiki](https://namu.wiki) | 🟡 Partial |  |  | Browser navigated via “최근 변경”. |
| 327 | [dcinside.com](https://dcinside.com) | 🟡 Partial |  |  | Browser reported no live page. Chromium returned page data. |
| 328 | [ruliweb.com](https://ruliweb.com) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 329 | [chosun.com](https://chosun.com) | 🟡 Partial |  |  | The Browser request timed out. On retry, JavaScript stopped in Browser. Chromium returned page data. |
| 330 | [joongang.co.kr](https://joongang.co.kr) | 🟡 Partial |  |  | Browser reported no live page. Chromium reported a network change. |
| 331 | [baidu.com](https://baidu.com) | 🟡 Partial |  |  | Links 69 / 69. |
| 332 | [qq.com](https://qq.com) | 🟡 Partial |  |  | The Browser request timed out. A retry returned page data. Chromium returned page data. |
| 333 | [weibo.com](https://weibo.com) | 🟡 Partial |  |  | Browser returned page data. Chromium reported a network change. |
| 334 | [zhihu.com](https://zhihu.com) | 🟡 Partial |  |  | WebDriver failed during Back. |
| 335 | [bilibili.com](https://bilibili.com) | 🟡 Partial |  |  | Links 84 / 35. |
| 336 | [douban.com](https://douban.com) | 🟡 Partial |  |  | Browser navigated via “下载豆瓣 App”. Back restored the original URL in Browser. |
| 337 | [sina.com.cn](https://sina.com.cn) | 🟡 Partial |  |  | The Browser request timed out. On retry, JavaScript stopped in Browser. Chromium returned page data. |
| 338 | [sohu.com](https://sohu.com) | 🟡 Partial |  |  | Only Chromium exposed a canvas. |
| 339 | [163.com](https://163.com) | 🟡 Partial |  |  | The Browser request timed out. On retry, JavaScript stopped in Browser. Chromium returned page data. |
| 340 | [csdn.net](https://csdn.net) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 341 | [jianshu.com](https://jianshu.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “注册”. Chromium navigated. |
| 342 | [xiaohongshu.com](https://xiaohongshu.com) | 🟡 Partial |  |  | Navigation aborted the WebDriver process in two fresh sessions. [#1048](https://github.com/lucid-softworks/browser/issues/1048) |
| 343 | [douyin.com](https://douyin.com) | 🟡 Partial |  |  | The Browser request timed out. A retry returned page data. Chromium returned page data. |
| 344 | [ptt.cc](https://ptt.cc) | 🟡 Partial |  |  | Browser reported no live page. Chromium reported a TLS error. |
| 345 | [dcard.tw](https://dcard.tw) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 346 | [gamer.com.tw](https://gamer.com.tw) | 🟡 Partial |  |  | Links 151 / 908. |
| 347 | [udn.com](https://udn.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “我的新聞”. Chromium navigated. |
| 348 | [ltn.com.tw](https://ltn.com.tw) | 🟡 Partial |  |  | The Browser request timed out. On retry, JavaScript stopped in Browser. Chromium returned page data. |
| 349 | [chinatimes.com](https://chinatimes.com) | 🟡 Partial |  |  | The Browser request timed out. On retry, JavaScript stopped in Browser. Chromium returned page data. |
| 350 | [lihkg.com](https://lihkg.com) | 🟡 Partial |  |  | The forum stayed in the loading state without a thread list. [#1051](https://github.com/lucid-softworks/browser/issues/1051) |
| 351 | [aljazeera.net](https://aljazeera.net) | 🟡 Partial |  |  | The Arabic title loaded above a blank page. [#1052](https://github.com/lucid-softworks/browser/issues/1052) |
| 352 | [alarabiya.net](https://alarabiya.net) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 353 | [skynewsarabia.com](https://skynewsarabia.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “أخبار”. Chromium navigated. |
| 354 | [youm7.com](https://youm7.com) | 🟡 Partial |  |  | WebDriver failed during the click or follow-up check. |
| 355 | [kooora.com](https://kooora.com) | 🟡 Partial |  |  | The Browser request timed out. A retry returned page data. Chromium returned page data. |
| 356 | [mawdoo3.com](https://mawdoo3.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “أجدد المقالات”. |
| 357 | [souq.com](https://souq.com) | 🟡 Partial |  |  | Browser returned no body text. Chromium returned text. |
| 358 | [noon.com](https://noon.com) | 🟡 Partial |  |  | Browser reported no live page. Chromium returned page data. |
| 359 | [haraj.com.sa](https://haraj.com.sa) | 🟡 Partial |  |  | Links 195 / 194. Navigation was recorded only in Chromium. |
| 360 | [ynet.co.il](https://ynet.co.il) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 361 | [walla.co.il](https://walla.co.il) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 362 | [mako.co.il](https://mako.co.il) | 🟡 Partial |  |  | Links 361 / 1. |
| 363 | [haaretz.co.il](https://haaretz.co.il) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “חיפוש”. Chromium navigated. |
| 364 | [rotter.net](https://rotter.net) | 🟡 Partial |  |  | Browser decoded Windows-1255 Hebrew as UTF-8. [#1049](https://github.com/lucid-softworks/browser/issues/1049) |
| 365 | [digikala.com](https://digikala.com) | 🟡 Partial |  |  | Browser returned no body text. Chromium returned text. |
| 366 | [aparat.com](https://aparat.com) | 🟡 Partial |  |  | The video homepage stalled on a placeholder header. [#1053](https://github.com/lucid-softworks/browser/issues/1053) |
| 367 | [varzesh3.com](https://varzesh3.com) | 🟡 Partial |  |  | Browser reported no live page. Chromium could not resolve the hostname. |
| 368 | [divar.ir](https://divar.ir) | 🟡 Partial |  |  | Links 0 / 21. Navigation was recorded only in Chromium. |
| 369 | [timesofindia.indiatimes.com](https://timesofindia.indiatimes.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 370 | [ndtv.com](https://ndtv.com) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 371 | [bhaskar.com](https://bhaskar.com) | 🟡 Partial |  |  | Both reached the same URL via “Privacy Policy”. |
| 372 | [jagran.com](https://jagran.com) | 🟡 Partial |  |  | Browser navigated via “राशिफल”. Back restored the original URL in Browser. |
| 373 | [amarujala.com](https://amarujala.com) | 🟡 Partial |  |  | Browser navigated via “India News”. Back restored the original URL in Browser. |
| 374 | [manoramaonline.com](https://manoramaonline.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 375 | [dailythanthi.com](https://dailythanthi.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 376 | [eenadu.net](https://eenadu.net) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 377 | [prothomalo.com](https://prothomalo.com) | 🟡 Partial |  |  | Links 140 / 819. Navigation was recorded only in Chromium. |
| 378 | [pantip.com](https://pantip.com) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 379 | [sanook.com](https://sanook.com) | 🟡 Partial |  |  | Browser navigated via “เรื่องฮอต”. Back restored the original URL in Browser. |
| 380 | [kapook.com](https://kapook.com) | 🟡 Partial |  |  | Links 504 / 1,159. |
| 381 | [thairath.co.th](https://thairath.co.th) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 382 | [vnexpress.net](https://vnexpress.net) | 🟡 Partial |  |  | The Browser request timed out. On retry, JavaScript stopped in Browser. Chromium returned page data. |
| 383 | [dantri.com.vn](https://dantri.com.vn) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 384 | [tuoitre.vn](https://tuoitre.vn) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 385 | [zingnews.vn](https://zingnews.vn) | 🟡 Partial |  |  | WebDriver failed during Back. |
| 386 | [detik.com](https://detik.com) | 🟡 Partial |  |  | The Browser request timed out. On retry, JavaScript stopped in Browser. Chromium returned page data. |
| 387 | [kompas.com](https://kompas.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 388 | [tribunnews.com](https://tribunnews.com) | 🟡 Partial |  |  | WebDriver failed during Back. |
| 389 | [tokopedia.com](https://tokopedia.com) | 🟡 Partial |  |  | Browser reported no live page. Chromium returned page data. |
| 390 | [bukalapak.com](https://bukalapak.com) | 🟡 Partial |  |  | Browser reported no live page. Chromium returned page data. |
| 391 | [yandex.ru](https://yandex.ru) | 🟡 Partial |  |  | Browser returned no body text. Chromium returned text. |
| 392 | [mail.ru](https://mail.ru) | 🟡 Partial |  |  | The Browser request timed out. A retry returned page data. Chromium returned page data. |
| 393 | [vk.com](https://vk.com) | 🟡 Partial |  |  | The Browser request timed out. A retry returned page data. Chromium returned page data. |
| 394 | [ok.ru](https://ok.ru) | 🟡 Partial |  |  | Links 65 / 64. Navigation was recorded only in Chromium. |
| 395 | [avito.ru](https://avito.ru) | 🟡 Partial |  |  | The Browser request timed out. A retry returned page data. Chromium returned page data. |
| 396 | [wildberries.ru](https://wildberries.ru) | 🟡 Partial |  |  | Links 0 / 4. |
| 397 | [ozon.ru](https://ozon.ru) | 🟡 Partial |  |  | Browser reported no live page. Chromium returned page data. |
| 398 | [habr.com](https://habr.com) | 🟡 Partial |  |  | Links 31 / 955. Navigation was recorded only in Chromium. |
| 399 | [fonts.google.com](https://fonts.google.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 400 | [bilibili.com](https://bilibili.com) | 🟡 Partial |  |  | **MINI-BOSS** Dense CJK typography, floating danmaku bullet comments over HTML5 video, and heavy SPA routing. **Sweep** · Browser served English and Chromium served Chinese. Playback and danmaku were unverified. |

## Tier 5

**Enterprise SaaS, Dashboards & Complex Auth/Data Grids**

Strict CSP/CORS, OAuth2/SAML redirects, massive client-side routing, virtualized tables, and heavy JS frameworks.

| # | Website | Status | Load (ms) | First render (ms) | Notes |
| ---: | --- | --- | ---: | ---: | --- |
| 401 | [salesforce.com](https://salesforce.com) | 🟡 Partial |  |  | The Browser request timed out. On retry, JavaScript stopped in Browser. Chromium returned page data. |
| 402 | [hubspot.com](https://hubspot.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 403 | [zendesk.com](https://zendesk.com) | 🟡 Partial |  |  | The Browser request timed out. A retry returned page data. Chromium returned page data. |
| 404 | [servicenow.com](https://servicenow.com) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 405 | [workday.com](https://workday.com) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 406 | [sap.com](https://sap.com) | 🟡 Partial |  |  | Chromium showed an access or server error. |
| 407 | [oracle.com](https://oracle.com) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 408 | [ibm.com](https://ibm.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 409 | [atlassian.com](https://atlassian.com) | 🟡 Partial |  |  | Links 283 / 287. The Chromium interaction check failed. |
| 410 | [jira.atlassian.com](https://jira.atlassian.com) | 🟡 Partial |  |  | Links 83 / 106. |
| 411 | [confluence.atlassian.com](https://confluence.atlassian.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “Documentation”. |
| 412 | [trello.com](https://trello.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 413 | [asana.com](https://asana.com) | 🟡 Partial |  |  | The Browser request timed out. A retry returned page data. Chromium returned page data. |
| 414 | [monday.com](https://monday.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 415 | [clickup.com](https://clickup.com) | 🟡 Partial |  |  | Only Chromium exposed a canvas. |
| 416 | [linear.app](https://linear.app) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking the selected link. Chromium navigated. |
| 417 | [shortcut.com](https://shortcut.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking the selected link. |
| 418 | [basecamp.com](https://basecamp.com) | 🟡 Partial |  |  | The Browser request timed out. A retry returned page data. Chromium returned page data. |
| 419 | [smartsheet.com](https://smartsheet.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 420 | [airtable.com](https://airtable.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “Explore the platform”. |
| 421 | [coda.io](https://coda.io) | 🟡 Partial |  |  | The Browser request timed out. A retry returned page data. Chromium returned page data. |
| 422 | [notion.so](https://notion.so) | 🟡 Partial |  |  | Links 98 / 95. Navigation was recorded only in Chromium. |
| 423 | [evernote.com](https://evernote.com) | 🟡 Partial |  |  | Browser navigated via “AI Features”. Back restored the original URL in Browser. |
| 424 | [onenote.com](https://onenote.com) | 🟡 Partial |  |  | Links 18 / 18. |
| 425 | [dropbox.com](https://dropbox.com) | 🟡 Partial |  |  | The application root had zero height and the homepage stayed blank. [#1054](https://github.com/lucid-softworks/browser/issues/1054) |
| 426 | [box.com](https://box.com) | 🟡 Partial |  |  | Links 197 / 185. The Chromium interaction check failed. |
| 427 | [onedrive.live.com](https://onedrive.live.com) | 🟡 Partial |  |  | Only Chromium exposed a video element. |
| 428 | [icloud.com](https://icloud.com) | 🟡 Partial |  |  | The redirect left only the iCloud header visible. [#1065](https://github.com/lucid-softworks/browser/issues/1065) |
| 429 | [mega.nz](https://mega.nz) | 🟡 Partial |  |  | Both reached the same URL via “Business”. Back restored the original URL in Browser. |
| 430 | [wetransfer.com](https://wetransfer.com) | 🟡 Partial |  |  | Only a faint logo appeared without Send or Request. [#1055](https://github.com/lucid-softworks/browser/issues/1055) |
| 431 | [docusign.com](https://docusign.com) | 🟡 Partial |  |  | Links 164 / 205. The Chromium interaction check failed. |
| 432 | [hellosign.com](https://hellosign.com) | 🟡 Partial |  |  | Both reached the same URL via “Developers”. Back restored the original URL in Browser. |
| 433 | [pandadoc.com](https://pandadoc.com) | 🟡 Partial |  |  | WebDriver failed during the click or follow-up check. |
| 434 | [stripe.com](https://stripe.com) | 🟡 Partial |  |  | The Browser request timed out. On retry, JavaScript stopped in Browser. Chromium returned page data. |
| 435 | [dashboard.stripe.com](https://dashboard.stripe.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “Forgot your password?”. Chromium navigated. |
| 436 | [paypal.com](https://paypal.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 437 | [squareup.com](https://squareup.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 438 | [adyen.com](https://adyen.com) | 🟡 Partial |  |  | The Browser request timed out. A retry returned page data. Chromium returned page data. |
| 439 | [wise.com](https://wise.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “Explore API integrations”. |
| 440 | [revolut.com](https://revolut.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 441 | [coinbase.com](https://coinbase.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 442 | [binance.com](https://binance.com) | 🟡 Partial |  |  | Browser returned no body text. Chromium returned text. |
| 443 | [kraken.com](https://kraken.com) | 🟡 Partial |  |  | WebDriver failed during the click or follow-up check. |
| 444 | [robinhood.com](https://robinhood.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 445 | [fidelity.com](https://fidelity.com) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 446 | [schwab.com](https://schwab.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 447 | [vanguard.com](https://vanguard.com) | 🟡 Partial |  |  | Links 27 / 39. Navigation was recorded only in Chromium. |
| 448 | [chase.com](https://chase.com) | 🟡 Partial |  |  | Both reached the same URL via “Search”. Back restored the original URL in Browser. |
| 449 | [bankofamerica.com](https://bankofamerica.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 450 | [wellsfargo.com](https://wellsfargo.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “About Wells Fargo”. |
| 451 | [citi.com](https://citi.com) | 🟡 Partial |  |  | Links 47 / 76. Navigation was recorded only in Chromium. |
| 452 | [capitalone.com](https://capitalone.com) | 🟡 Partial |  |  | Both reached the same URL via “Credit Cards”. Back restored the original URL in Browser. |
| 453 | [americanexpress.com](https://americanexpress.com) | 🟡 Partial |  |  | Links 124 / 125. The Chromium interaction check failed. |
| 454 | [intuit.com](https://intuit.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 455 | [quickbooks.intuit.com](https://quickbooks.intuit.com) | 🟡 Partial |  |  | Browser reported no live page. Chromium returned page data. |
| 456 | [turbotax.intuit.com](https://turbotax.intuit.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 457 | [xero.com](https://xero.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “Explore the Partner Programme”. |
| 458 | [freshbooks.com](https://freshbooks.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 459 | [gusto.com](https://gusto.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 460 | [adp.com](https://adp.com) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 461 | [console.aws.amazon.com](https://console.aws.amazon.com) | 🟡 Partial |  |  | Links 0 / 8. |
| 462 | [portal.azure.com](https://portal.azure.com) | 🟡 Partial |  |  | Links 5 / 0. |
| 463 | [console.cloud.google.com](https://console.cloud.google.com) | 🟡 Partial |  |  | Links 4 / 4. |
| 464 | [cloudflare.com](https://cloudflare.com) | ✅ 100% passing | 🟠 2,674.9 / 854.0 | 🟢 323.0 / 460.0 | [d22ec115](https://github.com/lucid-softworks/browser/commit/d22ec115e7756f4d1c81f348566a82bf8526c008) · Untitled won 0/5 repeat loads and 3/5 first renders against Chromium 146. [d0780932](https://github.com/lucid-softworks/browser/commit/d07809327232cb0a8d30f26123a55516ba135175) · Verified the desktop header, Reject All, Pricing, all four plan cards, Compute & Storage, Workers pricing and Back. Header links and cookie controls can appear after load. |
| 465 | [dash.cloudflare.com](https://dash.cloudflare.com) | 🟡 Partial |  |  | [d22ec115](https://github.com/lucid-softworks/browser/commit/d22ec115e7756f4d1c81f348566a82bf8526c008) · The dashboard now reaches the sign-in form. [Turnstile verification fails with 600010](https://github.com/lucid-softworks/browser/issues/1700) before credentials are entered. Signed-in pages remain untested. |
| 466 | [digitalocean.com](https://digitalocean.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “Browse all products”. |
| 467 | [linode.com](https://linode.com) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 468 | [vultr.com](https://vultr.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 469 | [heroku.com](https://heroku.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 470 | [vercel.com](https://vercel.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “Docs”. |
| 471 | [netlify.com](https://netlify.com) | 🟡 Partial |  |  | Links 94 / 97. The Chromium interaction check failed. |
| 472 | [render.com](https://render.com) | 🟡 Partial |  |  | WebDriver failed during the click or follow-up check. |
| 473 | [railway.app](https://railway.app) | 🟡 Partial |  |  | Both reached the same URL via “Learn more →”. Back restored the original URL in Browser. |
| 474 | [fly.io](https://fly.io) | 🟡 Partial |  |  | WebDriver failed during Back. |
| 475 | [supabase.com](https://supabase.com) | 🟡 Partial |  |  | Both reached the same URL via “Docs”. Back restored the original URL in Browser. |
| 476 | [firebase.google.com](https://firebase.google.com) | 🟡 Partial |  |  | The Browser request timed out. A retry returned page data. Chromium returned page data. |
| 477 | [mongodb.com](https://mongodb.com) | 🟡 Partial |  |  | The Browser request timed out. A retry returned page data. Chromium returned page data. |
| 478 | [datadoghq.com](https://datadoghq.com) | 🟡 Partial |  |  | The Browser request timed out. A retry returned page data. Chromium returned page data. |
| 479 | [newrelic.com](https://newrelic.com) | 🟡 Partial |  |  | The Browser request timed out. On retry, JavaScript stopped in Browser. Chromium returned page data. |
| 480 | [sentry.io](https://sentry.io) | 🟡 Partial |  |  | Browser navigated via “Error Monitoring”. Back restored the original URL in Browser. |
| 481 | [grafana.com](https://grafana.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “Explore AI models”. Chromium navigated. |
| 482 | [kibana.elastic.co](https://kibana.elastic.co) | 🟡 Partial |  |  | Browser reported no live page. Chromium could not resolve the hostname. |
| 483 | [splunk.com](https://splunk.com) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 484 | [pagerduty.com](https://pagerduty.com) | 🟡 Partial |  |  | Only Chromium exposed a canvas. |
| 485 | [postman.com](https://postman.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “What's New”. |
| 486 | [swagger.io](https://swagger.io) | 🟡 Partial |  |  | Browser navigated via “Docs”. Back restored the original URL in Browser. |
| 487 | [github.com](https://github.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 488 | [gitlab.com](https://gitlab.com) | 🟡 Partial |  |  | Links 187 / 190. The Chromium interaction check failed. |
| 489 | [bitbucket.org](https://bitbucket.org) | 🟡 Partial |  |  | Links 61 / 64. |
| 490 | [dev.azure.com](https://dev.azure.com) | 🟡 Partial |  |  | Browser reported no live page. Chromium returned page data. |
| 491 | [docker.com](https://docker.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “Products”. Chromium navigated. |
| 492 | [hub.docker.com](https://hub.docker.com) | 🟡 Partial |  |  | Browser returned no body text. Chromium returned text. |
| 493 | [npmjs.com](https://npmjs.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 494 | [huggingface.co](https://huggingface.co) | 🟡 Partial |  |  | Both reached the same URL via “Docs”. Back restored the original URL in Browser. |
| 495 | [kaggle.com](https://kaggle.com) | 🟡 Partial |  |  | The title loaded but the application root stayed empty. [#1057](https://github.com/lucid-softworks/browser/issues/1057) |
| 496 | [colab.research.google.com](https://colab.research.google.com) | 🟡 Partial |  |  | Links 2 / 2. |
| 497 | [replit.com](https://replit.com) | 🟡 Partial |  |  | Links 98 / 100. The Chromium interaction check failed. |
| 498 | [codesandbox.io](https://codesandbox.io) | 🟡 Partial |  |  | Both reached the same URL via “Features”. Back restored the original URL in Browser. |
| 499 | [stackblitz.com](https://stackblitz.com) | 🟡 Partial |  |  | Links 26 / 26. |
| 500 | [stackblitz.com](https://stackblitz.com) | 🟡 Partial |  |  | **MINI-BOSS** WebContainers running Node.js inside the browser via WebAssembly, SharedArrayBuffer, and Service Workers. **Sweep** · Both returned landing page content. WebContainers execution was unverified. |

## Tier 6

**Social Media, Infinite Scroll & Virtualized DOMs**

IntersectionObserver, DOM node recycling, WebSockets, inline video autoplay, and complex CSS Grid/Flexbox.

| # | Website | Status | Load (ms) | First render (ms) | Notes |
| ---: | --- | --- | ---: | ---: | --- |
| 501 | [facebook.com](https://facebook.com) | 🟡 Partial |  |  | Only Chromium exposed a canvas. |
| 502 | [instagram.com](https://instagram.com) | 🟡 Partial |  |  | Instagram stalled on its splash screen. [#1058](https://github.com/lucid-softworks/browser/issues/1058) |
| 503 | [threads.net](https://threads.net) | 🟡 Partial |  |  | The signed-out feed stayed blank. [#1058](https://github.com/lucid-softworks/browser/issues/1058) |
| 504 | [x.com](https://x.com) | 🟡 Partial |  |  | Links 20 / 17. Navigation was recorded only in Chromium. |
| 505 | [bsky.app](https://bsky.app) | 🟡 Partial |  |  | Links 0 / 13. |
| 506 | [mastodon.social](https://mastodon.social) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 507 | [reddit.com](https://reddit.com) | 🟡 Partial |  |  | Browser returned no body text. Chromium returned text. |
| 508 | [old.reddit.com](https://old.reddit.com) | 🟡 Partial |  |  | Browser returned no body text. Chromium returned text. |
| 509 | [linkedin.com](https://linkedin.com) | 🟡 Partial |  |  | Browser navigated via “Games”. Back restored the original URL in Browser. |
| 510 | [pinterest.com](https://pinterest.com) | 🟡 Partial |  |  | Browser returned no body text. Chromium returned text. |
| 511 | [tumblr.com](https://tumblr.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “Explore”. |
| 512 | [tiktok.com](https://tiktok.com) | 🟡 Partial |  |  | Only Chromium exposed a canvas. |
| 513 | [snapchat.com](https://snapchat.com) | 🟡 Partial |  |  | Browser navigated via the selected link. Back restored the original URL in Browser. |
| 514 | [web.snapchat.com](https://web.snapchat.com) | 🟡 Partial |  |  | Links 1 / 117. Navigation was recorded only in Chromium. |
| 515 | [quora.com](https://quora.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 516 | [medium.com](https://medium.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 517 | [substack.com](https://substack.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “Culture”. Chromium navigated. |
| 518 | [patreon.com](https://patreon.com) | 🟡 Partial |  |  | Links 169 / 169. |
| 519 | [ko-fi.com](https://ko-fi.com) | 🟡 Partial |  |  | Both reached the same URL via “How it works”. Back restored the original URL in Browser. |
| 520 | [buymeacoffee.com](https://buymeacoffee.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 521 | [kickstarter.com](https://kickstarter.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 522 | [indiegogo.com](https://indiegogo.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 523 | [gofundme.com](https://gofundme.com) | 🟡 Partial |  |  | Both reached the same URL via “Search”. Back restored the original URL in Browser. |
| 524 | [goodreads.com](https://goodreads.com) | 🟡 Partial |  |  | Only Chromium exposed a canvas. |
| 525 | [letterboxd.com](https://letterboxd.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 526 | [rateyourmusic.com](https://rateyourmusic.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 527 | [discogs.com](https://discogs.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 528 | [last.fm](https://last.fm) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 529 | [genius.com](https://genius.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking the selected link. Chromium navigated. |
| 530 | [imdb.com](https://imdb.com) | 🟡 Partial |  |  | Browser returned a challenge page. |
| 531 | [rottentomatoes.com](https://rottentomatoes.com) | 🟡 Partial |  |  | The Browser request timed out. On retry, JavaScript stopped in Browser. Chromium returned page data. |
| 532 | [metacritic.com](https://metacritic.com) | 🟡 Partial |  |  | WebDriver failed while locating the link. |
| 533 | [myanimelist.net](https://myanimelist.net) | 🟡 Partial |  |  | The Browser request timed out. On retry, JavaScript stopped in Browser. Chromium returned page data. |
| 534 | [anilist.co](https://anilist.co) | 🟡 Partial |  |  | Browser navigated via “search”. |
| 535 | [vndb.org](https://vndb.org) | 🟡 Partial |  |  | WebDriver failed during the click or follow-up check. |
| 536 | [howlongtobeat.com](https://howlongtobeat.com) | 🟡 Partial |  |  | Browser navigated via “Games of 2026 ▸”. Back restored the original URL in Browser. |
| 537 | [backloggd.com](https://backloggd.com) | 🟡 Partial |  |  | Browser navigated via “Games”. Back restored the original URL in Browser. |
| 538 | [boardgamegeek.com](https://boardgamegeek.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 539 | [strava.com](https://strava.com) | 🟡 Partial |  |  | WebDriver failed during the click or follow-up check. |
| 540 | [alltrails.com](https://alltrails.com) | 🟡 Partial |  |  | Links 1 / 135. The Chromium interaction check failed. |
| 541 | [komoot.com](https://komoot.com) | 🟡 Partial |  |  | Browser navigated via “Features”. Back restored the original URL in Browser. |
| 542 | [untappd.com](https://untappd.com) | 🟡 Partial |  |  | Links 28 / 28. |
| 543 | [vivino.com](https://vivino.com) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 544 | [yelp.com](https://yelp.com) | 🟡 Partial |  |  | Links 0 / 0. |
| 545 | [tripadvisor.com](https://tripadvisor.com) | 🟡 Partial |  |  | Browser returned no body text. Chromium returned text. |
| 546 | [foursquare.com](https://foursquare.com) | 🟡 Partial |  |  | The Browser request timed out. On retry, JavaScript stopped in Browser. Chromium returned page data. |
| 547 | [nextdoor.com](https://nextdoor.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “Get started”. |
| 548 | [meetup.com](https://meetup.com) | 🟡 Partial |  |  | Links 86 / 116. Navigation was recorded only in Chromium. |
| 549 | [couchsurfing.com](https://couchsurfing.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 550 | [airbnb.com](https://airbnb.com) | 🟡 Partial |  |  | Browser returned no body text. Chromium returned text. |
| 551 | [vrbo.com](https://vrbo.com) | 🟡 Partial |  |  | Links 1 / 49. The Chromium interaction check failed. |
| 552 | [booking.com](https://booking.com) | 🟡 Partial |  |  | Browser returned a challenge page. |
| 553 | [expedia.com](https://expedia.com) | 🟡 Partial |  |  | Links 1 / 51. Navigation was recorded only in Chromium. |
| 554 | [hotels.com](https://hotels.com) | 🟡 Partial |  |  | Links 1 / 48. The Chromium interaction check failed. |
| 555 | [agoda.com](https://agoda.com) | 🟡 Partial |  |  | The Browser request timed out. On retry, JavaScript stopped in Browser. Chromium returned page data. |
| 556 | [kayak.com](https://kayak.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 557 | [skyscanner.com](https://skyscanner.com) | 🟡 Partial |  |  | Browser returned no body text. Chromium returned text. |
| 558 | [google.com/travel/flights](https://google.com/travel/flights) | 🟡 Partial |  |  | Links 93 / 4. |
| 559 | [rome2rio.com](https://rome2rio.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 560 | [zillow.com](https://zillow.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 561 | [redfin.com](https://redfin.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 562 | [realtor.com](https://realtor.com) | 🟡 Partial |  |  | Links 2 / 2. |
| 563 | [trulia.com](https://trulia.com) | 🟡 Partial |  |  | Links 255 / 0. |
| 564 | [apartments.com](https://apartments.com) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 565 | [rightmove.co.uk](https://rightmove.co.uk) | 🟡 Partial |  |  | Browser returned no body text. Chromium returned text. |
| 566 | [zoopla.co.uk](https://zoopla.co.uk) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 567 | [glassdoor.com](https://glassdoor.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 568 | [indeed.com](https://indeed.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 569 | [monster.com](https://monster.com) | 🟡 Partial |  |  | Links 174 / 0. |
| 570 | [ziprecruiter.com](https://ziprecruiter.com) | 🟡 Partial |  |  | Links 41 / 41. |
| 571 | [wellfound.com](https://wellfound.com) | 🟡 Partial |  |  | Both reached the same URL via “For companies”. Back restored the original URL in Browser. |
| 572 | [upwork.com](https://upwork.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 573 | [fiverr.com](https://fiverr.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 574 | [freelancer.com](https://freelancer.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 575 | [behance.net](https://behance.net) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 576 | [dribbble.com](https://dribbble.com) | 🟡 Partial |  |  | Browser returned a challenge page. |
| 577 | [deviantart.com](https://deviantart.com) | 🟡 Partial |  |  | Both reached the same URL via “Shop”. Back restored the original URL in Browser. |
| 578 | [artstation.com](https://artstation.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 579 | [flickr.com](https://flickr.com) | 🟡 Partial |  |  | Both reached the same URL via “Features”. Back restored the original URL in Browser. |
| 580 | [500px.com](https://500px.com) | 🟡 Partial |  |  | Browser navigated via “Quests”. |
| 581 | [unsplash.com](https://unsplash.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 582 | [pexels.com](https://pexels.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 583 | [imgur.com](https://imgur.com) | 🟡 Partial |  |  | Links 1 / 1. |
| 584 | [giphy.com](https://giphy.com) | 🟡 Partial |  |  | Both reached the same URL via “Stickers”. Back restored the original URL in Browser. |
| 585 | [tenor.com](https://tenor.com) | 🟡 Partial |  |  | Links 69 / 69. The Chromium interaction check failed. |
| 586 | [9gag.com](https://9gag.com) | 🟡 Partial |  |  | Only Chromium exposed a video element. |
| 587 | [knowyourmeme.com](https://knowyourmeme.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking the selected link. |
| 588 | [urbandictionary.com](https://urbandictionary.com) | 🟡 Partial |  |  | Browser returned no body text. Chromium returned text. |
| 589 | [stackoverflow.com](https://stackoverflow.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 590 | [stackexchange.com](https://stackexchange.com) | 🟡 Partial |  |  | Both reached the same URL via “Tour”. Back restored the original URL in Browser. |
| 591 | [superuser.com](https://superuser.com) | 🟡 Partial |  |  | WebDriver failed during the click or follow-up check. |
| 592 | [serverfault.com](https://serverfault.com) | 🟡 Partial |  |  | WebDriver failed during the click or follow-up check. |
| 593 | [askubuntu.com](https://askubuntu.com) | 🟡 Partial |  |  | WebDriver failed during the click or follow-up check. |
| 594 | [mathoverflow.net](https://mathoverflow.net) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 595 | [discourse.org](https://discourse.org) | 🟡 Partial |  |  | Both reached the same URL via “Features”. Back restored the original URL in Browser. |
| 596 | [meta.discourse.org](https://meta.discourse.org) | 🟡 Partial |  |  | Links 2 / 179. Navigation was recorded only in Chromium. |
| 597 | [lemmy.world](https://lemmy.world) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 598 | [kbin.social](https://kbin.social) | 🟡 Partial |  |  | Browser reported no live page. Chromium timed out. |
| 599 | [tinder.com](https://tinder.com) | 🟡 Partial |  |  | Links 0 / 45. Navigation was recorded only in Chromium. |
| 600 | [facebook.com](https://facebook.com) | 🟡 Partial |  |  | **MINI-BOSS** Extreme obfuscated CSS-in-JS, Relay GraphQL streaming, massive virtualized feeds, and real-time chat overlays. **Sweep** · Browser showed an error while Chromium offered sign-in. |

## Tier 7

**Mapping, GIS, Canvas 2D & Interactive Data Viz**

High-DPI Canvas 2D, WebGL tile rendering, multi-touch/wheel pointer events, SVG performance, and real-time data streams.

| # | Website | Status | Load (ms) | First render (ms) | Notes |
| ---: | --- | --- | ---: | ---: | --- |
| 601 | [maps.google.com](https://maps.google.com) | 🟡 Partial |  |  | Links 0 / 8. |
| 602 | [earth.google.com/web/](https://earth.google.com/web/) | 🟡 Partial |  |  | The Google Earth wordmark tiled across the screen instead of the globe. [#1059](https://github.com/lucid-softworks/browser/issues/1059) |
| 603 | [openstreetmap.org](https://openstreetmap.org) | 🟡 Partial |  |  | Links 33 / 42. Navigation was recorded only in Chromium. |
| 604 | [bing.com/maps](https://bing.com/maps) | 🟡 Partial |  |  | Only Chromium exposed a canvas. |
| 605 | [maps.apple.com](https://maps.apple.com) | 🟡 Partial |  |  | Browser navigated via “Search”. Back restored the original URL in Browser. |
| 606 | [mapbox.com](https://mapbox.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 607 | [leafletjs.com](https://leafletjs.com) | 🟡 Partial |  |  | Browser navigated via “Tutorials”. Back restored the original URL in Browser. |
| 608 | [openlayers.org](https://openlayers.org) | 🟡 Partial |  |  | Both reached the same URL via “Examples”. Back restored the original URL in Browser. |
| 609 | [arcgis.com](https://arcgis.com) | 🟡 Partial |  |  | Both reached the same URL via “Map”. Back restored the original URL in Browser. |
| 610 | [waze.com/live-map](https://waze.com/live-map) | 🟡 Partial |  |  | Links 14 / 14. |
| 611 | [here.com](https://here.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “Learn more”. |
| 612 | [tomtom.com](https://tomtom.com) | 🟡 Partial |  |  | Links 109 / 110. Navigation was recorded only in Chromium. |
| 613 | [flightradar24.com](https://flightradar24.com) | 🟡 Partial |  |  | Only Chromium exposed a canvas. |
| 614 | [flightaware.com](https://flightaware.com) | 🟡 Partial |  |  | Only Chromium exposed a canvas. |
| 615 | [adsbexchange.com](https://adsbexchange.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 616 | [marinetraffic.com](https://marinetraffic.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 617 | [vesselfinder.com](https://vesselfinder.com) | 🟡 Partial |  |  | Browser navigated via “Vessels”. Back restored the original URL in Browser. |
| 618 | [windy.com](https://windy.com) | 🟡 Partial |  |  | Only Chromium exposed a canvas. |
| 619 | [ventusky.com](https://ventusky.com) | 🟡 Partial |  |  | Both reached the same URL via “Forecast”. Back restored the original URL in Browser. |
| 620 | [earth.nullschool.net](https://earth.nullschool.net) | 🟡 Partial |  |  | Links 40 / 39. |
| 621 | [zoom.earth](https://zoom.earth) | 🟡 Partial |  |  | Only Chromium exposed a canvas. |
| 622 | [weather.com](https://weather.com) | 🟡 Partial |  |  | Browser returned page data. Chromium reported a network change. |
| 623 | [accuweather.com](https://accuweather.com) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 624 | [wunderground.com](https://wunderground.com) | 🟡 Partial |  |  | Links 74 / 74. The Chromium interaction check failed. |
| 625 | [darksky.net](https://darksky.net) | 🟡 Partial |  |  | Links 261 / 261. |
| 626 | [lightningmaps.org](https://lightningmaps.org) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “About”. |
| 627 | [blitzortung.org](https://blitzortung.org) | 🟡 Partial |  |  | Browser reported no live page. Chromium reported a TLS error. |
| 628 | [earthquake.usgs.gov/earthquakes/map/](https://earthquake.usgs.gov/earthquakes/map/) | 🟡 Partial |  |  | The earthquake map stayed blank. [#1060](https://github.com/lucid-softworks/browser/issues/1060) |
| 629 | [nasa.gov/eyes/](https://nasa.gov/eyes/) | 🟡 Partial |  |  | Both reached the same URL via “Games and Interactives”. Back restored the original URL in Browser. |
| 630 | [stellarium-web.org](https://stellarium-web.org) | 🟡 Partial |  |  | Browser navigated via “Products”. Back restored the original URL in Browser. |
| 631 | [heavens-above.com](https://heavens-above.com) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 632 | [n2yo.com](https://n2yo.com) | 🟡 Partial |  |  | WebDriver failed during Back. |
| 633 | [tradingview.com](https://tradingview.com) | 🟡 Partial |  |  | WebDriver failed during Back. |
| 634 | [finance.yahoo.com](https://finance.yahoo.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 635 | [finviz.com](https://finviz.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 636 | [coinmarketcap.com](https://coinmarketcap.com) | 🟡 Partial |  |  | WebDriver failed during the click or follow-up check. |
| 637 | [coingecko.com](https://coingecko.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 638 | [dexscreener.com](https://dexscreener.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 639 | [uniswap.org](https://uniswap.org) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 640 | [polymarket.com](https://polymarket.com) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 641 | [kalshi.com](https://kalshi.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 642 | [fred.stlouisfed.org](https://fred.stlouisfed.org) | 🟡 Partial |  |  | Browser reported no live page. Chromium returned page data. |
| 643 | [ourworldindata.org](https://ourworldindata.org) | 🟡 Partial |  |  | Both reached the same URL via “Democracy”. Back restored the original URL in Browser. |
| 644 | [gapminder.org](https://gapminder.org) | 🟡 Partial |  |  | Both reached the same URL via “About”. Back restored the original URL in Browser. |
| 645 | [observablehq.com](https://observablehq.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 646 | [d3js.org](https://d3js.org) | 🟡 Partial |  |  | Both reached the same URL via “Get started”. |
| 647 | [echarts.apache.org](https://echarts.apache.org) | 🟡 Partial |  |  | Both reached the same URL via “Examples”. Back restored the original URL in Browser. |
| 648 | [chartjs.org](https://chartjs.org) | 🟡 Partial |  |  | Both reached the same URL via “Get Started”. |
| 649 | [highcharts.com](https://highcharts.com) | 🟡 Partial |  |  | Browser navigated via “Products”. Back restored the original URL in Browser. |
| 650 | [plotly.com](https://plotly.com) | 🟡 Partial |  |  | Both reached the same URL via “Examples”. Back restored the original URL in Browser. |
| 651 | [desmos.com/calculator](https://desmos.com/calculator) | 🟡 Partial |  |  | Links 1 / 1. |
| 652 | [desmos.com/3d](https://desmos.com/3d) | 🟡 Partial |  |  | Links 2 / 1. |
| 653 | [geogebra.org/calculator](https://geogebra.org/calculator) | 🟡 Partial |  |  | Only Chromium exposed a canvas. |
| 654 | [wolframalpha.com](https://wolframalpha.com) | 🟡 Partial |  |  | Both reached the same URL via “Mathematics ›”. Back restored the original URL in Browser. |
| 655 | [symbolab.com](https://symbolab.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 656 | [mathway.com](https://mathway.com) | 🟡 Partial |  |  | WebDriver failed during Back. |
| 657 | [overleaf.com](https://overleaf.com) | 🟡 Partial |  |  | Both reached the same URL via “Templates”. Back restored the original URL in Browser. |
| 658 | [excalidraw.com](https://excalidraw.com) | 🟡 Partial |  |  | Links 3 / 3. |
| 659 | [tldraw.com](https://tldraw.com) | 🟡 Partial |  |  | Only Chromium exposed a canvas. |
| 660 | [draw.io](https://draw.io) | 🟡 Partial |  |  | The editor failed to load after redirecting to diagrams.net. [#1061](https://github.com/lucid-softworks/browser/issues/1061) |
| 661 | [lucidchart.com](https://lucidchart.com) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 662 | [miro.com](https://miro.com) | 🟡 Partial |  |  | The main container had zero height and the homepage stayed blank. [#1063](https://github.com/lucid-softworks/browser/issues/1063) |
| 663 | [mural.co](https://mural.co) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “Book a demo”. Chromium navigated. |
| 664 | [whimsical.com](https://whimsical.com) | 🟡 Partial |  |  | Links 92 / 92. The Chromium interaction check failed. |
| 665 | [figjam.com](https://figjam.com) | 🟡 Partial |  |  | Both reached the same URL via “Sample Page”. Back restored the original URL in Browser. |
| 666 | [canva.com](https://canva.com) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 667 | [photopea.com](https://photopea.com) | 🟡 Partial |  |  | Links 12 / 12. |
| 668 | [pixlr.com](https://pixlr.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “Pixlr Express”. |
| 669 | [vectr.com](https://vectr.com) | 🟡 Partial |  |  | Both reached the same URL via “About Vectr”. Back restored the original URL in Browser. |
| 670 | [kleki.com](https://kleki.com) | 🟡 Partial |  |  | The paint canvas and layer controls never appeared. [#1062](https://github.com/lucid-softworks/browser/issues/1062) |
| 671 | [magma.com](https://magma.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “Marketplace”. Chromium navigated. |
| 672 | [aggie.io](https://aggie.io) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “Marketplace”. Chromium navigated. |
| 673 | [piskelapp.com](https://piskelapp.com) | 🟡 Partial |  |  | Both reached the same URL via “start from scratch”. Back restored the original URL in Browser. |
| 674 | [lospec.com/pixel-editor](https://lospec.com/pixel-editor) | 🟡 Partial |  |  | Both reached the same URL via “Gallery”. Back restored the original URL in Browser. |
| 675 | [spline.design](https://spline.design) | 🟡 Partial |  |  | Both reached the same URL via “NewSpline 2.5”. Back restored the original URL in Browser. |
| 676 | [tinkercad.com](https://tinkercad.com) | 🟡 Partial |  |  | Links 53 / 56. Navigation was recorded only in Chromium. |
| 677 | [onshape.com](https://onshape.com) | 🟡 Partial |  |  | Both reached the same URL via “Why Onshape”. Back restored the original URL in Browser. |
| 678 | [sketchfab.com](https://sketchfab.com) | 🟡 Partial |  |  | Browser returned a challenge page. |
| 679 | [polyhaven.com](https://polyhaven.com) | 🟡 Partial |  |  | Both reached the same URL via “Gallery”. Back restored the original URL in Browser. |
| 680 | [mixamo.com](https://mixamo.com) | 🟡 Partial |  |  | Browser reported no live page. Chromium could not resolve the hostname. |
| 681 | [lottiefiles.com](https://lottiefiles.com) | 🟡 Partial |  |  | Browser returned no body text. Chromium returned text. |
| 682 | [rive.app](https://rive.app) | 🟡 Partial |  |  | The main container had zero height and the homepage stayed blank. [#1063](https://github.com/lucid-softworks/browser/issues/1063) |
| 683 | [codepen.io](https://codepen.io) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 684 | [jsfiddle.net](https://jsfiddle.net) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “Go PRO”. |
| 685 | [jsbin.com](https://jsbin.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 686 | [glitch.com](https://glitch.com) | 🟡 Partial |  |  | Both reached the same URL via “Search”. Back restored the original URL in Browser. |
| 687 | [shadertoy.com](https://shadertoy.com) | 🟡 Partial |  |  | Browser reported no live page. Chromium returned page data. |
| 688 | [glslsandbox.com](https://glslsandbox.com) | 🟡 Partial |  |  | Browser reported no live page. Chromium’s connection was refused. |
| 689 | [twigl.app](https://twigl.app) | 🟡 Partial |  |  | Links 2 / 2. |
| 690 | [p5js.org](https://p5js.org) | 🟡 Partial |  |  | Both reached the same URL via “Tutorials”. Back restored the original URL in Browser. |
| 691 | [editor.p5js.org](https://editor.p5js.org) | 🟡 Partial |  |  | Both reached the same URL via “Privacy Policy.”. |
| 692 | [openprocessing.org](https://openprocessing.org) | 🟡 Partial |  |  | Links 52 / 105. The Chromium interaction check failed. |
| 693 | [scratch.mit.edu](https://scratch.mit.edu) | 🟡 Partial |  |  | Links 74 / 74. Navigation was recorded only in Chromium. |
| 694 | [turbowarp.org](https://turbowarp.org) | 🟡 Partial |  |  | Browser returned no body text. Chromium returned text. |
| 695 | [snap.berkeley.edu](https://snap.berkeley.edu) | 🟡 Partial |  |  | Both reached the same URL via “Explore”. Back restored the original URL in Browser. |
| 696 | [makecode.microbit.org](https://makecode.microbit.org) | 🟡 Partial |  |  | Links 0 / 3. |
| 697 | [wokwi.com](https://wokwi.com) | 🟡 Partial |  |  | Both reached the same URL via “Pricing”. Back restored the original URL in Browser. |
| 698 | [falstad.com/circuit/](https://falstad.com/circuit/) | 🟡 Partial |  |  | Both reached the same URL via “Examples”. Back restored the original URL in Browser. |
| 699 | [circuitverse.org](https://circuitverse.org) | 🟡 Partial |  |  | Both reached the same URL via “Explore”. Back restored the original URL in Browser. |
| 700 | [earth.google.com/web/](https://earth.google.com/web/) | 🟡 Partial |  |  | **MINI-BOSS** Full 3D planetary WebGL/WASM streaming engine inside a browser tab. **Sweep** · The Google Earth wordmark tiled across the screen instead of the globe. [#1059](https://github.com/lucid-softworks/browser/issues/1059) |

## Tier 8

**Cloud Productivity, Rich Text Editors & Collaborative Apps**

`contenteditable` quirks, custom canvas text rendering, CRDTs, IndexedDB, Clipboard API, and offline Service Workers.

| # | Website | Status | Load (ms) | First render (ms) | Notes |
| ---: | --- | --- | ---: | ---: | --- |
| 701 | [docs.google.com](https://docs.google.com) | 🟡 Partial |  |  | Links 4 / 4. |
| 702 | [sheets.google.com](https://sheets.google.com) | 🟡 Partial |  |  | Links 4 / 4. |
| 703 | [slides.google.com](https://slides.google.com) | 🟡 Partial |  |  | Links 4 / 4. |
| 704 | [drive.google.com](https://drive.google.com) | 🟡 Partial |  |  | Links 4 / 794. |
| 705 | [mail.google.com](https://mail.google.com) | 🟡 Partial |  |  | Links 4 / 89. Navigation was recorded only in Chromium. |
| 706 | [calendar.google.com](https://calendar.google.com) | 🟡 Partial |  |  | Links 4 / 773. |
| 707 | [keep.google.com](https://keep.google.com) | 🟡 Partial |  |  | Links 4 / 4. |
| 708 | [photos.google.com](https://photos.google.com) | 🟡 Partial |  |  | Browser navigated via “Overview”. Back restored the original URL in Browser. |
| 709 | [contacts.google.com](https://contacts.google.com) | 🟡 Partial |  |  | Links 4 / 4. |
| 710 | [translate.google.com](https://translate.google.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 711 | [office.com](https://office.com) | 🟡 Partial |  |  | Links 207 / 206. |
| 712 | [word.office.com](https://word.office.com) | 🟡 Partial |  |  | The Office redirect ended on a splash screen. [#1064](https://github.com/lucid-softworks/browser/issues/1064) |
| 713 | [excel.office.com](https://excel.office.com) | 🟡 Partial |  |  | The Office redirect ended on a splash screen. [#1064](https://github.com/lucid-softworks/browser/issues/1064) |
| 714 | [powerpoint.office.com](https://powerpoint.office.com) | 🟡 Partial |  |  | The Office redirect ended on a splash screen. [#1064](https://github.com/lucid-softworks/browser/issues/1064) |
| 715 | [outlook.live.com](https://outlook.live.com) | 🟡 Partial |  |  | Links 0 / 108. |
| 716 | [outlook.office.com](https://outlook.office.com) | 🟡 Partial |  |  | Links 0 / 5. |
| 717 | [icloud.com/pages](https://icloud.com/pages) | 🟡 Partial |  |  | The redirect left only the iCloud header visible. [#1065](https://github.com/lucid-softworks/browser/issues/1065) |
| 718 | [icloud.com/numbers](https://icloud.com/numbers) | 🟡 Partial |  |  | The redirect left only the iCloud header visible. [#1065](https://github.com/lucid-softworks/browser/issues/1065) |
| 719 | [icloud.com/keynote](https://icloud.com/keynote) | 🟡 Partial |  |  | The redirect left only the iCloud header visible. [#1065](https://github.com/lucid-softworks/browser/issues/1065) |
| 720 | [proton.me](https://proton.me) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking the selected link. |
| 721 | [mail.proton.me](https://mail.proton.me) | 🟡 Partial |  |  | Links 3 / 6. |
| 722 | [tuta.com](https://tuta.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “Pricing”. Chromium navigated. |
| 723 | [fastmail.com](https://fastmail.com) | 🟡 Partial |  |  | Both reached the same URL via “Learn more”. Back restored the original URL in Browser. |
| 724 | [mail.yahoo.com](https://mail.yahoo.com) | 🟡 Partial |  |  | Links 5 / 5. |
| 725 | [zoho.com/mail](https://zoho.com/mail) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 726 | [zoho.com/docs](https://zoho.com/docs) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 727 | [cryptpad.fr](https://cryptpad.fr) | 🟡 Partial |  |  | Links 0 / 22. Navigation was recorded only in Chromium. |
| 728 | [nextcloud.com](https://nextcloud.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking the selected link. |
| 729 | [owncloud.com](https://owncloud.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 730 | [figma.com](https://figma.com) | 🟡 Partial |  |  | Both reached the same URL via “Pricing”. Back restored the original URL in Browser. |
| 731 | [framer.com](https://framer.com) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 732 | [webflow.com](https://webflow.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 733 | [wix.com](https://wix.com) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 734 | [squarespace.com](https://squarespace.com) | 🟡 Partial |  |  | WebDriver failed during the click or follow-up check. |
| 735 | [bubble.io](https://bubble.io) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 736 | [retool.com](https://retool.com) | 🟡 Partial |  |  | Both reached the same URL via “Book a demoBook a demo”. Back restored the original URL in Browser. |
| 737 | [appsmith.com](https://appsmith.com) | 🟡 Partial |  |  | Only Chromium exposed a video element. |
| 738 | [wordpress.com](https://wordpress.com) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 739 | [ghost.org](https://ghost.org) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 740 | [medium.com/new-story](https://medium.com/new-story) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 741 | [hackmd.io](https://hackmd.io) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 742 | [stackedit.io](https://stackedit.io) | 🟡 Partial |  |  | Both reached the same URL via “Start writing”. Back restored the original URL in Browser. |
| 743 | [dillinger.io](https://dillinger.io) | 🟡 Partial |  |  | Only Chromium exposed a canvas. |
| 744 | [obsidian.md](https://obsidian.md) | 🟡 Partial |  |  | Both reached the same URL via “Pricing”. Back restored the original URL in Browser. |
| 745 | [roamresearch.com](https://roamresearch.com) | 🟡 Partial |  |  | Links 10 / 10. |
| 746 | [logseq.com](https://logseq.com) | 🟡 Partial |  |  | The homepage showed only a solid background. [#1067](https://github.com/lucid-softworks/browser/issues/1067) |
| 747 | [craft.do](https://craft.do) | 🟡 Partial |  |  | Both reached the same URL via “Imagine”. Back restored the original URL in Browser. |
| 748 | [workflowy.com](https://workflowy.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 749 | [dynalist.io](https://dynalist.io) | 🟡 Partial |  |  | Browser navigated via “Live demo”. Back restored the original URL in Browser. |
| 750 | [todoist.com](https://todoist.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 751 | [ticktick.com](https://ticktick.com) | 🟡 Partial |  |  | Both reached the same URL via “Features”. Back restored the original URL in Browser. |
| 752 | [things.app](https://things.app) | 🟡 Partial |  |  | Both reached the same URL via “Features”. Back restored the original URL in Browser. |
| 753 | [any.do](https://any.do) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 754 | [habitica.com](https://habitica.com) | 🟡 Partial |  |  | Links 37 / 37. |
| 755 | [toggl.com](https://toggl.com) | 🟡 Partial |  |  | Links 273 / 273. Navigation was recorded only in Chromium. |
| 756 | [clockify.me](https://clockify.me) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 757 | [calendly.com](https://calendly.com) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 758 | [cal.com](https://cal.com) | 🟡 Partial |  |  | Both reached the same URL via “Enterprise”. Back restored the original URL in Browser. |
| 759 | [doodle.com](https://doodle.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “Learn More”. |
| 760 | [when2meet.com](https://when2meet.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “About When2meet”. |
| 761 | [typeform.com](https://typeform.com) | 🟡 Partial |  |  | WebDriver failed during Back. |
| 762 | [surveymonkey.com](https://surveymonkey.com) | 🟡 Partial |  |  | Links 212 / 212. |
| 763 | [forms.google.com](https://forms.google.com) | 🟡 Partial |  |  | Links 4 / 4. |
| 764 | [tally.so](https://tally.so) | 🟡 Partial |  |  | Both reached the same URL via “Pricing”. Back restored the original URL in Browser. |
| 765 | [jotform.com](https://jotform.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 766 | [airtable.com/app](https://airtable.com/app) | 🟡 Partial |  |  | Links 164 / 164. |
| 767 | [baserow.io](https://baserow.io) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 768 | [nocodb.com](https://nocodb.com) | 🟡 Partial |  |  | Both reached the same URL via “Pricing”. Back restored the original URL in Browser. |
| 769 | [grist.com](https://grist.com) | 🟡 Partial |  |  | Links 0 / 0. |
| 770 | [rows.com](https://rows.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking the selected link. |
| 771 | [quadratic.hq](https://quadratic.hq) | 🟡 Partial |  |  | Browser reported no live page. Chromium could not resolve the hostname. |
| 772 | [hex.tech](https://hex.tech) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 773 | [deepnote.com](https://deepnote.com) | 🟡 Partial |  |  | Links 103 / 103. Navigation was recorded only in Chromium. |
| 774 | [jupyter.org/try](https://jupyter.org/try) | 🟡 Partial |  |  | Both reached the same URL via “About”. Back restored the original URL in Browser. |
| 775 | [vscode.dev](https://vscode.dev) | 🟡 Partial |  |  | The editor stalled on its loading screen. [#1066](https://github.com/lucid-softworks/browser/issues/1066) |
| 776 | [github.dev](https://github.dev) | 🟡 Partial |  |  | The editor stalled on its loading screen. [#1066](https://github.com/lucid-softworks/browser/issues/1066) |
| 777 | [gitpod.io](https://gitpod.io) | 🟡 Partial |  |  | Links 6 / 6. |
| 778 | [idx.google.com](https://idx.google.com) | 🟡 Partial |  |  | Links 34 / 34. |
| 779 | [cursor.com](https://cursor.com) | 🟡 Partial |  |  | Both reached the same URL via “Cursor”. Back restored the original URL in Browser. |
| 780 | [chatgpt.com](https://chatgpt.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “New chat”. Chromium navigated. |
| 781 | [claude.ai](https://claude.ai) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 782 | [gemini.google.com](https://gemini.google.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 783 | [perplexity.ai](https://perplexity.ai) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 784 | [poe.com](https://poe.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 785 | [character.ai](https://character.ai) | 🟡 Partial |  |  | Only Chromium exposed a video element. |
| 786 | [midjourney.com](https://midjourney.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 787 | [leonardo.ai](https://leonardo.ai) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 788 | [runwayml.com](https://runwayml.com) | 🟡 Partial |  |  | Links 248 / 309. The Chromium interaction check failed. |
| 789 | [suno.com](https://suno.com) | 🟡 Partial |  |  | Browser navigated via “Careers”. Back restored the original URL in Browser. |
| 790 | [udio.com](https://udio.com) | 🟡 Partial |  |  | Browser returned no body text. Chromium returned text. |
| 791 | [elevenlabs.io](https://elevenlabs.io) | 🟡 Partial |  |  | Browser navigated via “Enterprise”. Back restored the original URL in Browser. |
| 792 | [descript.com](https://descript.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “Features”. |
| 793 | [kapwing.com](https://kapwing.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking the selected link. |
| 794 | [clipchamp.com](https://clipchamp.com) | 🟡 Partial |  |  | Links 158 / 158. |
| 795 | [veed.io](https://veed.io) | 🟡 Partial |  |  | Browser navigated via “Ads & templates”. Back restored the original URL in Browser. |
| 796 | [wevideo.com](https://wevideo.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “Customer Stories”. |
| 797 | [soundtrap.com](https://soundtrap.com) | 🟡 Partial |  |  | Both reached the same URL via “Features”. Back restored the original URL in Browser. |
| 798 | [bandlab.com](https://bandlab.com) | 🟡 Partial |  |  | Links 33 / 57. Navigation was recorded only in Chromium. |
| 799 | [audiotool.com](https://audiotool.com) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 800 | [figma.com](https://figma.com) | 🟡 Partial |  |  | **MINI-BOSS** Custom C++/WASM 2D/WebGL rendering engine, multiplayer CRDT sync, and complex keyboard/pointer capture. **Sweep** · Both opened Pricing. Collaborative editing was unverified. |

## Tier 9

**WebGL, WebGPU, WebAssembly & Browser Games**

WebGL2, WebGPU, WASM SIMD/Threads, WebAudio API, Pointer Lock API, Gamepad API, and 60+ FPS frame pacing.

| # | Website | Status | Load (ms) | First render (ms) | Notes |
| ---: | --- | --- | ---: | ---: | --- |
| 801 | [threejs.org/examples/](https://threejs.org/examples/) | 🟡 Partial |  |  | Browser navigated via “three.js”. Back restored the original URL in Browser. |
| 802 | [babylonjs.com](https://babylonjs.com) | 🟡 Partial |  |  | Links 88 / 88. |
| 803 | [playcanvas.com](https://playcanvas.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “Games”. |
| 804 | [aframe.io](https://aframe.io) | 🟡 Partial |  |  | Browser navigated via “Docs”. Back restored the original URL in Browser. |
| 805 | [webgpu.github.io/webgpu-samples/](https://webgpu.github.io/webgpu-samples/) | 🟡 Partial |  |  | Both reached the same URL via “helloTriangle”. |
| 806 | [madebyevan.com/webgl-water/](https://madebyevan.com/webgl-water/) | 🟡 Partial |  |  | Browser navigated via “Evan Wallace”. Back restored the original URL in Browser. |
| 807 | [slowroads.io](https://slowroads.io) | 🟡 Partial |  |  | Links 46 / 46. |
| 808 | [bruno-simon.com](https://bruno-simon.com) | 🟡 Partial |  |  | Links 19 / 19. |
| 809 | [neal.fun](https://neal.fun) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 810 | [neal.fun/infinite-craft/](https://neal.fun/infinite-craft/) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 811 | [poki.com](https://poki.com) | 🟡 Partial |  |  | Browser navigated via “Chess Pro”. Back restored the original URL in Browser. |
| 812 | [crazygames.com](https://crazygames.com) | 🟡 Partial |  |  | Browser navigated via “Hot Games”. Back restored the original URL in Browser. |
| 813 | [itch.io](https://itch.io) | 🟡 Partial |  |  | Both reached the same URL via “Browse Games”. Back restored the original URL in Browser. |
| 814 | [newgrounds.com](https://newgrounds.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 815 | [kongregate.com](https://kongregate.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 816 | [armor-games.com](https://armor-games.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 817 | [miniclip.com](https://miniclip.com) | 🟡 Partial |  |  | Both reached the same URL via “Games”. |
| 818 | [coolmathgames.com](https://coolmathgames.com) | 🟡 Partial |  |  | Browser navigated via “Strategy”. Back restored the original URL in Browser. |
| 819 | [krunker.io](https://krunker.io) | 🟡 Partial |  |  | Links 3 / 3. |
| 820 | [shellshock.io](https://shellshock.io) | 🟡 Partial |  |  | The progress screen never reached the game menu. [#1068](https://github.com/lucid-softworks/browser/issues/1068) |
| 821 | [venge.io](https://venge.io) | 🟡 Partial |  |  | Links 3 / 6. |
| 822 | [ev.io](https://ev.io) | 🟡 Partial |  |  | Links 21 / 21. |
| 823 | [1v1.lol](https://1v1.lol) | 🟡 Partial |  |  | Browser reported no live page. Chromium could not resolve the hostname. |
| 824 | [slither.io](https://slither.io) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 825 | [agar.io](https://agar.io) | 🟡 Partial |  |  | Links 5 / 1,480. |
| 826 | [diep.io](https://diep.io) | 🟡 Partial |  |  | A black canvas appeared without the game mode selector. [#1069](https://github.com/lucid-softworks/browser/issues/1069) |
| 827 | [arras.io](https://arras.io) | 🟡 Partial |  |  | Only Chromium exposed a canvas. |
| 828 | [surviv.io](https://surviv.io) | 🟡 Partial |  |  | Links 27 / 27. |
| 829 | [zombsroyale.io](https://zombsroyale.io) | 🟡 Partial |  |  | Links 0 / 0. |
| 830 | [moomoo.io](https://moomoo.io) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 831 | [paper-io.com](https://paper-io.com) | 🟡 Partial |  |  | Browser returned no body text. Chromium returned text. |
| 832 | [hole-io.com](https://hole-io.com) | 🟡 Partial |  |  | Browser returned no body text. Chromium returned text. |
| 833 | [skribbl.io](https://skribbl.io) | 🟡 Partial |  |  | Links 6 / 1,481. |
| 834 | [garticphone.com](https://garticphone.com) | 🟡 Partial |  |  | Only Chromium exposed a video element. |
| 835 | [codenames.game](https://codenames.game) | 🟡 Partial |  |  | Links 10 / 23. |
| 836 | [colonist.io](https://colonist.io) | 🟡 Partial |  |  | Only Chromium exposed a canvas. |
| 837 | [boardgamearena.com](https://boardgamearena.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 838 | [lichess.org](https://lichess.org) | 🟡 Partial |  |  | Links 105 / 105. The Chromium interaction check failed. |
| 839 | [chess.com](https://chess.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “Play”. Chromium navigated. |
| 840 | [online-go.com](https://online-go.com) | 🟡 Partial |  |  | The spinner never gave way to Play and Learn. [#1070](https://github.com/lucid-softworks/browser/issues/1070) |
| 841 | [tetris.com/play-tetris](https://tetris.com/play-tetris) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 842 | [tetr.io](https://tetr.io) | 🟡 Partial |  |  | Links 32 / 32. The Chromium interaction check failed. |
| 843 | [jstris.jezevec10.com](https://jstris.jezevec10.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 844 | [oshawa.io](https://oshawa.io) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 845 | [geoguessr.com](https://geoguessr.com) | 🟡 Partial |  |  | Links 21 / 23. The Chromium interaction check failed. |
| 846 | [openguessr.com](https://openguessr.com) | 🟡 Partial |  |  | Links 27 / 865. |
| 847 | [wordle.nytimes.com](https://wordle.nytimes.com) | 🟡 Partial |  |  | Browser reported no live page. Chromium could not resolve the hostname. |
| 848 | [context.o](https://context.o) | 🟡 Partial |  |  | Browser reported no live page. Chromium could not resolve the hostname. |
| 849 | [redactle.net](https://redactle.net) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 850 | [cookieclicker.ee](https://cookieclicker.ee) | 🟡 Partial |  |  | Links 690 / 687. The Chromium interaction check failed. |
| 851 | [orteil.dashnet.org/cookieclicker/](https://orteil.dashnet.org/cookieclicker/) | 🟡 Partial |  |  | Links 658 / 658. |
| 852 | [universalpaperclips.com](https://universalpaperclips.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 853 | [adarkroom.doublespeakgames.com](https://adarkroom.doublespeakgames.com) | 🟡 Partial |  |  | Links 1 / 1. |
| 854 | [candybox2.github.io](https://candybox2.github.io) | 🟡 Partial |  |  | Links 6 / 6. |
| 855 | [trimps.github.io](https://trimps.github.io) | 🟡 Partial |  |  | Links 0 / 0. |
| 856 | [kittensgame.com](https://kittensgame.com) | 🟡 Partial |  |  | The game stayed on the loading screen. [#1071](https://github.com/lucid-softworks/browser/issues/1071) |
| 857 | [melvoridle.com](https://melvoridle.com) | 🟡 Partial |  |  | Links 10 / 10. |
| 858 | [runescape.com](https://runescape.com) | 🟡 Partial |  |  | Browser returned no body text. Chromium returned text. |
| 859 | [oldschool.runescape.com](https://oldschool.runescape.com) | 🟡 Partial |  |  | Browser navigated via “World Select”. Back restored the original URL in Browser. |
| 860 | [habbo.com](https://habbo.com) | 🟡 Partial |  |  | Links 58 / 61. The Chromium interaction check failed. |
| 861 | [clubpenguinlegacy.com](https://clubpenguinlegacy.com) | 🟡 Partial |  |  | Browser reported no live page. Chromium could not resolve the hostname. |
| 862 | [roblox.com](https://roblox.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 863 | [classic.minecraft.net](https://classic.minecraft.net) | 🟡 Partial |  |  | Only Chromium exposed a canvas. |
| 864 | [eaglercraft.com](https://eaglercraft.com) | 🟡 Partial |  |  | Both reached the same URL via “News”. Back restored the original URL in Browser. |
| 865 | [dos.zone](https://dos.zone) | 🟡 Partial |  |  | Links 242 / 242. |
| 866 | [js-dos.com](https://js-dos.com) | 🟡 Partial |  |  | Links 47 / 18. Navigation was recorded only in Chromium. |
| 867 | [archive.org/details/softwarelibrary_msdos_games](https://archive.org/details/softwarelibrary_msdos_games) | 🟡 Partial |  |  | Links 0 / 0. |
| 868 | [emulatorjs.org](https://emulatorjs.org) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “Documentation”. Chromium navigated. |
| 869 | [webrcade.com](https://webrcade.com) | 🟡 Partial |  |  | Links 31 / 31. |
| 870 | [ruffle.rs/demo/](https://ruffle.rs/demo/) | 🟡 Partial |  |  | The demo showed a black viewport without the file or sample selectors. [#1072](https://github.com/lucid-softworks/browser/issues/1072) |
| 871 | [copy.sh/v86/](https://copy.sh/v86/) | 🟡 Partial |  |  | Links 115 / 115. Navigation was recorded only in Chromium. |
| 872 | [bellard.org/jslinux/](https://bellard.org/jslinux/) | 🟡 Partial |  |  | Both reached the same URL via “News”. Back restored the original URL in Browser. |
| 873 | [webvm.io](https://webvm.io) | 🟡 Partial |  |  | The sidebar appeared but the terminal stayed black. [#1073](https://github.com/lucid-softworks/browser/issues/1073) |
| 874 | [daedalos.com](https://daedalos.com) | 🟡 Partial |  |  | Browser reported no live page. Chromium reported a TLS error. |
| 875 | [windows93.net](https://windows93.net) | 🟡 Partial |  |  | Links 0 / 0. |
| 876 | [poolsuite.net](https://poolsuite.net) | 🟡 Partial |  |  | The player interface never appeared. [#1074](https://github.com/lucid-softworks/browser/issues/1074) |
| 877 | [chrome.google.com/webstore](https://chrome.google.com/webstore) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 878 | [musiclab.chromeexperiments.com](https://musiclab.chromeexperiments.com) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “About”. Chromium navigated. |
| 879 | [learningmusic.ableton.com](https://learningmusic.ableton.com) | 🟡 Partial |  |  | Links 92 / 92. |
| 880 | [learningsynths.ableton.com](https://learningsynths.ableton.com) | 🟡 Partial |  |  | Links 1 / 77. |
| 881 | [beepbox.co](https://beepbox.co) | 🟡 Partial |  |  | Links 8 / 9. |
| 882 | [jummb.us](https://jummb.us) | 🟡 Partial |  |  | Only Chromium exposed a canvas. |
| 883 | [onlinesequencer.net](https://onlinesequencer.net) | 🟡 Partial |  |  | Only Chromium exposed a canvas. |
| 884 | [strudel.cc](https://strudel.cc) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “learn”. Chromium navigated. |
| 885 | [tidalcycles.org](https://tidalcycles.org) | 🟡 Partial |  |  | Both reached the same URL via “Documentation”. |
| 886 | [hydra.ojack.xyz](https://hydra.ojack.xyz) | 🟡 Partial |  |  | Links 9 / 9. |
| 887 | [patatap.com](https://patatap.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 888 | [incredibox.com](https://incredibox.com) | 🟡 Partial |  |  | Both reached the same URL via “Demo”. Back restored the original URL in Browser. |
| 889 | [radio.garden](https://radio.garden) | 🟡 Partial |  |  | Only Chromium exposed a canvas. |
| 890 | [driveandlisten.herokuapp.com](https://driveandlisten.herokuapp.com) | 🟡 Partial |  |  | Links 0 / 0. |
| 891 | [window-swap.com](https://window-swap.com) | 🟡 Partial |  |  | Links 19 / 19. The Chromium interaction check failed. |
| 892 | [mynoise.net](https://mynoise.net) | 🟡 Partial |  |  | The Browser URL stayed unchanged after clicking “The Catalog”. Chromium navigated. |
| 893 | [asoftmurmur.com](https://asoftmurmur.com) | 🟡 Partial |  |  | Both reached the same URL via “About”. Back restored the original URL in Browser. |
| 894 | [rainymood.com](https://rainymood.com) | 🟡 Partial |  |  | Links 115 / 115. The Chromium interaction check failed. |
| 895 | [fast.com](https://fast.com) | 🟡 Partial |  |  | Links 38 / 38. |
| 896 | [speedtest.net](https://speedtest.net) | 🟡 Partial |  |  | Links 81 / 84. The Chromium interaction check failed. |
| 897 | [waveform.com/tools/bufferbloat](https://waveform.com/tools/bufferbloat) | 🟡 Partial |  |  | Both reached the same URL via “Contact”. Back restored the original URL in Browser. |
| 898 | [browserbench.org/Speedometer3.0/](https://browserbench.org/Speedometer3.0/) | 🟡 Partial |  |  | Both reached the same URL via “About Speedometer”. Back restored the original URL in Browser. |
| 899 | [browserbench.org/JetStream/](https://browserbench.org/JetStream/) | 🟡 Partial |  |  | Both reached the same URL via “JetStream 3.0”. Back restored the original URL in Browser. |
| 900 | [copy.sh/v86/](https://copy.sh/v86/) | 🟡 Partial |  |  | **MINI-BOSS** Full x86 CPU emulator running Linux/Windows in real-time via WebAssembly JIT compilation. **Sweep** · The Buildroot profile stayed on configuration. Chromium reached the Linux serial console. [#1075](https://github.com/lucid-softworks/browser/issues/1075) |

## Tier 10

**Real-Time Comms, DRM Streaming & The Final Bosses**

WebRTC (audio/video/data channels), Media Source Extensions (MSE), Encrypted Media Extensions (EME/Widevine), Shadow DOM, Custom Elements, and hardware-accelerated video decoding.

| # | Website | Status | Load (ms) | First render (ms) | Notes |
| ---: | --- | --- | ---: | ---: | --- |
| 901 | [web.whatsapp.com](https://web.whatsapp.com) | 🟡 Partial |  |  | Only Chromium exposed a canvas. |
| 902 | [web.telegram.org](https://web.telegram.org) | 🟡 Partial |  |  | Browser returned no body text. Chromium returned text. |
| 903 | [discord.com/app](https://discord.com/app) | 🟡 Partial |  |  | Only Chromium exposed a canvas. |
| 904 | [app.slack.com](https://app.slack.com) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 905 | [teams.microsoft.com](https://teams.microsoft.com) | 🟡 Partial |  |  | Teams stalled before Microsoft sign-in. [#1076](https://github.com/lucid-softworks/browser/issues/1076) |
| 906 | [meet.google.com](https://meet.google.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 907 | [zoom.us/wc](https://zoom.us/wc) | 🟡 Partial |  |  | Links 1 / 1. |
| 908 | [webex.com](https://webex.com) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 909 | [jitsi.org](https://jitsi.org) | 🟡 Partial |  |  | Both reached the same URL via “About”. Back restored the original URL in Browser. |
| 910 | [meet.jit.si](https://meet.jit.si) | 🟡 Partial |  |  | Browser returned no body text. Chromium returned text. |
| 911 | [whereby.com](https://whereby.com) | 🟡 Partial |  |  | The homepage stayed blank with a zero-height main container. [#1078](https://github.com/lucid-softworks/browser/issues/1078) |
| 912 | [gather.town](https://gather.town) | 🟡 Partial |  |  | Only Chromium exposed a video element. |
| 913 | [spatial.io](https://spatial.io) | 🟡 Partial |  |  | Only Chromium exposed a canvas. |
| 914 | [vdo.ninja](https://vdo.ninja) | 🟡 Partial |  |  | Only Chromium exposed a video element. |
| 915 | [streamyard.com](https://streamyard.com) | 🟡 Partial |  |  | Both reached the same URL via “Contact”. Back restored the original URL in Browser. |
| 916 | [restream.io](https://restream.io) | 🟡 Partial |  |  | Both reached the same URL via “About”. Back restored the original URL in Browser. |
| 917 | [riverside.fm](https://riverside.fm) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 918 | [zencastr.com](https://zencastr.com) | 🟡 Partial |  |  | Both reached the same URL via “AI Philosophy”. Back restored the original URL in Browser. |
| 919 | [loom.com](https://loom.com) | 🟡 Partial |  |  | Links 24 / 88. Navigation was recorded only in Chromium. |
| 920 | [element.io](https://element.io) | 🟡 Partial |  |  | Both reached the same URL via “Blog”. Back restored the original URL in Browser. |
| 921 | [app.element.io](https://app.element.io) | 🟡 Partial |  |  | The welcome screen never appeared. [#1077](https://github.com/lucid-softworks/browser/issues/1077) |
| 922 | [mattermost.com](https://mattermost.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 923 | [rocket.chat](https://rocket.chat) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 924 | [zulip.com](https://zulip.com) | 🟡 Partial |  |  | Links 169 / 169. The Chromium interaction check failed. |
| 925 | [guilded.gg](https://guilded.gg) | 🟡 Partial |  |  | Browser returned no body text. Chromium returned text. |
| 926 | [revolt.chat](https://revolt.chat) | 🟡 Partial |  |  | Both reached the same URL via “Blog”. Back restored the original URL in Browser. |
| 927 | [messenger.com](https://messenger.com) | 🟡 Partial |  |  | Links 1 / 65. The Chromium interaction check failed. |
| 928 | [chat.google.com](https://chat.google.com) | 🟡 Partial |  |  | Links 4 / 811. |
| 929 | [voice.google.com](https://voice.google.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 930 | [skype.com](https://skype.com) | 🟡 Partial |  |  | Links 12 / 12. |
| 931 | [open.spotify.com](https://open.spotify.com) | 🟡 Partial |  |  | Links 0 / 325. Navigation was recorded only in Chromium. |
| 932 | [music.apple.com](https://music.apple.com) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 933 | [music.youtube.com](https://music.youtube.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 934 | [music.amazon.com](https://music.amazon.com) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 935 | [tidal.com](https://tidal.com) | 🟡 Partial |  |  | Links 0 / 0. |
| 936 | [deezer.com](https://deezer.com) | 🟡 Partial |  |  | Links 81 / 82. The Chromium interaction check failed. |
| 937 | [soundcloud.com](https://soundcloud.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 938 | [bandcamp.com](https://bandcamp.com) | 🟡 Partial |  |  | Links 160 / 192. The Chromium interaction check failed. |
| 939 | [mixcloud.com](https://mixcloud.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 940 | [pandora.com](https://pandora.com) | 🟡 Partial |  |  | Both reached the same URL via “About”. Back restored the original URL in Browser. |
| 941 | [iheart.com](https://iheart.com) | 🟡 Partial |  |  | Links 0 / 0. |
| 942 | [tunein.com](https://tunein.com) | 🟡 Partial |  |  | Both reached the same URL via “News & Talk”. Back restored the original URL in Browser. |
| 943 | [audible.com](https://audible.com) | 🟡 Partial |  |  | Browser returned no body text. Chromium returned text. |
| 944 | [pocketcasts.com](https://pocketcasts.com) | 🟡 Partial |  |  | Browser returned no body text. Chromium returned text. |
| 945 | [overcast.fm](https://overcast.fm) | 🟡 Partial |  |  | Both reached the same URL via “Podcaster Info”. Back restored the original URL in Browser. |
| 946 | [netflix.com](https://netflix.com) | 🟡 Partial |  |  | Links 22 / 30. |
| 947 | [disneyplus.com](https://disneyplus.com) | 🟡 Partial |  |  | Links 0 / 50. |
| 948 | [hulu.com](https://hulu.com) | 🟡 Partial |  |  | Links 0 / 46. |
| 949 | [max.com](https://max.com) | 🟡 Partial |  |  | Links 39 / 43. The Chromium interaction check failed. |
| 950 | [primevideo.com](https://primevideo.com) | 🟡 Partial |  |  | WebDriver failed during Back. |
| 951 | [tv.apple.com](https://tv.apple.com) | 🟡 Partial |  |  | Links 428 / 210. |
| 952 | [peacocktv.com](https://peacocktv.com) | 🟡 Partial |  |  | Links 1 / 1. |
| 953 | [paramountplus.com](https://paramountplus.com) | 🟡 Partial |  |  | Links 42 / 43. |
| 954 | [discoveryplus.com](https://discoveryplus.com) | 🟡 Partial |  |  | Browser showed an access or server error. |
| 955 | [espn.com/watch](https://espn.com/watch) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 956 | [dazn.com](https://dazn.com) | 🟡 Partial |  |  | Browser returned no body text. Chromium returned text. |
| 957 | [fubo.tv](https://fubo.tv) | 🟡 Partial |  |  | Links 1 / 1. |
| 958 | [sling.com](https://sling.com) | 🟡 Partial |  |  | Links 1 / 1. |
| 959 | [tv.youtube.com](https://tv.youtube.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 960 | [crunchyroll.com](https://crunchyroll.com) | 🟡 Partial |  |  | Links 189 / 13. Navigation was recorded only in Chromium. |
| 961 | [hidive.com](https://hidive.com) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 962 | [mubi.com](https://mubi.com) | 🟡 Partial |  |  | Only Chromium exposed a video element. |
| 963 | [criterionchannel.com](https://criterionchannel.com) | 🟡 Partial |  |  | Links 23 / 27. The Chromium interaction check failed. |
| 964 | [shudder.com](https://shudder.com) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 965 | [britbox.com](https://britbox.com) | 🟡 Partial |  |  | Links 7 / 9. |
| 966 | [acorn.tv](https://acorn.tv) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 967 | [curiositystream.com](https://curiositystream.com) | 🟡 Partial |  |  | Links 26 / 28. |
| 968 | [nebula.tv](https://nebula.tv) | 🟡 Partial |  |  | Only Chromium exposed a video element. |
| 969 | [dropout.tv](https://dropout.tv) | 🟡 Partial |  |  | Links 81 / 84. The Chromium interaction check failed. |
| 970 | [floatplane.com](https://floatplane.com) | 🟡 Partial |  |  | Browser returned no body text. Chromium returned text. |
| 971 | [tubitv.com](https://tubitv.com) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 972 | [pluto.tv](https://pluto.tv) | 🟡 Partial |  |  | Links 151 / 182. The Chromium interaction check failed. |
| 973 | [plex.tv](https://plex.tv) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 974 | [app.plex.tv](https://app.plex.tv) | 🟡 Partial |  |  | Links 68 / 69. |
| 975 | [vimeo.com](https://vimeo.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 976 | [dailymotion.com](https://dailymotion.com) | 🟡 Partial |  |  | The video feed never appeared. [#1081](https://github.com/lucid-softworks/browser/issues/1081) |
| 977 | [rumble.com](https://rumble.com) | 🟡 Partial |  |  | Browser showed a verification prompt. |
| 978 | [odysee.com](https://odysee.com) | 🟡 Partial |  |  | The application container stayed empty. [#1082](https://github.com/lucid-softworks/browser/issues/1082) |
| 979 | [peertube.tv](https://peertube.tv) | 🟡 Partial |  |  | Links 10 / 119. Navigation was recorded only in Chromium. |
| 980 | [kick.com](https://kick.com) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 981 | [trovo.live](https://trovo.live) | 🟡 Partial |  |  | Browser reported no live page. Chromium could not resolve the hostname. |
| 982 | [dl.live](https://dl.live) | 🟡 Partial |  |  | Browser reported no live page. Chromium could not resolve the hostname. |
| 983 | [afreecatv.com](https://afreecatv.com) | 🟡 Partial |  |  | Browser returned no body text. Chromium returned text. |
| 984 | [chzzk.naver.com](https://chzzk.naver.com) | 🟡 Partial |  |  | The Browser request timed out. Chromium returned page data. |
| 985 | [twitch.tv](https://twitch.tv) | 🟡 Partial |  |  | Placeholders remained instead of the player and navigation. Playback and chat were blocked. [#1079](https://github.com/lucid-softworks/browser/issues/1079) |
| 986 | [xbox.com/play](https://xbox.com/play) | 🟡 Partial |  |  | Browser returned no body text. Chromium returned text. |
| 987 | [play.geforcenow.com](https://play.geforcenow.com) | 🟡 Partial |  |  | The NVIDIA splash screen never reached the startup prompt. [#1083](https://github.com/lucid-softworks/browser/issues/1083) |
| 988 | [luna.amazon.com](https://luna.amazon.com) | 🟡 Partial |  |  | Browser returned no body text. Chromium returned text. |
| 989 | [parsec.app](https://parsec.app) | 🟡 Partial |  |  | Both reached the same URL via “Pricing”. Back restored the original URL in Browser. |
| 990 | [shadow.tech](https://shadow.tech) | 🟡 Partial |  |  | Links 117 / 117. The Chromium interaction check failed. |
| 991 | [moonlight-stream.org](https://moonlight-stream.org) | 🟡 Partial |  |  | Links 66 / 66. |
| 992 | [stadia.google.com](https://stadia.google.com) | 🟡 Partial |  |  | Historical Boss **Sweep** · Links 5 / 5. |
| 993 | [store.google.com](https://store.google.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 994 | [cloud.google.com](https://cloud.google.com) | 🟡 Partial |  |  | JavaScript stopped in Browser. Chromium returned page data. |
| 995 | [studio.youtube.com](https://studio.youtube.com) | 🟡 Partial |  |  | Links 4 / 4. |
| 996 | [kids.youtube.com](https://kids.youtube.com) | 🟡 Partial |  |  | Links 89 / 89. |
| 997 | [shorts.youtube.com](https://shorts.youtube.com) | 🟡 Partial |  |  | Browser reported no live page. Chromium could not resolve the hostname. |
| 998 | [twitch.tv](https://twitch.tv) | 🟡 Partial |  |  | **PENULTIMATE BOSS** Low-latency HLS/MSE video, extreme WebSocket chat DOM thrashing, animated emotes, and heavy React state. **Sweep** · Placeholders remained instead of the player and navigation. Playback and chat were blocked. [#1079](https://github.com/lucid-softworks/browser/issues/1079) |
| 999 | [netflix.com](https://netflix.com) | 🟡 Partial |  |  | **CO-FINAL BOSS** Strict EME/Widevine DRM, adaptive 4K HDR MSE streaming, custom subtitle rendering, and hardware-accelerated compositing. **Sweep** · The UK homepage omitted the heading and email form. DRM playback was unverified. [#1080](https://github.com/lucid-softworks/browser/issues/1080) |
| 1000 | [youtube.com](https://youtube.com) | 🟡 Partial |  |  | **THE FINAL BOSS** Polymer/Lit Web Components, deep Shadow DOM trees, Custom Elements, Media Source Extensions (MSE), EME/DRM, AV1/VP9/H.264 hardware decoding, massive JavaScript bundles, live chat DOM thrashing, Service Workers, Ambient Mode canvas blur, and relentless SPA navigation. Earlier homepage checks did not verify playback or live chat. **Sweep** · JavaScript stopped on both Browser attempts. Chromium showed the signed-out homepage. [#509](https://github.com/lucid-softworks/browser/issues/509) |

## Tier 11

**Native Web3 TLDs & Decentralized Protocols**

Enter each target as shown. Record the resolver or gateway used and whether the browser resolved the name or URI natively. For ENS, check the `contenthash` multicodec prefix and any wildcard or CCIP-Read lookup. For IPFS, check that root-relative assets load and that different CIDs have separate origins.

| # | Website | Status | Load (ms) | First render (ms) | Notes |
| ---: | --- | --- | ---: | ---: | --- |
| 1001 | [vitalik.eth](https://vitalik.eth) | ⚪ Untested |  |  | Check ENS `contenthash` resolution. |
| 1002 | [ens.eth](https://ens.eth) | ⚪ Untested |  |  | Check ENS `contenthash` resolution. |
| 1003 | [uniswap.eth](https://uniswap.eth) | ⚪ Untested |  |  | Check ENS `contenthash` resolution. |
| 1004 | [aave.eth](https://aave.eth) | ⚪ Untested |  |  | Check ENS `contenthash` resolution. |
| 1005 | [compound.eth](https://compound.eth) | ⚪ Untested |  |  | Check ENS `contenthash` resolution. |
| 1006 | [makerdao.eth](https://makerdao.eth) | ⚪ Untested |  |  | Check ENS `contenthash` resolution. |
| 1007 | [curve.eth](https://curve.eth) | ⚪ Untested |  |  | Check ENS `contenthash` resolution. |
| 1008 | [balancer.fi.eth](https://balancer.fi.eth) | ⚪ Untested |  |  | Check ENS `contenthash` resolution. |
| 1009 | [sushi.eth](https://sushi.eth) | ⚪ Untested |  |  | Check ENS `contenthash` resolution. |
| 1010 | [1inch.eth](https://1inch.eth) | ⚪ Untested |  |  | Check ENS `contenthash` resolution. |
| 1011 | [gitcoin.eth](https://gitcoin.eth) | ⚪ Untested |  |  | Check ENS `contenthash` resolution. |
| 1012 | [rotki.eth](https://rotki.eth) | ⚪ Untested |  |  | Check ENS `contenthash` resolution. |
| 1013 | [planetable.eth](https://planetable.eth) | ⚪ Untested |  |  | Check ENS `contenthash` resolution. |
| 1014 | [esteroids.eth](https://esteroids.eth) | ⚪ Untested |  |  | Check ENS `contenthash` resolution. |
| 1015 | [almonit.eth](https://almonit.eth) | ⚪ Untested |  |  | Check ENS `contenthash` resolution. |
| 1016 | [brantly.eth](https://brantly.eth) | ⚪ Untested |  |  | Check ENS `contenthash` resolution. |
| 1017 | [nick.eth](https://nick.eth) | ⚪ Untested |  |  | Check ENS `contenthash` resolution. |
| 1018 | [ricmoo.eth](https://ricmoo.eth) | ⚪ Untested |  |  | Check ENS `contenthash` resolution. |
| 1019 | [pooltogether.eth](https://pooltogether.eth) | ⚪ Untested |  |  | Check ENS `contenthash` resolution. |
| 1020 | [synthetix.eth](https://synthetix.eth) | ⚪ Untested |  |  | Check ENS `contenthash` resolution. |
| 1021 | [yearn.eth](https://yearn.eth) | ⚪ Untested |  |  | Check ENS `contenthash` resolution. |
| 1022 | [nexusmutual.eth](https://nexusmutual.eth) | ⚪ Untested |  |  | Check ENS `contenthash` resolution. |
| 1023 | [tornado.eth](https://tornado.eth) | ⚪ Untested |  |  | Check ENS `contenthash` resolution. |
| 1024 | [snapshot.eth](https://snapshot.eth) | ⚪ Untested |  |  | Check ENS `contenthash` resolution. |
| 1025 | [eth.limo](https://eth.limo) | ⚪ Untested |  |  | Check the ENS gateway homepage over HTTPS. |
| 1026 | [brad.crypto](https://brad.crypto) | ⚪ Untested |  |  | Check the Unstoppable Domains IPFS record or URL redirect. |
| 1027 | [sandy.crypto](https://sandy.crypto) | ⚪ Untested |  |  | Check the Unstoppable Domains IPFS record or URL redirect. |
| 1028 | [matt.crypto](https://matt.crypto) | ⚪ Untested |  |  | Check the Unstoppable Domains IPFS record or URL redirect. |
| 1029 | [ud.crypto](https://ud.crypto) | ⚪ Untested |  |  | Check the Unstoppable Domains IPFS record or URL redirect. |
| 1030 | [unstoppable.crypto](https://unstoppable.crypto) | ⚪ Untested |  |  | Check the Unstoppable Domains IPFS record or URL redirect. |
| 1031 | [pomelo.crypto](https://pomelo.crypto) | ⚪ Untested |  |  | Check the Unstoppable Domains IPFS record or URL redirect. |
| 1032 | [myeth.crypto](https://myeth.crypto) | ⚪ Untested |  |  | Check the Unstoppable Domains IPFS record or URL redirect. |
| 1033 | [wallet.crypto](https://wallet.crypto) | ⚪ Untested |  |  | Check the Unstoppable Domains IPFS record or URL redirect. |
| 1034 | [defi.crypto](https://defi.crypto) | ⚪ Untested |  |  | Check the Unstoppable Domains IPFS record or URL redirect. |
| 1035 | [nft.crypto](https://nft.crypto) | ⚪ Untested |  |  | Check the Unstoppable Domains IPFS record or URL redirect. |
| 1036 | [web3.x](https://web3.x) | ⚪ Untested |  |  | Check the Unstoppable Domains IPFS record or URL redirect. |
| 1037 | [metaverses.nft](https://metaverses.nft) | ⚪ Untested |  |  | Check the Unstoppable Domains IPFS record or URL redirect. |
| 1038 | [gaming.wallet](https://gaming.wallet) | ⚪ Untested |  |  | Check the Unstoppable Domains IPFS record or URL redirect. |
| 1039 | [polygon.polygon](https://polygon.polygon) | ⚪ Untested |  |  | Check the Unstoppable Domains IPFS record or URL redirect. |
| 1040 | [satoshi.bitcoin](https://satoshi.bitcoin) | ⚪ Untested |  |  | Check the Unstoppable Domains IPFS record or URL redirect. |
| 1041 | [kava.crypto](https://kava.crypto) | ⚪ Untested |  |  | Check the Unstoppable Domains IPFS record or URL redirect. |
| 1042 | [chainlink.crypto](https://chainlink.crypto) | ⚪ Untested |  |  | Check the Unstoppable Domains IPFS record or URL redirect. |
| 1043 | [brave.crypto](https://brave.crypto) | ⚪ Untested |  |  | Check the Unstoppable Domains IPFS record or URL redirect. |
| 1044 | [opera.crypto](https://opera.crypto) | ⚪ Untested |  |  | Check the Unstoppable Domains IPFS record or URL redirect. |
| 1045 | [cloudflare.crypto](https://cloudflare.crypto) | ⚪ Untested |  |  | Check the Unstoppable Domains IPFS record or URL redirect. |
| 1046 | [bonfida.sol](https://bonfida.sol) | ⚪ Untested |  |  | Check Solana Name Service IPFS, Arweave or URL records. |
| 1047 | [toly.sol](https://toly.sol) | ⚪ Untested |  |  | Check Solana Name Service IPFS, Arweave or URL records. |
| 1048 | [solana.sol](https://solana.sol) | ⚪ Untested |  |  | Check Solana Name Service IPFS, Arweave or URL records. |
| 1049 | [jupiter.sol](https://jupiter.sol) | ⚪ Untested |  |  | Check Solana Name Service IPFS, Arweave or URL records. |
| 1050 | [raydium.sol](https://raydium.sol) | ⚪ Untested |  |  | Check Solana Name Service IPFS, Arweave or URL records. |
| 1051 | [phantom.sol](https://phantom.sol) | ⚪ Untested |  |  | Check Solana Name Service IPFS, Arweave or URL records. |
| 1052 | [magic-eden.sol](https://magic-eden.sol) | ⚪ Untested |  |  | Check Solana Name Service IPFS, Arweave or URL records. |
| 1053 | [tensor.sol](https://tensor.sol) | ⚪ Untested |  |  | Check Solana Name Service IPFS, Arweave or URL records. |
| 1054 | [drift.sol](https://drift.sol) | ⚪ Untested |  |  | Check Solana Name Service IPFS, Arweave or URL records. |
| 1055 | [marinade.sol](https://marinade.sol) | ⚪ Untested |  |  | Check Solana Name Service IPFS, Arweave or URL records. |
| 1056 | [jito.sol](https://jito.sol) | ⚪ Untested |  |  | Check Solana Name Service IPFS, Arweave or URL records. |
| 1057 | [helius.sol](https://helius.sol) | ⚪ Untested |  |  | Check Solana Name Service IPFS, Arweave or URL records. |
| 1058 | [backpack.sol](https://backpack.sol) | ⚪ Untested |  |  | Check Solana Name Service IPFS, Arweave or URL records. |
| 1059 | [step.sol](https://step.sol) | ⚪ Untested |  |  | Check Solana Name Service IPFS, Arweave or URL records. |
| 1060 | [orca.sol](https://orca.sol) | ⚪ Untested |  |  | Check Solana Name Service IPFS, Arweave or URL records. |
| 1061 | [welcome.nb/](https://welcome.nb/) | ⚪ Untested |  |  | Check Handshake resolution and DANE validation against DNSSEC-signed TLSA records. |
| 1062 | [proofofconcept/](https://proofofconcept/) | ⚪ Untested |  |  | Check Handshake resolution and DANE validation against DNSSEC-signed TLSA records. |
| 1063 | [alphasec/](https://alphasec/) | ⚪ Untested |  |  | Check Handshake resolution and DANE validation against DNSSEC-signed TLSA records. |
| 1064 | [sinpapeles/](https://sinpapeles/) | ⚪ Untested |  |  | Check Handshake resolution and DANE validation against DNSSEC-signed TLSA records. |
| 1065 | [impervious/](https://impervious/) | ⚪ Untested |  |  | Check Handshake resolution and DANE validation against DNSSEC-signed TLSA records. |
| 1066 | [namebase/](https://namebase/) | ⚪ Untested |  |  | Check Handshake resolution and DANE validation against DNSSEC-signed TLSA records. |
| 1067 | [bobwallet/](https://bobwallet/) | ⚪ Untested |  |  | Check Handshake resolution and DANE validation against DNSSEC-signed TLSA records. |
| 1068 | [niami/](https://niami/) | ⚪ Untested |  |  | Check Handshake resolution and DANE validation against DNSSEC-signed TLSA records. |
| 1069 | [shake/](https://shake/) | ⚪ Untested |  |  | Check Handshake resolution and DANE validation against DNSSEC-signed TLSA records. |
| 1070 | [hns/](https://hns/) | ⚪ Untested |  |  | Check Handshake resolution and DANE validation against DNSSEC-signed TLSA records. |
| 1071 | [dweb/](https://dweb/) | ⚪ Untested |  |  | Check Handshake resolution and DANE validation against DNSSEC-signed TLSA records. |
| 1072 | [p2p/](https://p2p/) | ⚪ Untested |  |  | Check Handshake resolution and DANE validation against DNSSEC-signed TLSA records. |
| 1073 | [decentralized/](https://decentralized/) | ⚪ Untested |  |  | Check Handshake resolution and DANE validation against DNSSEC-signed TLSA records. |
| 1074 | [sovereign/](https://sovereign/) | ⚪ Untested |  |  | Check Handshake resolution and DANE validation against DNSSEC-signed TLSA records. |
| 1075 | [root/](https://root/) | ⚪ Untested |  |  | Check Handshake resolution and DANE validation against DNSSEC-signed TLSA records. |
| 1076 | [ipfs://bafybeiemxf5abjwjbikoz4mc3a3dla6ual3jsgpdr4cjr3oz3evfyavhwq/wiki/Vincent_van_Gogh.html](ipfs://bafybeiemxf5abjwjbikoz4mc3a3dla6ual3jsgpdr4cjr3oz3evfyavhwq/wiki/Vincent_van_Gogh.html) | ⚪ Untested |  |  | Open the Vincent van Gogh article by CIDv1 and follow a relative link. |
| 1077 | [ipfs://QmXoypizjW3WknFiJnKLwHCnL72vedxjQkDDP1mXWo6uco/wiki/](ipfs://QmXoypizjW3WknFiJnKLwHCnL72vedxjQkDDP1mXWo6uco/wiki/) | ⚪ Untested |  |  | Open the CIDv0 wiki path with its trailing slash. |
| 1078 | [ipfs://bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi](ipfs://bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi) | ⚪ Untested |  |  | Check CIDv1 retrieval and content integrity. |
| 1079 | [ipfs://bafybeihkoviema7g3gxyt6la7vd5ho32ictqbilu3wnlo3rs7ewhnp7lly](ipfs://bafybeihkoviema7g3gxyt6la7vd5ho32ictqbilu3wnlo3rs7ewhnp7lly) | ⚪ Untested |  |  | Check CIDv1 retrieval and content integrity. |
| 1080 | [ipns://docs.ipfs.tech](ipns://docs.ipfs.tech) | ⚪ Untested |  |  | Follow DNSLink records through any nested IPNS names. |
| 1081 | [ipns://en.wikipedia-on-ipfs.org](ipns://en.wikipedia-on-ipfs.org) | ⚪ Untested |  |  | Follow DNSLink records through any nested IPNS names. |
| 1082 | [ipns://vitalik.eth](ipns://vitalik.eth) | ⚪ Untested |  |  | Compare IPNS navigation with the corresponding ENS name. |
| 1083 | [ipns://uniswap.eth](ipns://uniswap.eth) | ⚪ Untested |  |  | Compare IPNS navigation with the corresponding ENS name. |
| 1084 | [ar://bNbA3TEQVL60xlgpscixruntBvZhf7p546s-2-6_x28](ar://bNbA3TEQVL60xlgpscixruntBvZhf7p546s-2-6_x28) | ⚪ Untested |  |  | Load the Arweave transaction by ID. |
| 1085 | [ar://f-6-9-4-2-0-arweave-permacast-app](ar://f-6-9-4-2-0-arweave-permacast-app) | ⚪ Untested |  |  | Check error handling for a short Arweave transaction ID. |
| 1086 | [bzz://65571288a7846266693954399722316370003995479109359333000181515218](bzz://65571288a7846266693954399722316370003995479109359333000181515218) | ⚪ Untested |  |  | Check Swarm retrieval and chunk verification. |
