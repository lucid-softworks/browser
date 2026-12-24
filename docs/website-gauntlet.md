# Website gauntlet

Track desktop compatibility across 1,000 numbered website checks. The list preserves the original order, including repeated sites with different tasks.

| Status | Entries | Meaning |
| --- | ---: | --- |
| ✅ 100% passing | 3 | All checks for this entry passed on the main branch. |
| 🟡 Partial | 79 | Testing started, but a problem, access restriction or missing check prevents a full pass. |
| ⚪ Untested | 918 | No recorded test of this entry yet. |

## How to update the table

Compare the page with Chromium at the same desktop viewport. Check visible content, layout, navigation and the site’s main interactions. Include any challenge listed for that entry. A homepage screenshot alone cannot establish a full pass.

Update the row and totals together. For a full pass, record the tested commit and the actions verified in the notes. Link open issues for failures and retest fixes after they merge. The [WebDriver smoke suite](site-compatibility.md) covers a smaller set of repeatable journeys.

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

## Tier 1

**Legacy HTML, Quirks Mode & Massive Static DOMs**

HTML5 parser error recovery, Quirks Mode, table layouts, gigantic DOM trees, and non-standard markup.

| # | Website | Status | Notes |
| ---: | --- | --- | --- |
| 1 | [example.com](https://example.com) | ✅ 100% passing | [65420ab6](https://github.com/lucid-softworks/browser/commit/65420ab6) · Verified the desktop layout and all six languages with Noto CJK available. Checked the title, followed Learn more to IANA and returned with Back. |
| 2 | [info.cern.ch](http://info.cern.ch/) | ✅ 100% passing | [fd2ba319](https://github.com/lucid-softworks/browser/commit/fd2ba319) · Compared all four destinations with Chromium and verified Back from each, including CERN’s own 404 for the history link. In the simulator, wheel input left the prompt in place and entering 1 opened What is Hypertext? |
| 3 | [motherfuckingwebsite.com](https://motherfuckingwebsite.com) | ✅ 100% passing | [fd2ba319](https://github.com/lucid-softworks/browser/commit/fd2ba319) · Compared the title, headings, list and closing quote with Chromium at 1280 × 900. Both reported a 1,204 px document height. Scrolled to the end and back to the top. |
| 4 | [textfiles.com](https://textfiles.com) | 🟡 Partial | — |
| 5 | [craigslist.org](https://craigslist.org) | 🟡 Partial | — |
| 6 | [news.ycombinator.com](https://news.ycombinator.com) | 🟡 Partial | Front page rendered. |
| 7 | [lobste.rs](https://lobste.rs) | 🟡 Partial | Front page rendered. |
| 8 | [slashdot.org](https://slashdot.org) | 🟡 Partial | A story opened. |
| 9 | [drudgereport.com](https://drudgereport.com) | 🟡 Partial | Headlines rendered. |
| 10 | [berkshirehathaway.com](https://berkshirehathaway.com) | 🟡 Partial | Reports opened. |
| 11 | [spacejam.com/1996](https://spacejam.com/1996) | 🟡 Partial | Press Box opened. |
| 12 | [lingeries.com](https://lingeries.com) | 🟡 Partial | The initial request failed. |
| 13 | [lingscars.com](https://lingscars.com) | 🟡 Partial | A car listing opened. |
| 14 | [arngren.net](https://arngren.net) | 🟡 Partial | A product page opened. |
| 15 | [yvettesbridalformal.p1r8.net](https://yvettesbridalformal.p1r8.net) | 🟡 Partial | The tuxedo page opened. |
| 16 | [suzannecollinsbooks.com](https://suzannecollinsbooks.com) | 🟡 Partial | The www homepage loaded on retry. |
| 17 | [pennyjuice.com](https://pennyjuice.com) | 🟡 Partial | The initial request failed. |
| 18 | [pacificnorthwesttreeoctopus.com](https://pacificnorthwesttreeoctopus.com) | 🟡 Partial | The FAQ opened on the alternate host zapatopi.net. |
| 19 | [zombo.com](https://zombo.com) | 🟡 Partial | The loading screen appeared. |
| 20 | [homestarrunner.com](https://homestarrunner.com) | 🟡 Partial | Toons opened. |
| 21 | [neocities.org](https://neocities.org) | 🟡 Partial | Browse opened. |
| 22 | [geocities.ws](https://geocities.ws) | 🟡 Partial | The site showed a placeholder page. |
| 23 | [angelfire.com](https://angelfire.com) | 🟡 Partial | The initial request failed. |
| 24 | [tripod.com](https://tripod.com) | 🟡 Partial | The initial request failed. |
| 25 | [w3.org](https://w3.org) | 🟡 Partial | About opened. |
| 26 | [ietf.org](https://ietf.org) | 🟡 Partial | A meeting page opened. |
| 27 | [rfc-editor.org](https://rfc-editor.org) | 🟡 Partial | The homepage loaded. |
| 28 | [gnu.org](https://gnu.org) | 🟡 Partial | Software opened. |
| 29 | [kernel.org](https://kernel.org) | 🟡 Partial | FAQ opened. |
| 30 | [apache.org](https://apache.org) | 🟡 Partial | Projects opened. |
| 31 | [debian.org](https://debian.org) | 🟡 Partial | Why Debian opened. |
| 32 | [archlinux.org](https://archlinux.org) | 🟡 Partial | Package Search opened. |
| 33 | [gentoo.org](https://gentoo.org) | 🟡 Partial | Getting Started opened. |
| 34 | [freebsd.org](https://freebsd.org) | 🟡 Partial | About opened. |
| 35 | [openbsd.org](https://openbsd.org) | 🟡 Partial | FAQ opened. |
| 36 | [netbsd.org](https://netbsd.org) | 🟡 Partial | Recent Changes opened. |
| 37 | [slackware.com](https://slackware.com) | 🟡 Partial | The information page opened. |
| 38 | [linuxfromscratch.org](https://linuxfromscratch.org) | 🟡 Partial | The LFS project homepage opened. |
| 39 | [distrowatch.com](https://distrowatch.com) | 🟡 Partial | Scripts reached the execution deadline. |
| 40 | [sourceforge.net](https://sourceforge.net) | 🟡 Partial | Scripts reached the execution deadline. |
| 41 | [savannah.gnu.org](https://savannah.gnu.org) | 🟡 Partial | Hosting requirements opened. |
| 42 | [cpan.org](https://cpan.org) | 🟡 Partial | The Perl module list opened. |
| 43 | [pypi.org](https://pypi.org) | 🟡 Partial | Search returned a verification challenge. |
| 44 | [rubygems.org](https://rubygems.org) | 🟡 Partial | Explore opened. |
| 45 | [crates.io](https://crates.io) | 🟡 Partial | The registry homepage loaded. |
| 46 | [pkg.go.dev](https://pkg.go.dev) | 🟡 Partial | Search Help opened. |
| 47 | [docs.python.org](https://docs.python.org) | 🟡 Partial | The Python tutorial opened. |
| 48 | [cppreference.com](https://cppreference.com) | 🟡 Partial | The C++ reference opened. |
| 49 | [cplusplus.com](https://cplusplus.com) | 🟡 Partial | Scripts reached the execution deadline. |
| 50 | [php.net](https://php.net) | 🟡 Partial | Documentation opened. |
| 51 | [perl.org](https://perl.org) | 🟡 Partial | Learn Perl opened. |
| 52 | [lua.org](https://lua.org) | 🟡 Partial | Getting Started opened. |
| 53 | [haskell.org](https://haskell.org) | 🟡 Partial | Documentation opened. |
| 54 | [erlang.org](https://erlang.org) | 🟡 Partial | Documentation opened. |
| 55 | [elixir-lang.org](https://elixir-lang.org) | 🟡 Partial | The homepage loaded. |
| 56 | [ocaml.org](https://ocaml.org) | 🟡 Partial | Why OCaml opened. |
| 57 | [racket-lang.org](https://racket-lang.org) | 🟡 Partial | Documentation opened. Logo overlaps the code sample. [#919](https://github.com/lucid-softworks/browser/issues/919) |
| 58 | [fortran-lang.org](https://fortran-lang.org) | 🟡 Partial | Learn opened. The logo now renders at 48 × 48 px. |
| 59 | [sqlite.org](https://sqlite.org) | 🟡 Partial | Documentation opened. Navigation is cramped. [#916](https://github.com/lucid-softworks/browser/issues/916) |
| 60 | [postgresql.org](https://postgresql.org) | 🟡 Partial | Documentation opened. The buttons share a row and [#943](https://github.com/lucid-softworks/browser/pull/943) restores the header shading. |
| 61 | [mysql.com](https://mysql.com) | 🟡 Partial | Access denied with HTTP 403. [#922](https://github.com/lucid-softworks/browser/issues/922) |
| 62 | [mariadb.org](https://mariadb.org) | 🟡 Partial | Scripts timed out before download navigation. [#918](https://github.com/lucid-softworks/browser/issues/918) |
| 63 | [redis.io](https://redis.io) | 🟡 Partial | Slow first paint and long event loop delays. [#930](https://github.com/lucid-softworks/browser/issues/930) |
| 64 | [nginx.org](https://nginx.org) | 🟡 Partial | Documentation opened. |
| 65 | [haproxy.org](https://haproxy.org) | 🟡 Partial | The collapsed sidebar blocks navigation. [#926](https://github.com/lucid-softworks/browser/issues/926) |
| 66 | [curl.se](https://curl.se) | 🟡 Partial | The logo reserves too much vertical space. [#927](https://github.com/lucid-softworks/browser/issues/927) |
| 67 | [openssl.org](https://openssl.org) | 🟡 Partial | FAQ opened. The mission statement overflows. [#928](https://github.com/lucid-softworks/browser/issues/928) [#929](https://github.com/lucid-softworks/browser/issues/929) |
| 68 | [openssh.com](https://openssh.com) | 🟡 Partial | Manuals opened. |
| 69 | [git-scm.com](https://git-scm.com) | 🟡 Partial | Reference opened. The header logo has zero width. [#934](https://github.com/lucid-softworks/browser/issues/934) |
| 70 | [mercurial-scm.org](https://mercurial-scm.org) | 🟡 Partial | Guide opened. Quick Start examples show all lines after [#938](https://github.com/lucid-softworks/browser/pull/938). |
| 71 | [vim.org](https://vim.org) | 🟡 Partial | The bare hostname failed DNS resolution. Documentation opened on [www.vim.org](https://www.vim.org/). |
| 72 | [neovim.io](https://neovim.io) | 🟡 Partial | Documentation opened. |
| 73 | [emacs.org](https://emacs.org) | 🟡 Partial | The homepage and download page opened on retry. |
| 74 | [tmux.github.io](https://tmux.github.io) | 🟡 Partial | The redirect and Getting Started link worked after [#936](https://github.com/lucid-softworks/browser/pull/936). |
| 75 | [ffmpeg.org](https://ffmpeg.org) | 🟡 Partial | Documentation opened. The Download button height matched Chromium in [#945](https://github.com/lucid-softworks/browser/pull/945). |
| 76 | [imagemagick.org](https://imagemagick.org) | 🟡 Partial | Scripts timed out before Tools navigation. [#942](https://github.com/lucid-softworks/browser/issues/942) |
| 77 | [blender.org](https://blender.org) | 🟡 Partial | HTTP 403 in Browser. Chromium showed a verification prompt. |
| 78 | [gimp.org](https://gimp.org) | 🟡 Partial | Docs opened. [#943](https://github.com/lucid-softworks/browser/pull/943) restored contrast. The tagline overlaps navigation. [#947](https://github.com/lucid-softworks/browser/issues/947) |
| 79 | [inkscape.org](https://inkscape.org) | 🟡 Partial | About opened. The banner overlaps the navigation. [#946](https://github.com/lucid-softworks/browser/issues/946) |
| 80 | [audacityteam.org](https://audacityteam.org) | 🟡 Partial | Features opened in a local build with the stacking fix. [#944](https://github.com/lucid-softworks/browser/pull/944) |
| 81 | [videolan.org](https://videolan.org) | ⚪ Untested | — |
| 82 | [archive.org](https://archive.org) | ⚪ Untested | — |
| 83 | [gutenberg.org](https://gutenberg.org) | ⚪ Untested | — |
| 84 | [wikisource.org](https://wikisource.org) | ⚪ Untested | — |
| 85 | [wiktionary.org](https://wiktionary.org) | ⚪ Untested | — |
| 86 | [wikibooks.org](https://wikibooks.org) | ⚪ Untested | — |
| 87 | [wikiquote.org](https://wikiquote.org) | ⚪ Untested | — |
| 88 | [wikiversity.org](https://wikiversity.org) | ⚪ Untested | — |
| 89 | [wikivoyage.org](https://wikivoyage.org) | ⚪ Untested | — |
| 90 | [mediawiki.org](https://mediawiki.org) | ⚪ Untested | — |
| 91 | [wikipedia.org](https://wikipedia.org) | 🟡 Partial | Earlier desktop checks covered the search portal. |
| 92 | [en.wikipedia.org/wiki/List_of_Unicode_characters](https://en.wikipedia.org/wiki/List_of_Unicode_characters) | ⚪ Untested | — |
| 93 | [html.spec.whatwg.org](https://html.spec.whatwg.org) | ⚪ Untested | — |
| 94 | [html.spec.whatwg.org/multipage/](https://html.spec.whatwg.org/multipage/) | ⚪ Untested | — |
| 95 | [csswg.org](https://csswg.org) | ⚪ Untested | — |
| 96 | [tc39.es/ecma262/](https://tc39.es/ecma262/) | ⚪ Untested | — |
| 97 | [webassembly.github.io/spec/core/](https://webassembly.github.io/spec/core/) | ⚪ Untested | — |
| 98 | [unicode.org](https://unicode.org) | ⚪ Untested | — |
| 99 | [iana.org](https://iana.org) | ⚪ Untested | — |
| 100 | [en.wikipedia.org/wiki/Barack_Obama](https://en.wikipedia.org/wiki/Barack_Obama) | ⚪ Untested | **MINI-BOSS** Massive DOM, citations, infoboxes, tables, and complex CSS. |

## Tier 2

**Ad-Tech, Trackers & Script-Heavy News/Media**

Third-party JS execution, nested iframes, layout thrashing, sticky positioning, and aggressive ad-bidding scripts.

| # | Website | Status | Notes |
| ---: | --- | --- | --- |
| 101 | [cnn.com](https://cnn.com) | ⚪ Untested | — |
| 102 | [foxnews.com](https://foxnews.com) | ⚪ Untested | — |
| 103 | [msnbc.com](https://msnbc.com) | ⚪ Untested | — |
| 104 | [nbcnews.com](https://nbcnews.com) | ⚪ Untested | — |
| 105 | [abcnews.go.com](https://abcnews.go.com) | ⚪ Untested | — |
| 106 | [cbsnews.com](https://cbsnews.com) | ⚪ Untested | — |
| 107 | [usatoday.com](https://usatoday.com) | ⚪ Untested | — |
| 108 | [nytimes.com](https://nytimes.com) | ⚪ Untested | — |
| 109 | [washingtonpost.com](https://washingtonpost.com) | ⚪ Untested | — |
| 110 | [wsj.com](https://wsj.com) | ⚪ Untested | — |
| 111 | [ft.com](https://ft.com) | ⚪ Untested | — |
| 112 | [economist.com](https://economist.com) | ⚪ Untested | — |
| 113 | [bloomberg.com](https://bloomberg.com) | ⚪ Untested | — |
| 114 | [reuters.com](https://reuters.com) | ⚪ Untested | — |
| 115 | [apnews.com](https://apnews.com) | ⚪ Untested | — |
| 116 | [bbc.com](https://bbc.com) | ⚪ Untested | — |
| 117 | [theguardian.com](https://theguardian.com) | ⚪ Untested | — |
| 118 | [telegraph.co.uk](https://telegraph.co.uk) | ⚪ Untested | — |
| 119 | [independent.co.uk](https://independent.co.uk) | ⚪ Untested | — |
| 120 | [dailymail.co.uk](https://dailymail.co.uk) | ⚪ Untested | — |
| 121 | [thesun.co.uk](https://thesun.co.uk) | ⚪ Untested | — |
| 122 | [mirror.co.uk](https://mirror.co.uk) | ⚪ Untested | — |
| 123 | [express.co.uk](https://express.co.uk) | ⚪ Untested | — |
| 124 | [metro.co.uk](https://metro.co.uk) | ⚪ Untested | — |
| 125 | [sky.com](https://sky.com) | ⚪ Untested | — |
| 126 | [cbc.ca](https://cbc.ca) | ⚪ Untested | — |
| 127 | [globalnews.ca](https://globalnews.ca) | ⚪ Untested | — |
| 128 | [ctvnews.ca](https://ctvnews.ca) | ⚪ Untested | — |
| 129 | [theglobeandmail.com](https://theglobeandmail.com) | ⚪ Untested | — |
| 130 | [nationalpost.com](https://nationalpost.com) | ⚪ Untested | — |
| 131 | [thestar.com](https://thestar.com) | ⚪ Untested | — |
| 132 | [abc.net.au](https://abc.net.au) | ⚪ Untested | — |
| 133 | [smh.com.au](https://smh.com.au) | ⚪ Untested | — |
| 134 | [news.com.au](https://news.com.au) | ⚪ Untested | — |
| 135 | [theaustralian.com.au](https://theaustralian.com.au) | ⚪ Untested | — |
| 136 | [nzherald.co.nz](https://nzherald.co.nz) | ⚪ Untested | — |
| 137 | [stuff.co.nz](https://stuff.co.nz) | ⚪ Untested | — |
| 138 | [aljazeera.com](https://aljazeera.com) | ⚪ Untested | — |
| 139 | [dw.com](https://dw.com) | ⚪ Untested | — |
| 140 | [france24.com](https://france24.com) | ⚪ Untested | — |
| 141 | [lemonde.fr](https://lemonde.fr) | ⚪ Untested | — |
| 142 | [lefigaro.fr](https://lefigaro.fr) | ⚪ Untested | — |
| 143 | [spiegel.de](https://spiegel.de) | ⚪ Untested | — |
| 144 | [bild.de](https://bild.de) | ⚪ Untested | — |
| 145 | [faz.net](https://faz.net) | ⚪ Untested | — |
| 146 | [zeit.de](https://zeit.de) | ⚪ Untested | — |
| 147 | [elpais.com](https://elpais.com) | ⚪ Untested | — |
| 148 | [elmundo.es](https://elmundo.es) | ⚪ Untested | — |
| 149 | [repubblica.it](https://repubblica.it) | ⚪ Untested | — |
| 150 | [corriere.it](https://corriere.it) | ⚪ Untested | — |
| 151 | [forbes.com](https://forbes.com) | ⚪ Untested | — |
| 152 | [businessinsider.com](https://businessinsider.com) | ⚪ Untested | — |
| 153 | [cnbc.com](https://cnbc.com) | ⚪ Untested | — |
| 154 | [marketwatch.com](https://marketwatch.com) | ⚪ Untested | — |
| 155 | [fortune.com](https://fortune.com) | ⚪ Untested | — |
| 156 | [time.com](https://time.com) | ⚪ Untested | — |
| 157 | [newsweek.com](https://newsweek.com) | ⚪ Untested | — |
| 158 | [theatlantic.com](https://theatlantic.com) | ⚪ Untested | — |
| 159 | [newyorker.com](https://newyorker.com) | ⚪ Untested | — |
| 160 | [vox.com](https://vox.com) | ⚪ Untested | — |
| 161 | [theverge.com](https://theverge.com) | ⚪ Untested | — |
| 162 | [techcrunch.com](https://techcrunch.com) | ⚪ Untested | — |
| 163 | [wired.com](https://wired.com) | ⚪ Untested | — |
| 164 | [arstechnica.com](https://arstechnica.com) | ⚪ Untested | — |
| 165 | [engadget.com](https://engadget.com) | ⚪ Untested | — |
| 166 | [gizmodo.com](https://gizmodo.com) | ⚪ Untested | — |
| 167 | [mashable.com](https://mashable.com) | ⚪ Untested | — |
| 168 | [cnet.com](https://cnet.com) | ⚪ Untested | — |
| 169 | [zdnet.com](https://zdnet.com) | ⚪ Untested | — |
| 170 | [pcmag.com](https://pcmag.com) | ⚪ Untested | — |
| 171 | [tomsguide.com](https://tomsguide.com) | ⚪ Untested | — |
| 172 | [tomshardware.com](https://tomshardware.com) | ⚪ Untested | — |
| 173 | [ign.com](https://ign.com) | ⚪ Untested | — |
| 174 | [gamespot.com](https://gamespot.com) | ⚪ Untested | — |
| 175 | [kotaku.com](https://kotaku.com) | ⚪ Untested | — |
| 176 | [polygon.com](https://polygon.com) | ⚪ Untested | — |
| 177 | [eurogamer.net](https://eurogamer.net) | ⚪ Untested | — |
| 178 | [pcgamer.com](https://pcgamer.com) | ⚪ Untested | — |
| 179 | [rockpapershotgun.com](https://rockpapershotgun.com) | ⚪ Untested | — |
| 180 | [espn.com](https://espn.com) | ⚪ Untested | — |
| 181 | [bleacherreport.com](https://bleacherreport.com) | ⚪ Untested | — |
| 182 | [cbssports.com](https://cbssports.com) | ⚪ Untested | — |
| 183 | [nbcsports.com](https://nbcsports.com) | ⚪ Untested | — |
| 184 | [foxsports.com](https://foxsports.com) | ⚪ Untested | — |
| 185 | [si.com](https://si.com) | ⚪ Untested | — |
| 186 | [theathletic.com](https://theathletic.com) | ⚪ Untested | — |
| 187 | [tmz.com](https://tmz.com) | ⚪ Untested | — |
| 188 | [people.com](https://people.com) | ⚪ Untested | — |
| 189 | [eonline.com](https://eonline.com) | ⚪ Untested | — |
| 190 | [variety.com](https://variety.com) | ⚪ Untested | — |
| 191 | [hollywoodreporter.com](https://hollywoodreporter.com) | ⚪ Untested | — |
| 192 | [deadline.com](https://deadline.com) | ⚪ Untested | — |
| 193 | [rollingstone.com](https://rollingstone.com) | ⚪ Untested | — |
| 194 | [billboard.com](https://billboard.com) | ⚪ Untested | — |
| 195 | [pitchfork.com](https://pitchfork.com) | ⚪ Untested | — |
| 196 | [buzzfeed.com](https://buzzfeed.com) | ⚪ Untested | — |
| 197 | [huffpost.com](https://huffpost.com) | ⚪ Untested | — |
| 198 | [vice.com](https://vice.com) | ⚪ Untested | — |
| 199 | [fandom.com](https://fandom.com) | ⚪ Untested | — |
| 200 | [dailymail.co.uk](https://dailymail.co.uk) | ⚪ Untested | **MINI-BOSS** Extreme DOM size, hundreds of third-party ad scripts, and relentless layout shifts. |

## Tier 3

**Modern E-Commerce & Heavy Retail SPAs**

Hydration, complex state management, responsive images (`srcset`/`picture`), carousels, and checkout modals.

| # | Website | Status | Notes |
| ---: | --- | --- | --- |
| 201 | [amazon.com](https://amazon.com) | ⚪ Untested | — |
| 202 | [ebay.com](https://ebay.com) | ⚪ Untested | — |
| 203 | [walmart.com](https://walmart.com) | ⚪ Untested | — |
| 204 | [target.com](https://target.com) | ⚪ Untested | — |
| 205 | [bestbuy.com](https://bestbuy.com) | ⚪ Untested | — |
| 206 | [costco.com](https://costco.com) | ⚪ Untested | — |
| 207 | [homedepot.com](https://homedepot.com) | ⚪ Untested | — |
| 208 | [lowes.com](https://lowes.com) | ⚪ Untested | — |
| 209 | [ikea.com](https://ikea.com) | ⚪ Untested | — |
| 210 | [wayfair.com](https://wayfair.com) | ⚪ Untested | — |
| 211 | [etsy.com](https://etsy.com) | ⚪ Untested | — |
| 212 | [shopify.com](https://shopify.com) | ⚪ Untested | — |
| 213 | [aliexpress.com](https://aliexpress.com) | ⚪ Untested | — |
| 214 | [alibaba.com](https://alibaba.com) | ⚪ Untested | — |
| 215 | [temu.com](https://temu.com) | ⚪ Untested | — |
| 216 | [shein.com](https://shein.com) | ⚪ Untested | — |
| 217 | [wish.com](https://wish.com) | ⚪ Untested | — |
| 218 | [rakuten.com](https://rakuten.com) | ⚪ Untested | — |
| 219 | [mercadolibre.com](https://mercadolibre.com) | ⚪ Untested | — |
| 220 | [flipkart.com](https://flipkart.com) | ⚪ Untested | — |
| 221 | [jd.com](https://jd.com) | ⚪ Untested | — |
| 222 | [taobao.com](https://taobao.com) | ⚪ Untested | — |
| 223 | [tmall.com](https://tmall.com) | ⚪ Untested | — |
| 224 | [pinduoduo.com](https://pinduoduo.com) | ⚪ Untested | — |
| 225 | [shopee.com](https://shopee.com) | ⚪ Untested | — |
| 226 | [lazada.com](https://lazada.com) | ⚪ Untested | — |
| 227 | [zalando.com](https://zalando.com) | ⚪ Untested | — |
| 228 | [asos.com](https://asos.com) | ⚪ Untested | — |
| 229 | [zara.com](https://zara.com) | ⚪ Untested | — |
| 230 | [hm.com](https://hm.com) | ⚪ Untested | — |
| 231 | [uniqlo.com](https://uniqlo.com) | ⚪ Untested | — |
| 232 | [nike.com](https://nike.com) | ⚪ Untested | — |
| 233 | [adidas.com](https://adidas.com) | ⚪ Untested | — |
| 234 | [puma.com](https://puma.com) | ⚪ Untested | — |
| 235 | [underarmour.com](https://underarmour.com) | ⚪ Untested | — |
| 236 | [lululemon.com](https://lululemon.com) | ⚪ Untested | — |
| 237 | [gap.com](https://gap.com) | ⚪ Untested | — |
| 238 | [oldnavy.com](https://oldnavy.com) | ⚪ Untested | — |
| 239 | [macys.com](https://macys.com) | ⚪ Untested | — |
| 240 | [nordstrom.com](https://nordstrom.com) | ⚪ Untested | — |
| 241 | [bloomingdales.com](https://bloomingdales.com) | ⚪ Untested | — |
| 242 | [saksfifthavenue.com](https://saksfifthavenue.com) | ⚪ Untested | — |
| 243 | [sephora.com](https://sephora.com) | ⚪ Untested | — |
| 244 | [ulta.com](https://ulta.com) | ⚪ Untested | — |
| 245 | [walgreens.com](https://walgreens.com) | ⚪ Untested | — |
| 246 | [cvs.com](https://cvs.com) | ⚪ Untested | — |
| 247 | [kroger.com](https://kroger.com) | ⚪ Untested | — |
| 248 | [safeway.com](https://safeway.com) | ⚪ Untested | — |
| 249 | [instacart.com](https://instacart.com) | ⚪ Untested | — |
| 250 | [doordash.com](https://doordash.com) | ⚪ Untested | — |
| 251 | [ubereats.com](https://ubereats.com) | ⚪ Untested | — |
| 252 | [grubhub.com](https://grubhub.com) | ⚪ Untested | — |
| 253 | [postmates.com](https://postmates.com) | ⚪ Untested | — |
| 254 | [deliveroo.co.uk](https://deliveroo.co.uk) | ⚪ Untested | — |
| 255 | [just-eat.co.uk](https://just-eat.co.uk) | ⚪ Untested | — |
| 256 | [skipthedishes.com](https://skipthedishes.com) | ⚪ Untested | — |
| 257 | [dominos.com](https://dominos.com) | ⚪ Untested | — |
| 258 | [pizzahut.com](https://pizzahut.com) | ⚪ Untested | — |
| 259 | [starbucks.com](https://starbucks.com) | ⚪ Untested | — |
| 260 | [mcdonalds.com](https://mcdonalds.com) | ⚪ Untested | — |
| 261 | [chipotle.com](https://chipotle.com) | ⚪ Untested | — |
| 262 | [newegg.com](https://newegg.com) | ⚪ Untested | — |
| 263 | [microcenter.com](https://microcenter.com) | ⚪ Untested | — |
| 264 | [bhphotovideo.com](https://bhphotovideo.com) | ⚪ Untested | — |
| 265 | [adorama.com](https://adorama.com) | ⚪ Untested | — |
| 266 | [gamestop.com](https://gamestop.com) | ⚪ Untested | — |
| 267 | [store.steampowered.com](https://store.steampowered.com) | ⚪ Untested | — |
| 268 | [store.epicgames.com](https://store.epicgames.com) | ⚪ Untested | — |
| 269 | [gog.com](https://gog.com) | ⚪ Untested | — |
| 270 | [humblebundle.com](https://humblebundle.com) | ⚪ Untested | — |
| 271 | [playstation.com](https://playstation.com) | ⚪ Untested | — |
| 272 | [xbox.com](https://xbox.com) | ⚪ Untested | — |
| 273 | [nintendo.com](https://nintendo.com) | ⚪ Untested | — |
| 274 | [apple.com](https://apple.com) | ⚪ Untested | — |
| 275 | [samsung.com](https://samsung.com) | ⚪ Untested | — |
| 276 | [dell.com](https://dell.com) | ⚪ Untested | — |
| 277 | [hp.com](https://hp.com) | ⚪ Untested | — |
| 278 | [lenovo.com](https://lenovo.com) | ⚪ Untested | — |
| 279 | [asus.com](https://asus.com) | ⚪ Untested | — |
| 280 | [acer.com](https://acer.com) | ⚪ Untested | — |
| 281 | [sony.com](https://sony.com) | ⚪ Untested | — |
| 282 | [lg.com](https://lg.com) | ⚪ Untested | — |
| 283 | [bose.com](https://bose.com) | ⚪ Untested | — |
| 284 | [dyson.com](https://dyson.com) | ⚪ Untested | — |
| 285 | [tesla.com](https://tesla.com) | ⚪ Untested | — |
| 286 | [ford.com](https://ford.com) | ⚪ Untested | — |
| 287 | [toyota.com](https://toyota.com) | ⚪ Untested | — |
| 288 | [honda.com](https://honda.com) | ⚪ Untested | — |
| 289 | [bmw.com](https://bmw.com) | ⚪ Untested | — |
| 290 | [mercedes-benz.com](https://mercedes-benz.com) | ⚪ Untested | — |
| 291 | [porsche.com](https://porsche.com) | ⚪ Untested | — |
| 292 | [carvana.com](https://carvana.com) | ⚪ Untested | — |
| 293 | [autotrader.com](https://autotrader.com) | ⚪ Untested | — |
| 294 | [cars.com](https://cars.com) | ⚪ Untested | — |
| 295 | [kbb.com](https://kbb.com) | ⚪ Untested | — |
| 296 | [ticketmaster.com](https://ticketmaster.com) | ⚪ Untested | — |
| 297 | [stubhub.com](https://stubhub.com) | ⚪ Untested | — |
| 298 | [seatgeek.com](https://seatgeek.com) | ⚪ Untested | — |
| 299 | [eventbrite.com](https://eventbrite.com) | ⚪ Untested | — |
| 300 | [apple.com/iphone-16-pro/](https://apple.com/iphone-16-pro/) | ⚪ Untested | **MINI-BOSS** Scroll-linked animations, sticky canvas sequences, high-res video scrubbing, and complex CSS transforms. |

## Tier 4

**International, RTL, CJK & Complex Typography**

Bidirectional (BiDi) text layout, vertical writing modes, CJK font fallback, complex HarfBuzz shaping, and massive webfont subsets.

| # | Website | Status | Notes |
| ---: | --- | --- | --- |
| 301 | [yahoo.co.jp](https://yahoo.co.jp) | ⚪ Untested | — |
| 302 | [rakuten.co.jp](https://rakuten.co.jp) | ⚪ Untested | — |
| 303 | [amazon.co.jp](https://amazon.co.jp) | ⚪ Untested | — |
| 304 | [mercari.com/jp/](https://mercari.com/jp/) | ⚪ Untested | — |
| 305 | [kakaku.com](https://kakaku.com) | ⚪ Untested | — |
| 306 | [tabelog.com](https://tabelog.com) | ⚪ Untested | — |
| 307 | [cookpad.com](https://cookpad.com) | ⚪ Untested | — |
| 308 | [hatena.ne.jp](https://hatena.ne.jp) | ⚪ Untested | — |
| 309 | [ameblo.jp](https://ameblo.jp) | ⚪ Untested | — |
| 310 | [livedoor.jp](https://livedoor.jp) | ⚪ Untested | — |
| 311 | [fc2.com](https://fc2.com) | ⚪ Untested | — |
| 312 | [pixiv.net](https://pixiv.net) | ⚪ Untested | — |
| 313 | [nicovideo.jp](https://nicovideo.jp) | ⚪ Untested | — |
| 314 | [dmm.com](https://dmm.com) | ⚪ Untested | — |
| 315 | [nhk.or.jp](https://nhk.or.jp) | ⚪ Untested | — |
| 316 | [asahi.com](https://asahi.com) | ⚪ Untested | — |
| 317 | [yomiuri.co.jp](https://yomiuri.co.jp) | ⚪ Untested | — |
| 318 | [mainichi.jp](https://mainichi.jp) | ⚪ Untested | — |
| 319 | [nikkei.com](https://nikkei.com) | ⚪ Untested | — |
| 320 | [naver.com](https://naver.com) | ⚪ Untested | — |
| 321 | [daum.net](https://daum.net) | ⚪ Untested | — |
| 322 | [kakao.com](https://kakao.com) | ⚪ Untested | — |
| 323 | [coupang.com](https://coupang.com) | ⚪ Untested | — |
| 324 | [gmarket.co.kr](https://gmarket.co.kr) | ⚪ Untested | — |
| 325 | [11st.co.kr](https://11st.co.kr) | ⚪ Untested | — |
| 326 | [namu.wiki](https://namu.wiki) | ⚪ Untested | — |
| 327 | [dcinside.com](https://dcinside.com) | ⚪ Untested | — |
| 328 | [ruliweb.com](https://ruliweb.com) | ⚪ Untested | — |
| 329 | [chosun.com](https://chosun.com) | ⚪ Untested | — |
| 330 | [joongang.co.kr](https://joongang.co.kr) | ⚪ Untested | — |
| 331 | [baidu.com](https://baidu.com) | ⚪ Untested | — |
| 332 | [qq.com](https://qq.com) | ⚪ Untested | — |
| 333 | [weibo.com](https://weibo.com) | ⚪ Untested | — |
| 334 | [zhihu.com](https://zhihu.com) | ⚪ Untested | — |
| 335 | [bilibili.com](https://bilibili.com) | ⚪ Untested | — |
| 336 | [douban.com](https://douban.com) | ⚪ Untested | — |
| 337 | [sina.com.cn](https://sina.com.cn) | ⚪ Untested | — |
| 338 | [sohu.com](https://sohu.com) | ⚪ Untested | — |
| 339 | [163.com](https://163.com) | ⚪ Untested | — |
| 340 | [csdn.net](https://csdn.net) | ⚪ Untested | — |
| 341 | [jianshu.com](https://jianshu.com) | ⚪ Untested | — |
| 342 | [xiaohongshu.com](https://xiaohongshu.com) | ⚪ Untested | — |
| 343 | [douyin.com](https://douyin.com) | ⚪ Untested | — |
| 344 | [ptt.cc](https://ptt.cc) | ⚪ Untested | — |
| 345 | [dcard.tw](https://dcard.tw) | ⚪ Untested | — |
| 346 | [gamer.com.tw](https://gamer.com.tw) | ⚪ Untested | — |
| 347 | [udn.com](https://udn.com) | ⚪ Untested | — |
| 348 | [ltn.com.tw](https://ltn.com.tw) | ⚪ Untested | — |
| 349 | [chinatimes.com](https://chinatimes.com) | ⚪ Untested | — |
| 350 | [lihkg.com](https://lihkg.com) | ⚪ Untested | — |
| 351 | [aljazeera.net](https://aljazeera.net) | ⚪ Untested | — |
| 352 | [alarabiya.net](https://alarabiya.net) | ⚪ Untested | — |
| 353 | [skynewsarabia.com](https://skynewsarabia.com) | ⚪ Untested | — |
| 354 | [youm7.com](https://youm7.com) | ⚪ Untested | — |
| 355 | [kooora.com](https://kooora.com) | ⚪ Untested | — |
| 356 | [mawdoo3.com](https://mawdoo3.com) | ⚪ Untested | — |
| 357 | [souq.com](https://souq.com) | ⚪ Untested | — |
| 358 | [noon.com](https://noon.com) | ⚪ Untested | — |
| 359 | [haraj.com.sa](https://haraj.com.sa) | ⚪ Untested | — |
| 360 | [ynet.co.il](https://ynet.co.il) | ⚪ Untested | — |
| 361 | [walla.co.il](https://walla.co.il) | ⚪ Untested | — |
| 362 | [mako.co.il](https://mako.co.il) | ⚪ Untested | — |
| 363 | [haaretz.co.il](https://haaretz.co.il) | ⚪ Untested | — |
| 364 | [rotter.net](https://rotter.net) | ⚪ Untested | — |
| 365 | [digikala.com](https://digikala.com) | ⚪ Untested | — |
| 366 | [aparat.com](https://aparat.com) | ⚪ Untested | — |
| 367 | [varzesh3.com](https://varzesh3.com) | ⚪ Untested | — |
| 368 | [divar.ir](https://divar.ir) | ⚪ Untested | — |
| 369 | [timesofindia.indiatimes.com](https://timesofindia.indiatimes.com) | ⚪ Untested | — |
| 370 | [ndtv.com](https://ndtv.com) | ⚪ Untested | — |
| 371 | [bhaskar.com](https://bhaskar.com) | ⚪ Untested | — |
| 372 | [jagran.com](https://jagran.com) | ⚪ Untested | — |
| 373 | [amarujala.com](https://amarujala.com) | ⚪ Untested | — |
| 374 | [manoramaonline.com](https://manoramaonline.com) | ⚪ Untested | — |
| 375 | [dailythanthi.com](https://dailythanthi.com) | ⚪ Untested | — |
| 376 | [eenadu.net](https://eenadu.net) | ⚪ Untested | — |
| 377 | [prothomalo.com](https://prothomalo.com) | ⚪ Untested | — |
| 378 | [pantip.com](https://pantip.com) | ⚪ Untested | — |
| 379 | [sanook.com](https://sanook.com) | ⚪ Untested | — |
| 380 | [kapook.com](https://kapook.com) | ⚪ Untested | — |
| 381 | [thairath.co.th](https://thairath.co.th) | ⚪ Untested | — |
| 382 | [vnexpress.net](https://vnexpress.net) | ⚪ Untested | — |
| 383 | [dantri.com.vn](https://dantri.com.vn) | ⚪ Untested | — |
| 384 | [tuoitre.vn](https://tuoitre.vn) | ⚪ Untested | — |
| 385 | [zingnews.vn](https://zingnews.vn) | ⚪ Untested | — |
| 386 | [detik.com](https://detik.com) | ⚪ Untested | — |
| 387 | [kompas.com](https://kompas.com) | ⚪ Untested | — |
| 388 | [tribunnews.com](https://tribunnews.com) | ⚪ Untested | — |
| 389 | [tokopedia.com](https://tokopedia.com) | ⚪ Untested | — |
| 390 | [bukalapak.com](https://bukalapak.com) | ⚪ Untested | — |
| 391 | [yandex.ru](https://yandex.ru) | ⚪ Untested | — |
| 392 | [mail.ru](https://mail.ru) | ⚪ Untested | — |
| 393 | [vk.com](https://vk.com) | ⚪ Untested | — |
| 394 | [ok.ru](https://ok.ru) | ⚪ Untested | — |
| 395 | [avito.ru](https://avito.ru) | ⚪ Untested | — |
| 396 | [wildberries.ru](https://wildberries.ru) | ⚪ Untested | — |
| 397 | [ozon.ru](https://ozon.ru) | ⚪ Untested | — |
| 398 | [habr.com](https://habr.com) | ⚪ Untested | — |
| 399 | [fonts.google.com](https://fonts.google.com) | ⚪ Untested | — |
| 400 | [bilibili.com](https://bilibili.com) | ⚪ Untested | **MINI-BOSS** Dense CJK typography, floating danmaku bullet comments over HTML5 video, and heavy SPA routing. |

## Tier 5

**Enterprise SaaS, Dashboards & Complex Auth/Data Grids**

Strict CSP/CORS, OAuth2/SAML redirects, massive client-side routing, virtualized tables, and heavy JS frameworks.

| # | Website | Status | Notes |
| ---: | --- | --- | --- |
| 401 | [salesforce.com](https://salesforce.com) | ⚪ Untested | — |
| 402 | [hubspot.com](https://hubspot.com) | ⚪ Untested | — |
| 403 | [zendesk.com](https://zendesk.com) | ⚪ Untested | — |
| 404 | [servicenow.com](https://servicenow.com) | ⚪ Untested | — |
| 405 | [workday.com](https://workday.com) | ⚪ Untested | — |
| 406 | [sap.com](https://sap.com) | ⚪ Untested | — |
| 407 | [oracle.com](https://oracle.com) | ⚪ Untested | — |
| 408 | [ibm.com](https://ibm.com) | ⚪ Untested | — |
| 409 | [atlassian.com](https://atlassian.com) | ⚪ Untested | — |
| 410 | [jira.atlassian.com](https://jira.atlassian.com) | ⚪ Untested | — |
| 411 | [confluence.atlassian.com](https://confluence.atlassian.com) | ⚪ Untested | — |
| 412 | [trello.com](https://trello.com) | ⚪ Untested | — |
| 413 | [asana.com](https://asana.com) | ⚪ Untested | — |
| 414 | [monday.com](https://monday.com) | ⚪ Untested | — |
| 415 | [clickup.com](https://clickup.com) | ⚪ Untested | — |
| 416 | [linear.app](https://linear.app) | ⚪ Untested | — |
| 417 | [shortcut.com](https://shortcut.com) | ⚪ Untested | — |
| 418 | [basecamp.com](https://basecamp.com) | ⚪ Untested | — |
| 419 | [smartsheet.com](https://smartsheet.com) | ⚪ Untested | — |
| 420 | [airtable.com](https://airtable.com) | ⚪ Untested | — |
| 421 | [coda.io](https://coda.io) | ⚪ Untested | — |
| 422 | [notion.so](https://notion.so) | ⚪ Untested | — |
| 423 | [evernote.com](https://evernote.com) | ⚪ Untested | — |
| 424 | [onenote.com](https://onenote.com) | ⚪ Untested | — |
| 425 | [dropbox.com](https://dropbox.com) | ⚪ Untested | — |
| 426 | [box.com](https://box.com) | ⚪ Untested | — |
| 427 | [onedrive.live.com](https://onedrive.live.com) | ⚪ Untested | — |
| 428 | [icloud.com](https://icloud.com) | ⚪ Untested | — |
| 429 | [mega.nz](https://mega.nz) | ⚪ Untested | — |
| 430 | [wetransfer.com](https://wetransfer.com) | ⚪ Untested | — |
| 431 | [docusign.com](https://docusign.com) | ⚪ Untested | — |
| 432 | [hellosign.com](https://hellosign.com) | ⚪ Untested | — |
| 433 | [pandadoc.com](https://pandadoc.com) | ⚪ Untested | — |
| 434 | [stripe.com](https://stripe.com) | ⚪ Untested | — |
| 435 | [dashboard.stripe.com](https://dashboard.stripe.com) | ⚪ Untested | — |
| 436 | [paypal.com](https://paypal.com) | ⚪ Untested | — |
| 437 | [squareup.com](https://squareup.com) | ⚪ Untested | — |
| 438 | [adyen.com](https://adyen.com) | ⚪ Untested | — |
| 439 | [wise.com](https://wise.com) | ⚪ Untested | — |
| 440 | [revolut.com](https://revolut.com) | ⚪ Untested | — |
| 441 | [coinbase.com](https://coinbase.com) | ⚪ Untested | — |
| 442 | [binance.com](https://binance.com) | ⚪ Untested | — |
| 443 | [kraken.com](https://kraken.com) | ⚪ Untested | — |
| 444 | [robinhood.com](https://robinhood.com) | ⚪ Untested | — |
| 445 | [fidelity.com](https://fidelity.com) | ⚪ Untested | — |
| 446 | [schwab.com](https://schwab.com) | ⚪ Untested | — |
| 447 | [vanguard.com](https://vanguard.com) | ⚪ Untested | — |
| 448 | [chase.com](https://chase.com) | ⚪ Untested | — |
| 449 | [bankofamerica.com](https://bankofamerica.com) | ⚪ Untested | — |
| 450 | [wellsfargo.com](https://wellsfargo.com) | ⚪ Untested | — |
| 451 | [citi.com](https://citi.com) | ⚪ Untested | — |
| 452 | [capitalone.com](https://capitalone.com) | ⚪ Untested | — |
| 453 | [americanexpress.com](https://americanexpress.com) | ⚪ Untested | — |
| 454 | [intuit.com](https://intuit.com) | ⚪ Untested | — |
| 455 | [quickbooks.intuit.com](https://quickbooks.intuit.com) | ⚪ Untested | — |
| 456 | [turbotax.intuit.com](https://turbotax.intuit.com) | ⚪ Untested | — |
| 457 | [xero.com](https://xero.com) | ⚪ Untested | — |
| 458 | [freshbooks.com](https://freshbooks.com) | ⚪ Untested | — |
| 459 | [gusto.com](https://gusto.com) | ⚪ Untested | — |
| 460 | [adp.com](https://adp.com) | ⚪ Untested | — |
| 461 | [console.aws.amazon.com](https://console.aws.amazon.com) | ⚪ Untested | — |
| 462 | [portal.azure.com](https://portal.azure.com) | ⚪ Untested | — |
| 463 | [console.cloud.google.com](https://console.cloud.google.com) | ⚪ Untested | — |
| 464 | [cloudflare.com](https://cloudflare.com) | ⚪ Untested | — |
| 465 | [dash.cloudflare.com](https://dash.cloudflare.com) | ⚪ Untested | — |
| 466 | [digitalocean.com](https://digitalocean.com) | ⚪ Untested | — |
| 467 | [linode.com](https://linode.com) | ⚪ Untested | — |
| 468 | [vultr.com](https://vultr.com) | ⚪ Untested | — |
| 469 | [heroku.com](https://heroku.com) | ⚪ Untested | — |
| 470 | [vercel.com](https://vercel.com) | ⚪ Untested | — |
| 471 | [netlify.com](https://netlify.com) | ⚪ Untested | — |
| 472 | [render.com](https://render.com) | ⚪ Untested | — |
| 473 | [railway.app](https://railway.app) | ⚪ Untested | — |
| 474 | [fly.io](https://fly.io) | ⚪ Untested | — |
| 475 | [supabase.com](https://supabase.com) | ⚪ Untested | — |
| 476 | [firebase.google.com](https://firebase.google.com) | ⚪ Untested | — |
| 477 | [mongodb.com](https://mongodb.com) | ⚪ Untested | — |
| 478 | [datadoghq.com](https://datadoghq.com) | ⚪ Untested | — |
| 479 | [newrelic.com](https://newrelic.com) | ⚪ Untested | — |
| 480 | [sentry.io](https://sentry.io) | ⚪ Untested | — |
| 481 | [grafana.com](https://grafana.com) | ⚪ Untested | — |
| 482 | [kibana.elastic.co](https://kibana.elastic.co) | ⚪ Untested | — |
| 483 | [splunk.com](https://splunk.com) | ⚪ Untested | — |
| 484 | [pagerduty.com](https://pagerduty.com) | ⚪ Untested | — |
| 485 | [postman.com](https://postman.com) | ⚪ Untested | — |
| 486 | [swagger.io](https://swagger.io) | ⚪ Untested | — |
| 487 | [github.com](https://github.com) | ⚪ Untested | — |
| 488 | [gitlab.com](https://gitlab.com) | ⚪ Untested | — |
| 489 | [bitbucket.org](https://bitbucket.org) | ⚪ Untested | — |
| 490 | [dev.azure.com](https://dev.azure.com) | ⚪ Untested | — |
| 491 | [docker.com](https://docker.com) | ⚪ Untested | — |
| 492 | [hub.docker.com](https://hub.docker.com) | ⚪ Untested | — |
| 493 | [npmjs.com](https://npmjs.com) | ⚪ Untested | — |
| 494 | [huggingface.co](https://huggingface.co) | ⚪ Untested | — |
| 495 | [kaggle.com](https://kaggle.com) | ⚪ Untested | — |
| 496 | [colab.research.google.com](https://colab.research.google.com) | ⚪ Untested | — |
| 497 | [replit.com](https://replit.com) | ⚪ Untested | — |
| 498 | [codesandbox.io](https://codesandbox.io) | ⚪ Untested | — |
| 499 | [stackblitz.com](https://stackblitz.com) | ⚪ Untested | — |
| 500 | [stackblitz.com](https://stackblitz.com) | ⚪ Untested | **MINI-BOSS** WebContainers running Node.js inside the browser via WebAssembly, SharedArrayBuffer, and Service Workers. |

## Tier 6

**Social Media, Infinite Scroll & Virtualized DOMs**

IntersectionObserver, DOM node recycling, WebSockets, inline video autoplay, and complex CSS Grid/Flexbox.

| # | Website | Status | Notes |
| ---: | --- | --- | --- |
| 501 | [facebook.com](https://facebook.com) | ⚪ Untested | — |
| 502 | [instagram.com](https://instagram.com) | ⚪ Untested | — |
| 503 | [threads.net](https://threads.net) | ⚪ Untested | — |
| 504 | [x.com](https://x.com) | ⚪ Untested | — |
| 505 | [bsky.app](https://bsky.app) | ⚪ Untested | — |
| 506 | [mastodon.social](https://mastodon.social) | ⚪ Untested | — |
| 507 | [reddit.com](https://reddit.com) | ⚪ Untested | — |
| 508 | [old.reddit.com](https://old.reddit.com) | ⚪ Untested | — |
| 509 | [linkedin.com](https://linkedin.com) | ⚪ Untested | — |
| 510 | [pinterest.com](https://pinterest.com) | ⚪ Untested | — |
| 511 | [tumblr.com](https://tumblr.com) | ⚪ Untested | — |
| 512 | [tiktok.com](https://tiktok.com) | ⚪ Untested | — |
| 513 | [snapchat.com](https://snapchat.com) | ⚪ Untested | — |
| 514 | [web.snapchat.com](https://web.snapchat.com) | ⚪ Untested | — |
| 515 | [quora.com](https://quora.com) | ⚪ Untested | — |
| 516 | [medium.com](https://medium.com) | ⚪ Untested | — |
| 517 | [substack.com](https://substack.com) | ⚪ Untested | — |
| 518 | [patreon.com](https://patreon.com) | ⚪ Untested | — |
| 519 | [ko-fi.com](https://ko-fi.com) | ⚪ Untested | — |
| 520 | [buymeacoffee.com](https://buymeacoffee.com) | ⚪ Untested | — |
| 521 | [kickstarter.com](https://kickstarter.com) | ⚪ Untested | — |
| 522 | [indiegogo.com](https://indiegogo.com) | ⚪ Untested | — |
| 523 | [gofundme.com](https://gofundme.com) | ⚪ Untested | — |
| 524 | [goodreads.com](https://goodreads.com) | ⚪ Untested | — |
| 525 | [letterboxd.com](https://letterboxd.com) | ⚪ Untested | — |
| 526 | [rateyourmusic.com](https://rateyourmusic.com) | ⚪ Untested | — |
| 527 | [discogs.com](https://discogs.com) | ⚪ Untested | — |
| 528 | [last.fm](https://last.fm) | ⚪ Untested | — |
| 529 | [genius.com](https://genius.com) | ⚪ Untested | — |
| 530 | [imdb.com](https://imdb.com) | ⚪ Untested | — |
| 531 | [rottentomatoes.com](https://rottentomatoes.com) | ⚪ Untested | — |
| 532 | [metacritic.com](https://metacritic.com) | ⚪ Untested | — |
| 533 | [myanimelist.net](https://myanimelist.net) | ⚪ Untested | — |
| 534 | [anilist.co](https://anilist.co) | ⚪ Untested | — |
| 535 | [vndb.org](https://vndb.org) | ⚪ Untested | — |
| 536 | [howlongtobeat.com](https://howlongtobeat.com) | ⚪ Untested | — |
| 537 | [backloggd.com](https://backloggd.com) | ⚪ Untested | — |
| 538 | [boardgamegeek.com](https://boardgamegeek.com) | ⚪ Untested | — |
| 539 | [strava.com](https://strava.com) | ⚪ Untested | — |
| 540 | [alltrails.com](https://alltrails.com) | ⚪ Untested | — |
| 541 | [komoot.com](https://komoot.com) | ⚪ Untested | — |
| 542 | [untappd.com](https://untappd.com) | ⚪ Untested | — |
| 543 | [vivino.com](https://vivino.com) | ⚪ Untested | — |
| 544 | [yelp.com](https://yelp.com) | ⚪ Untested | — |
| 545 | [tripadvisor.com](https://tripadvisor.com) | ⚪ Untested | — |
| 546 | [foursquare.com](https://foursquare.com) | ⚪ Untested | — |
| 547 | [nextdoor.com](https://nextdoor.com) | ⚪ Untested | — |
| 548 | [meetup.com](https://meetup.com) | ⚪ Untested | — |
| 549 | [couchsurfing.com](https://couchsurfing.com) | ⚪ Untested | — |
| 550 | [airbnb.com](https://airbnb.com) | ⚪ Untested | — |
| 551 | [vrbo.com](https://vrbo.com) | ⚪ Untested | — |
| 552 | [booking.com](https://booking.com) | ⚪ Untested | — |
| 553 | [expedia.com](https://expedia.com) | ⚪ Untested | — |
| 554 | [hotels.com](https://hotels.com) | ⚪ Untested | — |
| 555 | [agoda.com](https://agoda.com) | ⚪ Untested | — |
| 556 | [kayak.com](https://kayak.com) | ⚪ Untested | — |
| 557 | [skyscanner.com](https://skyscanner.com) | ⚪ Untested | — |
| 558 | [google.com/travel/flights](https://google.com/travel/flights) | ⚪ Untested | — |
| 559 | [rome2rio.com](https://rome2rio.com) | ⚪ Untested | — |
| 560 | [zillow.com](https://zillow.com) | ⚪ Untested | — |
| 561 | [redfin.com](https://redfin.com) | ⚪ Untested | — |
| 562 | [realtor.com](https://realtor.com) | ⚪ Untested | — |
| 563 | [trulia.com](https://trulia.com) | ⚪ Untested | — |
| 564 | [apartments.com](https://apartments.com) | ⚪ Untested | — |
| 565 | [rightmove.co.uk](https://rightmove.co.uk) | ⚪ Untested | — |
| 566 | [zoopla.co.uk](https://zoopla.co.uk) | ⚪ Untested | — |
| 567 | [glassdoor.com](https://glassdoor.com) | ⚪ Untested | — |
| 568 | [indeed.com](https://indeed.com) | ⚪ Untested | — |
| 569 | [monster.com](https://monster.com) | ⚪ Untested | — |
| 570 | [ziprecruiter.com](https://ziprecruiter.com) | ⚪ Untested | — |
| 571 | [wellfound.com](https://wellfound.com) | ⚪ Untested | — |
| 572 | [upwork.com](https://upwork.com) | ⚪ Untested | — |
| 573 | [fiverr.com](https://fiverr.com) | ⚪ Untested | — |
| 574 | [freelancer.com](https://freelancer.com) | ⚪ Untested | — |
| 575 | [behance.net](https://behance.net) | ⚪ Untested | — |
| 576 | [dribbble.com](https://dribbble.com) | ⚪ Untested | — |
| 577 | [deviantart.com](https://deviantart.com) | ⚪ Untested | — |
| 578 | [artstation.com](https://artstation.com) | ⚪ Untested | — |
| 579 | [flickr.com](https://flickr.com) | ⚪ Untested | — |
| 580 | [500px.com](https://500px.com) | ⚪ Untested | — |
| 581 | [unsplash.com](https://unsplash.com) | ⚪ Untested | — |
| 582 | [pexels.com](https://pexels.com) | ⚪ Untested | — |
| 583 | [imgur.com](https://imgur.com) | ⚪ Untested | — |
| 584 | [giphy.com](https://giphy.com) | ⚪ Untested | — |
| 585 | [tenor.com](https://tenor.com) | ⚪ Untested | — |
| 586 | [9gag.com](https://9gag.com) | ⚪ Untested | — |
| 587 | [knowyourmeme.com](https://knowyourmeme.com) | ⚪ Untested | — |
| 588 | [urbandictionary.com](https://urbandictionary.com) | ⚪ Untested | — |
| 589 | [stackoverflow.com](https://stackoverflow.com) | ⚪ Untested | — |
| 590 | [stackexchange.com](https://stackexchange.com) | ⚪ Untested | — |
| 591 | [superuser.com](https://superuser.com) | ⚪ Untested | — |
| 592 | [serverfault.com](https://serverfault.com) | ⚪ Untested | — |
| 593 | [askubuntu.com](https://askubuntu.com) | ⚪ Untested | — |
| 594 | [mathoverflow.net](https://mathoverflow.net) | ⚪ Untested | — |
| 595 | [discourse.org](https://discourse.org) | ⚪ Untested | — |
| 596 | [meta.discourse.org](https://meta.discourse.org) | ⚪ Untested | — |
| 597 | [lemmy.world](https://lemmy.world) | ⚪ Untested | — |
| 598 | [kbin.social](https://kbin.social) | ⚪ Untested | — |
| 599 | [tinder.com](https://tinder.com) | ⚪ Untested | — |
| 600 | [facebook.com](https://facebook.com) | ⚪ Untested | **MINI-BOSS** Extreme obfuscated CSS-in-JS, Relay GraphQL streaming, massive virtualized feeds, and real-time chat overlays. |

## Tier 7

**Mapping, GIS, Canvas 2D & Interactive Data Viz**

High-DPI Canvas 2D, WebGL tile rendering, multi-touch/wheel pointer events, SVG performance, and real-time data streams.

| # | Website | Status | Notes |
| ---: | --- | --- | --- |
| 601 | [maps.google.com](https://maps.google.com) | ⚪ Untested | — |
| 602 | [earth.google.com/web/](https://earth.google.com/web/) | ⚪ Untested | — |
| 603 | [openstreetmap.org](https://openstreetmap.org) | ⚪ Untested | — |
| 604 | [bing.com/maps](https://bing.com/maps) | ⚪ Untested | — |
| 605 | [maps.apple.com](https://maps.apple.com) | ⚪ Untested | — |
| 606 | [mapbox.com](https://mapbox.com) | ⚪ Untested | — |
| 607 | [leafletjs.com](https://leafletjs.com) | ⚪ Untested | — |
| 608 | [openlayers.org](https://openlayers.org) | ⚪ Untested | — |
| 609 | [arcgis.com](https://arcgis.com) | ⚪ Untested | — |
| 610 | [waze.com/live-map](https://waze.com/live-map) | ⚪ Untested | — |
| 611 | [here.com](https://here.com) | ⚪ Untested | — |
| 612 | [tomtom.com](https://tomtom.com) | ⚪ Untested | — |
| 613 | [flightradar24.com](https://flightradar24.com) | ⚪ Untested | — |
| 614 | [flightaware.com](https://flightaware.com) | ⚪ Untested | — |
| 615 | [adsbexchange.com](https://adsbexchange.com) | ⚪ Untested | — |
| 616 | [marinetraffic.com](https://marinetraffic.com) | ⚪ Untested | — |
| 617 | [vesselfinder.com](https://vesselfinder.com) | ⚪ Untested | — |
| 618 | [windy.com](https://windy.com) | ⚪ Untested | — |
| 619 | [ventusky.com](https://ventusky.com) | ⚪ Untested | — |
| 620 | [earth.nullschool.net](https://earth.nullschool.net) | ⚪ Untested | — |
| 621 | [zoom.earth](https://zoom.earth) | ⚪ Untested | — |
| 622 | [weather.com](https://weather.com) | ⚪ Untested | — |
| 623 | [accuweather.com](https://accuweather.com) | ⚪ Untested | — |
| 624 | [wunderground.com](https://wunderground.com) | ⚪ Untested | — |
| 625 | [darksky.net](https://darksky.net) | ⚪ Untested | — |
| 626 | [lightningmaps.org](https://lightningmaps.org) | ⚪ Untested | — |
| 627 | [blitzortung.org](https://blitzortung.org) | ⚪ Untested | — |
| 628 | [earthquake.usgs.gov/earthquakes/map/](https://earthquake.usgs.gov/earthquakes/map/) | ⚪ Untested | — |
| 629 | [nasa.gov/eyes/](https://nasa.gov/eyes/) | ⚪ Untested | — |
| 630 | [stellarium-web.org](https://stellarium-web.org) | ⚪ Untested | — |
| 631 | [heavens-above.com](https://heavens-above.com) | ⚪ Untested | — |
| 632 | [n2yo.com](https://n2yo.com) | ⚪ Untested | — |
| 633 | [tradingview.com](https://tradingview.com) | ⚪ Untested | — |
| 634 | [finance.yahoo.com](https://finance.yahoo.com) | ⚪ Untested | — |
| 635 | [finviz.com](https://finviz.com) | ⚪ Untested | — |
| 636 | [coinmarketcap.com](https://coinmarketcap.com) | ⚪ Untested | — |
| 637 | [coingecko.com](https://coingecko.com) | ⚪ Untested | — |
| 638 | [dexscreener.com](https://dexscreener.com) | ⚪ Untested | — |
| 639 | [uniswap.org](https://uniswap.org) | ⚪ Untested | — |
| 640 | [polymarket.com](https://polymarket.com) | ⚪ Untested | — |
| 641 | [kalshi.com](https://kalshi.com) | ⚪ Untested | — |
| 642 | [fred.stlouisfed.org](https://fred.stlouisfed.org) | ⚪ Untested | — |
| 643 | [ourworldindata.org](https://ourworldindata.org) | ⚪ Untested | — |
| 644 | [gapminder.org](https://gapminder.org) | ⚪ Untested | — |
| 645 | [observablehq.com](https://observablehq.com) | ⚪ Untested | — |
| 646 | [d3js.org](https://d3js.org) | ⚪ Untested | — |
| 647 | [echarts.apache.org](https://echarts.apache.org) | ⚪ Untested | — |
| 648 | [chartjs.org](https://chartjs.org) | ⚪ Untested | — |
| 649 | [highcharts.com](https://highcharts.com) | ⚪ Untested | — |
| 650 | [plotly.com](https://plotly.com) | ⚪ Untested | — |
| 651 | [desmos.com/calculator](https://desmos.com/calculator) | ⚪ Untested | — |
| 652 | [desmos.com/3d](https://desmos.com/3d) | ⚪ Untested | — |
| 653 | [geogebra.org/calculator](https://geogebra.org/calculator) | ⚪ Untested | — |
| 654 | [wolframalpha.com](https://wolframalpha.com) | ⚪ Untested | — |
| 655 | [symbolab.com](https://symbolab.com) | ⚪ Untested | — |
| 656 | [mathway.com](https://mathway.com) | ⚪ Untested | — |
| 657 | [overleaf.com](https://overleaf.com) | ⚪ Untested | — |
| 658 | [excalidraw.com](https://excalidraw.com) | ⚪ Untested | — |
| 659 | [tldraw.com](https://tldraw.com) | ⚪ Untested | — |
| 660 | [draw.io](https://draw.io) | ⚪ Untested | — |
| 661 | [lucidchart.com](https://lucidchart.com) | ⚪ Untested | — |
| 662 | [miro.com](https://miro.com) | ⚪ Untested | — |
| 663 | [mural.co](https://mural.co) | ⚪ Untested | — |
| 664 | [whimsical.com](https://whimsical.com) | ⚪ Untested | — |
| 665 | [figjam.com](https://figjam.com) | ⚪ Untested | — |
| 666 | [canva.com](https://canva.com) | ⚪ Untested | — |
| 667 | [photopea.com](https://photopea.com) | ⚪ Untested | — |
| 668 | [pixlr.com](https://pixlr.com) | ⚪ Untested | — |
| 669 | [vectr.com](https://vectr.com) | ⚪ Untested | — |
| 670 | [kleki.com](https://kleki.com) | ⚪ Untested | — |
| 671 | [magma.com](https://magma.com) | ⚪ Untested | — |
| 672 | [aggie.io](https://aggie.io) | ⚪ Untested | — |
| 673 | [piskelapp.com](https://piskelapp.com) | ⚪ Untested | — |
| 674 | [lospec.com/pixel-editor](https://lospec.com/pixel-editor) | ⚪ Untested | — |
| 675 | [spline.design](https://spline.design) | ⚪ Untested | — |
| 676 | [tinkercad.com](https://tinkercad.com) | ⚪ Untested | — |
| 677 | [onshape.com](https://onshape.com) | ⚪ Untested | — |
| 678 | [sketchfab.com](https://sketchfab.com) | ⚪ Untested | — |
| 679 | [polyhaven.com](https://polyhaven.com) | ⚪ Untested | — |
| 680 | [mixamo.com](https://mixamo.com) | ⚪ Untested | — |
| 681 | [lottiefiles.com](https://lottiefiles.com) | ⚪ Untested | — |
| 682 | [rive.app](https://rive.app) | ⚪ Untested | — |
| 683 | [codepen.io](https://codepen.io) | ⚪ Untested | — |
| 684 | [jsfiddle.net](https://jsfiddle.net) | ⚪ Untested | — |
| 685 | [jsbin.com](https://jsbin.com) | ⚪ Untested | — |
| 686 | [glitch.com](https://glitch.com) | ⚪ Untested | — |
| 687 | [shadertoy.com](https://shadertoy.com) | ⚪ Untested | — |
| 688 | [glslsandbox.com](https://glslsandbox.com) | ⚪ Untested | — |
| 689 | [twigl.app](https://twigl.app) | ⚪ Untested | — |
| 690 | [p5js.org](https://p5js.org) | ⚪ Untested | — |
| 691 | [editor.p5js.org](https://editor.p5js.org) | ⚪ Untested | — |
| 692 | [openprocessing.org](https://openprocessing.org) | ⚪ Untested | — |
| 693 | [scratch.mit.edu](https://scratch.mit.edu) | ⚪ Untested | — |
| 694 | [turbowarp.org](https://turbowarp.org) | ⚪ Untested | — |
| 695 | [snap.berkeley.edu](https://snap.berkeley.edu) | ⚪ Untested | — |
| 696 | [makecode.microbit.org](https://makecode.microbit.org) | ⚪ Untested | — |
| 697 | [wokwi.com](https://wokwi.com) | ⚪ Untested | — |
| 698 | [falstad.com/circuit/](https://falstad.com/circuit/) | ⚪ Untested | — |
| 699 | [circuitverse.org](https://circuitverse.org) | ⚪ Untested | — |
| 700 | [earth.google.com/web/](https://earth.google.com/web/) | ⚪ Untested | **MINI-BOSS** Full 3D planetary WebGL/WASM streaming engine inside a browser tab. |

## Tier 8

**Cloud Productivity, Rich Text Editors & Collaborative Apps**

`contenteditable` quirks, custom canvas text rendering, CRDTs, IndexedDB, Clipboard API, and offline Service Workers.

| # | Website | Status | Notes |
| ---: | --- | --- | --- |
| 701 | [docs.google.com](https://docs.google.com) | ⚪ Untested | — |
| 702 | [sheets.google.com](https://sheets.google.com) | ⚪ Untested | — |
| 703 | [slides.google.com](https://slides.google.com) | ⚪ Untested | — |
| 704 | [drive.google.com](https://drive.google.com) | ⚪ Untested | — |
| 705 | [mail.google.com](https://mail.google.com) | ⚪ Untested | — |
| 706 | [calendar.google.com](https://calendar.google.com) | ⚪ Untested | — |
| 707 | [keep.google.com](https://keep.google.com) | ⚪ Untested | — |
| 708 | [photos.google.com](https://photos.google.com) | ⚪ Untested | — |
| 709 | [contacts.google.com](https://contacts.google.com) | ⚪ Untested | — |
| 710 | [translate.google.com](https://translate.google.com) | ⚪ Untested | — |
| 711 | [office.com](https://office.com) | ⚪ Untested | — |
| 712 | [word.office.com](https://word.office.com) | ⚪ Untested | — |
| 713 | [excel.office.com](https://excel.office.com) | ⚪ Untested | — |
| 714 | [powerpoint.office.com](https://powerpoint.office.com) | ⚪ Untested | — |
| 715 | [outlook.live.com](https://outlook.live.com) | ⚪ Untested | — |
| 716 | [outlook.office.com](https://outlook.office.com) | ⚪ Untested | — |
| 717 | [icloud.com/pages](https://icloud.com/pages) | ⚪ Untested | — |
| 718 | [icloud.com/numbers](https://icloud.com/numbers) | ⚪ Untested | — |
| 719 | [icloud.com/keynote](https://icloud.com/keynote) | ⚪ Untested | — |
| 720 | [proton.me](https://proton.me) | ⚪ Untested | — |
| 721 | [mail.proton.me](https://mail.proton.me) | ⚪ Untested | — |
| 722 | [tuta.com](https://tuta.com) | ⚪ Untested | — |
| 723 | [fastmail.com](https://fastmail.com) | ⚪ Untested | — |
| 724 | [mail.yahoo.com](https://mail.yahoo.com) | ⚪ Untested | — |
| 725 | [zoho.com/mail](https://zoho.com/mail) | ⚪ Untested | — |
| 726 | [zoho.com/docs](https://zoho.com/docs) | ⚪ Untested | — |
| 727 | [cryptpad.fr](https://cryptpad.fr) | ⚪ Untested | — |
| 728 | [nextcloud.com](https://nextcloud.com) | ⚪ Untested | — |
| 729 | [owncloud.com](https://owncloud.com) | ⚪ Untested | — |
| 730 | [figma.com](https://figma.com) | ⚪ Untested | — |
| 731 | [framer.com](https://framer.com) | ⚪ Untested | — |
| 732 | [webflow.com](https://webflow.com) | ⚪ Untested | — |
| 733 | [wix.com](https://wix.com) | ⚪ Untested | — |
| 734 | [squarespace.com](https://squarespace.com) | ⚪ Untested | — |
| 735 | [bubble.io](https://bubble.io) | ⚪ Untested | — |
| 736 | [retool.com](https://retool.com) | ⚪ Untested | — |
| 737 | [appsmith.com](https://appsmith.com) | ⚪ Untested | — |
| 738 | [wordpress.com](https://wordpress.com) | ⚪ Untested | — |
| 739 | [ghost.org](https://ghost.org) | ⚪ Untested | — |
| 740 | [medium.com/new-story](https://medium.com/new-story) | ⚪ Untested | — |
| 741 | [hackmd.io](https://hackmd.io) | ⚪ Untested | — |
| 742 | [stackedit.io](https://stackedit.io) | ⚪ Untested | — |
| 743 | [dillinger.io](https://dillinger.io) | ⚪ Untested | — |
| 744 | [obsidian.md](https://obsidian.md) | ⚪ Untested | — |
| 745 | [roamresearch.com](https://roamresearch.com) | ⚪ Untested | — |
| 746 | [logseq.com](https://logseq.com) | ⚪ Untested | — |
| 747 | [craft.do](https://craft.do) | ⚪ Untested | — |
| 748 | [workflowy.com](https://workflowy.com) | ⚪ Untested | — |
| 749 | [dynalist.io](https://dynalist.io) | ⚪ Untested | — |
| 750 | [todoist.com](https://todoist.com) | ⚪ Untested | — |
| 751 | [ticktick.com](https://ticktick.com) | ⚪ Untested | — |
| 752 | [things.app](https://things.app) | ⚪ Untested | — |
| 753 | [any.do](https://any.do) | ⚪ Untested | — |
| 754 | [habitica.com](https://habitica.com) | ⚪ Untested | — |
| 755 | [toggl.com](https://toggl.com) | ⚪ Untested | — |
| 756 | [clockify.me](https://clockify.me) | ⚪ Untested | — |
| 757 | [calendly.com](https://calendly.com) | ⚪ Untested | — |
| 758 | [cal.com](https://cal.com) | ⚪ Untested | — |
| 759 | [doodle.com](https://doodle.com) | ⚪ Untested | — |
| 760 | [when2meet.com](https://when2meet.com) | ⚪ Untested | — |
| 761 | [typeform.com](https://typeform.com) | ⚪ Untested | — |
| 762 | [surveymonkey.com](https://surveymonkey.com) | ⚪ Untested | — |
| 763 | [forms.google.com](https://forms.google.com) | ⚪ Untested | — |
| 764 | [tally.so](https://tally.so) | ⚪ Untested | — |
| 765 | [jotform.com](https://jotform.com) | ⚪ Untested | — |
| 766 | [airtable.com/app](https://airtable.com/app) | ⚪ Untested | — |
| 767 | [baserow.io](https://baserow.io) | ⚪ Untested | — |
| 768 | [nocodb.com](https://nocodb.com) | ⚪ Untested | — |
| 769 | [grist.com](https://grist.com) | ⚪ Untested | — |
| 770 | [rows.com](https://rows.com) | ⚪ Untested | — |
| 771 | [quadratic.hq](https://quadratic.hq) | ⚪ Untested | — |
| 772 | [hex.tech](https://hex.tech) | ⚪ Untested | — |
| 773 | [deepnote.com](https://deepnote.com) | ⚪ Untested | — |
| 774 | [jupyter.org/try](https://jupyter.org/try) | ⚪ Untested | — |
| 775 | [vscode.dev](https://vscode.dev) | ⚪ Untested | — |
| 776 | [github.dev](https://github.dev) | ⚪ Untested | — |
| 777 | [gitpod.io](https://gitpod.io) | ⚪ Untested | — |
| 778 | [idx.google.com](https://idx.google.com) | ⚪ Untested | — |
| 779 | [cursor.com](https://cursor.com) | ⚪ Untested | — |
| 780 | [chatgpt.com](https://chatgpt.com) | ⚪ Untested | — |
| 781 | [claude.ai](https://claude.ai) | ⚪ Untested | — |
| 782 | [gemini.google.com](https://gemini.google.com) | ⚪ Untested | — |
| 783 | [perplexity.ai](https://perplexity.ai) | ⚪ Untested | — |
| 784 | [poe.com](https://poe.com) | ⚪ Untested | — |
| 785 | [character.ai](https://character.ai) | ⚪ Untested | — |
| 786 | [midjourney.com](https://midjourney.com) | ⚪ Untested | — |
| 787 | [leonardo.ai](https://leonardo.ai) | ⚪ Untested | — |
| 788 | [runwayml.com](https://runwayml.com) | ⚪ Untested | — |
| 789 | [suno.com](https://suno.com) | ⚪ Untested | — |
| 790 | [udio.com](https://udio.com) | ⚪ Untested | — |
| 791 | [elevenlabs.io](https://elevenlabs.io) | ⚪ Untested | — |
| 792 | [descript.com](https://descript.com) | ⚪ Untested | — |
| 793 | [kapwing.com](https://kapwing.com) | ⚪ Untested | — |
| 794 | [clipchamp.com](https://clipchamp.com) | ⚪ Untested | — |
| 795 | [veed.io](https://veed.io) | ⚪ Untested | — |
| 796 | [wevideo.com](https://wevideo.com) | ⚪ Untested | — |
| 797 | [soundtrap.com](https://soundtrap.com) | ⚪ Untested | — |
| 798 | [bandlab.com](https://bandlab.com) | ⚪ Untested | — |
| 799 | [audiotool.com](https://audiotool.com) | ⚪ Untested | — |
| 800 | [figma.com](https://figma.com) | ⚪ Untested | **MINI-BOSS** Custom C++/WASM 2D/WebGL rendering engine, multiplayer CRDT sync, and complex keyboard/pointer capture. |

## Tier 9

**WebGL, WebGPU, WebAssembly & Browser Games**

WebGL2, WebGPU, WASM SIMD/Threads, WebAudio API, Pointer Lock API, Gamepad API, and 60+ FPS frame pacing.

| # | Website | Status | Notes |
| ---: | --- | --- | --- |
| 801 | [threejs.org/examples/](https://threejs.org/examples/) | ⚪ Untested | — |
| 802 | [babylonjs.com](https://babylonjs.com) | ⚪ Untested | — |
| 803 | [playcanvas.com](https://playcanvas.com) | ⚪ Untested | — |
| 804 | [aframe.io](https://aframe.io) | ⚪ Untested | — |
| 805 | [webgpu.github.io/webgpu-samples/](https://webgpu.github.io/webgpu-samples/) | ⚪ Untested | — |
| 806 | [madebyevan.com/webgl-water/](https://madebyevan.com/webgl-water/) | ⚪ Untested | — |
| 807 | [slowroads.io](https://slowroads.io) | ⚪ Untested | — |
| 808 | [bruno-simon.com](https://bruno-simon.com) | ⚪ Untested | — |
| 809 | [neal.fun](https://neal.fun) | ⚪ Untested | — |
| 810 | [neal.fun/infinite-craft/](https://neal.fun/infinite-craft/) | ⚪ Untested | — |
| 811 | [poki.com](https://poki.com) | ⚪ Untested | — |
| 812 | [crazygames.com](https://crazygames.com) | ⚪ Untested | — |
| 813 | [itch.io](https://itch.io) | ⚪ Untested | — |
| 814 | [newgrounds.com](https://newgrounds.com) | ⚪ Untested | — |
| 815 | [kongregate.com](https://kongregate.com) | ⚪ Untested | — |
| 816 | [armor-games.com](https://armor-games.com) | ⚪ Untested | — |
| 817 | [miniclip.com](https://miniclip.com) | ⚪ Untested | — |
| 818 | [coolmathgames.com](https://coolmathgames.com) | ⚪ Untested | — |
| 819 | [krunker.io](https://krunker.io) | ⚪ Untested | — |
| 820 | [shellshock.io](https://shellshock.io) | ⚪ Untested | — |
| 821 | [venge.io](https://venge.io) | ⚪ Untested | — |
| 822 | [ev.io](https://ev.io) | ⚪ Untested | — |
| 823 | [1v1.lol](https://1v1.lol) | ⚪ Untested | — |
| 824 | [slither.io](https://slither.io) | ⚪ Untested | — |
| 825 | [agar.io](https://agar.io) | ⚪ Untested | — |
| 826 | [diep.io](https://diep.io) | ⚪ Untested | — |
| 827 | [arras.io](https://arras.io) | ⚪ Untested | — |
| 828 | [surviv.io](https://surviv.io) | ⚪ Untested | — |
| 829 | [zombsroyale.io](https://zombsroyale.io) | ⚪ Untested | — |
| 830 | [moomoo.io](https://moomoo.io) | ⚪ Untested | — |
| 831 | [paper-io.com](https://paper-io.com) | ⚪ Untested | — |
| 832 | [hole-io.com](https://hole-io.com) | ⚪ Untested | — |
| 833 | [skribbl.io](https://skribbl.io) | ⚪ Untested | — |
| 834 | [garticphone.com](https://garticphone.com) | ⚪ Untested | — |
| 835 | [codenames.game](https://codenames.game) | ⚪ Untested | — |
| 836 | [colonist.io](https://colonist.io) | ⚪ Untested | — |
| 837 | [boardgamearena.com](https://boardgamearena.com) | ⚪ Untested | — |
| 838 | [lichess.org](https://lichess.org) | ⚪ Untested | — |
| 839 | [chess.com](https://chess.com) | ⚪ Untested | — |
| 840 | [online-go.com](https://online-go.com) | ⚪ Untested | — |
| 841 | [tetris.com/play-tetris](https://tetris.com/play-tetris) | ⚪ Untested | — |
| 842 | [tetr.io](https://tetr.io) | ⚪ Untested | — |
| 843 | [jstris.jezevec10.com](https://jstris.jezevec10.com) | ⚪ Untested | — |
| 844 | [oshawa.io](https://oshawa.io) | ⚪ Untested | — |
| 845 | [geoguessr.com](https://geoguessr.com) | ⚪ Untested | — |
| 846 | [openguessr.com](https://openguessr.com) | ⚪ Untested | — |
| 847 | [wordle.nytimes.com](https://wordle.nytimes.com) | ⚪ Untested | — |
| 848 | [context.o](https://context.o) | ⚪ Untested | — |
| 849 | [redactle.net](https://redactle.net) | ⚪ Untested | — |
| 850 | [cookieclicker.ee](https://cookieclicker.ee) | ⚪ Untested | — |
| 851 | [orteil.dashnet.org/cookieclicker/](https://orteil.dashnet.org/cookieclicker/) | ⚪ Untested | — |
| 852 | [universalpaperclips.com](https://universalpaperclips.com) | ⚪ Untested | — |
| 853 | [adarkroom.doublespeakgames.com](https://adarkroom.doublespeakgames.com) | ⚪ Untested | — |
| 854 | [candybox2.github.io](https://candybox2.github.io) | ⚪ Untested | — |
| 855 | [trimps.github.io](https://trimps.github.io) | ⚪ Untested | — |
| 856 | [kittensgame.com](https://kittensgame.com) | ⚪ Untested | — |
| 857 | [melvoridle.com](https://melvoridle.com) | ⚪ Untested | — |
| 858 | [runescape.com](https://runescape.com) | ⚪ Untested | — |
| 859 | [oldschool.runescape.com](https://oldschool.runescape.com) | ⚪ Untested | — |
| 860 | [habbo.com](https://habbo.com) | ⚪ Untested | — |
| 861 | [clubpenguinlegacy.com](https://clubpenguinlegacy.com) | ⚪ Untested | — |
| 862 | [roblox.com](https://roblox.com) | ⚪ Untested | — |
| 863 | [classic.minecraft.net](https://classic.minecraft.net) | ⚪ Untested | — |
| 864 | [eaglercraft.com](https://eaglercraft.com) | ⚪ Untested | — |
| 865 | [dos.zone](https://dos.zone) | ⚪ Untested | — |
| 866 | [js-dos.com](https://js-dos.com) | ⚪ Untested | — |
| 867 | [archive.org/details/softwarelibrary_msdos_games](https://archive.org/details/softwarelibrary_msdos_games) | ⚪ Untested | — |
| 868 | [emulatorjs.org](https://emulatorjs.org) | ⚪ Untested | — |
| 869 | [webrcade.com](https://webrcade.com) | ⚪ Untested | — |
| 870 | [ruffle.rs/demo/](https://ruffle.rs/demo/) | ⚪ Untested | — |
| 871 | [copy.sh/v86/](https://copy.sh/v86/) | ⚪ Untested | — |
| 872 | [bellard.org/jslinux/](https://bellard.org/jslinux/) | ⚪ Untested | — |
| 873 | [webvm.io](https://webvm.io) | ⚪ Untested | — |
| 874 | [daedalos.com](https://daedalos.com) | ⚪ Untested | — |
| 875 | [windows93.net](https://windows93.net) | ⚪ Untested | — |
| 876 | [poolsuite.net](https://poolsuite.net) | ⚪ Untested | — |
| 877 | [chrome.google.com/webstore](https://chrome.google.com/webstore) | ⚪ Untested | — |
| 878 | [musiclab.chromeexperiments.com](https://musiclab.chromeexperiments.com) | ⚪ Untested | — |
| 879 | [learningmusic.ableton.com](https://learningmusic.ableton.com) | ⚪ Untested | — |
| 880 | [learningsynths.ableton.com](https://learningsynths.ableton.com) | ⚪ Untested | — |
| 881 | [beepbox.co](https://beepbox.co) | ⚪ Untested | — |
| 882 | [jummb.us](https://jummb.us) | ⚪ Untested | — |
| 883 | [onlinesequencer.net](https://onlinesequencer.net) | ⚪ Untested | — |
| 884 | [strudel.cc](https://strudel.cc) | ⚪ Untested | — |
| 885 | [tidalcycles.org](https://tidalcycles.org) | ⚪ Untested | — |
| 886 | [hydra.ojack.xyz](https://hydra.ojack.xyz) | ⚪ Untested | — |
| 887 | [patatap.com](https://patatap.com) | ⚪ Untested | — |
| 888 | [incredibox.com](https://incredibox.com) | ⚪ Untested | — |
| 889 | [radio.garden](https://radio.garden) | ⚪ Untested | — |
| 890 | [driveandlisten.herokuapp.com](https://driveandlisten.herokuapp.com) | ⚪ Untested | — |
| 891 | [window-swap.com](https://window-swap.com) | ⚪ Untested | — |
| 892 | [mynoise.net](https://mynoise.net) | ⚪ Untested | — |
| 893 | [asoftmurmur.com](https://asoftmurmur.com) | ⚪ Untested | — |
| 894 | [rainymood.com](https://rainymood.com) | ⚪ Untested | — |
| 895 | [fast.com](https://fast.com) | ⚪ Untested | — |
| 896 | [speedtest.net](https://speedtest.net) | ⚪ Untested | — |
| 897 | [waveform.com/tools/bufferbloat](https://waveform.com/tools/bufferbloat) | ⚪ Untested | — |
| 898 | [browserbench.org/Speedometer3.0/](https://browserbench.org/Speedometer3.0/) | ⚪ Untested | — |
| 899 | [browserbench.org/JetStream/](https://browserbench.org/JetStream/) | ⚪ Untested | — |
| 900 | [copy.sh/v86/](https://copy.sh/v86/) | ⚪ Untested | **MINI-BOSS** Full x86 CPU emulator running Linux/Windows in real-time via WebAssembly JIT compilation. |

## Tier 10

**Real-Time Comms, DRM Streaming & The Final Bosses**

WebRTC (audio/video/data channels), Media Source Extensions (MSE), Encrypted Media Extensions (EME/Widevine), Shadow DOM, Custom Elements, and hardware-accelerated video decoding.

| # | Website | Status | Notes |
| ---: | --- | --- | --- |
| 901 | [web.whatsapp.com](https://web.whatsapp.com) | ⚪ Untested | — |
| 902 | [web.telegram.org](https://web.telegram.org) | ⚪ Untested | — |
| 903 | [discord.com/app](https://discord.com/app) | ⚪ Untested | — |
| 904 | [app.slack.com](https://app.slack.com) | ⚪ Untested | — |
| 905 | [teams.microsoft.com](https://teams.microsoft.com) | ⚪ Untested | — |
| 906 | [meet.google.com](https://meet.google.com) | ⚪ Untested | — |
| 907 | [zoom.us/wc](https://zoom.us/wc) | ⚪ Untested | — |
| 908 | [webex.com](https://webex.com) | ⚪ Untested | — |
| 909 | [jitsi.org](https://jitsi.org) | ⚪ Untested | — |
| 910 | [meet.jit.si](https://meet.jit.si) | ⚪ Untested | — |
| 911 | [whereby.com](https://whereby.com) | ⚪ Untested | — |
| 912 | [gather.town](https://gather.town) | ⚪ Untested | — |
| 913 | [spatial.io](https://spatial.io) | ⚪ Untested | — |
| 914 | [vdo.ninja](https://vdo.ninja) | ⚪ Untested | — |
| 915 | [streamyard.com](https://streamyard.com) | ⚪ Untested | — |
| 916 | [restream.io](https://restream.io) | ⚪ Untested | — |
| 917 | [riverside.fm](https://riverside.fm) | ⚪ Untested | — |
| 918 | [zencastr.com](https://zencastr.com) | ⚪ Untested | — |
| 919 | [loom.com](https://loom.com) | ⚪ Untested | — |
| 920 | [element.io](https://element.io) | ⚪ Untested | — |
| 921 | [app.element.io](https://app.element.io) | ⚪ Untested | — |
| 922 | [mattermost.com](https://mattermost.com) | ⚪ Untested | — |
| 923 | [rocket.chat](https://rocket.chat) | ⚪ Untested | — |
| 924 | [zulip.com](https://zulip.com) | ⚪ Untested | — |
| 925 | [guilded.gg](https://guilded.gg) | ⚪ Untested | — |
| 926 | [revolt.chat](https://revolt.chat) | ⚪ Untested | — |
| 927 | [messenger.com](https://messenger.com) | ⚪ Untested | — |
| 928 | [chat.google.com](https://chat.google.com) | ⚪ Untested | — |
| 929 | [voice.google.com](https://voice.google.com) | ⚪ Untested | — |
| 930 | [skype.com](https://skype.com) | ⚪ Untested | — |
| 931 | [open.spotify.com](https://open.spotify.com) | ⚪ Untested | — |
| 932 | [music.apple.com](https://music.apple.com) | ⚪ Untested | — |
| 933 | [music.youtube.com](https://music.youtube.com) | ⚪ Untested | — |
| 934 | [music.amazon.com](https://music.amazon.com) | ⚪ Untested | — |
| 935 | [tidal.com](https://tidal.com) | ⚪ Untested | — |
| 936 | [deezer.com](https://deezer.com) | ⚪ Untested | — |
| 937 | [soundcloud.com](https://soundcloud.com) | ⚪ Untested | — |
| 938 | [bandcamp.com](https://bandcamp.com) | ⚪ Untested | — |
| 939 | [mixcloud.com](https://mixcloud.com) | ⚪ Untested | — |
| 940 | [pandora.com](https://pandora.com) | ⚪ Untested | — |
| 941 | [iheart.com](https://iheart.com) | ⚪ Untested | — |
| 942 | [tunein.com](https://tunein.com) | ⚪ Untested | — |
| 943 | [audible.com](https://audible.com) | ⚪ Untested | — |
| 944 | [pocketcasts.com](https://pocketcasts.com) | ⚪ Untested | — |
| 945 | [overcast.fm](https://overcast.fm) | ⚪ Untested | — |
| 946 | [netflix.com](https://netflix.com) | ⚪ Untested | — |
| 947 | [disneyplus.com](https://disneyplus.com) | ⚪ Untested | — |
| 948 | [hulu.com](https://hulu.com) | ⚪ Untested | — |
| 949 | [max.com](https://max.com) | ⚪ Untested | — |
| 950 | [primevideo.com](https://primevideo.com) | ⚪ Untested | — |
| 951 | [tv.apple.com](https://tv.apple.com) | ⚪ Untested | — |
| 952 | [peacocktv.com](https://peacocktv.com) | ⚪ Untested | — |
| 953 | [paramountplus.com](https://paramountplus.com) | ⚪ Untested | — |
| 954 | [discoveryplus.com](https://discoveryplus.com) | ⚪ Untested | — |
| 955 | [espn.com/watch](https://espn.com/watch) | ⚪ Untested | — |
| 956 | [dazn.com](https://dazn.com) | ⚪ Untested | — |
| 957 | [fubo.tv](https://fubo.tv) | ⚪ Untested | — |
| 958 | [sling.com](https://sling.com) | ⚪ Untested | — |
| 959 | [tv.youtube.com](https://tv.youtube.com) | ⚪ Untested | — |
| 960 | [crunchyroll.com](https://crunchyroll.com) | ⚪ Untested | — |
| 961 | [hidive.com](https://hidive.com) | ⚪ Untested | — |
| 962 | [mubi.com](https://mubi.com) | ⚪ Untested | — |
| 963 | [criterionchannel.com](https://criterionchannel.com) | ⚪ Untested | — |
| 964 | [shudder.com](https://shudder.com) | ⚪ Untested | — |
| 965 | [britbox.com](https://britbox.com) | ⚪ Untested | — |
| 966 | [acorn.tv](https://acorn.tv) | ⚪ Untested | — |
| 967 | [curiositystream.com](https://curiositystream.com) | ⚪ Untested | — |
| 968 | [nebula.tv](https://nebula.tv) | ⚪ Untested | — |
| 969 | [dropout.tv](https://dropout.tv) | ⚪ Untested | — |
| 970 | [floatplane.com](https://floatplane.com) | ⚪ Untested | — |
| 971 | [tubitv.com](https://tubitv.com) | ⚪ Untested | — |
| 972 | [pluto.tv](https://pluto.tv) | ⚪ Untested | — |
| 973 | [plex.tv](https://plex.tv) | ⚪ Untested | — |
| 974 | [app.plex.tv](https://app.plex.tv) | ⚪ Untested | — |
| 975 | [vimeo.com](https://vimeo.com) | ⚪ Untested | — |
| 976 | [dailymotion.com](https://dailymotion.com) | ⚪ Untested | — |
| 977 | [rumble.com](https://rumble.com) | ⚪ Untested | — |
| 978 | [odysee.com](https://odysee.com) | ⚪ Untested | — |
| 979 | [peertube.tv](https://peertube.tv) | ⚪ Untested | — |
| 980 | [kick.com](https://kick.com) | ⚪ Untested | — |
| 981 | [trovo.live](https://trovo.live) | ⚪ Untested | — |
| 982 | [dl.live](https://dl.live) | ⚪ Untested | — |
| 983 | [afreecatv.com](https://afreecatv.com) | ⚪ Untested | — |
| 984 | [chzzk.naver.com](https://chzzk.naver.com) | ⚪ Untested | — |
| 985 | [twitch.tv](https://twitch.tv) | ⚪ Untested | — |
| 986 | [xbox.com/play](https://xbox.com/play) | ⚪ Untested | — |
| 987 | [play.geforcenow.com](https://play.geforcenow.com) | ⚪ Untested | — |
| 988 | [luna.amazon.com](https://luna.amazon.com) | ⚪ Untested | — |
| 989 | [parsec.app](https://parsec.app) | ⚪ Untested | — |
| 990 | [shadow.tech](https://shadow.tech) | ⚪ Untested | — |
| 991 | [moonlight-stream.org](https://moonlight-stream.org) | ⚪ Untested | — |
| 992 | [stadia.google.com](https://stadia.google.com) | ⚪ Untested | Historical Boss |
| 993 | [store.google.com](https://store.google.com) | ⚪ Untested | — |
| 994 | [cloud.google.com](https://cloud.google.com) | ⚪ Untested | — |
| 995 | [studio.youtube.com](https://studio.youtube.com) | ⚪ Untested | — |
| 996 | [kids.youtube.com](https://kids.youtube.com) | ⚪ Untested | — |
| 997 | [shorts.youtube.com](https://shorts.youtube.com) | ⚪ Untested | — |
| 998 | [twitch.tv](https://twitch.tv) | ⚪ Untested | **PENULTIMATE BOSS** Low-latency HLS/MSE video, extreme WebSocket chat DOM thrashing, animated emotes, and heavy React state. |
| 999 | [netflix.com](https://netflix.com) | ⚪ Untested | **CO-FINAL BOSS** Strict EME/Widevine DRM, adaptive 4K HDR MSE streaming, custom subtitle rendering, and hardware-accelerated compositing. |
| 1000 | [youtube.com](https://youtube.com) | 🟡 Partial | **THE FINAL BOSS** Polymer/Lit Web Components, deep Shadow DOM trees, Custom Elements, Media Source Extensions (MSE), EME/DRM, AV1/VP9/H.264 hardware decoding, massive JavaScript bundles, live chat DOM thrashing, Service Workers, Ambient Mode canvas blur, and relentless SPA navigation. Earlier homepage checks did not verify playback or live chat. |
