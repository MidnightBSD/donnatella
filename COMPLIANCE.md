# Compliance notes — donnatella (donnatella)

How the engine was checked against the classic Acid tests and the W3C CSS1
test suite, what passes, and what is known to deviate. Renderings were made
headlessly with `donnatella-dump --render` (cairo/pango) and pixel-checked with
ImageMagick; expected colors counted with a 6% fuzz tolerance.

## HTML 4.01 element inventory

A parse-and-serialize audit exercised 91 HTML 4.01 element names across
Strict, Transitional, and Frameset fixtures. All 91 were handled in HTML4,
HTML5, and XHTML parsing modes. The HTML4 parser expanded the historical
`isindex` element into a form, and the other modes retained the element.
The 273 fixtures count parser coverage. Behavioral and rendering coverage
is tracked by feature below.

## Acid tests (https://acidtests.org/)

| Test | Result |
|------|--------|
| Acid 1 (sec5526 display/box/float/clear) | Renders. Blue `html` canvas background now propagates to the viewport, white body, red `dt`, orange `#FC0` floated `li`/`blockquote`, black borders all present. Floats + `clear: both` place the final paragraph below the floats. |
| Acid 2 | Renders without crashing. `position: absolute/fixed/relative` implemented; shrink-to-fit (`width: auto`) for abs boxes via max-content estimate; `min/max-width/height` clamps; `<link rel="stylesheet">` (incl. `rel="appendix stylesheet"` and `data:` CSS) now honored, which removes the stray red `.picture` background. Face elements (red eyes/nose, yellow, black bars, `data:` URI images) all present in the right regions. Known deviations: `z-index`/paint order is DOM order, `:hover` not applicable headlessly, table layout is block-ified (`ul { display: table }` treated as block). |
| Acid 3 | Renders without crashing; grey `#D9D9D9` blocks and text lay out. Known deviations: percentage heights resolve against width (no containing-block height tracking), no table layout, `margin: auto` horizontal centering only. |

New engine features added while chasing these tests: canvas background
propagation from the root element, `position: static/relative/absolute/
fixed` with `top/right/bottom/left` offsets, `clear: left/right/both` for
blocks and floats, `min/max-width/height`, shrink-to-fit for absolutely
positioned boxes, `<link rel=stylesheet>` loading (token list, `data:` URIs).

## W3C CSS1 test suite, section 5.5 (borders, float, clear)

https://www.w3.org/Style/CSS/Test/CSS1/current/sec55.htm — all 53 pages
(test5501–test5526c) render without errors. Spot-checked pixel content:

- 5501–5510 (border-color/width/style): aqua/silver/gray/white fills and
  borders present in every variant.
- 5511–5515 (font shorthand etc.): silver backgrounds present.
- 5516–5522 (border-style/color combos): black/silver present; colored
  elements that are zero in the harness reference colors inside CSS rules
  that do not match any element (e.g. `:hover`) or external GIFs not on disk.
- 5523–5524: silver present.
- 5525 (float) / 5526 (clear): silver paragraph blocks present; the orange
  `vblank.gif` images are external files not fetched in the harness, so
  orange counts are 0 by construction — float/`clear` layout itself is
  exercised and covered by unit tests (`float_left_pushes_text_right`,
  `float_right_via_css`, `clear_both_pushes_block_below_floats`, …).
- 5525b–5526c: expected colors present (gray/white/#66CCFF/yellow/blue/
  black all detected where the test paints them).

## Unit-test coverage

`cargo test --workspace`: 158 tests, 0 failures, 0 warnings. Layout tests
include floats, `clear`, `position` absolute/relative (incl. right/bottom
offsets and viewport containing block), canvas background propagation,
replaced-box sizing (CSS > attribute > natural > 300x150) and alt text.
Render tests cover PNG/JPEG/GIF decode, SVG rasterization, `src`/`href`/
`data:` image collection and pixel output. Net tests cover `data:` URIs.

## Real-site comparison: justjournal.com vs Firefox

Compared a Firefox window on `:0` against `donnatella-dump --width 2200`
of https://justjournal.com/ (Bootstrap 3 + custom CSS). The comparison
exposed and fixed:

- **CSS parser died on `:not([controls])`**: a `Function` token's matching
  `)` decremented the prelude depth below zero, so the whole stylesheet
  after the first `:not([...])` was dropped (bootstrap parsed as 4 rules
  instead of 1118). Fixed in `consume_prelude`/`skip_bad_declaration`.
- **`@media` was applied unconditionally**: now `min/max-width` are
  evaluated against the viewport (`set_viewport_width`), and `@media
  print` no longer applies on screen — its `background: 0 0 !important`
  was wiping all `background` shorthands.
- **No `:before`/`:after` support**: pseudo-element rules polluted the
  originating element and generated no content. Now routed to a
  pseudo-element style map; `content` text boxes are generated, so
  bootstrap's `.row:after { clear: both }` clearfix contains floats
  (page height went from 294px collapsed to 2197px).
- **Longhand properties ignored**: `margin-left: auto` etc. never reached
  layout; now merged over shorthands per side (`margin`, `padding`,
  `border-width`, `border-style`, `border-color`). `.container` now
  centers at 1170px like Firefox.
- **`border` shorthand unsupported**: now parsed (width/style/color)
  and painted per-side in `border-color`.
- **`background-image: url(...)` unsupported**: now parsed (with
  repeat/repeat-x/repeat-y/no-repeat) and painted via cairo patterns;
  the header gradient band renders.
- **`font` shorthand** (e.g. `font: 2em sans-serif`) now parsed.
- Float percentage widths were resolved twice (50% of the float's own
  width); `clear` now advances the parent's height.
- Replaced boxes (inputs, images) now paint their background/border.

After the fixes the render matches Firefox's palette and structure:
blue header band, grey jumbotron, centered 1170px container, two-column
float layout, `#ccc` borders, full 2197px page.

Remaining known gaps on this page: `linear-gradient()` button
backgrounds, Font Awesome icon glyphs (`:before` content renders but the
icon webfont is not used), table-cell layout, and exact font metrics.

## Real-site comparison: midnightbsd.org vs Firefox

Compared the Firefox tab for https://www.midnightbsd.org/ against
`donnatella-dump --width 2200`. Fixes this exposed:

- **`@import url(...)` was dropped entirely** — essence.css pulls in
  menu.css/home.css/xtra.css via @import, so the whole page was unstyled.
  New `donnatella_css::expand_imports` (recursive, depth-limited) wired into
  both front ends.
- **`background: <color> url(...) ...` lost the color** when a url was
  present — the shorthand color parse failed on the multi-token value.
  Now the first color token is extracted (the dark `#14202f` header band
  renders again).

After the fixes the render matches Firefox's structure: centered 1002px
`#globe` wrapper with shadow strips, dark header with the logo image
(text-to-image replacement via `height:0; padding-top:235px`), nav menu,
welcome box, mascot image, footer. 170 tests, 0 failures.

Remaining gaps on this page: webfonts (Google Fonts Macondo/Slabo/Oxygen
fall back to system fonts), `height: 100%` resolves against width (page
height inflates), hover states, and exact font metrics.

### Percentage font sizes made text invisible

`font: 100% Oxygen, ...` on `body` and `font-size: 90%` on the columns
computed to 0px, hiding the welcome text, news, advisories and links.
`font-size` is now computed to pixels in the cascade, against the parent's
size, so `%`, `em`, `rem`, `smaller` and `larger` do not compound through
inheritance. The `font` shorthand expands to its style, weight, size and
family longhands, which cascade and inherit normally.

Still missing: the shorthand's line height is ignored, `line-height` in
`%`/`em` is inherited as specified instead of as a computed length, and
`rem` outside `font-size` is always 16px.

### Floated menus pushed off screen

Only "Home" showed in the navigation menu. Floats with `width: auto` now
shrink to fit, hold and grow around their own floats, include margins when
placed, and move down when a row is full. `margin` and `padding` shorthands
expand to longhands in the cascade, and any author declaration for them
beats the built-in style sheet (`ul { padding: 0 }` removes the list indent).

Not covered: block formatting contexts from `overflow`, and floats beside
tables and other new contexts. Some inline-blocks are narrower than their
text.

### Images with `height: auto`

`img { height: auto }` collapsed images to zero height. `auto` now keeps the
aspect ratio, `max-`/`min-` sizes apply to replaced boxes, percentage widths
resolve against the containing block, and percentage heights against a
definite containing height. Grid does not re-resolve percentages after sizing
its tracks.

WPT at `632168c802cb34916c0400998424dbe0e4f65a9e`, Ubuntu 26.04, this
repository's reftest script over the 19 `css/` directories in the table
below: 3107/9364 before the float change and 3166/9364 with it (86 new
passes, 27 new failures). The script's pass counts were all zero under
ImageMagick 7 until it learned that output format.

### `auto` sizes, table widths and stretched absolute boxes

An explicit `width: auto` or `height: auto` no longer computes to zero,
percentage-width children no longer collapse a float, a table's preferred
width is the sum of its columns, and an absolutely positioned box with
`width: auto`, `left` and `right` fills the space between them.

Same WPT setup: 3153/9364 before this change, 3154/9364 after (10 new
passes, 9 new failures). The failures passed only while the affected boxes
had no width. They need `position: sticky`, grid lanes, or a correct static
position: an absolute box without offsets is still placed at the top left.
Heights are not stretched between `top` and `bottom`.

### Script compatibility

Legacy built-ins (`String.prototype.substr`) are enabled, a node keeps one
wrapper object, `element.attributes` returns a snapshot, assigning
`element.style` properties updates the `style` attribute, and
`navigator.plugins`/`mimeTypes` are empty lists.

Scripts can measure the page: `offsetWidth`/`Height`/`Left`/`Top`/`Parent`,
`clientWidth`/`Height`, `getBoundingClientRect`, `getClientRects`,
`window.innerWidth`/`Height`, and box dimensions from `getComputedStyle`. The
page is laid out on demand and reused until the DOM changes; after two
seconds of layout on one page, scripts see the last result.

Not covered: other `getComputedStyle` properties (only the inline style),
scrolling offsets (`scrollWidth` equals `clientWidth`), static images that
have not loaded yet and webfonts not yet installed (measured without them),
and the browser does not keep a page's scripts running after the first
render, so the HTML5 Gallery on midnightbsd.org/screenshots draws but does
not respond to clicks.

### Form controls ignored their CSS

On justjournal.com, buttons drew as blank 300x150 boxes. Inline controls now
keep their backgrounds, borders, padding and radius; buttons and text fields
take their size from their label or `size` and their padding; placeholders
are drawn; and a block image inside a link is centred by auto margins.

Not covered: `::placeholder` styling, `line-height` from the `font`
shorthand, `<select>` width from its options (still 300px), styled child
elements inside `<button>`. See [Block margin collapse](#block-margin-collapse)
for the current layout coverage.

### Passwords in form addresses

A form with no `method` whose script sends it by hand fell back to a `GET`,
putting the password in the address. A web `GET` submission with a filled
password field is refused with a status message.

### Scripts stay alive with the page

Each page has a thread that keeps its script engine and live document until
the tab navigates away. Clicks and form submits reach `addEventListener`,
`on…` property and attribute handlers, bubble to the document, and can be
canceled. `window.onload`, or `<body onload>`, runs when the page loads. Typing raises `input`/`keyup`, then `change` on leaving the field.
Timers keep running; script changes repaint at most four times a second.
`XMLHttpRequest` is asynchronous and limited to the page's own origin,
redirects included.

Deviations: `keydown`/`keypress` and mouse movement events are not raised and
keys cannot be canceled; a checkbox toggles after its `click` handlers run;
`fetch`, synchronous XHR and cross-origin requests (CORS) are not supported; a script that never returns stops its page responding.
`donnatella-dump` still runs scripts once and has no `XMLHttpRequest` network.

`HttpOnly` cookies are sent to the server only: scripts cannot read them,
replace or delete them through `document.cookie`, or see `Set-Cookie` headers.
Only pages loaded from disk may load `file:` stylesheets (including
`@import`), background images and fonts, as was already true of their scripts,
images and frames.
Cookies containing control characters are refused. A `Domain` on the Public
Suffix List (`com`, `co.uk`, `github.io`) is refused, or limited to that host
when it is the request host. The list is compiled in by the `psl` crate, so
updating it takes a `cargo update -p psl` and a rebuild.

## Known deviations (phase 3 scope)

- No table layout (`display: table*` treated as block), no margin
  collapsing, no `z-index` stacking (paint order = DOM order).
- Percentage heights resolve against the containing block width; `bottom`
  offsets against an infinite (viewport) containing block are ignored.
- `position: fixed` is anchored to the viewport at document origin (no
  scrolling support yet).
- CSS support: no `content`/generated content, no CSS grid (flexbox landed in
  phase 8; `display: grid` still parses as block), no `gap` property.

## Update: webfonts, viewport-relative heights, cookies & storage

- **`@font-face` webfonts**: `donnatella_css::collect_font_faces` parses
  `@font-face` (incl. nested in `@media`); `donnatella_render::webfont::install_webfonts`
  downloads the best `src` (prefers ttf/otf/ttc/woff over woff2) into
  `~/.cache/donnatella/fonts/` and registers it with fontconfig via
  `FcConfigAppFontAddFile`. `PangoMetrics` now uses a fresh
  `pangocairo::FontMap` per render so fonts registered after GTK startup are
  visible. `FontSpec.family` keeps the full comma-separated `font-family`
  list (pango >= 1.44 resolves the list in order). Verified on
  midnightbsd.org: Macondo, Slabo 27px and Oxygen (2 weights) install as TTF
  (Google serves truetype to our UA) and pango resolves `Macondo` by name
  (measured width differs from the fallback font).
- **Percentage heights**: `Layout::run_with_viewport` /
  `build_and_layout_*_vh` take an optional viewport height; `height: N%`,
  `min/max-height: N%` and replaced-box `%` heights resolve against it.
  Without a viewport height (headless dump) `%` heights behave as `auto`
  (CSS 2.1 §10.5) — this fixes the midnightbsd.org dump being exactly as
  tall as its width. The browser passes the scrolled-window's visible
  height; the paint surface is sized to `content_height()` so content
  overflowing a `height:100%` root still renders.
- **Viewport units**. The cascade resolves `vw`, `vh`, `vmin`, and `vmax`
  against the supplied CSS viewport dimensions. These units work in inline
  and stylesheet declarations, including logical sizes and values supplied
  through custom properties. Tests cover changing both viewport dimensions
  and resolving the new lengths.
- **Cookies + Web Storage** (new crate `donnatella-storage`, sqlite3):
  RFC 6265-style jar (Domain/Path/Expires/Max-Age/Secure/HttpOnly/SameSite,
  domain- and path-matching, expiry, `Cookie:` request headers, redirect
  hops included, HTTP/1.1 + HTTP/2), persisted in
  `~/.local/share/donnatella/donnatella.sqlite`. `localStorage` is
  per-origin and persisted in the same DB; `sessionStorage` is in-memory.
  `donnatella-net::Client` carries the jar (`cookies` field);
  `donnatella-js` exposes `document.cookie`, `localStorage` and
  `sessionStorage` (getItem/setItem/removeItem/clear/key/length) via
  `JsEngine::with_storage`. Both front ends route all fetches through the
  shared store. End-to-end test: local server sets `Set-Cookie`, second
  request carries `Cookie: SID=xyz789`.

Known deviations updated: percentage heights now use the viewport height
when the front end supplies one; hover/`@media` hover states still not
applied; no margin collapsing / table layout / z-index (unchanged).

## Update: table layout (display: table*) + @import base-URL fix

- **@import fix**: `@import url(...)` now resolves against the URL of the
  stylesheet that contains it (each `<link>`/`<style>` is expanded with its
  own base). Previously `@import url("menu.css")` inside `/css/essence.css`
  resolved to `/menu.css` (404), so `home.css` never loaded and
  `#welcome h2` rendered in the body font instead of Macondo 16px.
  Regression test included.
- **Tables**: `display: table / table-row / table-row-group / table-cell /
  table-caption` (UA sheet maps `table/tr/td/th/...`), automatic table
  layout (CSS 2.1 §17.5 simplified): per-column preferred/minimum widths
  from cell content, extra space distributed proportionally, fixed
  `width` on the table honored, `colspan` spans columns, row height = max
  cell height, anonymous row/cell generation for stray children, `clear`
  works on table boxes (bootstrap clearfix `:after { display: table }`).
  Cell padding/borders paint as box borders. Limitations: no
  `border-collapse: collapse` merging, `border-spacing` ignored (0),
  no `rowspan`, no column `<col>` widths.

## Update: full table limitations addressed

- **`border-collapse: collapse`**: shared grid lines resolved to the widest
  border (internal lines halved onto adjacent cells, outer lines onto the
  table box) so adjacent cell borders merge instead of doubling.
- **`border-spacing`** (1- or 2-value) and the HTML `cellspacing` attribute:
  cells are pitched by column width + spacing; auto-width tables grow to fit
  content + spacing. `border` attr on `<table>` also honored (CSS wins).
- **`rowspan`**: grid placement with an occupancy map; spanning cells skip
  occupied slots in later rows, stretch to the sum of spanned row heights, and
  push extra height into those rows when their own content is taller.
- **`<col>`/`<colgroup>` widths** (CSS `width` or `width` attr, with `span`,
  including the HTML5 parser's implicit colgroup wrapping): fixed columns take
  their width (percentages against the column area); leftover table width is
  distributed among unspecified columns by preferred/min content width, or
  evenly when all are specified.

## Update: all previously-listed table gaps are now implemented

- **`table-layout: fixed`** (CSS 2.1 §17.5.2.1): column widths come from
  `<col>` widths and the first row's cells' `width` (plus `width` attributes);
  remaining width splits evenly. Cell content never influences widths.
  `width: auto` + fixed fills the containing block.
- **`vertical-align` in cells**: top/middle/bottom shift cell content within
  the (possibly rowspan-spanned) cell height; cells stretch to row height.
  `td`/`th` default to `middle`; `baseline` is approximated as `top`.
  HTML `valign` on `td`/`tr` works (row value inherited by cells).
- **`caption-side: top|bottom`**: captions are laid out at the table width
  above/below the grid; `caption` defaults to `text-align: center`.
- **`cellpadding` / `rules` / `border` / `frame` / `width` / `align` /
  `bgcolor` attributes** work without any CSS (HTML4 presentational hints;
  author CSS always wins). `border>0` implies `rules=all`; `frame` picks which
  outer edges get the border. `cellspacing` as before.
- **`border-collapse` conflict resolution** (CSS 2.1 §17.6.2.1): per grid
  line, `hidden` beats all, then wider beats narrower, then style rank
  (double > solid > dashed > dotted > ridge > outset > groove > inset), then
  source priority (cell > row > table; row groups are flattened, so they lose
  to rows). The winner's color paints both halves of internal lines; outer
  lines go to the table box. Per-side `border-style`/`border-color` are parsed
  and painted (dashed/dotted as dash patterns, double as two lines;
  ridge/outset/groove/inset paint as solid — no 3D shading).

Still approximate: `vertical-align: baseline` in cells (treated as top),
`rules=groups` only draws lines between row groups, `table-layout: fixed`
ignores colspan>1 cells in the first row, and cell `width` attributes only
fix columns under `table-layout: fixed`.

## Update: phase 2 CSS property coverage + @media

Newly supported in the cascade → box tree → layout → paint pipeline
(`donnatella-css`, `donnatella-layout`, `donnatella-render`):

- **Text**: `text-decoration` (underline/overline/line-through, painted as
  cairo lines over the pango text), `text-indent` (first line only),
  `letter-spacing` (pango letter-spacing attribute at paint time, counted in
  layout metrics), `word-spacing` (counted in layout metrics; pango has no
  word-spacing attribute so paint relies on layout width), `text-transform`
  (uppercase/lowercase/capitalize applied to run text at box-tree time).
- **Box**: `box-sizing: content-box|border-box` (border-box honored in block
  layout; `b.width`/`b.height` are uniformly border-box now),
  `border-radius` (background, background-image and uniform borders clipped /
  stroked to the rounded rect), `overflow: hidden` (cairo clip to the border
  box), `opacity` (cairo group + `paint_with_alpha`), `visibility`
  (hidden boxes skipped at paint, children still painted; inherits),
  `z-index` (children painted in stable z order, static = 0).
- **Lists**: `display: list-item` supports block and inline flow forms.
  Inside markers participate in inline layout. Outside markers use the item's
  top-left placement approximation. List shorthands expand before the cascade.
  Marker boxes support string values, URL images, linear and centered radial
  gradients, and basic `::marker` content, color, and font styling.
  Generated quote keywords honor inherited or overridden quote pairs and
  select automatic marks from the surrounding language. Ordered lists use signed document-order counters,
  including `ol[start]`, `ol[reversed]`, and `li[value]`. CSS reset, increment,
  set, and generated `counter()`/`counters()` share that evaluator. Invalid
  counter declarations are filtered before cascade selection. Integer counter
  values are supported. CSS math functions in counter values are pending. Built-in
  formatting includes Latin, Greek, Roman, Armenian, and Georgian. Author
  counter styles support extends and text-based cyclic, fixed, and symbolic
  systems. Explicit radial centers and radii, gradient interpolation hints,
  complete outside-marker geometry, and the remaining counter-style
  descriptors and systems are pending.
- **`@media`**: proper `not`/`only`/`and` prelude logic, media types
  (`all`/`screen` match, others don't), and features `min/max-width`,
  `width`, `min/max-height`, `height` (viewport height threaded through
  `style_document_full_vh` / `build_and_layout_with_images_vh`),
  `orientation`, `device-width/height` aliases.
- **Bug fix**: inline content inside `<span>` etc. was dropped at layout
  (anonymous-block flattening didn't recurse); fixed — inline children of
  anonymous blocks now reach the line builder.

Known approximations: word-spacing is not painted by pango (only layout
width), z-index is a paint-order sort (no real stacking contexts),
border-radius strokes the border rounded only when all four radii match the
border widths uniformly, and `text-decoration` lines span the whole run
(not per-glyph).

Quirks note (F10): unitless lengths in the parser parse as px, which matches the
quirks-mode unit rule and is applied unconditionally for now.

## Web Platform Tests (WPT) reftest conformance

Harness: `tools/wpt/run_reftests.sh` (sparse WPT checkout, reftest pairs via
`<link rel="match">`, testharness.js/mismatch tests skipped). Each test and its
reference are rendered headless with `donnatella-dump --render --width 800`,
normalized to the same size as RGB PNG (ImageMagick quirk: it writes grayscale
PNGs for gray content and `compare` then silently reports AE=0 for cross-colorspace
pairs, so the script forces `png:color-type=2`), and pixel-compared with
`compare -metric AE -fuzz 5%`. Pass = differing pixels <= max(50, 0.2% of total).
Raw output: `tools/wpt/last-run/`.

Results (this build, viewport width 800):

| WPT directory | pass/total | % |
|---|---|---|
| css/CSS2 | 106/294 | 36% |
| css/css-tables | 50/104 | 48% |
| css/css-borders | 87/210 | 41% |
| css/css-lists | 100/180 | 55% |
| css/css-box | 6/7 | 85% |
| css/css-backgrounds | 190/535 | 35% |
| css/css-position | 60/168 | 35% |
| css/css-display | 33/84 | 39% |
| css/css-conditional | 54/114 | 47% |
| css/css-ui | 867/908 | 95% |
| css/css-values | 35/106 | 33% |
| css/css-text | 382/1292 | 29% |
| css/css-overflow | 210/669 | 31% |
| css/css-fonts | 138/301 | 45% |
| css/css-images | 185/482 | 38% |
| css/css-multicol | 55/148 | 37% |
| css/css-writing-modes | 71/214 | 33% |
| css/css-flexbox | 329/629 | 52% |
| css/css-grid | 291/1465 | 19% |
| **total** | **3249/7910** | **41%** |

Dominant failure causes (see `last-run/failures-*.txt`): missing margin
collapsing (block-in-inline / normal-flow / float tests), float placement
precision, absolute-position sizing (`visudet`), and tests depending on the
Ahem font metrics or absolute `/resources/...` URLs (unreachable under
`file://`). Many "failures" are 1–2px text-metric differences against the
reference's expected browser rendering, not structural errors.

Reproduce: `sh tools/wpt/run_reftests.sh /path/to/wpt ./target/debug/donnatella-dump /tmp/wpt-out 800 css/CSS2 ...`

### CSS Lists baseline (2026-12-26)

Donnatella `cb631ce`, WPT `078ddfbdf50e1444e3de9f3f47de93bee84e28c0`.

| Run | Matches / tests |
|---|---:|
| Static headless pixel comparison using WPT per-test tolerances | 69 / 160 (43.1%) |
| Existing repository reftest script using its global tolerance | 101 / 180 (56.1%) |

The static run used a clean dump build, loopback HTTP for WPT resources,
the WPT Ahem font, and an 800 × 600 comparison area. The dump CLI lays out
at width 800 without an explicit viewport height. The comparison used each
test's `rel=match` and `rel=mismatch` references and required exact pixels
unless the test declared a fuzzy tolerance. All 69 matches were exact, and
all 160 tests rendered. The static score excludes 45 scripted reftests,
38 testharness documents, 17 crash tests, and two visual checks without
references. The existing script skips mismatch tests, leaves scripts off,
and allows small differences through its global tolerance. For example,
it accepted `list-type-none-style-image.html` and
`counter-increment-inside-display-contents.html`, both of which visibly
differed from their references in the static run.

| Static test family | Pixel matches / tests |
|---|---:|
| CSS counter fixtures (`counter*`, `counters*`, `foo-counter*`, and `implicit-and-explicit*`) | 11 / 53 |
| Marker text compared with generated counter content (`content-property/`) | 0 / 12 |
| String marker types (`list-style-type-string-*`) | 0 / 8 |
| Inline and inline-block list fixtures (`inline-list*` and `inline-block-list*`) | 0 / 5 |
| Outside marker layout (`outside-marker-*`) | 11 / 16 |
| Reversed HTML numbering (`li-value-reversed-*`) | 28 / 37 |

A pixel match can occur when both sides use an unsupported feature.
`li-value-reversed-001.html` and its reference both fall back to sequential
numbering even though the expected sequence is 7, 6, 5.
`list-style-image-gradients.html` matches its reference while both omit the
blue image markers. These cases count as pixel matches in the table.

### CSS Lists implementation milestone

The checked-in fixed-viewport runner reproduced 69/160 on the grid branch
before the list changes and measured **103/160 (64.4%)** with the list changes
integrated. Both runs used the pinned WPT revision above. The integrated run
had 38 new matches, four former matches now differing, zero render errors,
and zero resource errors.

| Static test family | Baseline | Integrated |
|---|---:|---:|
| CSS counter fixtures | 11 / 53 | 38 / 53 |
| Reversed HTML numbering | 28 / 37 | 37 / 37 |
| Inline and inline-block list fixtures | 0 / 5 | 1 / 5 |
| Outside marker layout | 11 / 16 | 11 / 16 |
| Marker text compared with generated counter content | 0 / 12 | 0 / 12 |
| String marker types | 0 / 8 | 0 / 8 |

The independent controls confirm reversed ordinals render 7, 6, 5 and
inside markers reserve inline width. The gradient control still fails.
`list-type-none-style-image.html` now matches with the green image marker
present. `list-style-image-gradients.html` now differs because the URL
reference paints its image and the gradient test still lacks a marker.
The other former matches are `list-item-definition.html`,
`marker-quotes.html`, and `nested-marker.html`. Generated list-item markers,
quote content, and remaining layout and script gaps are tracked in the
[CSS Lists plan](CSS-LISTS-PLAN.md).

### CSS Lists follow-up

The pinned static suite increased from 103/160 to **124/160 (77.5%)**.
All 21 changed outcomes became matches, with zero render or resource errors.
The run includes corrected child-selector indexing and leading HTML BOM
handling. Counter and marker references now retain spaces across inline
runs, and inline-block preferred widths account for collapsed separators.
All three independent controls pass. Both sides of the gradient fixture
paint the expected blue marker, and the marker quotes fixture matches
exactly. Scripted coverage and 36 static differences remain open.

The HTML list DOM interfaces expose `ol.start`, `ol.reversed`, `li.value`,
and the applicable legacy `type` and `compact` attributes. Ordered-list
numbering and DOM getters share the same integer parsing rules. A reversed
list with no `start` attribute reports `start === 1` through its DOM getter
and starts rendering at its list length. All 39 assertion groups from six
pinned list WPT files passed in the dump CLI with a local assertion shim.
[HTML list interfaces](https://html.spec.whatwg.org/multipage/grouping-content.html#the-ol-element).

## Update: phase 8 — CSS flexbox + google.com rendering fixes

- **Flexbox** (`display: flex`/`inline-flex`): `layout_flex_f` in
  `crates/donnatella-layout/src/layout.rs` implements the §9 algorithm
  axis-abstracted: hypothetical main sizes (basis/width/max-content, dry-run
  for column), greedy line breaking on wrap, grow/shrink distribution
  (shrink weighted by base size), min/max clamping, `justify-content`,
  `align-items`/`align-self`/`align-content` (incl. stretch), `order`,
  reverse via mirroring, anonymous flex items for text runs. Flex props are
  parsed in `resolve_props` (`flex` shorthand: `none`/`auto`/`initial`/
  `<grow> <shrink>? <basis>?`). WPT `css/css-flexbox`: 329/629 (52%)
  — the rest mostly need Ahem font metrics, `flex-basis: content`,
  percentage margins, or nested-flex corner cases. `inline-flex` is an
  atomic inline-level box; `inline-grid` remains on the block-level path.
  Horizontal row flex containers include item gaps in their min/max-content
  widths; column and vertical-writing intrinsic sizing remains incomplete.
  Flex layout now uses
  `row-gap` and `column-gap` when wrapping, flexing, and aligning items
  and lines. It accepts the `gap` and `flex-flow` shorthands. Inline flex
  flow follows RTL direction in horizontal writing modes. Logical margins
  and size constraints cascade against their physical equivalents and
  follow the computed direction and writing mode. Vertical writing layout
  remains incomplete. The 48 pinned gap reftests now produce 18 exact
  matches, up from 13 before the logical properties change. Seven gained
  a match and two vertical-writing pairs lost a match. The logical
  computed-value fixtures passed 34 of 60 cases under a headless harness.
  Remaining cases cover percentages, intrinsic sizing, `calc()`, and
  computed minimum sizes. GTK verified the expected RTL item positions.
- **Block-in-inline fix**: inline elements with block-level children
  (e.g. `<center><div>…`, google.com) previously had the block children
  dropped by `flatten_inline`, rendering the page nearly empty. Such
  elements are now promoted to block-level in `box_tree.rs`; UA sheet gained
  `center` (and `details`/`dialog`) as block.
- **Hidden form controls**: UA sheet gained `input[type=hidden] { display:
  none }` and `[hidden] { display: none }` — hidden inputs previously rendered
  as 300x150 replaced boxes.
- **JS per-script error isolation**: `run_document_scripts` no longer
  aborts all remaining scripts on the first uncaught error (`r?`); each
  script's error is pushed to the console log (devtools Console / dump
  stderr) and later scripts still run — browser behavior. Timer callbacks
  and event listeners are isolated the same way. Reproduced with
  google.com's gstatic bundle (`TypeError: not a callable function` in boa)
  — that boa-side conformance gap remains, but no longer kills the rest
  of the page.
- `donnatella-dump --run-scripts` now loads external `src=` scripts (resolved
  against `--url`) and prints captured console messages as
  `[console.<level>] …`.
- **`display: inline-block` on non-replaced elements** now works: new
  `BoxKind::InlineBlock`, laid out shrink-to-fit (clamp of max-content /
  min-content / available) in `LineBuilder::flush`, carried through
  `InlineItem.ibox`. Previously such elements were mapped to `Replaced` and
  rendered as 300x150 grey placeholders — this is why google.com's header
  links and search box didn't render. 3 regression tests.
- **Embedded HTML documents**: browser iframes with `src` and `srcdoc` are
  parsed and painted as independent child documents at the iframe's width and
  height. Child CSS and images resolve against the child's effective URL;
  `srcdoc` inherits the parent's effective base URL (including `<base href>`),
  and remote documents cannot fetch local
  `file:` URLs. A shared embedded-document renderer returns the child DOM,
  layout tree, effective URL, and bitmap for framesets and object documents.
  Links inside an iframe navigate that child context; named sibling targets and
  `_top`/`_parent` are routed through the frame target logic. An isolated GTK
  fixture verified the named target and subsequent self navigation, with the
  other frame preserving its displayed page in both cases. HTML width and
  height attributes size the parent box, and the iframe document lays out at
  the final CSS-used size, subject to the embedded viewport size limit.
  Body page margins use the HTML rendering precedence: body `marginwidth`/
  `marginheight`, then `leftmargin`/`topmargin`, then the containing frame's
  corresponding attribute, then 8px. Invalid first-present values choose the
  8px default. Author CSS margins override these zero-specificity hints.
  Container values stay in child-document rendering state and do not add
  synthetic attributes. Layout and embedded-document tests cover the pinned
  iframe body-margin support cases.
  Wheel input scrolls the child under the pointer and passes to the outer
  page when the child has reached its limit. Painting and hit testing use
  the same offset inside the child's bounds. Wheel repaints reuse the child
  response and decoded resources, including cached POST responses. Child
  scrollbars, scripts, nested embedding, history, and
  some popup targets remain open.
- **Form controls** (`input`/`button`/`select`/`textarea`) paint as white
  bordered fields with their label (input `value` / element text, stored in
  `BoxNode::control_label`, clipped to the box) instead of grey boxes — unless
  a background is styled. google.com now shows its search field and the
  "Google Search" / "I'm Feeling Lucky" buttons (live-verified on :0,
  logo + header + footer render too). Note: with scripts enabled, google's
  own JS mutates styles and the button labels can garble — that is the
  post-script DOM, reproduced headlessly with `--run-scripts`.
- New debug tool: `cargo run -p donnatella-layout --example boxes --
  page.html --width 1024 --css style.css --filter substr` prints the laid-out
  box tree (kind/tag/x/y/w/h/display/control-label).

## Update: phase 7b — interactive form controls (focus / typing / submit)

- **`hit_test` fix (engine)**: zero-size boxes (line boxes are laid out with
  width 0; empty table cells too) no longer reject the hit test — their
  children are still searched, and a non-contained zero-size box never
  claims the point itself. Previously a click anywhere inside a line box
  fell through to the parent block, so controls inside table cells/lines
  (e.g. the google.com search box) were unreachable. Regression test
  `hit_test_reaches_control_inside_zero_width_line` in
  `crates/donnatella-layout/tests/layout.rs`.
- **Focus/typing/submit in the browser** (`apps/donnatella-browser`):
  `PageState` gained `focus_path` / `input_values` / `checked_paths` keyed by
  stable DOM path; `handle_click` focuses text-like inputs and toggles
  checkboxes; a capture-phase key controller routes keys to the focused
  control (chars append, BackSpace deletes, Enter submits the form via
  `form_get_url`, Esc blurs, Ctrl/Alt/Meta pass through); state is re-applied
  to the post-script DOM in the render worker (`apply_control_state`) and the
  focused control paints a blue ring (`BoxNode.focused`, `donnatella-render`).
  Live-verified on :0: google.com → click search box → type "midnightbsd" →
  Enter → `https://www.google.com/search?...&q=midnightbsd&...` loads.
  Note: google's `gbv=1` results shell hides all content in a
  `display:none` div and injects results via JS, so the results page renders
  nearly empty until boa can run that script — pre-existing JS limitation,
  not a layout regression.

## HTML table verification

A valid table with a caption, columns, row groups, spanning cells, and a
following table renders pixel-identically in HTML 4.01, HTML5, and XHTML
mode. The HTML parser now preserves explicit and implied row groups and
mixed header/data cells. The XHTML parser keeps the element order supplied
by the XML document.

At WPT `078ddfbdf50e1444e3de9f3f47de93bee84e28c0`, the fixed-viewport
headless runner matched 28/155 accepted static `css/css-tables` cases,
with zero render or resource errors. The screen subset excluding four print
fixtures matched 26/151. Before the parser fix that subset matched 29/151.
Inspection showed that the three former matches omitted table content in
both the test and reference. The parser now retains that content and
exposes differences in row-group spans and borders. Scripted, assertion,
crash, and manual cases were outside the static run.

Remaining gaps include zero row spans, limiting spans to a row group,
visual footer order, right-to-left columns, inline table flow, legacy bottom
captions, parts of group and column painting and sizing, and table-specific
DOM and accessibility interfaces.
[HTML 4.01 tables](https://www.w3.org/TR/html401/struct/tables.html) ·
[CSS table layout](https://www.w3.org/TR/CSS22/tables.html).

### Table layout follow-up

- The first header and footer groups lay out before and after body rows,
  respectively. Zero row spans extend to the end of their own group, and
  positive spans are bounded by that group. Group boundaries survive a
  second layout as a grid item. Cell span values obey the HTML limits.
- RTL tables place logical columns from right to left, with CSS
  `direction` overriding the inherited HTML `dir` hint. Collapsed
  bottom border candidates use the end of the row span.
- Inline tables participate in normal inline flow. CSS caption placement
  overrides the legacy `caption align="bottom"` hint.
- Empty tables include their padding and borders. Definite row heights
  contribute to the grid, and minimum table height is distributed among
  auto rows when available.

On the same pinned WPT revision, the static screen subset improved from
26/151 to 33/151 pixel matches. The runner accepted 155 tests including four
print fixtures, with 35 matches versus 28 before the changes. All seven
changed outcomes became matches. No render or HTTP errors were reported.
The CSS Lists regression run retained 124/160 matches.

Complete collapsed-border segment painting, row and column background
layers, baseline alignment, and percentage height distribution remained open
after this pass. Inline-table baseline behavior and out-of-flow
descendant placement still depend on the engine's existing inline and
positioning approximations.
[CSS table layout](https://drafts.csswg.org/css-tables-3/) ·
[HTML table model](https://html.spec.whatwg.org/multipage/tables.html#table-model).

### Table paint and row sizing

- Collapsed-border conflicts are resolved per grid segment across cells,
  rows, row groups, columns, column groups, and the table. Edges inside
  spanning cells are suppressed. Physical side border shorthands cascade
  with the corresponding longhands.
- Solid colors paint in table, column-group, column, row-group, row, and
  cell order. Both HTML column elements and CSS-generated columns can
  contribute these layers. Separated spacing shows the table background.
- Baseline-aligned cells use the first in-flow content baseline. Definite
  row and cell heights are combined with their content minimums. Percentage
  heights on rows and cells contribute when the table height is definite.

On the pinned WPT revision above, exact static CSS Tables matches rose
from 35/155 to 50/155. The screen subset improved from 33/151 to 48/151.
CSS Lists improved from 124/160 to 125/160, with all three independent
controls passing. Both runs reported zero HTTP resource errors.

### Table painting and sizing refinements

- Collapsed borders draw diagonal outer and L-shaped joins and shade
  relief styles. Shared borders paint over in-flow block backgrounds and
  below atomic inline content.
- URL images and supported gradients on rows, row groups, columns, and
  column groups use the originating track's positioning area and each
  cell's painting area.
  Separated cells with `empty-cells: hide` expose the table background.
  Missing slots also leave the table background visible.
- Percentage row-group heights contribute to row distribution, and
  percentage descendants resolve against the final content height of a
  definite cell. Direct absolutely positioned children retain their
  static position when baseline alignment moves in-flow content.
- In an auto-width table, definite spanning cell widths contribute to
  column sizing after accounting for the gutters inside the span.

The pinned CSS2 manual `empty-cells-002`, `003`, and `014` XHTML cases
passed their no-red condition. The `001` visible-cell control matched its
previous rendering exactly.

On the pinned WPT revision above, CSS Tables matched 60/155 static
reftests, up from 50/155. The screen subset matched 57/151, up from 48/151.
Twelve additional fixtures matched. Two collapsed gradient fixtures
previously rendered both test and reference blank. They now paint gradients
and expose differences in geometry. Static CSS2 Tables improved from
38/250 to 40/250 and retained all previous matches. CSS Lists retained
125/160 matches and passed all three independent controls. All three
runs reported zero HTTP resource errors.

Remaining work includes T-junctions and crossings in collapsed borders,
multiple background image layers, some collapsed
gradient geometry, mixed row-height constraints, and baseline alignment
in vertical-writing tables.
[CSS table layout](https://drafts.csswg.org/css-tables-3/).

### Collapsed table tracks

`visibility: collapse` on a row, column, or track group removes those
tracks and their associated gutters after intrinsic sizing. Other tracks
keep their measured sizes. Spanning cells keep their original content
layout and clip it to the reduced grid. Fully collapsed cells do not
paint, receive hit tests, or contribute scroll overflow. A cell or
ordinary non-table box with `visibility: collapse` keeps its dimensions
and uses hidden painting behavior.

Pinned static CSS Tables improved from 60/155 to 62/155 and CSS2 Tables
from 40/250 to 43/250. CSS Lists retained 125/160. Two CSS Tables cases
for a collapsed rowspan and its border spacing now match. The
column-span clipping and row-group outline references still differ. Scripted WPT geometry assertions were outside this run because
the JavaScript bindings do not expose live layout geometry.
[CSS table collapse rendering](https://drafts.csswg.org/css-tables-3/#visibility-collapse-rendering).

### Table DOM operations

The JavaScript bindings expose live table and section `rows`, table
`tBodies`, and row `cells`, including indexed and named access. Row and
cell indices reflect the current tree. Insertion and deletion update these
collections. The focused Rust tests and the pinned WPT table row-move
assertions passed. The WPT assertions ran under a minimal assertion shim.
Table, caption, column, section, row, and cell elements expose their
specialized HTML element prototypes and reflected modern and legacy
attributes, including bounded column and row spans. The existing live
row and cell collections retain their identity across mutations. Five
IDL span assertions from the pinned WPT column and row span fixtures pass
under a minimal assertion shim; their geometry assertions were not run.
These live collections expose an `HTMLCollection` prototype, iterator,
indexed and named lookup, and live own-property descriptors and enumeration;
named properties are non-enumerable. The pinned table rows, row-move,
and cells tests pass under a focused assertion shim. Seven indexed-property
and four named-property cases from the pinned generic
HTMLCollection WPT also pass when adapted to table rows; two generic name
cases were excluded because they depend on other collection-producing APIs.
Some other DOM APIs still return array snapshots rather than live
`HTMLCollection`s. Placement
of the table element's collection and mutation operations on its prototypes
remains open. Table
caption, head, and foot properties support creation, replacement and
deletion, and `createTBody()` inserts after the last direct body. These
operations preserve live collections and reject cyclic insertion. Caption,
head and foot assignment adopt nodes from another document in the same
script context. Under a minimal WPT assertion shim, all 17 synchronous
caption tests, 15 body tests, 3 head tests and 2 foot tests pass. The
asynchronous iframe caption test requires iframe DOM access.

`document.createElementNS` validates DOM names and namespace constraints;
elements expose `localName`, `namespaceURI`, and `prefix`. XHTML and foreign
element prefixes are retained in the DOM and serialization. All 182 pinned
`Document-createElementNS.js` cases pass for HTML, XML, and XHTML documents
under a focused assertion shim.

JavaScript node wrappers and retained operations share a stable identity
across arena transfers. `Document.adoptNode()`, `appendChild()` and
`insertBefore()` preserve wrappers, descendants, listeners, reflected
properties and control state when moving a subtree between documents in
the same script context. Implicit fragment insertion moves only the children.
Pre-insertion checks reject cycles, invalid reference nodes and invalid
document child sequences before moving anything. Event dispatch retains the
original propagation path even when a listener adopts its current target.
The pinned adoption tests for ordinary fragments and shadow roots pass with
`document.createTextNode()` substituted for the missing `Text` constructor.
Separate template content documents, Attr node wrappers and cross-realm
iframe adoption remain open. See `NODE_IDENTITY_PLAN.md` for related gaps.

`document.importNode` copies elements, text, comments, and fragments into the
destination document. The core copy operation also preserves document type
and processing instruction data. Deep
copies include independently owned template content, attributes and namespace
prefixes; copied nodes do not retain listeners. Importing a document is
rejected. Four pinned WPT shallow/deep import cases pass under an assertion
shim in the earlier import run. Document type and processing instruction
creation are now available. Attribute-node imports and scoped custom element
registries remain open.

### Table accessibility

The GTK browser exposes visible HTML tables with rows, data cells, and
row and column headers. It uses accessible labels or captions for table
names, carries row and column counts and spans, and links data cells to
explicit `headers` and row, column, row-group, and column-group headers.
Explicit references take the first matching document ID, and exclude
self-references and empty cells. The GTK accessibility tree
and header relations passed an isolated Xvfb check. An AT-SPI client also
queried the table, rows, row header, data cell, and its header relations.
GTK 4.24.0 exposed column headers as fillers through AT-SPI. GTK upstream
has added the column-header mapping. The header-block scan for automatic
associations, screen reader navigation, and accessibility for the rest of
the page still need coverage.
[GTK upstream AT-SPI role mapping](https://github.com/GNOME/gtk/blob/main/gtk/a11y/gtkatspiutils.c).
[HTML accessibility mappings](https://www.w3.org/TR/html-aam-1.0/) ·
[GTK accessibility relations](https://docs.gtk.org/gtk4/enum.AccessibleRelation.html).

## Browser bookmarks

The GTK Bookmarks menu saves the current page, opens saved pages in the
active tab, and removes entries. Bookmarks use the existing SQLite profile
and persist across restarts. Saving the same URL refreshes its title.
Storage tests cover existing-profile migration, duplicate URLs, and reopening
the database after a removal.

## Browser favicons

GTK tabs display the selected `link rel="icon"` image. The loader resolves
icons against the document base, considers type, media, and size, tries
another candidate if decoding fails, and falls back to `/favicon.ico`
for HTTP(S) pages. ICO and SVG icons are decoded to a small tab bitmap.
The browser performs selection once per accepted navigation and drops
results from obsolete navigations or closed tabs.

Tests cover declaration ordering, data and local URL handling, ICO and
SVG decoding, and the fallback request against a loopback server.

## HTML document elements

The HTML root, head, and body expose `HTMLHtmlElement`, `HTMLHeadElement`,
and `HTMLBodyElement` in HTML 4, HTML5, and XHTML. `document.head` and
`document.body` follow changes to the root's direct HTML children, with
framesets eligible for `document.body`. Scripts can replace the body or
frameset, including with a node from another document in the same script
context. The document also supports checked child appends, insertions and
removals. Invalid document mutations throw `DOMException` objects with
the corresponding names and codes.

The body reflects the legacy color and background attributes. Its
`bgcolor`, `text`, and `background` attributes supply presentation
hints, and `link` sets the ordinary link color. Author CSS overrides
these hints. Visited and active link color hints remain open.

At WPT `078ddfbdf`, all 28 body and head accessor assertions and all
100 DOMException constant and constructor assertions passed in the
headless assertion harness. The scripted `body-bgcolor-attribute-change`
reftest matched pixel for pixel.

## Document title and metadata

`HTMLTitleElement.text` reads immediate text children without trimming.
`document.title` and the GTK tab caption use the first HTML title and
collapse ASCII whitespace. Standalone SVG documents use the first direct
SVG title child of the root. Assigning the document title updates that
element or creates one in the HTML head or SVG root. Detached documents
created with `createHTMLDocument(title)` honor the initial title.

`HTMLMetaElement` reflects `name`, `httpEquiv`, `content`, `media`,
and the legacy `scheme`. The desktop browser handles
`<meta http-equiv="refresh">` and HTTP `Refresh` on tabs and live child
documents. The first valid directive schedules a navigation that replaces
the current history entry. Connected meta elements can schedule it from
script, and removal leaves an accepted refresh pending. Directives inside
shadow roots are ignored. A sandbox that blocks scripts also blocks meta
refresh. The response header can still refresh that child.

All 133 meta and header inputs adapted from the WPT refresh parsing
fixture at `078ddfbdf` matched the expected delay and destination. Native
GTK smoke tests exercised top-level history replacement, XHTML,
same-document fragments, an empty response with a refresh header,
navigation away before the timer elapsed, iframe and frameset navigation,
and an embedded HTML object. Nested iframes rendered as static previews
have no refresh timer. Embedded refresh still uses the existing child
navigation referrer behavior. Parser-time ordering of markup and scripts,
legacy non-ASCII header URL bytes, and reloading inline `srcdoc` need
further work.

At WPT `078ddfbdf`, all 77 assertions from eight HTML and XHTML document
title fixtures and four title-text fixtures passed in the headless
harness. All 190 property assertions for the meta element passed from the
metadata reflection suite. A standalone SVG regression exercised the
direct-child behavior, and a GTK smoke test confirmed that the visible
tab caption uses the normalized HTML title when an SVG title comes first
in tree order.

## Document character encoding

Desktop navigations, embedded documents, and the headless CLI decode markup
before parsing. A byte-order mark takes precedence over the HTTP charset.
HTML also recognizes a `meta charset` or legacy `http-equiv=Content-Type`
declaration starting in the first 1024 bytes. With a tentative decoding,
the first valid declaration parsed in the head can change the encoding
before scripts run. This covers declarations beyond the initial scan and
labels containing character references. Same-origin first-level frames
and HTML objects can inherit an ASCII-compatible encoding from their parent.
Unlabelled input uses UTF-8 when valid and otherwise falls back to Windows-1252
for HTML. XML accepts an encoding declaration or a UTF-16 byte signature and
defaults to UTF-8. `document.characterSet`, `charset`, and `inputEncoding`
report the selected encoding.

All eight pinned WPT meta charset assertions and all eleven selected
charset reftests passed. GTK smoke tests covered
HTTP charset precedence, a UTF-16 BOM, iframe inheritance, and an object's
legacy meta declaration. A late head declaration changed a tentative
decoding and preserved a certain HTTP encoding. Local HTML4 and XHTML
fixtures verified decoded text and the reported charset.

## Stylesheet elements

`<style>` and `<link rel=stylesheet>` enter the cascade in document
order. The same selection rules apply to desktop rendering, headless
rendering, embedded documents, and script layout queries. Sheet selection
honors the screen media query and CSS type. Linked sheets resolve against
the document base, and each import resolves against its containing sheet.
The desktop worker reuses fetched sheet text after a media change.

`HTMLStyleElement.disabled` tracks the inline sheet state.
`HTMLLinkElement.disabled` reflects the content attribute. Both affect
rendering and `getComputedStyle()`. A disabled link suppresses stylesheet
fetching. Removing `disabled` explicitly enables the link for stylesheet
selection and processing, including links with `rel="alternate stylesheet"`.
Linked elements expose live `relList` and `sizes` token lists.

The cascade includes untitled stylesheets and sheets with an exact match
for the preferred title. In a live document the first enabled, titled
sheet to associate establishes the preferred set. Inline styles associate
on connection and eligible source changes, and links associate after a
successful stylesheet response. Later insertions, reordering, and removal
of that first sheet preserve the preferred title. The sheets still cascade
in document order. Static rendering processes candidates in document
order. Alternate links can establish the preferred set after they have
been explicitly enabled. `CSSStyleSheet.disabled` reflects whether the
sheet is enabled and can override set selection. User selection of
alternate sets remains open.
[HTML stylesheet links](https://html.spec.whatwg.org/multipage/links.html#link-type-stylesheet)
[CSSOM stylesheet sets](https://drafts.csswg.org/cssom/#css-style-sheet-sets)

An HTTP `Default-Style` field in the final document response initializes
the preferred set before linked and inline sheets associate. Repeated
fields follow response order, so the last title applies. An empty final
field restores ordinary selection. The GTK browser carries the value
into tab and embedded documents. `donnatella-dump --fetch URL` applies it
to both static rendering and scripted layout.
[CSSOM Default-Style](https://drafts.csswg.org/cssom/#the-http-default-style-header)

Loopback tests verified linked and inline set selection after redirects
in a GTK tab, iframe, object document, and HTML4 frame. Headless HTML
and XHTML pixels verified the selected set. Additional headless cases
covered an empty final field, a header on the redirect alone, and an
unmatched title. The disabled link did not issue a request.

Scripted documents deliver trusted, non-bubbling `load` and `error` events
for connected `style` and stylesheet `link` elements at document task
checkpoints. Inline text changes and linked URL changes produce a new
result. Media changes preserve the fetched sheet without repeating the
event. Failed responses, unsupported response MIME types, and failed CSS
imports signal `error`. The stylesheet cache is shared by event processing,
script measurements, and painting in the tab, scripted embedded documents,
and the headless CLI. Static embedded previews validate stylesheet status
and MIME for linked sheets and CSS imports. An isolated GTK fixture
verified valid linked and imported CSS, a missing Content-Type, and
rejection of HTML, image, and failed responses. Parser scripts can see
preceding linked sheets once their responses have loaded. Full parser
and render-blocking behavior remains open.

HTML and XHTML style elements and loaded stylesheet links expose `sheet`.
`document.styleSheets` is a live, indexed `StyleSheetList` in document order.
The same sheet object is returned by both APIs during its association. Detached
or replaced sheets lose their owner and retain their rule snapshot. Inline
sheets and verified same-origin HTTP responses expose a live `CSSRuleList`.
`insertRule`, `deleteRule`, `addRule`, and `removeRule` update that list and
the rendered cascade without changing the owner element's text. Unverified
linked responses throw `SecurityError` for rule access and mutations. The
origin check accounts for every HTTP redirect hop. CSS rule parsing uses the
engine's current CSS parser, with incomplete selector and at-rule validation.
`StyleSheet.media` and `CSSMediaRule.media` expose stable `MediaList`
objects. Setting query text or adding and deleting queries updates the cascade
without rewriting the owner element's attributes or text. Owner `media`
attribute changes replace the sheet's query list. The three pinned
`MediaList` fixtures passed all 19 cases with the original WPT test harness
and a console reporter. Advanced media query evaluation, nested rule lists,
imported sheet objects, shadow-root sheet lists, CORS stylesheet requests,
and constructed sheets remain open.
[CSSOM stylesheet interfaces](https://drafts.csswg.org/cssom/#the-cssstylesheet-interface).

Pinned `StyleSheetList.html` and both link title cases passed with a local
assertion shim. The title cases used empty local CSS resources for the fixture
URLs. All 17 cases from `CSSStyleSheet.html` passed with the original WPT
test harness and a console reporter, including rule mutations and retained
object identities. A headless pixel check confirmed that an inserted rule
changes painting. A two-origin loopback check verified readable same-origin
rules, opaque cross-origin rules, and denial after a redirect that crossed
origins and returned to the first origin.

At WPT `078ddfbdf`, the five assertions in the selected style disabled,
media, and link relList fixtures passed under a headless assertion harness.
The linked stylesheet media reftest matched its reference. The unmodified
`css/cssom/HTMLLinkElement-disabled-alternate.html` reftest removed its
`reftest-wait` class and matched its reference at 800 × 600. Its pre-change
render differed in all 480,000 pixels. Both `preferred-stylesheet-order.html`
and `preferred-stylesheet-reversed-order.html` passed with the pinned WPT
harness and a headless console reporter. A GTK smoke test
toggled a linked sheet and disabled an inline sheet, verified the painted
result, and observed one request each for the sheet and its import.

Eleven assertions from eight adapted pinned WPT fixtures passed for
stylesheet event timing, text changes, failed imports, failed HTTP status,
bad MIME types, and media changes. These checks used loopback responses and
a local testharness shim. The media-change case requested its sheet once.
In GTK, a tab and a live iframe both received a stylesheet load event and
painted the result. A dynamically attached sheet served as `text/plain`
fired an error and left the painted CSS intact.

## Basic HTML text elements

Equivalent HTML 4.01, HTML5, and XHTML 1.0 fixtures rendered pixel-identically
at 440 × 600. They exercised adjacent paragraphs, `br` line breaks, the
default horizontal rule, and the six default heading sizes. Both HTML parser
modes close an open paragraph before `hr`. XHTML keeps XML tree construction.
The check covered default presentation and line structure. The UA sheet also provides
default presentation for HTML text-level elements: bold and italic semantics,
monospace code terms, small/big text, underline and deletion/strikethrough,
and the legacy `address`, `center`, `listing`, `xmp`, `menu`, and `dir` blocks.
Layout tests check those defaults with HTML 4, HTML5, and XHTML parsing.

Paragraphs and all six heading levels accept the legacy `align` attribute
in HTML and XHTML. It supplies a text alignment hint that author CSS can
override. The corresponding DOM interfaces expose a writable `align`
property. Layout tests cover all seven tags in all three parser modes.
[HTML paragraph and heading rendering](https://html.spec.whatwg.org/multipage/rendering.html#flow-content-3).

Horizontal rules honor the legacy `align`, `width`, `size`, `color`, and
`noshade` attributes in HTML and XHTML. Their hints have lower priority than
author CSS. Scripts can read and write the attributes through
`HTMLHRElement`, including the boolean `noShade` property. Five pinned WPT
reftests for these attributes matched exactly at 800 CSS px, with scripts
enabled for the alignment fixture.
[HTML horizontal-rule rendering](https://html.spec.whatwg.org/multipage/rendering.html#the-hr-element-2).

The legacy `br clear` attribute moves the next line or block below floats
on the requested side. The HTML hint accepts left, right, all, and both.
Author CSS can override it, and scripts can read and write the attribute
through `HTMLBRElement.clear`. The pinned `br-clear-presentational-hints.html`
reftest matched exactly. Its flex container also exercises min/max-width
constraints on auto-width flex boxes.
[HTML line-break rendering](https://html.spec.whatwg.org/multipage/rendering.html#phrasing-content-3).

HTML 4 mode supports `basefont size` as the baseline for relative
`font[size="+n"]` and `font[size="-n"]` values. The baseline starts at 3,
invalid base values are ignored, and relative sizes clamp to 1–7. The base
size applies to subsequent normal text. Headings keep their default sizing,
and a relative `font` size still applies inside them. Absolute
`font size` values use the common 1–7 browser scale (10, 13, 16, 18, 24, 32,
48 CSS pixels). HTML4 leaves the exact metrics to each user agent. XHTML 1.0
Transitional and Frameset documents use the same behavior. In those legacy
modes, `basefont color` and `basefont face` supply defaults for later text and
respect inherited author CSS and closer `font` hints. `HTMLBaseFontElement`
reflects `color`, `face`, and numeric `size` in those modes. Layout tests cover
document order, headings, relative sizing, and author CSS precedence. The
HTML4 and XHTML Transitional color and face fixtures matched CSS equivalents
pixel-for-pixel.

HTML5 and XHTML Strict keep `basefont` inert. `font` reflects `color`, `face`,
and `size` through `HTMLFontElement`. Its color and face set low-priority hints
in every mode. Modern `font size` uses the HTML 1–7 mapping with a fixed
relative baseline of 3. In the pinned `font-face.html` and `font-size.html`
WPT fixtures, all 33 testharness assertions passed. Script measurements of
font family and size share the rendering cascade. Legacy `basefont` defaults
are currently applied during box construction.
[HTML 4.01 FONT and BASEFONT](https://www.w3.org/TR/html401/present/graphics.html#edef-BASEFONT).
[HTML phrasing content rendering](https://html.spec.whatwg.org/multipage/rendering.html#phrasing-content-3).

In top-level documents, the GTK browser shows advisory `title` text when the
pointer rests over rendered content, including `abbr` and `acronym`.
Descendants inherit the nearest title unless an element supplies its own,
and an empty title suppresses the inherited tooltip. Isolated GTK tests
verified both expansions and the empty override on HTML 4.01, HTML5, and
XHTML pages. Inline frame and embedded object documents use their own visible
child hit and title-ancestor chain; scrolling offsets and viewport clipping
are applied, and a parent element title does not leak into the embedded
document. Isolated GTK/Xvfb hovers verified inline iframe, HTML4 frameset,
and embedded object titles, plus empty child-title suppression and the parent
tooltip outside the frame. Shift+F1 shows the advisory title of the focused
link or control without moving focus. Escape dismisses it. Isolated GTK
checks verified focused titles in the parent page, inline frames, embedded
objects, and HTML4 framesets, including empty-title suppression.
[HTML title attribute](https://html.spec.whatwg.org/multipage/dom.html#the-title-attribute).

## Noscript fallback

The dump CLI's `--no-scripting` option parses HTML fallback markup before
layout. XHTML retains XML tree construction and shows its HTML-namespace
fallback when scripting is disabled. With scripting enabled, the HTML
`noscript` element is hidden even when author CSS sets its display.
An iframe sandbox without `allow-scripts` also enables fallback parsing
for both `src` and `srcdoc`.

Enabled and disabled dump renders matched their references in HTML 4, HTML5,
and XHTML modes. The pinned WPT `sandbox-parse-noscript.html` matched its
reference exactly in GTK. A parser test covers nested `head` handling in a
disabled `noscript`. Embedded script execution and a browser-wide scripting
toggle remain open.
[HTML noscript processing](https://html.spec.whatwg.org/multipage/scripting.html#the-noscript-element).

## HTML ruby annotations

HTML and XHTML render `ruby` bases and `rt` annotations as paired inline
columns. Bases align with surrounding text, columns can wrap as a unit, and
`ruby-position: under` places annotations below the base. The parser handles
explicit and omitted `rb`, `rt`, `rp`, and `rtc` endings. Parenthetical
`rp` fallback stays in the DOM and is hidden in the default rendering.
Explicit base and annotation display roles and separate `rtc` levels are
supported. An anonymous annotation in a text container spans the paired
base columns. A wide spanning annotation shares its extra width among
those columns, and the segment stays together when the line wraps.
Per-column annotations and spanning annotations share the same widths and
can appear on either side of the base. GTK smoke testing verified pixel
placement, a trusted click on the spanning annotation, and form submission.

`display: block ruby` uses a block box for sizing and decoration while
keeping inline ruby pairing and wrapping inside. The computed display
also blockifies ruby roots, grid and flex items, floats, and positioned
ruby boxes. In-flow block content inside ruby bases and annotations is
inlinified. GTK verified the block's painted edges, computed display,
centered annotations, a trusted click, and form submission.

`ruby-align` supports start, center, space-between and space-around on
individual bases and annotations. Alignment distributes space at ordinary
text justification opportunities and preserves Unicode grapheme clusters.
Explicit `text-justify` can select inter-word or inter-character spacing.
Unwrapped ruby roles also get an anonymous ruby container for pairing.
GTK verified even gaps, equal outside spacing, and native input on ruby
content. [CSS Ruby text distribution](https://drafts.csswg.org/css-ruby-1/#ruby-align-property).

Ruby annotations with the same nonempty source text as their bases are
hidden before text transformation and white-space processing.
`visibility: collapse` also suppresses an annotation's size while
preserving its pairing slot. `visibility: hidden` keeps the reserved space.
`br` and `wbr` inside ruby inline content do not create extra pairing slots.
Textual segment breaks inside annotations are converted to spaces. GTK
verified all three hiding modes and repainting an annotation after its
text changes in a trusted click handler.

At WPT revision `078ddfbdf5`, the regular CSS Ruby reftest run passed 53 of
141 comparisons, up from 51. With the pinned WPT fonts it passed 52 of 141,
up from 50, with no regressions in either run. All four autohide fixtures
match with scripts enabled. The collapse fixture is within the runner's
pixel tolerance, and the tentative `br`/`wbr` suppression fixture matches
pixel-for-pixel. The first suppression fixture also matches when its shared
stylesheet is loaded. Block-induced breaks and preserved base newlines
still differ from their references.

Both `ruby-align-001` cases and `rbc-rtc-basic-001` now match
pixel-for-pixel. All eight CSSOM cases for valid and invalid `ruby-align`
values passed. The two dynamic insertion fixtures match pixel-for-pixel
when their scripts run. One of those fixtures falls below the comparison
threshold only when the script runs. Explicit `text-align-last: justify`
also improved the CSS Text alignment suite from 58 to 61 of 75 with no
regressions.

The earliest four `block-ruby` fixtures and both XHTML root fixtures
matched with scripts enabled. `block-ruby-005` still differs in its inline
overflow examples. The older `ruby-align-002` references expect Latin
word separators in annotations to expand by default. Both pass when
`text-justify: inter-word` is requested explicitly. The `space-around`
reference still differs. Explicit partial spans, annotation overhang,
vertical writing, and the full decoration model remain open.

## HTML disclosure elements

Closed `details` elements display their first `summary` or a default
“Details” label. Open elements also display their contents. The disclosure
marker follows the open state. The GTK browser supports click and keyboard
activation. `HTMLDetailsElement` reflects `open` and `name`; scripts can
activate the first summary with `click()`. Named groups keep one disclosure
open at a time.

HTML and XHTML `details` open-state changes queue a non-bubbling `toggle`
event with `oldState` and `newState`. Mutations before delivery coalesce per
element, preserving the first old state; named-group peer closures queue their
own events. Initial parser-created `open` attributes also queue an event.
JavaScript listeners and `ontoggle` handlers run when the event queue is pumped;
changes made by a handler schedule another task. Browser disclosure activations
carry pending events through the current render workflow. A scripted
`summary.click()` honors `preventDefault()` on click listeners.

An isolated Xvfb test confirmed that a physical disclosure click invokes an
`ontoggle` handler. Physical click handlers cannot yet cancel activation: the
browser rebuilds the JS context for each render instead of keeping it live
through user interaction. General DOM capture-phase dispatch and inline event
handler attributes also remain incomplete.

At WPT `078ddfbdf5`, 37 of 38 assertions passed across five disclosure
fixtures with a local testharness shim. The remaining case produced an XHR
error while loading a separate document and also failed before the interface
change.

`::details-content` supplies a separate layout box for content after the
first summary. Its styles apply to the content without restyling the
summary. A closed disclosure retains the box while skipping its contents
by default. Chained `::before` and `::after` can read attributes from the
disclosure, including string fallbacks. At WPT `078ddfbdf`, the generated
attribute, table-display, and flex-column gap reftests matched exactly.
Isolated GTK smoke tests checked styled open and closed states and the
48-pixel flex gap between the summary and the content.
Pseudo-element computed-style queries remain open.
[HTML disclosure elements](https://html.spec.whatwg.org/multipage/interactive-elements.html#the-details-element).

## HTML dialog elements

Closed dialogs are hidden by default. The `HTMLDialogElement` prototype
provides `open`, `closedBy`, `returnValue`, `show()`, `showModal()`,
`close()`, and `requestClose()`. A close request dispatches a cancelable
`cancel` event before closing and queues a `close` event after success.
Dialog methods fire `beforetoggle` before changing the open state. Opening
can be canceled. A successful transition queues a non-bubbling `toggle`
event, coalescing pending changes while retaining the first old state.
CSS supports `:open` on dialogs and disclosures and `:modal` on modal dialogs.

Modal dialogs paint above ordinary document content in opening order.
Their viewport backdrop accepts author size, position, and background
styling. The GTK view limits pointer and Tab interaction to the top modal
and prefers its autofocus control. Escape requests closure when allowed by
the top open dialog's `closedBy` mode. With `closedby="any"`, an outside
press and release at the same dialog depth also requests closure for a
modal or modeless dialog. An uncanceled `method="dialog"` form submission
closes the dialog with the submitter's value and queues a `close` event.
Isolated GTK checks covered repeated submissions with the same value and
a `close` handler that reopens an iframe dialog. Browser focus restoration
and scroll-aware fixed positioning remain open.

The workspace suite covers dialog state, modal layout, backdrop
stacking, and form activation. Seven pinned WPT dialog render pairs
matched exactly, including the scripted backdrop update made in an
animation frame. Each document render pumps one frame of callbacks before
painting. Continuous animation across renders remains open.
The original `dialog-return-value.html` assertions and three selected
`requestClose()` WPT cases passed with assertion adapters. Nine pinned
toggle cases passed, covering modeless and modal timing, cancellation,
coalescing, and reentrant transitions. Isolated GTK checks verified the
event order for Escape and a dialog submit button. Additional checks covered
cancellation, pointer drag across a dialog boundary, `closedby="none"`,
and an outside click on a modeless dialog. The prototype change passed 11
of 12 assertions across six pinned WPT fixtures with a local assertion
shim. The remaining fixture depends on exposing an element ID as a global
variable and failed before the change as well.
[HTML dialog elements](https://html.spec.whatwg.org/multipage/interactive-elements.html#the-dialog-element).

## Responsive HTML images

The browser and dump share image selection for `picture`, `source` and
`img`. HTML and XHTML `picture` elements expose `HTMLPictureElement`.
Selection considers preceding picture sources in document order,
screen media conditions, supported image MIME types, width and density
descriptors, and source sizes. It resolves the selected URL against the
document base. Layout uses density-corrected intrinsic dimensions while
painting keeps the original bitmap. The browser reevaluates selection at
viewport and scale changes and caches decoded URLs per tab.

JavaScript sees `currentSrc`, `naturalWidth` and `naturalHeight` on the
selected request during the page's image load phase. The headless dump
accepts `--device-pixel-ratio` for selection tests. Supported source sizes
include CSS lengths, viewport units, media conditions, and additive
`calc()` expressions.

HTML and XHTML images expose reflected attributes and request state through
`HTMLImageElement.prototype`, shared with the legacy `Image` constructor.
`decode()` returns a promise that follows the selected request through image
loading, including `picture` selection. It rejects broken and superseded
requests with `EncodingError`. The `decoding` and `fetchPriority` properties
reflect their attributes. Decode and fetch prioritization hints are not yet
applied to scheduling.

Legacy `align`, `hspace`, `vspace`, and `border` attributes supply CSS
presentational hints that author rules can override. Borders and padding
surround the painted image. Image map coordinates follow the content edges.

At WPT revision `078ddfbdf`, 64 assertions across seven fixtures passed in
the headless runner with loopback resources and a local testharness shim.
The fixtures cover construction, `fetchPriority`, decode results and
settlement, and legacy alignment. The XHTML percentage-border reftest
matched pixel for pixel. An isolated GTK smoke test verified decoded image
painting and image map activation inside the content edges of a bordered image.
[HTML image decoding](https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-decode).

The selected picture source supplies the image's HTML width and height hints
when it declares either dimension. A source without either attribute uses
the image's own hints. Absolute width and height supply a provisional
aspect ratio while the image is pending. Percentage hints supply dimensions
only. Author CSS can override these hints, and a decoded image supplies its
natural ratio when the preferred ratio is automatic. A change in source
attributes or viewport can select a new set of hints. The desktop browser
observes the visible scroll viewport when resizing, including when a wider
painted surface still overflows it.

The pinned `picture-aspect-ratio.html` WPT fixture passed all 14 assertions
and its load guard in the headless harness with loopback images. An XHTML
fixture verified live source dimension changes and removal. A GTK smoke
test verified different painted dimensions when resizing across a picture
media condition and verified dimensions inside an iframe.

An image without a known intrinsic ratio can have a zero automatic dimension
while its source is pending. In standards mode, a failed image with nonempty
`alt` contributes text to the surrounding inline layout. An empty `alt`
supplies zero intrinsic size. The companion `img-aspect-ratio.html` fixture
passed all 41 checks with the same headless harness.

Top-level desktop documents defer `<img loading="lazy">` requests until
layout places the image within 256 CSS pixels of the visible viewport.
This includes images selected by `picture` or `srcset`. Deferred requests
keep `complete` false and natural dimensions zero. They do not block the
window load event. An eager setting or removal of the attribute can resume
a deferred request while offscreen. A new lazy request can reuse an
already decoded image. Loading the same URL elsewhere after deferral does
not resume an existing request.

Seventeen checks from eight pinned WPT fixtures at `078ddfbdf` passed in GTK
with a loopback HTTP server and a local testharness shim. A GTK smoke test
also scrolled to a pending picture, verified the new source and painted
pixels, and observed no request for the superseded source. The headless
renderer loads images eagerly for static output.

Images in live first-level iframe and frameset documents use their child
viewport and the outer viewport to defer lazy requests. Child script
state and painting use the same decoded image and intrinsic dimensions.
Eager image events run before the child window load event, and visible
lazy images resume after it. A visibility update is tied to the child
document that produced it. With child scripting disabled, images load
eagerly. GTK smoke tests covered same-origin and cross-origin iframes,
an HTML 4 frameset, outer and inner scrolling, and pixels from a picture
source changed before the request started. Deeper embedded documents
and the full asynchronous request lifecycle remain open.

Lazy image eligibility expands each CSS `auto` or `scroll` scrollport
by the preload margin along its scrollable axes. Hidden and clipped
overflow use their actual clip edges, including zero-area intersections.
In the top-level desktop document, wheel input moves ordinary CSS
scrollports on either axis. Painting, hit testing, and image eligibility
use the resulting child positions. GTK passed 11 adapted WPT fixtures
at `078ddfbdf` for nearby, distant, nested, clipped, and zero-area
targets. A GTK smoke test scrolled horizontally and vertically,
checking a single request and painted pixels for each image.

Scripts can use `scrollTop`, `scrollLeft`, `scrollTo`, `scrollBy`, and
`scrollIntoView` for instant scrolling in the top-level viewport, live
child viewports, and ordinary CSS scrollports. `scrollIntoView` supports the
physical-axis start, center, end, and nearest alignments, including the
`container: "nearest"` option. Script positions and client rectangles
reflect scrolling. Offset geometry remains layout-relative. Four
same-document checks from `scrollIntoView-container.html` at `078ddfbdf`
passed in GTK. In `scrollLeftTop.html`, two checks passed and four failed
on negative offsets for reversed scroll origins. Loopback checks also
verified script-triggered lazy loads and painted pixels in a CSS
scrollport and a live iframe. Smooth scrolling, scroll snap, scroll
margins and padding, cross-document propagation, CSS scrollbar controls,
and wheel scrolling within CSS scrollports in child documents remain
open.

Lazy images that allow `sizes="auto"` use their laid-out content width
for width-descriptor candidates. The image keeps size containment with
a default intrinsic placeholder of 300 × 150 CSS pixels. A selected
picture source can specify its own sizes list or inherit the image's
list when omitted. Eager images and invalid auto entries use the next
valid size or the default viewport width. CSS width and markup changes
can select a new candidate. The dump and static embedded paint paths
also measure auto sizes. A connected image that stops rendering retains
its last measured width. Disconnecting clears that width and keeps the
already selected request until a relevant mutation. Switching a selected
lazy request to eager resumes that candidate, with its effective density.
A change to the source inputs can select a new candidate. Tentative
two-dimensional selection using object-fit and height descriptors remains
open.

Four adapted rendering fixtures at `078ddfbdf` matched their references
pixel for pixel in the dump, including a width change after the initial
load. The adaptations supplied local assets and looked up elements
explicitly by ID. In GTK, 107 checks passed across the core selection,
parsing, dynamic-attribute, unrendered-image and resize-observer fixtures
with a local testharness shim and loopback assets. The resize-observer
fixture extracted the pathname from the loopback URL as a string.

A direct selection check used all 236 cases from the pinned WPT
[srcset parsing fixture](https://github.com/web-platform-tests/wpt/blob/078ddfbdf50e1444e3de9f3f47de93bee84e28c0/html/semantics/embedded-content/the-img-element/srcset/parse-a-srcset-attribute.html).
All matched their expected candidates. A loopback dump test checked
art direction at 320 and 800 CSS pixels with a 2× device pixel ratio, one
request per render, `currentSrc`, intrinsic dimensions, and output pixels.

## Lazy iframe navigation

First-level `<iframe loading="lazy">` elements defer child navigation
until they approach the viewport through ancestor scrollports, or until
the loading mode becomes eager. Deferred `srcdoc` content takes precedence
over `src`. The request retains the base URL used when it was selected.
A source change replaces the pending request, and an already loaded frame
keeps its document while its replacement is deferred. Window load waits
for eager iframe completions in the initial desktop render. Lazy iframe
navigations start after the parent window load event.

Thirteen checks across twelve iframe WPT fixtures at `078ddfbdf` passed
in GTK using loopback assets and a local harness. They covered nearby,
distant, and nested scrollports, case-insensitive lazy loading, switching
to eager, and load-event order. A loopback smoke test also checked
replacement URLs, base retention, `srcdoc` precedence, and a cross-origin
child.

The recursive frame renderer also defers nested iframe requests. It checks
the presented viewport and overflow clips at each ancestor before queuing
a load. If an outer frame is offscreen, its lazy descendants wait even
when their own immediate viewport would show them. Each pending request is
scoped to the ancestor navigation that produced its layout. An iframe
owned by a live child document delivers its element load event to that
document. GTK loopback tests verified request order and pixels across
three nested viewport levels, including a cross-origin descendant and an
eager descendant in a script-disabled frame. Deeper documents still use
the static renderer. Nested JavaScript runtimes, script access to pending
contexts, and the full asynchronous navigation lifecycle remain open.

## HTML audio and video

The GTK browser's optional `media` feature uses GStreamer to play
self-contained audio and video resources. Build it with
`cargo build --locked -p donnatella-browser --features media` and install
the GStreamer plugins needed for the desired codecs. A click on a media
element with `controls` starts or pauses playback when the page's click
handlers allow it. The browser resolves direct `src` and child `source`
URLs against the document base. A completed fetch is discarded if a newer
request replaced it or the original element or source changed. The browser feeds downloaded bytes through
`appsrc`, and composites video frames from `appsink` in the GTK page.
It honors initial `muted` and `loop` attributes. Each media element has its
own native player, clock, and caption overlay. Replacing a source or pausing
one player leaves other players active. Leaving the page stops playback.

The top-level document honors `autoplay`, including when the element has
`preload="none"`. Without autoplay, `preload="none"` waits for playback or
a seek. Other preload hints and the default prepare metadata while paused.
The downloader currently fetches the entire self-contained resource even
for metadata preload. Automatic loading handles up to four outstanding
loads per page and prioritizes autoplay over metadata preparation. A
video-only GTK check verified two simultaneous autoplaying videos with
independent captions, source replacement, paused metadata preparation,
poster preservation, and no request for an idle `preload="none"` video.

In the GTK browser's top-level document, scripts can call `play()` and
`pause()` on media elements with or without native controls. A play promise
settles when the native pipeline starts or reports a startup failure.
Pausing aborts pending play promises, and resuming uses the existing player.
Scripts can read `paused`, `currentTime`, `duration`, `ended`, and
`readyState`. Native playback dispatches `durationchange`, `loadedmetadata`,
`loadeddata`, `canplay`, `canplaythrough`, `play`, `playing`, `pause`,
periodic `timeupdate`, and `ended` events. A video-only GTK check
covered a failed fetch, a play canceled before fetching, multiple play
promises for the same request, pause, resume, and end of playback.

Assigning `currentTime` seeks the self-contained resource while playing or
paused. An initial assignment can load and preroll a connected element
without starting playback. After metadata is known, pending times clamp
to the native seekable range, which is exposed as a `TimeRanges` snapshot.
The DOM exposes `seeking` and reports `seeking`, `timeupdate`, and
`seeked`. A seek updates active WebVTT cues without treating intervening
cues as ordinary playback. The video-only GTK check covered same-time
seeks, bounds clamping, closely spaced assignments, and cue membership.
The native media toolbar displays the play position when the resource has
a seekable range. Clicking seeks directly, and dragging previews a time
and seeks on release. The seek bar participates in Tab order once the
range is available. Left and Right seek by five seconds, and Home and End
select the range endpoints. Video-only GTK checks covered pointer and
keyboard seeking, click cancellation, caption updates, and isolation
between two players.

The browser and headless renderer show a decoded `poster` before the first
video frame. Poster URLs resolve through the document base, including script
updates via `video.poster`. The poster provides intrinsic size until video
data is available and is centered with its aspect ratio preserved when the
box has an explicit size. Lazy poster loading and CSS object-fit overrides
remain open. An isolated video-only GTK fixture showed the poster before
playback and the decoded frame after activation.

Video displays active cues from showing WebVTT subtitle and caption
tracks, including multiple markup tracks and tracks created by scripts.
Without an explicitly showing markup track, the first eligible default
track is selected. Native painting uses the same cue objects and settings
as the live DOM lists, so edits to text, position, regions, or mode take
effect during playback and while paused. Each track is fetched through
the document's track loader. HTTP(S) responses require `text/vtt` and
redirects are checked
at each hop, and the media element's `crossorigin` attribute controls
whether a cross-origin request can proceed. Anonymous requests omit
cookies once a cross-origin hop starts. Credentialed CORS requires an
explicit allowed origin and `Access-Control-Allow-Credentials: true`.
The track loader currently limits cookies to the initiator's same-site
requests while the cookie jar lacks `SameSite=None` handling. Local
track files are available to local documents. The player places each
active cue relative to the displayed video, including its letterbox offset.
It uses the cue's line, position, size, alignment, and writing direction,
and places region cues using the region's anchors, width, and line count.
Caption placement accounts for other cue boxes and the native control bar.
The overlay renders WebVTT bold, italic, underline, language annotations,
and built-in foreground and background color classes. File-scoped
`STYLE` blocks before the first cue can style the cue root and cue
components with `::cue` selectors. Inline and linked document stylesheets
also support `::cue` and `::cue(selector)`, including selectors scoped to
the originating video and screen media queries. The cascade considers
importance and specificity, with each track's file rules following the
document's rules in source order. Supported declarations include foreground
and background colors, font family, normal or bold weight, italics, and
underline, overline, and line-through. WebVTT file styles do not load CSS
imports or resources. Document and file cue selectors support `:past` and
`:future` based on the timestamps before and after each node in cue-tree
order. Captions restyle during playback and after seeking in either
direction. Timestamp-dependent selectors ignore font declarations as the
WebVTT cascade requires. Document and file styles can target region
containers with `::cue-region` and `::cue-region(#id)`. Active region
cues inherit text color, decoration, and font styling from the region.
Region styles support background color, opacity, visibility, font size,
small caps, and line height. The region rectangle retains its WebVTT
anchors and line-count clipping. When new cues enter a populated
`scroll:up` region, the native overlay moves the existing cue stack
upward over 433 ms, including while the media clock is paused. A seek
resets the animation and displays the destination cues immediately.
Native captions keep each WebVTT ruby base and its smaller annotation
together during wrapping and bidi layout. `ruby-position` supports
`over`, `under`, and the vertical sides `left` and `right`.
CSS-authored style animations and transitions, cascade layers, and
other WebVTT CSS properties remain open.

Isolated Xvfb checks played and paused a video-only WebM, verified that
captions remained visible during pause, and verified that they cleared
after their cue ended. Both file and loopback HTTP fixtures passed.
An isolated loopback fixture canceled the first click without fetching the
video. A subsequent click fetched the video through `<base>` and decoded it.

Scripts can identify the audio, video, source, and track DOM interfaces and
read or write their reflected content attributes. Audio and video share the
`HTMLMediaElement` prototype, including `src`, `preload`, `crossOrigin`,
`controls`, `defaultMuted`, and the live `controlsList`. Video adds poster
and dimension reflection. Track adds kind, language, label, and default-track
reflection. The stable `HTMLTrackElement.track` and live, iterable
`HTMLMediaElement.textTracks` expose markup tracks in document order,
followed by tracks created with `addTextTrack()`. Scripts can change
track mode, look tracks up by ID, remove programmatic tracks, create
`VTTCue`s, and edit and sort their cues in live cue lists. The player uses
markup track mode changes to update caption selection. Enabled markup
tracks and the selected default subtitle or caption track defer loading
until after the current script task. WebVTT files populate the same live
cue list with cue IDs, times, and raw WebVTT text. The track element
reports `readyState` and dispatches `load` or `error`. Changing the source
clears the existing cue list immediately. An enabled track whose source
changes during loading cancels the old request, dispatches `error` at
`ERROR`, then starts the current source. A superseded request cannot
publish its cues to either scripts or the video overlay. The live list
dispatches queued `addtrack` and
`removetrack` notifications as `TrackEvent` objects for markup and
programmatic tracks. Mode changes queue a coalesced `change` event.
The list supports event listeners and the corresponding event-handler
properties. `VTTCue.getCueAsHTML()` returns a fresh document fragment
with WebVTT classes, formatting, ruby, voice and language annotations,
decoded character references, and timestamp processing instructions.
Scripts can inspect and change cue writing direction, line position,
snap-to-lines, line and position alignment, text alignment, size, and
region. File cues expose parsed settings and share the live `VTTRegion`
object for each referenced region. Region settings include width, line
count, both anchors, and scrolling. The native playback clock updates
live `activeCues` lists for hidden and showing tracks, including
programmatic cues. It queues ordered `enter`, `exit`, and
`cuechange` notifications on cues, tracks, and their markup elements
as appropriate. Cues crossed between clock samples still receive
their notifications. A cue with `pauseOnExit` can pause native
playback, and pausing preserves the active cue list.

At WPT revision `078ddfbdf`, 235 cases across 82 track, cue, region, and
parser fixtures passed with a headless assertion shim. Where needed, the
shim used data URLs containing the original WebVTT bytes in place of
blob or relative URLs. GTK verified the three list notifications,
same-origin HTTP WebVTT loading, cue fragments, parsed settings and
regions, and an error for a response with the wrong MIME type. These
tests avoid playback. An additional GTK loopback matrix passed 50 media
track CORS cases, including 44 adapted WPT scenarios. The loopback server
used two ports for separate origins, served `text/vtt`, and returned the
matching `null` origin on allowed redirects with a tainted origin. A
separate GTK loopback check verified that replacing a stalled track
closed its active connection, dispatched `error` before the replacement
`load`, and skipped an intermediate URL set in the same script task.
A GTK smoke test with a video-only WebM verified live cue membership,
notifications from parsed and programmatic tracks, `pauseOnExit`, and
manual resume. A video-only GTK pixel check verified an absolute
top-left cue, a percentage-positioned cue, an anchored region, and both
vertical directions within the displayed picture. A separate video-only
check verified two file-backed tracks and a programmatic cue on screen
at once, live cue edits while paused, and one fetch per WebVTT file.
Geometry tests cover cue collision, control-bar avoidance, line and
position alignment, and region anchors. A separate video-only GTK pixel
check verified built-in colors and file-scoped cue selectors on two
tracks and confirmed that a CSS import issued no request. A video-only GTK
check also verified linked document CSS, video selector scoping, screen
media queries, and an inline style update while paused. A video-only GTK
check using the WPT class-object cue fixture verified timestamp colors
after forward and backward seeks and during uninterrupted playback.
A video-only check using the WPT region font fixture verified escaped
region IDs, track-scoped styles, and a live region-ID edit. A video-only
check using the WPT scroll-up cue fixture measured intermediate and final
positions, clipping, scrolling while paused, and a backward-seek reset.
Video-only pixel checks covered horizontal and vertical ruby positions,
wrapping, and mixed-direction annotations using a WPT cue fixture.
Full WPT visual reftests still have media and cue rendering gaps. Shared `EventTarget`
prototype support and streaming manifests remain open.
[HTML media elements](https://html.spec.whatwg.org/multipage/media.html)
[GStreamer playback](https://gstreamer.freedesktop.org/documentation/playback/playbin.html)
· [WebVTT](https://www.w3.org/TR/webvtt1/).

## HTML form output

`output` displays its text content. Setting `value` replaces that content
and retains the original default. Setting `defaultValue` updates the
displayed text until a script sets a value. Programmatic form reset and the
GTK reset control restore the default, including for outputs associated
through a `form` attribute. Scripted form resets honor a canceled
`reset` event. Native reset still uses the browser's reconstructed page
state. Outputs are excluded from submitted entries and from constraint
validation. Custom validity is reflected in `validity` without affecting
validation or displaying an error message.

`HTMLOutputElement` exposes the value, form owner, and validation API on
its prototype. `htmlFor` is a stable token list with live value and
indexed access. `labels` returns a live NodeList. All 11 assertions across the four
output WPT fixtures at revision `078ddfbdf5` passed with the headless script
adapter. This includes a live `getElementsByClassName()` regression after
removing a descendant. An isolated GTK check verified that clicking
Reset restored the original displayed text after a script changed it.

## Progress and meter

`progress` and `meter` are atomic inline widgets by default. Progress
supports determinate and indeterminate states, a normalized `position`,
`:indeterminate`, and CSS `accent-color`. Meter renders its clamped value
over the configured range and uses distinct colors for the three quality
regions. Both honor CSS dimensions and direction, and `appearance: none`
suppresses their widget painting. `HTMLProgressElement` and
`HTMLMeterElement` expose their numeric properties and live NodeLists of
associated labels on their respective prototypes.

At WPT revision `078ddfbdf5`, three static gauge reftest pairs matched
pixel-for-pixel and four appearance mismatch pairs were distinct. The six
progress and meter IDL fixtures passed under a minimal script test adapter.
The adapter supplied named element globals for one legacy fixture.
A headless color check covered RTL fill, indeterminate fill, the three meter
regions, and suppression with `appearance: none`. Indeterminate progress
uses a static indicator, and the GTK accessibility tree has no gauge
widgets yet.

## Datalists, option groups, and options

`HTMLDataListElement.options` provides a stable live HTMLCollection.
The `input.list` property and native suggestions use the first matching
ID in the input's own tree. Suggestions skip disabled or empty values
and use the same option text as the DOM.

`HTMLOptGroupElement` reflects `disabled` and `label`. The native select
popup groups its options under the caption from a leading `legend` or
the group's label. Disabled groups disable their options, including
for CSS `:disabled` and keyboard selection. `HTMLOptionElement` reflects
label and value when present and uses normalized option text otherwise.
The text getter excludes script and HTML image descendants. The form
getter follows the option's owning select.

All 217 selected WPT assertions for datalists, option groups, options,
outputs, progress, and meters at `078ddfbdf5` passed in the headless
assertion harness. Prototype branding and live associations were also
checked in HTML4, HTML5, and XHTML. An isolated GTK fixture verified
visible group headings, a legend overriding its group's label, keyboard
navigation past a disabled group in a tab and an iframe, and a submitted
datalist suggestion.

## HTML canvas

HTML and XHTML canvas elements expose `HTMLCanvasElement`. Its prototype
provides the bitmap dimensions, context lookup, and export methods. The
transparent bitmap takes its intrinsic dimensions from `width` and `height`. Without scripting, they display their fallback
content. With scripting, `getContext("2d")` exposes solid-color fills and
strokes, rectangle drawing and clearing, paths including curves and arcs,
clipping, transforms, saved state, opacity, and pixel readback through
`getImageData()`. The GTK browser and dump paint the bitmap at the CSS
box dimensions. Setting either bitmap dimension resets the context and
clears its contents. Ten pinned WPT canvas-host cases passed through a
script adapter, covering dimension reflection, context identity, and reset.

`fillText()`, `strokeText()`, and `measureText()` use Pango shaping and
font fallback. Text settings cover font, alignment, baseline, and explicit
or HTML-inherited direction. Drawing uses the current transform, clip,
and colors and preserves the current path. An explicit maximum width
condenses the glyphs horizontally. Font serialization and CSS-inherited
font settings are partial, and hanging and ideographic baselines are
approximated from line metrics. A headless render verified filled Latin and
outlined Arabic glyphs at double CSS scale. Five canvas font tests
(`default`, `parse.basic`, `parse.complex`, `parse.complex2`, and
`parse.invalid`) from WPT revision `078ddfbdf5` passed with their assertion
bodies run in the dump's script mode through a minimal test adapter.

Layout and JS tests cover sizing, fallback, context identity, drawing,
clipping, readback, and reset. A headless script verified clear, fill, and
path colors after CSS scaling. Canvas gradients support linear, radial,
and conic geometry, ordered color stops, reuse across canvases, and fills
and strokes for shapes and text. Gradient coordinates use the canvas
transform at draw time. At WPT revision `078ddfbdf5`, 54 gradient
assertion bodies passed through a minimal script adapter. The adapter
verified the named errors through their `name` property. CSS Color 4
interpolation controls and DOMException prototypes are still incomplete.
`toDataURL()` and `toBlob()` encode the canvas bitmap at its intrinsic size
with 96 dpi resolution metadata. PNG is the default and the fallback for
unsupported MIME types. JPEG accepts numeric quality and composites alpha
onto black. Empty canvases return `data:,` or a deferred callback with `null`.
`toBlob()` preserves the pixels at call time and delivers an immutable Blob
with byte, text, and slice access through the existing task pump. The exporter
supports 8-bit canvas pixels. Blob streams, object URLs, patterns, and WebGL
remain open.

`drawImage()` accepts an HTML canvas or a decoded HTML image, including a
detached `new Image()` loaded from a canvas export. Image elements use the
browser's normal resource loader and their selected image density. Source
cropping, destination scaling, clipping, transforms, opacity, image smoothing,
and overlapping canvas self-copies are supported. SVG image elements, video
frames, ImageBitmap, and OffscreenCanvas remain open.

Drawing cross-origin or local-file pixels taints the output and any canvas
that copies it. A redirect that leaves the document origin still taints the
canvas if the final image comes from the document origin. `getImageData()`,
`toDataURL()`, and `toBlob()` throw `SecurityError` for a tainted bitmap.
Changing the bitmap dimensions resets it. Same-origin HTTP(S) and `data:`
images allow readback. CORS-enabled cross-origin readback remains open, and
HTTP pages cannot load local files through the image loader.
`ImageData` supports sRGB 8-bit RGBA, with creation, readback, and dirty
rectangle writes. Writes replace pixels directly and preserve the current
transform, clip, and path. Float16 and wider color spaces remain open.

At WPT revision `078ddfbdf5`, 64 adapted raster cases passed. Two cases that
require OffscreenCanvas or ImageBitmap were skipped. A headless render
verified the original red, green, and blue pixel values after a detached
canvas copy and CSS scaling. The image-source and export adapter run passed
39 cases, including all 24 single-realm export cases and the five PNG/JPEG
roundtrips. Twenty-four cases requiring ImageBitmap, OffscreenCanvas, a
second realm, or delayed GIF timing were skipped. A two-origin loopback run
verified same-origin pixels, redirect provenance, taint propagation, and
rejection of a local-file image requested by an HTTP document.
[HTML canvas](https://html.spec.whatwg.org/multipage/canvas.html).

## Legacy HTML blink element

The browser alternates HTML `blink` contents about every 500 ms. Both phases
share layout geometry and hit testing. The GTK view swaps cached textures
without running scripts or laying out the page at each tick. The headless
dump keeps the visible phase for deterministic output. CSS-generated content
follows the phase of its originating element, including inline fragments
whose element uses `display: contents`. Iframes, HTML objects, and legacy
frames share the containing tab's blink phase. Their two paint variants
track child scroll offsets and fragment relayouts.

Isolated GTK/Xvfb smoke tests captured repeated visible and hidden phases
for both ordinary and generated text while the adjacent text stayed
pixel-identical. This also passed inside an iframe, a nested iframe, an
HTML object, and an HTML 4 frameset.

## HTML template content

HTML `<template>` contents are stored in a detached `DocumentFragment` exposed
as `template.content`. Parser-created content stays out of the document's
children, text, queries, layout, and script discovery; serializing the template
includes its fragment contents. The JS bindings support content-aware
`innerHTML` and `textContent`, deep template cloning, fragment child mutation,
and appending a fragment by moving its children. Tests cover template parsing
in the body and head, inert scripts, fragment queries, mutation, cloning, and
serialization. The parser tracks a separate insertion mode for each open
template.
Bare table rows, cells, and columns enter their appropriate modes in
template contents and fragments, and closing a template restores the
enclosing mode. Fostered table text stays inside the nearest template.

The pinned WPT template tree-builder data matches in all 254 runs across
both scripting settings, up from 250. The two malformed formatting cases use
the shared formatting recovery rules inside the template fragment.
[WPT template data](https://github.com/web-platform-tests/wpt/blob/078ddfbdf50e1444e3de9f3f47de93bee84e28c0/html/syntax/parsing/resources/template.dat),
[HTML template insertion mode](https://html.spec.whatwg.org/multipage/parsing.html#parsing-main-intemplate).

## HTML formatting recovery

The adoption agency algorithm recovers misnested formatting and handles
nested `a` and `nobr` starts. It respects formatting markers and scope
boundaries, reparents special blocks, and reconstructs formatting with its
original attributes. In both scripting settings the pinned static `adoption01`
and `adoption02` datasets match in all 44 runs, up from 8. The pinned mixed
`tests1` dataset improved from 136 to 188 of 224 runs. Across 39 additional
static datasets, matches rose from 1,493 to 1,589 of 2,357 runs, with every
previous match retained. These comparisons toggle the scripting flag.
Script mutations during tree construction remain open.
[HTML adoption agency algorithm](https://html.spec.whatwg.org/multipage/parsing.html#adoption-agency-algorithm),
[WPT adoption01](https://github.com/web-platform-tests/wpt/blob/078ddfbdf50e1444e3de9f3f47de93bee84e28c0/html/syntax/parsing/resources/adoption01.dat),
[WPT adoption02](https://github.com/web-platform-tests/wpt/blob/078ddfbdf50e1444e3de9f3f47de93bee84e28c0/html/syntax/parsing/resources/adoption02.dat).

## HTML fieldset and legend rendering

A fieldset uses a two-pixel groove border and default margins and padding.
The first direct legend that generates a box and participates in flow sizes
around its contents and interrupts the top border. Subsequent legends stay
in normal flow. The gap uses the legend's static position, so moving a legend
with relative offsets leaves the cutout in place. Legacy `align` sets the
legend's inline position. CSS `justify-self`, margins, and sizing take
precedence. The fieldset reserves space for the legend before sizing its
contents and contains its own floats.

The ordinary horizontal fieldset path supports CSS border and background
paint. The box-property subset of `all: initial` resets the UA border,
padding, margins, minimum width, and display. Specialized flex/grid and
vertical-writing fieldset layout, advanced overflow, and positioned
legend descendants remain partial.

At WPT revision `078ddfbdf5`, 25 of 36 static fieldset/legend reftests matched
at an 800 × 600 viewport under the project's pixel tolerance. The baseline
matched 23. Both new matches cover border gaps.
[HTML fieldset and legend rendering](https://html.spec.whatwg.org/multipage/rendering.html#the-fieldset-and-legend-elements).

## HTML form interaction and submission

- Password controls paint a mask while retaining the original value for
  submission. Checkbox and radio appearance reflects checked and disabled
  state. Textareas keep their initial text, accept line breaks, and use
  `rows`/`cols` for default size. Selects display the current options and
  open a GTK chooser for single and multiple selection.
- `HTMLTextAreaElement` exposes separate live and default values, reflected
  dimensions, and a UTF-16 `textLength`. Editing the live value preserves
  the markup text. Reset restores the latest default and resumes tracking
  child-text changes. Validation and submission read the live value.
  All 16 assertions in the four selected pinned HTML WPT fixtures passed.
  Local HTML 4 and XHTML tests covered markup defaults and reset, including
  parsed CDATA in XHTML. GTK verified typing, canceled reset, native and
  scripted reset, and the submitted value on a page and inside an iframe.
- `wrap=hard` inserts LF breaks at the `cols` character limit in
  `FormData` and browser submissions. The live value and markup default
  retain their existing text. Native submission encoders convert the
  breaks to CRLF. Missing and invalid wrap values use soft wrapping.
  All eight assertions in the pinned `wrapping-transformation.window.js`
  fixture passed with the local assertion shim.
  [HTML textarea wrapping transformation](https://html.spec.whatwg.org/multipage/form-elements.html#textarea-wrapping-transformation).
- Textareas and text, search, telephone, URL, and password inputs expose
  `selectionStart`, `selectionEnd`, `selectionDirection`, `select()`,
  `setSelectionRange()`, and `setRangeText()`. Offsets count UTF-16 code
  units. Scripted selection changes queue trusted events. Text input
  values are kept separately from markup defaults, and validation,
  painting, and submission use the current value. GTK uses Pango to draw
  the caret and selection and place the caret on a click. Left, Right,
  Home, and End move the caret or extend the selection with Shift. Ctrl+A
  selects all, and typing, Backspace, and Delete operate at the selection.
  Read-only controls allow selection. `keydown` and `beforeinput` handlers
  can cancel edits. This applies to the top-level document and live scripted
  child documents. Drag selection, vertical and grapheme-cluster navigation,
  clipboard editing, and selection in static child previews remain open.
  A scripted replacement that splits a surrogate pair uses U+FFFD for the
  isolated code unit because the DOM stores UTF-8 strings.
  At WPT revision `078ddfbdf`, 496 assertions passed with the pinned
  testharness, including both input-type applicability variants. All 270
  `select-event.html` assertions passed with timer waits and smaller
  groups. The original fixture waits for two animation frames and did
  not finish in the headless CLI. In `selection.html`, indexing the body
  collection in place of its unsupported `item()` method let 14 assertions
  pass. Four scroll assertions remained pending. Both repaint reftests matched their
  references pixel for pixel when adapted to a single frame. An isolated
  GTK smoke test verified event delivery, painted replacements, GET
  submission of live values, and submission of the defaults after reset.
  A native GTK smoke test verified click placement, Shift selection and
  its painted highlight, keyboard replacement, multiline editing,
  read-only selection, canceled edits, and form submission. A same-origin
  iframe smoke test verified native selection, editing, and a child form
  submission. A rerun of five pinned range, value, and input-type fixtures
  passed 413 assertions.
  [HTML text control selection APIs](https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#textFieldSelection).
- Browser form state handles labels, Tab and Shift-Tab, readonly inputs,
  disabled controls including fieldset descendants, radio groups, and
  reset. File inputs use a GTK file chooser. Uploads carry the selected
  file's basename and contents.
- Image-submit controls load and paint their `src`, size from the image
  and HTML dimension hints, and use their `alt` as a button label if the image
  is unavailable. Script can read the rendered `width` and `height` or the
  attribute and natural-size fallbacks when the element is hidden or detached.
  Input types other than image report zero for these properties. Top-level
  documents and the headless CLI run image `load` and `error` handlers.
  Pointer submissions use signed CSS-pixel coordinates from the image's
  content edge, including clicks in the padding. Fallback button, keyboard,
  and scripted activation submit zero coordinates. Only the coordinate
  fields are added for the image submitter.
  All 32 adapted WPT `image-width-height.html` checks passed at `078ddfbdf`,
  including SVG default dimensions. `image01.html` matched its reference
  pixel for pixel. GTK smoke tests exercised named and unnamed coordinates,
  padding clicks, an iframe, the fallback button, and scripted activation.
- JavaScript exposes the form, button, label, fieldset, and legend interfaces.
  Reflected form and button submission attributes include URL resolution
  against `<base>`, with empty or missing action attributes returning the
  document URL. `label.control` uses the first matching ID in the label's
  tree or the first labelable descendant. `label.form` follows that
  control's form owner. Browser label activation uses the same association.
  Six action reflection tests and seven label association and reflection
  tests passed from WPT `078ddfbdf` using a headless test harness shim.
- Labelable controls expose a stable live `labels` NodeList with `item()`,
  indexed access, and iteration. Retained lists track label and control
  mutations, including detached trees. Hidden inputs expose `null`.
  Twenty WPT label cases at `078ddfbdf` passed under a headless harness.
  The runner used `appendChild()` and a direct parent assertion where the
  fixtures use `append()` and `isConnected`. The shadow DOM and iframe
  transfer cases were skipped.
- `document.forms`, `form.elements`, and `fieldset.elements` return stable
  live collections. `form.elements` and `form.length` use form ownership in
  tree order, including externally associated controls and excluding image
  inputs. Duplicate named matches produce a live `RadioNodeList`; its value
  reads and changes the checked radio in the group. Sixteen pinned WPT
  assertions for form collections and radio values passed under a headless
  test harness. The shadow-tree filtering case was skipped.
- `input[list]` can show prefix-matched datalist options in a GTK popup;
  Up/Down moves the highlighted option, Enter accepts it, and Escape closes
  the popup. A pointer click also accepts an option. An isolated GTK test
  submitted values selected through both paths. `input.list` resolves the
  associated datalist, and `datalist.options` is a stable live indexed
  `HTMLCollection` with `item()` and named lookup.
  Detached inputs resolve a list in their own tree, and the first matching ID
  determines the result. Option `label` and `value` use normalized text when
  their attributes are absent. A select inside a datalist reports
  `willValidate === false`; general constraint validation remains incomplete.
  All nine assertions from `datalistoptions.html`, `input-list-detached.html`,
  and `input-list.html` at WPT revision `078ddfb` passed in the dump CLI
  using a local assertion shim and an `appendChild` substitution.
- Successful controls are collected in document order, including externally
  associated controls and the activated submitter. HTTP(S) forms support
  GET and POST with URL-encoded, multipart, and plain-text POST bodies.
  POST uses HTTP/1.x, and redirects preserve or change the method according
  to the response status.
- Native top-level and embedded submissions dispatch a cancelable `submit`
  event with `submitter` set to the activating button or `null` when a single
  field submits implicitly without a button. The GTK fixture verified both
  paths and cancellation before a dialog closes.
- `form.submit()` captures successful controls and the destination when
  called, without a submitter or a `submit` event. It uses the native GET and
  POST routing, including named frame targets and iframe sandbox checks.
  A `method=dialog` form closes its ancestor dialog without navigation.
  Isolated GTK checks confirmed top-level and iframe POST bodies before
  subsequent script edits and blocked submission without `allow-forms`.
  `requestSubmit()` and scripted submit-button clicks run the supported
  constraints and dispatch a cancelable `submit` event. An explicit
  submitter supplies submission overrides and participates in entry
  collection when successful. The form and submitter validation opt-outs
  apply to both scripted and native activations. Seven synchronous WPT
  `form-requestsubmit.html` cases passed using a headless harness and a
  fixture markup insertion shim.
- `FormData` exposes an ordered, mutable entry list with duplicate names,
  iteration, and Blob and File values. `FormData(form, submitter)` and
  accepted native and scripted submissions share the same successful-controls
  collector. The bubbling, noncancelable `formdata` event fires synchronously
  with a `FormDataEvent` payload. Its mutations feed submission serialization,
  while the constructor returns a separate copy of the final entry list.
  Canceled submissions and `method=dialog` skip entry-list construction.
  WPT `078ddfbdf` passed 91 of 92 synchronous cases in a headless
  assertion harness, including all ten synchronous entry-list cases in
  `constructing-form-data-set.html`. The remaining case needs DOM attributes
  to preserve unpaired UTF-16 surrogates.
  An isolated GTK and HTTP fixture verified listener edits, image button
  coordinates, Enter submission from inputs and search textareas, and
  multipart Blob bytes. It exercised top-level and iframe native
  submission, `requestSubmit()`, and direct `submit()`. Legacy form
  encodings, synthetic mouse coordinates, and submitter reassociation
  during submission remain open.
  Input and textarea `dirName` reflect `dirname`. The shared collector adds
  direction entries for eligible successful controls, including activated
  submit inputs and `_charset_`, using the live HTML directionality. Tests
  cover the pinned WPT input-type matrix and native GET serialization.
- Form controls expose live required-field and custom-error validity state.
  `checkValidity()` and `reportValidity()` check controls in tree order and
  send cancelable, non-bubbling `invalid` events. The latter currently has
  no GTK validation prompt. WPT `078ddfbdf` passed 106 cases covering custom
  errors, required radio groups, and validation eligibility in a headless
  harness. The broader `checkValidity` and `reportValidity` fixtures passed
  104 of 130 each after adding email and URL type checks and range checks
  for number, date, time, local date and time, month, and week inputs.
  That implementation passed all 145 assertions in the five pinned WPT
  type and range fixtures. Native submission and the validity selectors
  use the same supported constraints. `:in-range` and `:out-of-range`
  reflect supported bounds, including a time range that wraps at midnight.
  Required file inputs use the files chosen by the user. A markup
  `value` cannot satisfy the constraint. The selected files supply the
  multipart entries and the first basename appears under `C:\fakepath\`
  in the input's script-visible value. Form reset and assignment of an
  empty value clear the selection. GTK smoke tests verified required-file
  blocking and the subsequent multipart payload in top-level and
  sandboxed iframe forms. File inputs expose `files` as an indexed,
  iterable `FileList` with `item()`. Assigning another list preserves
  its identity. The contained `File` objects expose basenames, media
  types, modification times, and Blob reads. A GTK smoke test read the
  selected file with `File.text()` before submitting it.
  Script-created `DataTransfer` stores accept strings and `File` objects
  and provide a live `FileList` that scripts can assign to an input. A GTK
  smoke test verified required validation and multipart submission of a
  script-created file. Native drag-and-drop and clipboard event integration
  remain open. At WPT `078ddfbdf`, the headless assertion shim passed all
  seven `filelist.html` cases, all 24 input `files.html` cases, all 51
  `File-constructor.any.js` cases, and all 40 cases in eight selected
  writable drag data store tests. Input patterns use full-value Unicode
  Sets matching. With multiple email addresses, each address must match.
  The live pattern mismatch state drives form checks, validity selectors,
  and native submission. All 93 cases in the four pinned pattern fixtures
  passed under the headless test harness. A GTK smoke test blocked a
  mismatched value and submitted a matching value.
- Numeric and temporal inputs keep their live value separate from the
  markup value used as a potential step base. Step validation handles
  default steps, `step=any`, fractional steps, and the ISO week epoch.
  Range values clamp to their bounds and snap to an allowed step.
  All 28 pinned step-mismatch WPT assertions passed, and all 145 pinned
  type and range assertions still pass. GTK verified that an off-step
  number blocked a native form submission and that editing it to an
  allowed value let the form submit. Scripts can also read and set
  `valueAsNumber` and call `stepUp()` and `stepDown()` on these inputs.
  Stepping realigns off-step values and honors bounds without modifying
  the markup default. All 141 assertions across eight pinned WPT fixtures
  for stepping and numeric conversion passed. The large-step crash
  fixture also ran successfully. GTK verified that a script call to
  `stepUp()` realigned an off-step value and that native form submission
  sent the new value. `valueAsDate` uses UTC conversions for date, month,
  week, and time inputs. All 43 assertions in five pinned WPT fixtures
  passed. The datetime-local fixture passed with an explicit element
  lookup in place of an unsupported window global named by element ID.
  GTK verified that assigning a UTC leap-day Date and stepping once
  submitted March 1. Range inputs paint along the CSS inline axis, with
  the minimum at inline start. This honors horizontal, vertical, and
  sideways writing modes, direction, and logical size limits. In the
  top-level browser view, track clicks, thumb drags, and keyboard
  adjustments snap to the allowed step. GTK verified the submitted
  value and the event sequence for pointer and arrow-key adjustments.
  Dragging fires `input` as the value changes and commits with a single
  `change` on release when the final value differs from the starting
  value. GTK verified thumb drags, arrow-key adjustments, and form
  submission in scripted and sandboxed iframes and in an HTML 4
  frameset. The scripted fixtures verified the event sequence. GTK
  also verified vertical dragging, keyboard adjustment, and form
  submission with both directions, including inside an iframe. All 13
  pinned native range reftest comparisons passed. Both logical sizing
  fixtures passed their five writing-mode cases after using an explicit
  element lookup and clearing the style attribute between cases.
  Date inputs have a GTK calendar and an ISO date entry. A valid
  selection or clear action updates the live value and fires one
  `input` and one `change` when it changes. GTK verified leap-day
  selection and submission in the top-level document and in scripted
  and sandboxed iframes. Month inputs offer month and year selectors,
  week inputs select ISO weeks from a calendar, and time inputs offer
  hour, minute, and second controls. Local date-time inputs combine
  the calendar and time controls, and selections serialize with a
  `T` separator and the shortest time component. GTK verified the
  four native selectors in the top-level document and ISO entry and
  submission in scripted and sandboxed iframes. `HTMLInputElement.showPicker()`
  and `HTMLSelectElement.showPicker()` consume transient activation and
  open the existing temporal, file, datalist, and select controls.
  The API checks mutability and frame origin, with the file and color
  origin exceptions. GTK verified date, select, and datalist selection
  from trusted clicks, date-picker rejection in cross-origin and
  opaque sandboxed iframes, and the GTK fallback file chooser in an
  opaque sandboxed iframe. All 23 tested WPT disabled-control
  assertions passed. Color inputs show a native GTK swatch chooser,
  including through `showPicker()` in opaque sandboxed iframes. The
  control serializes limited-sRGB and Display P3 colors, honors
  `alpha`, and keeps selections separate from the markup default.
  It accepts HSL, system palette colors, and relative RGB channel
  references. The GTK picker previews in sRGB and converts new
  selections to the requested color space. GTK verified Display P3
  submission in top-level and sandboxed documents and preserved an
  out-of-gamut value when the picker was confirmed unchanged. All 226
  assertions in the three pinned color input fixtures passed with the
  headless harness. Activation propagation between browsing contexts
  remains open.
- Select controls share live option selectedness across the chooser,
  JavaScript, CSS `:checked`, validation, and submission. Scripts can
  set `select.value`, `select.selectedIndex`, `select.options.selectedIndex`,
  and `option.selected`. The live `options` and `selectedOptions` collections
  reflect changes, and form reset restores the current `selected` defaults.
  All 39 cases across seven WPT fixtures at revision `078ddfbdf` passed with
  the headless harness. One mutation fixture used `appendChild` in place of
  `Element.append`. GTK smoke tests verified choice, event dispatch, and
  reset in the main document and a same-origin iframe.
- Both `select` and `select.options` support live indexed reads and writes,
  mutable length, `item`, `namedItem`, `add`, and `remove`. Indexed
  replacement keeps the option's parent group. Moving an option within the
  same list preserves selection, and growing a list leaves existing groups
  intact. All 29 cases across seven additional WPT fixtures at revision
  `078ddfbdf` passed with the headless harness. One fixture used
  `getElementById` in place of implicit window named properties.
  Cross-document option adoption remains open.
- HTML5 select parsing preserves the authored button, `selectedcontent`,
  rich option markup, and datalist markup. It closes implied option and
  optgroup tags and handles nested select tokens in documents and fragments.
  All 17 cases in `customizable-select/select-parsing.html` at revision
  `078ddfbdf` passed with the headless harness after replacing window named
  properties with explicit ID lookups. Four tentative input cases expect
  input tokens to stay inside a select. The current HTML Standard closes
  the select for those tokens in a document and ignores them in a select
  fragment. HTML4 mode retains its legacy parsing rules.
- `HTMLSelectedContentElement` mirrors the selected option's child markup in
  HTML5 and XHTML. Multiple selects clone all options and update their
  selectedness in place. Scripts, frames, and embedded objects are excluded
  from the copies. Value changes, option selectedness, and resets update
  synchronously. Option removal and multiple-select option insertion queue
  updates for a microtask. The native GTK picker updates the DOM before
  firing events, verified in the main document and a same-origin iframe.
  In a headless run of eight WPT fixtures at revision `078ddfbdf`, 28 of 35
  cases passed. Adaptations covered picker automation, variadic append, and
  checks that require shadow roots or frame enumeration. The remaining cases
  exercise parser-time script execution, `MutationObserver`, and
  `moveBefore`. Rich customizable picker rendering remains open.
- `moveBefore(node, child)` moves existing elements and character data within
  one tree. It preserves live controls, focus, and modal dialogs while
  updating form ownership and option order. Moving an option or a
  `selectedcontent` element queues any affected content update for a
  microtask. An unchanged select keeps the same snapshot nodes. GTK verified
  choosing and submitting an option moved from a different select, including
  after reset and inside an iframe.
  At WPT revision `078ddfbdf`, 29 of 32 `Node-moveBefore.html` cases passed
  with headless adaptations for document creation and insertion helpers.
  Shadow DOM and custom-element cases failed, and one frame-timed case did
  not finish in the harness. The modal dialog, optgroup, and selectedcontent
  moving fixtures passed. A pinned option fixture expects a moved selected
  option to override a selected option later in the destination list. The
  implementation follows the current HTML Standard's last-selected rule.
  The wider rendering and browsing context effects of moves still need coverage.
- The HTML parser preserves form ownership when table parsing places
  associated controls and images outside their form's subtree. Moving the
  form and its controls together preserves the association. Moving them
  apart recalculates ownership. HTML fragment parsing starts from the
  context's nearest form. Submission, reset, `form.elements`, indexed
  access, and named properties use those associations. Named image access
  stays available without adding images to `form.elements`. Past names
  remain valid until the element changes forms. Named properties can shadow
  built-ins such as `submit` and `reset`. The headless WPT run at revision
  `078ddfbdf` passed all 21 named-property cases across three fixtures and 24 of 28
  `form-owner-after-move.html` cases after adapting the append helper. All 28
  cases now pass with shadow-tree moves enabled. GTK verified submission and reset for
  table-associated controls in the main document and a same-origin iframe.
- HTML5 document parsing attaches declarative roots from
  `<template shadowrootmode>`. `setHTMLUnsafe()` enables the same behavior
  for opted-in fragments. Ordinary `innerHTML` retains the template.
  Open roots are exposed through `shadowRoot`, closed roots retain their
  boundary, and same-mode `attachShadow()` can claim an existing declarative
  root. Named and manual slot assignment, clonable roots, and opt-in
  `getHTML()` serialization are available through the DOM. The headless
  harness passed 799 cases across eight declarative Shadow DOM fixtures at
  WPT revision `078ddfbdf`, with explicit ID lookups and cleanup adaptations.
  Three cases initially depended on DOMParser, Range fragment parsing, or
  custom-element APIs. The DOMParser case now passes. The opt-in fixture
  also has asynchronous cases the harness did not run. GTK verified DOM access in the main document and its
  same-origin iframe.
- Shadow roots render through the flat tree. Assigned light children render
  at their slots, empty slots render fallback, and unassigned light children
  are omitted. Inline shadow styles apply within their own tree, including
  `:host`, `:host()`, and `::slotted()`. Assigned content inherits through
  its slot. GTK smoke testing verified scoped pixels and an image fetched
  from inside a declarative shadow root, followed by a live form submission.
  With scripts enabled at WPT revision `078ddfbdf`, 22 of 69 `css/css-shadow`
  and 7 of 23 `shadow-dom` reftests passed. The baseline passed 8 of 69
  and 8 of 23, respectively.
  Both newly failing reassignment fixtures pass with explicit ID lookups in
  place of the unsupported named window globals. Linked shadow stylesheets,
  shadow stylesheet imports, `:host-context()`, and `::part()` remain open.
- Script-created events and browser input use shadow-aware propagation with
  capture and bubble phases, slot traversal, host retargeting, and filtered
  `composedPath()` for closed roots. The path is fixed for a dispatch even
  when a listener moves its target. GTK verified trusted clicks inside closed
  roots in both a top-level document and a same-origin iframe, with form
  submission after the click. Script-created `UIEvent`, `MouseEvent`,
  `FocusEvent`, and `WheelEvent` objects use the event hierarchy.
  `relatedTarget` retargets at each shadow boundary. If both endpoints
  retarget to the same host, dispatch stops before that host. Legacy
  `window.event` exposure follows the listener's original tree even if
  its target moves during dispatch. GTK also verified scripted related-target
  retargeting followed by a trusted click and form submission.
  A focused harness at WPT revision `078ddfbdf` passed all 114 event cases
  across eleven fixtures with explicit ID lookups, equivalent `appendChild`
  calls, and a synchronous assertion shim. The 92 shadow reftests retained
  the same 29 passes. Native focus and wheel events still need typed related
  targets. Legacy UI event initializers remain open.
- `ToggleEvent` uses the same dispatch path as other events. Capture listeners
  can observe trusted `beforetoggle` and `toggle` within a shadow tree, and
  script-created composed toggle events retarget both `target` and `source`.
  A connected shadow-tree dialog can be promoted to the top layer and accept
  native keyboard and pointer input through its modal controls. GTK verified
  modal paint, a native click inside the dialog, its close handler, and a
  subsequent form submission. A focused WPT harness at revision `078ddfbdf`
  passed 65 of 70 cases covering the toggle interface, details and dialog
  transitions, and dialog form boundaries. The harness used explicit ID
  lookups, equivalent child insertion calls, and isolated dialog test cases.
  The five failures in that run depended on `DOMParser`,
  `MutationObserver`, or popover behavior.
- Buttons reflect `command` and `commandForElement`. Custom commands and
  supported built-in commands dispatch cancelable `CommandEvent` objects.
  The event source is retargeted at shadow boundaries. Dialog commands
  open modal dialogs, close them, or request a cancelable close. The
  invoking button is the source of the dialog's `beforetoggle` and
  `toggle` events. Popover actions and native commands in embedded
  documents with scripting disabled remain open. At WPT revision
  `078ddfbdf`, 258 of 281 cases across nine command fixtures passed in the
  local assertion harness with explicit ID lookups. The 23 failures hit
  unsupported popover APIs or SVG elements that expose an HTML prototype.
  [HTML button command behavior](https://html.spec.whatwg.org/multipage/form-elements.html#the-button-element).
- `show()` and `showModal()` run autofocus and focus delegation through
  eligible descendants and nested `delegatesFocus` hosts. Document and
  shadow-root `activeElement` expose the focused element at the appropriate
  tree boundary. Focus events carry a retargeted `relatedTarget`. Dialog
  closure restores earlier focus when appropriate, including when the
  current control is slotted into the dialog. When there is no previous
  element, the rendering update clears focus left in the closed dialog.
  All 63 focused WPT cases passed at revision `078ddfbdf` across six
  fixtures, using explicit ID lookups, equivalent child insertion and
  replacement calls, and one frame of the headless harness for focus fixup.
  GTK verified autofocus, Enter activation, focus restoration to the
  opener, and subsequent form submission in the main document and in a
  same-origin iframe.
- `DOMParser.parseFromString()` creates detached UTF-8 documents for HTML,
  XML, XHTML, and SVG. HTML parsing disables scripting and retains
  declarative shadow templates without adopting their roots. XML parsing
  preserves namespace bindings, document type identifiers, and CDATA, and
  returns a `parsererror` document for malformed input. Detached documents
  can deliver queued `<details>` toggle events in the calling realm.
  At WPT revision `078ddfbdf`, the headless assertion harness passed all
  90 DOMParser cases, including the document type internal subset case and
  all 13 inert-script cases. All 11 cases in the `<details>` toggle fixture
  and the declarative Shadow DOM DOMParser case also passed. GTK verified
  HTML and XML adoption, trusted input on adopted markup, and native form
  submission in the main document and in a same-origin iframe.
- `XMLSerializer.serializeToString()` serializes whole documents and
  detached subtrees with XML escaping, namespace declarations, template
  content, CDATA, comments, processing instructions, and doctypes. A
  serialized subtree gets any namespace declarations it needs from its own
  DOM names. `setAttributeNS()`, `getAttributeNS()`,
  `DOMImplementation.createDocument()`, `createDocumentType()`, and
  `createProcessingInstruction()` support programmatic XML creation.
  The pinned headless harness passed 25 of 33 HTML fixture cases and 15 of
  17 XHTML fixture cases. Three more HTML cases pass with equivalent
  `appendChild()` and `insertBefore()`/`removeChild()` calls. The remaining
  HTML cases cover Attr nodes and legacy namespace and prefix output.
  The remaining XHTML cases expect double quotes around IDs that already
  contain a double quote. The serializer follows the draft's alternate
  quote rule and avoids generated prefixes that collide with active
  namespace declarations. GTK verified a detached XML subtree round trip
  with CDATA and namespaced attributes in both the main document and a
  same-origin iframe.
- Named and manual slots now queue trusted `slotchange` events for assignment
  changes and edits to active fallback children. Events coalesce per slot
  before microtask delivery, bubble within the event path, and support
  `onslotchange` on elements and shadow roots. GTK verified that two
  assignments made in a native click handler produced one event before form
  submission. The focused WPT harness at revision `078ddfbdf` passed 61 of 66
  cases across six fixtures with explicit ID lookups, equivalent
  `appendChild` calls, and zero-delay test timers. Four cases require the
  missing `MutationObserver` API. One expects an event on a destination slot
  whose assigned-node list stays empty because the node belongs to a
  different host. The DOM assignment algorithm signals changes to the
  assigned-node list. The shadow rendering reftests retained 29 of 92 passes.
- Form navigation honors the activated submitter's `formtarget`, the form's
  `target`, and the first HTML `base target`, in that order. An explicit
  empty target uses the current tab. GET and POST can open a new tab or
  reuse a named tab in the same browsing group while preserving the request.
  GET and POST can also target a named rendered iframe or HTML object.
  A POST dispatches once and the embedded renderer reuses its accepted
  response on resize or relayout. New navigation supersedes a pending reply.
  GET uses the existing embedded resource loader and may be re-fetched on
  relayout.
- Verified in isolated GTK/Xvfb against a loopback server. Tests covered
  GET escaping, multipart POST, textarea edits, disabled/readonly state,
  labels, single-choice radio grouping, multiple selected values, and
  reset. A separate loopback run verified named and new tab routing, POST
  bodies, Enter submission, and iframe GET. A separate embedded POST run
  checked iframe and object request counts across resize, redirects, stale
  response handling, and the existing sandbox popup restriction.
  Render and transport tests cover password masks and HTTPS POST.
  Native validation and the full scripted form-event lifecycle remain open.

## Update: yahoo.com renders (parser + layout fixes)

- **HTML parser — `in_button_scope` boundary bug**: `in_button_scope(target)`
  implemented "target in button scope" as `in_scope(&[target, "button"])`,
  which counted `button` itself as a *target*. With `<button>…</button>` on
  the stack, `in_button_scope("p")` wrongly returned true, so `close_p()` ran
  `pop_until("p")` and popped `button`, `body` and `html` — everything after
  a `<div>` inside a `<button>` (yahoo.com uses these in its header) landed
  outside `<body>` and the whole page rendered empty. `in_button_scope` now
  walks the stack treating `button` as a boundary, per spec. Regression
  tests: `div_inside_button_stays_in_body`,
  `button_scope_boundary_is_button_not_target`.
- **Layout — abspos `bottom:` with indefinite containing block**: when an
  absolutely positioned box has no positioned ancestor, the containing block
  is the initial containing block; with unknown viewport height we passed
  `cbh = inf`, so `y = cby + cbh - bottom - h` became `inf`, `content_height`
  became `inf` and cairo surface creation failed ("Invalid Size"). `bottom`
  with an indefinite CB height now falls back to the static position.
  Regression test: `abs_bottom_with_indefinite_cb_height_is_finite`.
- Result: yahoo.com (1.1 MB HTML, 635 KB Tailwind CSS, 26 webfonts, 180 images)
  renders headless (1498x9268 PNG) and live on :0 (1024x10884). Known gap:
  CSS grid (`display: grid`, Tailwind `grid-cols-*`) is not supported, so
  the lg+ two-column layout falls back to single column.

## Update: phase 9 — CSS grid + horizontal scrolling

- **CSS grid** (`display: grid` / `inline-grid`): `layout_grid_f` in
  `crates/donnatella-layout/src/layout.rs` with track parsing
  (`parse_track_list` / `GridTrack` / `GridLine` / `GridAutoFlow` /
  `JustifyItems` in `box_tree.rs`). Supports `grid-template-columns/rows`
  (px/%/auto/minmax/min-content/max-content/repeat incl. auto-fill/auto-fit),
  `grid-auto-columns/rows`, `grid-auto-flow` (row/column/dense), `gap` /
  `row-gap` / `column-gap`, `justify-items`, and item placement
  (`grid-column`/`grid-row` start/end, spans, negative lines, named areas
  and their implied `name-start`/`name-end` lines, spec-ordered auto-placement
  with the sparse cursor). Anonymous grid items wrap bare
  text runs. Focused unit tests live in
  `crates/donnatella-layout/tests/layout.rs`.
  WPT `css/css-grid`: 291/1465 reftest pairs pass (19%) — remaining
  failures are mostly subgrid, baseline alignment, intrinsic track sizing
  and dense-packing edge cases (checked: sampled failures do not use
  `/resources/` support files, they are genuine rendering gaps).
- **Horizontal scrolling** (content wider than the viewport): the
  `WebView` widget reports the natural content width from `measure` and
  `set_size_request`, so the enclosing `GtkScrolledWindow` shows a
  horizontal scrollbar; the render worker paints at
  `max(viewport_width, content_width).min(16384)` and the resize handler
  re-renders at the *visible* viewport width (read from the scrolled
  window, not the webview's overflowed allocation) so overflow does not
  feed back into layout width. Scrolling itself is done by GTK's
  `GtkViewport` translation; additionally the window capture-phase key
  controller maps arrows / PageUp/PageDown / Home / End to the viewport
  adjustments when no form control is focused (the webview is
  `can_focus`, but GTK focus is unreliable here, so keys are handled
  explicitly). Live-verified on :0 with a 2000px-wide striped page
  (`/tmp/hstripes.html`): mouse wheel-right, h-scrollbar thumb drag, and
  keyboard Right all move the content; vertical wheel/PageDown scroll
  confirmed on `/tmp/stripes.html` (3400px tall). Unit test:
  `content_width_detects_horizontal_overflow` in
  `crates/donnatella-render/tests/render.rs`. Workspace tests: 258 green.

## Update: grid regression fixes (post phase 9)

- **Crash**: pages taller than cairo's 32767px surface limit (or gdk's
  16384px texture limit) failed paint with "Invalid Size" — e.g. yahoo.com
  fixture at any width once `display:grid` engaged. Both `donnatella-dump`
  and the browser now clamp the paint height (bottom clipped, still
  scrollable within the painted area).
- **repeat() track count**: auto-placement counted raw
  `grid-template-columns` entries, so `repeat(2, minmax(0,1fr))` looked
  like ONE column and every item wrapped to its own row (pages several
  times too tall). Explicit counts now use the expanded track list.
  Regression test: `grid_repeat_template_auto_places_across_columns`.
- **fr in minmax**: `minmax(0, 1fr)` was sized to its min (0) because only
  bare `fr` tracks received leftover space. A fr max now participates in
  leftover distribution. Regression test:
  `grid_minmax_fr_max_participates_in_leftover`.
- Remaining known gap: with images unreachable (file:// fixture), icon
  tracks size to 0 and text columns get narrow, so yahoo renders taller
  than a networked browser — fidelity gap, not a crash. Workspace tests:
  334 green.

## Image maps

The browser resolves an HTML or XHTML image's fragment-only `usemap` against
`map name` and navigates or previews the first matching `area` on click or
hover. Rectangle, circle, polygon and default areas use CSS-pixel coordinates
relative to the displayed image. The coordinate parser accepts HTML list
delimiters and numeric prefixes. Missing and invalid shapes default to
rectangles, and excess coordinates are discarded according to the shape.
Areas without `href` block links.
Tab and Shift+Tab visit linked areas at their rendered image's position in
sequential focus order, with positive `tabindex` values taking priority.
Each image using a shared map gets its own focus stops. Enter follows the
focused area's link. The focus indicator outlines the area's rectangular
bounds, including for circles and polygons.

Clicking an `img ismap` inside an HTML link appends `?x,y` to the resolved
link URL using displayed CSS pixels relative to the image's top-left corner.
Client-side map areas take precedence when they cover the click. The browser
follows existing link navigation behavior for the resulting URL.

Tests cover area association, focus bounds on scaled images, modal scope, and
server-side coordinates and URL suffixes. An isolated GTK/Xvfb run verified
forward and reverse focus order, Enter navigation to both areas, and a loopback
request ending in `?item=5?23,17` from a click at `(23, 17)` on the server map.
The native hit-testing runner passed all 49 cases and 372 point checks from
pinned WPT `area-coords.html` and `area-shape.html`. The GTK smoke test also
verified a fallback rectangle, rejection of a vertical-tab separator,
and navigation after CSS resized an image.

## Framesets and fallback

Scripts can read and write reflected attributes through `HTMLFrameElement`,
`HTMLFrameSetElement`, and `HTMLIFrameElement`. The bindings cover resolved
source URLs, inline source markup, frame names, dimensions, scrolling,
legacy border and margin attributes, and frameset rows and columns.
Iframe policy attributes reflect their values. `iframe.sandbox` returns a
stable, live token list with indexed access and mutation. Assigning
`iframe.sandbox` forwards to the list's `value` property. Keyword queries
through `supports()` use ASCII case-insensitive matching. The eight DOM tests
in pinned WPT `sandbox_011.htm` passed using the testharness with console
reporting.
An isolated GTK test verified that scripted `src` and `srcdoc` assignments
repainted both child documents. The fetched child received one GET.
Changing the active source of an iframe or document object supersedes its
previous child navigation and resets child scroll state. A separate GTK
test navigated both children by link and then replaced them through
`iframe.srcdoc` and `object.data`.
[HTML iframe interfaces](https://html.spec.whatwg.org/multipage/iframe-embed-object.html#the-iframe-element).

HTML frameset parsing keeps nested `frameset` and void `frame` siblings in
place. The browser lays out frame rows and columns using pixel, percentage,
and relative tracks, including nested framesets, and renders child HTML and
XHTML documents in their own viewports. A GTK frameset runs parent scripts and
exposes each loaded frame through `HTMLFrameElement.contentWindow` and
`contentDocument`. The window proxy retains its identity across navigation,
and document access follows the child's origin. The browser dispatches
the frame's load event after committing the child document and before
the initial frameset window load. GTK smoke tests verified same-origin
and blank documents, cross-origin denial, sibling isolation, load order,
and navigation through `frame.src` in HTML 4.01 and XHTML framesets.
Removing and reinserting an HTML frame closed the old proxy and created
a new one. An HTML frameset whose script replaced the frameset with a
regular body switched to page layout. The cross-origin document getter
WPT assertion from `078ddfbdf5` passed in GTK using a small assertion reporter
with the original opaque data URL.
[HTML Standard frames](https://html.spec.whatwg.org/multipage/obsolete.html#frames).

Links navigate their own frame by default and may target another named
frame or the parent document. Framesets without frames render `noframes`
fallback. Wheel input scrolls the frame
under the pointer independently and honors the legacy `scrolling=no`
attribute on frames and iframes. A resize retains and clamps the offset of
an unchanged child document, and child navigation starts at the origin.
Frame rendering uses the shared embedded-document pipeline and its resource
and size limits. Click or Tab focuses a rendered frame or iframe. The focused
viewport handles arrow keys, Page Up, Page Down, Home, and End. Scroll keys
pass to the parent at the child's limit and when `scrolling=no` applies.
Tab and Shift-Tab traverse visible child hyperlinks in their own tabindex
order, then continue through the parent page. A visible link selection is
revealed within a scrollable child viewport. Enter shares pointer activation
rules for URL resolution, named targets, local-file access, and sandboxed
popups. Child text inputs, textareas, checkboxes, radio buttons, and submit
and reset controls share the parent browser's form state and serialization.
Click and Tab focus child controls. Enter can submit a child text field.
Edits survive relayout of the same response and are discarded on child
navigation. Native GET and POST can target the child, a named sibling, or
the enclosing page. POST receipts are cached as child responses. A sandboxed
iframe needs `allow-forms` to submit, and its native form submissions are
limited to its own browsing context. Child file inputs open the native
file chooser by click or keyboard and use the existing `accept` filters
and `multiple` setting. The selected files stay with the current child
response through resize and enter multipart submissions as file parts.
A replaced child cannot receive a previous chooser's result. Child select
controls use native GTK popovers, retain choices for form submission, and
support Up/Down selection for single selects. Isolated GTK fixtures verified
repeated arrow-key selection in an iframe and keyboard selection in an HTML4
frame's popover. Both skipped disabled options and submitted the chosen value.
Each HTML iframe or legacy frame can run inline and external scripts in a
separate Boa global scope. Script changes affect the rendered child. The
child keeps its document, globals, and timers during parent repaint and
resize, and an accepted child navigation starts a fresh runtime.
`srcdoc` resolves relative scripts against its inherited document base.
An iframe sandbox requires `allow-scripts` to execute scripts. A sandbox
without `allow-same-origin` exposes an opaque origin and cannot load local
scripts, even from a local page. Network documents cannot load local
scripts. The child receives
`DOMContentLoaded`, `load`, and viewport resize events. Isolated GTK
fixtures verified sandboxed `srcdoc`, timers and resize in an HTML4 frame,
and script execution from a POST receipt without replaying the request.
Native interaction delivers click, focus and blur, keyboard, input, change,
submit, and reset events to the retained child runtime. A handler can cancel
click, keydown, beforeinput, submit, or reset before the native default runs.
Focus, event targets, and deferred native actions are scoped to the child
response. Isolated GTK fixtures verified cancellation in an iframe and an
HTML4 frame, and observed script-edited form data in a permitted submission.
Keyboard events cover routed child keys. Full key release timing, modifier
metadata, and richer event objects remain open.

Scripts in an iframe or legacy frame can assign `window.location` or
`location.href`, call `location.assign()` or `location.replace()`, and set
`location.hash`. These requests navigate that child only. Relative URLs
use its document base. Fragment changes update `:target` and scroll the
existing response, including POST receipts, without a new request. Native
child fragment links also update the retained runtime's location. An
accepted script request takes precedence over a native default from the
same interaction. Network children cannot navigate to local files, even
through HTTP redirects. Isolated GTK fixtures verified initial assignment
in a sandboxed `srcdoc`, deferred navigation in an HTML4 frame, replacement
after a native fragment, and fragment navigation across resize of a POST
receipt. A committed child fragment change queues a trusted
`HashChangeEvent` on the child window with its previous and new URLs.
Both native fragment links and scripted location changes dispatch it.
Initial fragments, unchanged fragments, and changes superseded before
commit do not dispatch an event. Isolated GTK fixtures verified both
Window handler forms, URL pairs, a subsequent fragment change from an
event handler, and unchanged POST request counts across resize.

Each iframe, legacy frame, and embedded HTML or XHTML object document has
its own session history.
`history.back()`, `history.forward()`, `history.go(delta)` with a nonzero
delta, and `history.length` use that child’s entries. `location.assign()`
adds an entry and `location.replace()` replaces the current one. Same-document
traversal preserves the live child and uses the fragment and hashchange
path. Cross-document traversal rebuilds the child from its cached response,
including a POST receipt, and restores the recorded fragment. Isolated GTK
fixtures verified forward truncation, independent sibling history, and
returning to a POST receipt after a GET with no request replay. Arbitrary
scroll positions and live script or form state are not restored across
documents.

In frames, iframes, and HTML document objects, `history.state`,
`pushState()`, and `replaceState()` expose the current serialized state and
update the child URL without loading a new document, scrolling, or firing a
fragment event. State supports
primitives, ordinary objects, sparse arrays, shared references, and
cycles. Unsupported values such as DOM nodes, functions, and collection
or binary objects raise `DataCloneError`. HTTP(S) URL rewrites must
stay same-origin. An opaque sandbox can change its own fragment but
cannot rewrite the path. A committed traversal delivers a trusted
`popstate` event with the activated state before any `hashchange`.
Cross-document restoration makes the stored state available to the
child's initial scripts. Isolated GTK fixtures exercised clone isolation,
synchronous edits to the state and URL, event order, and state restoration
on a POST receipt without repeating the request. Child reload, storage
and network APIs, cross-frame window access, and nested browsing contexts
remain open.

Text inputs associated with a datalist inside a child frame use the shared
GTK suggestion popup. Typing filters the choices and the arrow keys can open
or navigate the list. Choosing a value updates the child input and its form
submission. The popup is anchored to the focused control in the scrolled
child viewport, and selection is scoped to the child response that opened it.
An isolated GTK fixture verified keyboard selection and GET submission in a
scrolled iframe and in an HTML4 frame, including continued typing after a
filter returned no choices. The parent-page suggestion and submission test
also passed.

An isolated GTK/Xvfb form fixture verified child editing and checkbox state
through resize and GET submission, sandbox blocking and `allow-forms`, a
named sibling POST, and exactly one POST for each unnamed iframe and HTML4
frame receipt across resize. A file chooser fixture verified keyboard and pointer
activation, exact binary multipart contents, cancellation and resize
retention, and discarded the result of a chooser opened by a replaced
iframe.

An isolated GTK/Xvfb fixture verified viewport clipping and links after
scrolling in both iframe and frameset documents. It also verified wheel
handoff at the iframe's bottom, legacy `scrolling=no`, and offset retention
when resizing an iframe displaying a one-shot POST receipt. The receipt
endpoint received one POST and no GET. A keyboard fixture verified click,
Tab and Shift-Tab focus, independent frame scrolling, link activation at a
scrolled position, parent datalist and URL-bar key handling, and retention of
the one-shot POST receipt through keyboard scrolling and resize. A second
fixture verified child tabindex ordering, scrolling to reveal links, named
frame targets, parent modal focus, sandboxed popup rejection, and link
activation from a cached POST receipt after resize.

Child viewports draw overlay scrollbars on overflowing axes by default and for
`scrolling=auto`; `scrolling=yes` keeps both axes visible and `scrolling=no`
hides the bars and disables child scrolling. GTK/Xvfb verified scrollbar
visibility for all three modes, thumb dragging on both axes, and vertical
track paging. A covering link retains paint and pointer priority over the
scrollbar.
Wheel and keyboard scrolling continue to use the same child offsets and
handoff behavior.

Frameset tracks expose draggable 6 px divider hit regions and a native-style
raised divider. Dragging a divider adjusts the adjacent track groups while
preserving the proportions of tracks on each side; nested framesets maintain
independent row and column overrides. A divider is disabled when either
adjacent frame subtree carries `noresize`. A private GTK/Xvfb fixture moved a
nested row divider and verified the changed child viewport split; geometry
tests cover nested track independence, `noresize`, and preserving the other
track proportions. Frame children stay in their existing runtime contexts
through the relayout, so current child offsets and scripts are retained.

For HTML4 `frame` elements, `frameborder` defaults to `1`; `1` requests a
separator at each adjoining frame edge, while `0` suppresses that frame's
request and a neighboring frame may still request the shared separator. This
is implemented per visible nested-frame edge. `frameborder` on `frameset` is
treated as a browser-compatibility override for descendant separators; the
outermost frameset setting governs nested framesets and frame-level values.
When no ancestor frameset supplies it, a nested frameset setting governs its
subtree. HTML4's Frameset DTD lists the attribute on `frame`, not `frameset`.
The independent `noresize` behavior continues to control dragging even when
separators are hidden.

For inline `iframe`, the current HTML rendering hint sets all four border
widths to zero when `frameborder` parses as zero or an integer error. Author
CSS overrides that low-priority hint. This matches the [HTML rendering
algorithm](https://html.spec.whatwg.org/multipage/rendering.html#attributes-for-embedded-content-and-images)
and preserves the [HTML 4.01 frame separator rule](https://www.w3.org/TR/html401/present/frames.html#adef-frameborder).
Tests cover inherited and overridden frame borders, one-sided neighboring
requests, partial nested edges, invalid and zero iframe values, nonzero values,
and author CSS precedence. Firefox headless fixtures confirmed the one-sided
HTML4 separator behavior and that a `frameset` setting overrides child frame
values. A nested Firefox headless fixture confirmed that the outer frameset
setting also controls nested tracks. Private GTK/Xvfb screenshots confirmed
both the frameset override and the mixed frame-level case. The pinned WPT
checkout (`078ddfbdf`) uses `frameborder=0` in
`css/css-images/image-orientation/image-orientation-from-image-embedded-content.html`,
but has no dedicated frameborder assertion; this is interoperability evidence
of legacy usage, not a conformance test for border rendering.

## Legacy applet fallback

`applet` displays its authored fallback and preserves child links and other
markup. In HTML4 and XHTML 1.0 Transitional and Frameset, an applet without
authored fallback displays its `alt` text. `param` supplies metadata and is
hidden by default. `HTMLAppletElement` exposes the deprecated attributes in
these legacy modes. Java applet execution remains unsupported.

HTML4, XHTML Transitional and HTML5 headless renders matched their fallback
references pixel-for-pixel. DOM tests cover the legacy interface and retain
HTML5 fallback children.
[HTML 4.01 applets](https://www.w3.org/TR/html401/struct/objects.html#h-13.4).
[DOM Level 2 HTMLAppletElement](https://www.w3.org/TR/DOM-Level-2-HTML/html.html#ID-31006348).

## Object and embed media

With the optional `media` feature, a click on an `object` with a supported
explicit audio/video MIME type and `data` URL, or an `embed` with such a
`type` and `src`, uses the same GStreamer playback and URL restrictions as
HTML media. Object fallback children remain rendered until playback begins;
links and controls in fallback retain their own interaction, and fallback
remains available when the resource fails or media support is disabled.
Media playback requires an explicit MIME type. Plugin formats and autoplay
remain open. Video-only WebM playback and pause were checked for both object
and embed in isolated Xvfb. Audio output was not tested.

## Object documents and images

The GTK browser loads HTML, XHTML, SVG, and generic XML `object data` through
the shared embedded renderer, and decodes supported object images. Only
successfully loaded and decoded resources replace the object's fallback.
Unsupported types, failed loads, malformed XML, and image decode errors
keep fallback content. The
existing optional GStreamer audio/video path remains separate. Relative URLs
honor the parent base URL, and network pages cannot load local files through
objects. Missing MIME types can use response type or local HTML/XHTML suffixes.

Rendered objects in the GTK page document fire trusted `load` or `error`
events for completed resource requests. Successful child documents finish
loading before their object event, and initial object events precede the
parent window's `load`. An invalid or blocked URL, failed response, or
corrupt supported image fires `error`. Unsupported representations can use
fallback without an event. Hidden objects skip resource loading. Changes
to `data` or `type` start a new attempt, while repainting reuses the current
result. HTML5 uses informative response MIME types to select the handler,
and `about:blank` creates a child document without a network request.
The `contentDocument` getter returns the live same-origin child document
before the object's load handler runs. An initial `about:blank` child
inherits the parent's origin and base. Cross-origin children, image
representations, and fallback return null. Replacement creates a new child
document and retires the former window. Retained DOM references still
describe the former document. GTK verified parent DOM edits and repaint,
a child timer observing those edits, a native child click, cross-port
denial, and same-origin and blank-document replacement.

`HTMLObjectElement.getSVGDocument()` returns the same live document when it
was loaded as `image/svg+xml` and the origin check succeeds. SVG markup
served as `text/xml` or `application/xml` keeps its SVG root and is available
through `contentDocument`. The standalone SVG root paints from the current
DOM. GTK passed all six MIME cases from the pinned
`object-getSVGDocument-content-type.html` fixture with loopback HTTP URLs
substituted for Blob URLs. It also verified denial for a different port and
an opaque data URL, and repaint after changing the SVG fill.
[SVG document getter](https://html.spec.whatwg.org/multipage/embedded-content-other.html#dom-media-getsvgdocument).
[HTML object resource processing](https://html.spec.whatwg.org/multipage/iframe-embed-object.html#the-object-element).

GTK exposes a stable `HTMLObjectElement.contentWindow` for a live child
document. The reference follows document changes in the same object slot.
Within the child, `window`, `self`, `globalThis`, and `document.defaultView`
use that reference. Access checks follow the committed origin after each
navigation. A cross-origin caller can use the window aliases and read
`closed`. The embedding document can navigate a foreign child through
`location.href` assignment, `location.replace()`, or assignment to
`window.location`. Cross-origin reads of the child DOM and Location URL
throw `SecurityError`. Image representations and fallback have no child
window.

The top-level document and embedded documents use WindowProxy for global
`this`, `window`, and `globalThis`. The current Boa proxy keeps reflected
property descriptors configurable and rejects explicitly non-configurable
definitions on the proxy. Indexed window access, window messaging, and
cross-origin focus, blur, and close remain open.
[HTML WindowProxy internal methods](https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-windowproxy-exotic-object).

GTK passed all four pinned `object-events.html` subtests at revision
`078ddfbdf`, including Window branding on `about:blank`. The pinned
display-none fixture passed without fetching the image. Isolated smoke
tests also verified stable proxy identity across same-origin and cross-port
navigation, cross-origin Location writes, event ordering for HTML children
and failed images, repaint deduplication, and events after activating a
legacy declaration.

In HTML 4 and XHTML documents, `<object declare>` remains dormant
until the browser follows a same-document fragment reference to its ID or
opens the document at that fragment. The browser skips the object's request
while dormant and omits its fallback from layout and focus. Activation
renders the instance inline. Supported bitmaps and HTML/XHTML documents use
the ordinary object loading path. Repeating the reference starts a fresh
child document from the cached response when available. Failed resources
show fallback and retry on a new activation. HTML5 parsing treats `declare`
as a reflected legacy attribute with ordinary object loading behavior.
[HTML 4.01 object declarations and instantiations](https://www.w3.org/TR/html401/struct/objects.html#h-13.3.4).

Isolated GTK tests verified dormant and canceled links, direct fragment
navigation, inline image and document activation, retry and fallback, and
eager loading in HTML5. In
both HTML 4 and XHTML, a repeated reference ran the child's scripts in a
fresh document while the HTML response was fetched once. A child document
opened at a legacy object fragment also activates the referenced declaration.
A runtime test and an isolated GTK render for each of HTML 4 and XHTML
verified activation and confirmed that the sibling declaration was never
requested. Same-document references in live iframe and nested object contexts
also activate declarations. An isolated GTK fixture covered both HTML 4 and
XHTML, canceled links, repeated references with one fetch and fresh instances,
and no duplicate history entry. Same-document activation in static previews,
`standby` text, and references from plugin `param` elements remain open.

In top-level HTML 4 and XHTML documents, an image-backed object can use a
same-document `usemap` fragment. Pointer hit testing, link previews and
keyboard activation use the painted image rectangle, inside borders and
padding. A map can define regions using `area` or shaped links inside block
content, including in an object's fallback subtree. The fallback text links
are available when the object image fails to load. Ordinary HTML5 documents
ignore `usemap` on `object`, as expected by the pinned WPT fixture
`the-object-element/usemap-casing.html`.
[HTML 4.01 client-side image maps](https://www.w3.org/TR/html401/struct/objects.html#h-13.6.1).

An isolated GTK test verified hover previews, border exclusion, click and
keyboard navigation, shaped links, and failure fallback in HTML 4.01 and
XHTML 1.0 Transitional. The test also verified navigation inside an HTML
document object and that a map click on an HTML5 object left the page in
place. Live iframe, frame, and object child documents route client-side maps
through the painted image rectangle, including retained nested object/embed
documents. Child clicks target the actual map region and revalidate its
association after listeners. First-level child regions participate in Tab
navigation and link previews. GTK tests covered HTML images and HTML 4 image
objects in direct and nested contexts, border exclusion, canceled clicks,
association removal, and changed hrefs. A direct iframe and an HTML 4
frameset also passed Tab and Enter, and a scrolled iframe retained correct
map coordinates. Server-side `img ismap` clicks in direct and retained nested
child documents use image-relative coordinates and the live anchor href. A
loopback GTK fixture checked cancellation and coordinates in both contexts.

Top-level image-map clicks also dispatch to the matched region, including
areas without href. The default action rechecks the region and uses its
current href. GTK verified cancellation, non-link areas, map removal, and
live href changes for HTML images and HTML 4 image objects. Nested Tab
traversal and hover previews remain open.

An isolated Xvfb check verified a green SVG object, a blue HTML document object,
and visible fallback for an invalid image. A separate video-only WebM check
verified object playback and pause with GStreamer enabled; audio output was not
tested. An object document's viewport follows the used CSS size of its box.
Its width/height attributes, or 300×150 defaults, still supply sizing hints
to the parent layout. The browser resolves child media queries after that
layout. An isolated GTK fixture changed an object's width through CSS,
verified that its child switched media queries, and followed a child link
at the new coordinates.

HTML object documents run inline and external scripts in the retained child
runtime. They keep their response, globals, and timers through resize and
repaint. A new `data` value or accepted navigation starts a fresh child
runtime. These contexts use the same local-file restrictions and isolated
storage and network environment as frame scripts. An isolated GTK fixture
verified one external script fetch, a timer and resize callback, and a fresh
script after replacing `object.data`. Iframes in inactive object fallback
do not load until the fallback is used.

Object script location changes use the same child-only routing as frames.
Fragment changes retain the response and scroll to the target. Navigation
to another URL replaces the document without changing the parent page.

Links in embedded documents navigate within the object by default and can target
the parent or another named inline child. Parent links and controls remain
interactive alongside inline objects and iframes. An isolated GTK/Xvfb test
followed a relative link inside a CSS-scaled object and a parent link while
an iframe was present. Tab and Shift+Tab move between the parent and a
rendered object document's links and native controls. Enter activates a
focused link or submits a child form, and scroll keys move the focused
object viewport. The object can also take focus by pointer. Fallback
controls remain in the parent tab order when the resource fails to load
and are skipped when the object is replaced. An isolated GTK fixture
verified both directions of Tab traversal, independent object scrolling,
link activation, child GET forms, and fallback access. Another fixture
verified assign, replace, back, forward, and `go(-2)` inside an object,
including an unaffected sibling iframe and forward-history truncation.
Returning after a GET restores the cached object POST receipt and its
fragment through resize with one POST and no receipt GET. Changing
`object.data` invalidates the previous source's history. Nested embedded
content remains open.

## Quotation, edit, date and data DOM attributes

HTML and XHTML `q` and `blockquote` expose `HTMLQuoteElement.cite`.
`ins` and `del` expose `HTMLModElement.cite` and `dateTime`.
`time` exposes `HTMLTimeElement.dateTime`, and `data` exposes
`HTMLDataElement.value`. These properties reflect live content attributes.
Citation getters resolve relative URLs against the document base and preserve
unparseable values. Date and data properties return the attribute string
as supplied, with an empty string for an absent attribute.

All eight assertions from the pinned WPT
`html/semantics/text-level-semantics/the-time-element/001.html` pass with
a minimal assertion shim. Rust regression tests cover the reflected
properties and XHTML namespace handling. The shared `HTMLElement` prototype
hierarchy and storage of unpaired UTF-16 surrogates remain open.

### Inline quotation rendering

The UA stylesheet generates opening and closing marks for `q` in HTML4,
HTML5, and XHTML. Nested quotations use the shared generated-content depth.
Automatic quotation marks use the language of the originating element's
parent through `lang` or `xml:lang`. The supported locale pairs include the
French, German, Japanese, and Chinese variants exercised by the pinned WPT
fixtures. Other languages fall back to English-style marks. Author
`content`, explicit quote pairs, `quotes: none`, and `quotes: match-parent`
can override the defaults.

The 38 selected `css/css-content/quotes-*.html` reftests at WPT revision
`078ddfbdf5` improved from 3 to 16 pixel matches at 800 CSS px. Remaining
differences include inline spacing and baselines when font fallback crosses
generated-text boundaries. The dynamic language test matches with explicit
`getElementById` access because the engine lacks named window properties.
The CSS Lists marker quote reftest still matches.

## ToggleEvent interface

Details toggle tasks now deliver `ToggleEvent` objects with trusted status,
state, source, target, and dispatch metadata. Script-created `ToggleEvent`
objects are untrusted, accept the standard state/source/options, and can be
dispatched to an element. Redispatching a trusted event makes it untrusted.
The `isTrusted` property is non-configurable; details toggles have null source.
Event listeners support `{once: true}` for ordinary dispatch.

Focused assertions adapted from WPT's
[`toggleEvent.html`](https://github.com/web-platform-tests/wpt/blob/master/html/semantics/interactive-elements/the-details-element/toggleEvent.html)
and [`details-toggle-source.html`](https://github.com/web-platform-tests/wpt/blob/master/html/semantics/interactive-elements/the-details-element/details-toggle-source.html)
cover parser-open, hidden and detached details, coalesced state changes, and
property/summary activation source. The full WPT harness was not run. An
isolated Xvfb click also checked trusted event metadata in a listener. General
Event construction and dispatch remain incomplete, including capture-phase,
passive and abort-signal options and precise listener-list mutation behavior;
inline event-handler attributes and physical-click cancellation remain open.

## HTML hyperlink and grouping interfaces

HTML and XHTML anchors and image-map areas expose their dedicated DOM
interfaces. The `href` stringifier and the individual URL properties read
against the live document base. Assigning a writable URL component updates
the link's content attribute, which browser link activation then uses.
Anchors expose `text`, and both interfaces expose a live `relList`. The
`HTMLMapElement.areas` collection tracks descendant areas in tree order.

Scripts can access the legacy `HTMLDivElement.align` and
`HTMLPreElement.width` reflections. A `div align` attribute supplies a
presentational text-alignment hint that author CSS can override. HTML and
XHTML spans expose `HTMLSpanElement`.

Isolated GTK/Xvfb clicks followed an anchor and an image-map area after
script changed their paths and queries. All 37 assertions in seven focused
WPT fixtures passed with a local testharness shim at `078ddfbdf5`. The broader
anchor URL parsing, origin and anchor/area setter fixtures had 1,062 passes
and 968 failures. Remaining gaps include special and non-special URL parsing,
IPv4 normalization, percent encoding, and URL component setters.

## Hyperlink targets

Browser navigation from `a` and image-map `area` honors the element's
`target` or the first HTML `base` with a `target` attribute. A named target
can select an inline child or open and reuse a named tab within the same
group of related tabs. `_blank` opens a separate tab. A named link with
`rel=noopener` or `rel=noreferrer` also opens a separate tab. Child-document
links can open tabs. Child links honor sandbox navigation permissions.
A sandboxed iframe may follow links in its own context. Navigation to the
top requires `allow-top-navigation` or `allow-top-navigation-by-user-activation`
with genuine user activation. Opening a tab from a sandbox also requires
`allow-popups-to-escape-sandbox`, since new tabs cannot inherit its sandbox
yet. JavaScript opener relationships and form targets remain open.

Scripted `a.click()` and `area.click()` resolve the destination after click
handlers, including `onclick`, have run. Cancellation stops the default
action. Detached anchors in an active document can follow links. Areas must
be connected, and elements in inactive documents cannot navigate. Native
and scripted links share target routing while sandboxed scripts retain the
permissions of the child document that issued the request.
`javascript:` URL handling and scripted targets in deeper nested contexts
remain open.

An isolated GTK fixture exercised the active-document scenarios from pinned
WPT `activation-behavior.window.js` with loopback destinations. It verified
a detached anchor with a rewritten base and named target, a connected area,
cancellation, sibling-frame and same-frame navigation, blocked sandbox
targets, and top-level navigation with genuine user activation. Pointer
clicks in frames with scripts disabled followed the same sandbox rules.
A sandbox that explicitly allows escaping popups opened a new tab.

The isolated GTK test followed a default `_blank` link, opened and reused a
named tab, and navigated a named iframe from its parent page.
[HTML base target rules](https://html.spec.whatwg.org/multipage/semantics.html#the-base-element).

### Link downloads

HTML and XHTML anchors and areas with `download` open a Save As dialog
after a successful fetch. Pointer, keyboard, and scripted activation share
the same download handling, including the iframe sandbox's `allow-downloads`
rule. The page and history stay in place on success, failure, or cancellation.
HTTP downloads can only follow HTTP(S) redirects. A cross-origin response
or redirect chain needs an explicit attachment disposition. The server's
filename can override the attribute, and the suggested name is sanitized
before it reaches the dialog. The link's `referrerpolicy` and `noreferrer`
settings apply to the request.

Downloads are buffered up to 64 MiB for both the encoded and decoded body.
Streaming, resuming, blob URLs, and attachment handling on links without
`download` remain open. Isolated GTK tests saved binary HTTP and `data:`
payloads, verified the filename and cancellation, and exercised iframe and
cross-origin policies. The loopback smoke tests adapted the pinned WPT
404 and redirect-to-`javascript:` cases and verified that the page stayed
in place. Network tests covered length, chunked, and gzip limits.
[HTML hyperlink downloads](https://html.spec.whatwg.org/multipage/links.html#downloading-resources).

### Keyboard navigation for links

Rendered HTML and XHTML anchors with `href` are in the same Tab order as
form controls and image-map areas. Positive `tabindex` values take
precedence, negative values skip sequential focus, and Shift+Tab reverses
the order. The browser draws focus rings around visible link fragments and
Enter follows the same target rules as a pointer click. Hidden links are
skipped. Script-driven focus and browser focus inside embedded documents
remain open.

An isolated GTK test verified the focus rings, positive and reverse Tab
order, and Enter navigation into a new tab through `base target`.


### Document base URLs

HTML and XHTML `base` elements expose `HTMLBaseElement.href` and `target`.
The first base href supplies the live `baseURI` for the document and nodes,
including detached nodes. If that href is invalid, `data:`, or `javascript:`,
resolution falls back to the document URL. The base element's own href
getter resolves against the fallback URL. Hyperlinks and image URL getters,
browser navigation, and image selection use the same base rules. An iframe
`srcdoc` keeps its inherited base separate from the document URL, so a
relative child base is applied once.

Thirteen assertions from six pinned WPT base fixtures at `078ddfbdf5`
pass with a local assertion shim, loopback URLs, and substitutions for
`URL()` and `prepend()` in that test run. The full DOM attribute-node API
remains open.
[HTML base URL rules](https://html.spec.whatwg.org/multipage/semantics.html#the-base-element).

### Embedded content DOM attributes

HTML and XHTML `object`, `embed`, and `param` nodes expose
`HTMLObjectElement`, `HTMLEmbedElement`, and `HTMLParamElement` interfaces.
Their reflected attributes include object data, embed source, dimensions,
MIME type, and legacy attributes such as `codeBase`, `useMap`, and
`valueType`. An object's `form` follows the live form owner. Its validity
object retains custom errors, while the object stays barred from form
constraint validation.

The pinned `object-constraint-validation.html` and
`object-setcustomvalidity.html` WPT assertions pass under a local assertion
shim. An isolated GTK test verified that assigning `object.data` loaded a
child document and that its links still navigated. Object child documents
share the parent JavaScript context and use their own realms. DOM wrappers,
interface prototypes, timers, and event paths follow their owning
documents. Events in detached documents no longer propagate to the
creating window. Engine tests cover same-origin access, inherited blank
documents, opaque sandboxing, and stale resource revisions.
Obsolete plugin execution remains open for objects.

GTK exposes `HTMLIFrameElement.contentWindow`, `contentDocument`, and
`getSVGDocument()` for loaded iframe documents in the outer page. The
window proxy follows a connected iframe across navigations. Disconnecting
the element closes the old proxy. Same-origin parents can access the live
document, and sandboxed or cross-origin documents follow the iframe's
origin policy. Blank and `srcdoc` documents inherit the embedding base
and use their own `about:` URLs. SVG document access requires an
`image/svg+xml` response. Live navigation for nested embedded documents
and `javascript:` frame source navigation remain open.

GTK loads HTML, XHTML, XML, SVG, plain text, and supported raster images
in `embed` elements in the outer document and in live child documents.
The response MIME type determines the document type. SVG and raster images contribute intrinsic dimensions.
An embed without source or type attributes or inside media fallback takes
up no space. An active embed can load inside object fallback.
`HTMLEmbedElement.getSVGDocument()` returns the live same-origin
`image/svg+xml` document. A source or type mutation invalidates the old
association. Cross-origin and opaque responses are inaccessible through
the getter. An embed's load handler runs after the child document scripts
at initial load, and a network failure also produces a load event.

Isolated GTK tests checked live SVG updates and source replacement in HTML
and XHTML, origin filtering, raster pixels in object fallback and in a
standalone embed, and the load event for an HTTP 404 response. At WPT revision `078ddfbdf5`, the SVG MIME
checks, parser callback, and source-change sizing checks passed with a
local assertion shim. The MIME fixture's Blob URLs used loopback HTTP
responses. After Window named access was enabled, the original
`embed-svg-navigation-resets-size.html` assertions passed in GTK using a
local testharness reporter and the fixture's own named element access.
The child runtime paints nested SVG, raster, and HTML resources, including
objects handled by the same loader. A nested embed's document scripts run
before its load event, and initial embed loads precede the containing
window's load. Nested SVG dimensions are visible to script, and changing
the resource replaces its registered document. A loopback GTK test covered
all three resource types in a live iframe, same-origin SVG access from two
levels, a timer-driven SVG repaint, and sandbox origin and scripting
restrictions. The nested HTML response also honored its `Default-Style`
header. A runtime regression
test checked load order across a source replacement and suppression of
hidden and disallowed file requests. The pinned hidden-embed case and
both object-fallback cases passed in a live iframe with a local testharness
shim. The hidden document and inactive fallback resources were never
requested. Live nested object and embed documents can navigate by script,
follow declarative refresh, and traverse their own session history.
Same-document fragment changes retain the document, and cross-document
traversal reuses the saved response. A loopback GTK test covered hash
events, pushState, back navigation, document replacement, and authored
resource changes in both elements. Runtime tests cover cached response
traversal with a stable WindowProxy, load ordering while the containing
document changes, and navigation chains that span multiple paints.

Static iframe previews also paint supported object and embed documents and
raster images with scripting disabled. They share the nested request and
pixel limits, and oversized objects retain fallback content. An isolated GTK
fixture verified PNG and SVG pixels in a static nested iframe, one request
per resource, and suppression of hidden resources and scripts.

Pointer clicks and keyboard editing can reach live nested object and embed
documents. Native `_self` links and GET form submissions use the leaf
document's navigation and history. GTK loopback tests covered canceled
clicks, link navigation and return, and an Enter submission with the
typed value in each element. A runtime test verified coordinate scaling
through two nested documents and rejected input after a source revision
changed. Nesting also preserves range pointer capture outside the embedding
viewport. GTK tests verified LTR and RTL dragging in both elements, one
change event per edited release, and RTL arrow-key adjustment.

Nested object and embed documents can submit same-context POST forms
through native or scripted activation. History retains the response, and
superseded or stale responses are discarded. Loopback GTK tests covered
native and timer-driven submission, formdata edits, Back and Forward
without resubmission, 204 responses, stale replacement, and sandboxed
form denial.

Native GTK select choosers anchor to the leaf control. GTK tests in both
element types covered skipping disabled options, selection and form
submission, and ignoring a chooser result after its embedding source
changes. Native color and file choosers also update live nested controls.
GTK tests verified a color selected in an object and a file selected in an
embed, including `input` and `change` events and the submitted values.
GTK also verified that replacing the embed or object source while a
chooser was open discarded its color or file selection. A retained-route
test verified that both callbacks reject an obsolete source revision.
Native date, month, week, time, and local date-time pickers also use the
leaf control's anchor and state. GTK tests verified date selection in an
object, time selection in an embed, and rejection after replacing the
embed source. Runtime checks cover invalid values and callbacks after
disabling the control or changing its type.
Other navigation targets, nested datalist suggestions, non-document navigation
destinations, per-entry scroll restoration, network reload, Blob URLs,
and obsolete plugins remain open.
[HTML embed resource processing](https://html.spec.whatwg.org/multipage/iframe-embed-object.html#the-embed-element).

### Window named element access

The Window prototype chain exposes nonempty IDs and the legacy `name`
attributes on HTML `embed`, `form`, `img`, and `object` elements in its own
document tree. Both `window` property access and bare identifiers see live
changes, including adoption and removal. Multiple element matches yield a
live `HTMLCollection` in tree order. The first named child window takes
priority when it shares the window's origin or an element also supplies the
name. Cross-origin WindowProxy checks still govern access to that child.
Child names currently come from the container's `name` attribute.

Ordinary Window and Window prototype properties shadow named values. A direct
lookup on the named-properties object still exposes those values, following
the pinned `prototype.html` assertions. The current Web IDL visibility
algorithm also checks the realm Window and its prototype chain for those
collisions. An inherited `Object.prototype`
property also shadows the value on that object. The full `EventTarget`
prototype chain, navigable target names set through `window.name`, indexed
child access, and cross-origin access to eligible named child windows remain
open.

At WPT revision `078ddfbdf5`, all 59 cases in nine named-access fixtures
passed using a headless assertion shim. The fixtures cover mutations,
ordinary property shadowing, non-HTML IDs, supported legacy names, retained
collections, document scoping, and empty names. Rust tests exercise bare
identifier access, shadow-tree exclusion, malformed UTF-16 keys, and frame
and embed child window priority.
[HTML Window named access](https://html.spec.whatwg.org/multipage/nav-history-apis.html#named-access-on-the-window-object).
[Web IDL named properties objects](https://webidl.spec.whatwg.org/#named-properties-object).

Frame and iframe scripts get the ancestor WindowProxy from `parent` and
`top`. A same-origin caller also gets the embedding element through
`frameElement`. A foreign child can refer to its ancestors, while reads of
foreign documents and other restricted properties throw `SecurityError`.
Window relationships follow the connected context and clear on
disconnection. Scripted Location writes from a same-origin sandboxed
child follow its top-navigation and activation permissions. Location
writes from a cross-origin child to an ancestor remain open.
[HTML Standard window relationships](https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-parent).

Connected `frame` and `iframe` elements expose their initial blank
document synchronously. It uses the base URL and sandbox policy captured
at connection. A frame that stays blank retains the same document,
including DOM edits made before first paint. The window proxy survives
navigation, and an initial Location write can select the first network
request. A failed first fetch leaves the initial blank realm active.

GTK smoke tests exercised parser-created and dynamically inserted frames,
detached getters, retained edits, and sandbox and base changes after
insertion. The pinned iframe load-maturity assertions at `078ddfbdf5`
passed in GTK, including the child script's callback to its parent
during parsing. The adapter used a delayed HTTP response in place of
WPT's streamed trickle response and reported child parser errors
separately. A GTK hierarchy smoke test checked same-origin, cross-port,
and nested initial-frame relationships.
[HTML Standard initial browsing context](https://html.spec.whatwg.org/multipage/document-sequences.html#creating-browsing-contexts).

Four assertions from two pinned WPT fixtures at `078ddfbdf5` passed in
GTK, covering SVG MIME types and cross-origin document access. The MIME
fixture used loopback HTTP responses in place of Blob URLs, with the
original SVG bytes and MIME types. The cross-origin fixture kept its
opaque data URL. A loopback GTK smoke test also verified inherited
blank and `srcdoc` documents, sandbox script permissions, and window
identity across navigations. Child Location navigations to `about:blank`
retain the initiating document's origin, base URL, and local-file policy. A frameset
smoke test verified that a blank navigation started by a cross-origin child
kept its document inaccessible to the parent, while setting `frame.src`
to blank created a parent-origin document.

Embedded child documents also paint descendant `iframe` documents, including
iframes inside HTML object documents. Nested rendering is bounded to eight
levels, 128 descendant documents, and 16 million descendant pixels per
top-level embedded document; failed or blocked child loads leave the iframe's
blank fallback. Nested frame images are clipped to each child viewport.
Fetched descendants use their response URL as the security base for their
own resources and frames; `srcdoc` retains its containing context's boundary.
Successful nested responses are cached only for the retained top-level child
document, with at most 128 responses and 16 MiB of cached bodies, and discarded
when that child changes source.
Pointer activation of same-document fragment links in nested frames scrolls
and repaints that nested context, including contexts hosted by HTML objects.
The engine dispatches its existing cancelable click on the embedding node
in a scripted outer child before applying the fragment default. Activation
checks the outer document token and nested source chain after listeners run.
Repaints and resizes restore an activated fragment when the document and
embedding sources still match. The link must use the default, empty, or
`_self` target. Nested controls, independent scripting and event dispatch,
history, and parent, named-target, and cross-document navigation remain open.
GTK smoke tests covered cancellation, the outer handler's repaint, resize
restoration, and replacement of the nested source during the click.
[HTML embedded elements](https://html.spec.whatwg.org/multipage/iframe-embed-object.html#the-object-element).

### Top-level fragment navigation

A same-document hyperlink changes the URL and scrolls to the indicated
element without fetching the document again. The browser matches IDs before
legacy anchor names and tries the literal fragment before decoding percent
escapes as UTF-8. An empty fragment or an unmatched case-insensitive
`top` fragment scrolls to the start. Cross-document links scroll after the
new page has been laid out. Back and Forward traverse fragment entries
without fetching the current document again. They scroll to the entry's
fragment or the start of the document.

An isolated GTK test verified a legacy named anchor, a percent-encoded UTF-8
ID, Back and Forward, a script reading the updated document URL, and
fragment scrolling on initial load. Each document was fetched once.
CSS `:target`, `querySelector`, and `matches` use the same indicated element.
Writing `location.hash` updates the live document URL and selector state.
The browser applies the new styles before scrolling. Reading `compatMode`
distinguishes full quirks mode from standards and limited quirks modes.

Twelve assertions from the pinned quirks-mode anchor matching and malformed
UTF-8 fragment WPT fixtures passed with a local assertion shim and an
`appendChild` substitution. GTK verified that assigning `location.hash`
repainted the matching `:target` styles and scrolled without refetching.
Hash-change events and arbitrary history scroll position restoration remain
open.

Same-document fragments in frames, iframes and HTML objects update the
retained child document's CSS `:target` and scroll the child viewport.
Initial child URLs with fragments scroll after layout. Empty fragments return
to the top. The viewport and target styles survive relayout of the same
response and reset when its source changes. Child contexts retain the
existing sandbox navigation rules. Frames, iframes, and HTML document
objects use the child history and fragment events described above.

An isolated GTK fixture verified pointer and keyboard activation, initial
iframe fragments, sandboxed `srcdoc`, HTML4 frames and HTML objects. Iframe
and object POST receipts kept their target styles and offsets through resize,
with exactly one POST and no GET to each receipt endpoint.
[HTML fragment scrolling](https://html.spec.whatwg.org/multipage/browsing-the-web.html#scrolling-to-a-fragment).

## HTML bidi override

`bdo` with a valid `dir=ltr` or `dir=rtl` now creates a directional override
in HTML4, HTML5 and XHTML. Inline `unicode-bidi: bidi-override` uses the same
mechanism; author `unicode-bidi: normal` disables the HTML override. The line
builder reorders split runs per line and preserves nested override scopes;
Pango shapes logical text with Unicode override controls rather than reversing
codepoints. Tests cover surrounding text, multiple words, nested formatting,
line wraps, combining marks, mirrored punctuation, and LTR Hebrew.

Against WPT commit `078ddfbdf50e1444e3de9f3f47de93bee84e28c0`, the four
`html/semantics/text-level-semantics/the-bdo-element` reftests produced 3/4
pixel matches (5% fuzz), versus 1/4 at the baseline. A subsequent adjacent
sibling margin-collapse fix brought the four cases to 4/4 matches, with zero
differing pixels for each pair; before that fix the paragraph/div reference
for `bdo-override.html` differed by 850 pixels. On the twelve `css/css-writing-modes/bidi-override-001..012` pairs,
the final build matched 0/12; the baseline's 012 match was false because both
sides ignored a Unicode LRO spanning split runs. The reference controls and
remaining mixed-direction cases need broader bidi work. The implementation does
not yet run the full Unicode bidi algorithm over whole paragraphs, preserve
all explicit control sequences across styled runs, or implement complete bidi
isolation and line-breaking behavior.

## HTML optional line breaks

HTML5 and XHTML `wbr` provide an optional wrap point without adding a glyph,
space, hyphen, or line height. Text split across styled inline runs stays
together between wrap opportunities. Inherited `white-space: nowrap` and
`pre` suppress the break. Min-content measurement accounts for the optional
break, and max-content measures through it. Auto-width blocks now honor their
min/max-width constraints, including the width limit in the WPT fixture.

At WPT commit `078ddfbdf50e1444e3de9f3f47de93bee84e28c0`, both
`wbr-element.html` and `br-and-wbr-with-non-inline-display.html` matched
their references with zero differing pixels in the reftest runner (5% fuzz).
The baseline matched neither. Unicode line-breaking and phrase segmentation
remain separate gaps.
[HTML phrasing content rendering](https://html.spec.whatwg.org/multipage/rendering.html#phrasing-content-3).

## Historical HTML 4 `isindex`

In explicit HTML4 parser mode, `isindex` is expanded to a form with a prompt,
text input, and separators using the historical HTML5 tree-construction rule;
a token inside an existing form is ignored. Browser HTML loads select this
compatibility mode for an HTML 4.0 or 4.01 public doctype. The generated input
uses the historical URL-encoded bare first query value (for example,
`?cats+%26+dogs`) and the existing form interaction and navigation path. The
regular HTML5 parser and ordinary inputs named `isindex` retain modern
behavior. Encoding currently uses the engine's UTF-8 form encoding rather
than historical document-dependent encodings.

In XHTML 1.0 Transitional documents, an XHTML-namespace `isindex` in the
head or body keeps its original XML element and receives a generated prompt
and text field for layout and interaction. It submits the same bare query
value through the browser's form pipeline. Strict XHTML, other namespaces,
and documents without the Transitional public identifier do not enable this
compatibility behavior. As with the existing browser form controls, live
field values are reflected into the document's value attribute; XHTML form
encoding remains UTF-8. Isolated GTK tests for HTML4 and XHTML Transitional
rendered the prompt and submitted `?cats+and+dogs` after typing and Enter.
[HTML 4.01 section 17.8](https://www.w3.org/TR/html4/interact/forms.html#h-17.8),
[2014 HTML5 parsing algorithm](https://www.w3.org/TR/2014/REC-html5-20141028/syntax.html),
and [XHTML 1.0 Transitional schema](https://www.w3.org/TR/xhtml1-schema/).


## Preserved spaces in inline layout

`white-space: break-spaces` preserves spaces and explicit line breaks
in normal blocks and in text inherited through `display: contents`.
Preserved spaces contribute their advance width, and the inline layout can
wrap after each ASCII space or tab. Within words the layout and min-content
measurement use Unicode line-break opportunities, including between CJK
characters and around Unicode spacing characters. Nonbreaking spaces keep
their normal joining behavior.

At WPT revision `078ddfbdf`, `white-space-applies-to-text-001.html` and the
figure-space and narrow nonbreaking-space cases
`trailing-other-space-separators-break-spaces-009.html` and `-013.html`
match their references pixel for pixel. Unicode break opportunities across
styled run boundaries and the other whitespace modes remain partial.
[CSS Text whitespace processing](https://www.w3.org/TR/css-text-3/#white-space-processing).

## Block margin collapse

The vertical margins of adjacent nonempty in-flow block siblings collapse to
the largest positive margin plus the most negative margin. Float clearance
prevents collapse when clearance is actually needed; relative positioning
changes painting without changing sibling flow. Independent paragraph tests
cover equal and unequal positive margins, negative and mixed-sign margins,
consecutive siblings, and clearance. Ordinary in-flow block wrappers
can join their top and bottom margins with their first and last in-flow
block children. The joined margins carry the largest positive and most
negative values through nested wrappers. Border and padding boundaries,
separate formatting contexts, and definite heights on the bottom edge
stop that propagation. The viewport's body/root margins retain their
separate treatment. Parent-edge collapse involving a child that declares
`clear`, and collapse through empty blocks, remain open.

The pinned CSS2 `syntax/whitespace-001.xht` and `whitespace-002.xht`
reftests match after this change. Their test pages had always rendered
black text. Adjacent sibling collapse moved the reference paragraph
without moving the test's paragraph inside a wrapper. Joining margins
through the wrapper restores the same vertical placement.

## HTML directionality foundation

HTML `dir=ltr`, `dir=rtl`, and `dir=auto` and the implicit auto direction
of `bdi` now feed CSS direction. Auto uses Unicode Bidi_Class first-strong
(L, R, AL), ignores nested `bdi`, `script`, `style`, `textarea`, and elements
with a valid `dir`, and handles applicable form-control values. No strong
character defaults to LTR. The CSS `:dir(ltr)`/`:dir(rtl)` pseudo-classes
use HTML directionality independently of author CSS `direction`, and the HTML
`dir` IDL attribute reflects the permitted keywords. Text and attribute
mutations are reflected on the next style calculation. XHTML elements use
the HTML namespace; other namespaces inherit directionality.

`bdi` creates an isolation scope. Pango's Unicode bidi itemizer resolves
logical inline paragraph text containing `bdi` or Unicode embedding, override,
and isolate controls before line wrapping. Each broken line applies visual
reordering while retaining the originating nodes and logical text for hit
testing and shaping. The existing bdo-only path is unchanged. A metrics
backend without a bidi resolver falls back to the previous ordering.

This is partial isolation: line-end reset currently covers ASCII whitespace
and isolate controls, and paragraphs without a `bdi` scope or explicit bidi
controls still use the previous path. Across the 16 pinned bdi reftests and
one DOM-directionality reftest at WPT commit
`078ddfbdf50e1444e3de9f3f47de93bee84e28c0`, all 17 pass the runner's fuzz
threshold, 16 with zero differing pixels. The wrapped case still differs by
586 pixels. The four bdo reftests remain 4/4. The former four bdi failures
were caused by fallback-font baseline misalignment, addressed by the text-line
baseline work below. The DOM invalid-dir reference matches pixel-for-pixel
after correcting its positioned descendant's containing block. Shadow-tree
directionality and the JS `textarea.value` live-state distinction remain
unimplemented. Tests also compare nested and styled isolation order with Pango
and check source-node preservation.
[HTML directionality](https://html.spec.whatwg.org/multipage/dom.html#the-directionality).


## Positioned containing blocks

Out-of-flow boxes are positioned after normal-flow geometry is known, so an
absolute descendant uses the final padding box of its nearest positioned block
through intervening static blocks. Fixed boxes use the viewport. The pass
handles nested absolute boxes and positioned flex, grid, table, and table-cell
ancestors, including percentage offsets and dimensions and content-dependent
bottom positioning. Root browser pointer hit testing follows visible overflow,
so controls placed outside a static intermediary remain reachable. An isolated
GTK loopback test confirmed that such a positioned link receives a click.

Against pinned WPT `078ddfbdf50e1444e3de9f3f47de93bee84e28c0`, the
`bdi-element-invalid-dir` pair changed from 2272 differing pixels to zero;
the other 16 bdi/directionality pairs and all four bdo pairs retained their
prior pass status. The `css/css-position` reftests remained 35/167 with no
lost passing cases. Three already-failing cases had higher differing-pixel
counts: `position-absolute-negative-sized-imcb-fit-content`,
`position-sticky-contained-by-display-table`, and
`position-sticky-nested-inline`. The pinned CSS2 positioning subset remained
0/9. Positioned inline-element containing blocks, general static-position
calculation for auto insets, and sticky positioning remain incomplete.


## Text-line fallback baselines

Text-only lines align each shaped run to the largest actual or font-strut
baseline, including when fallback fonts have different ascents. Line height
remains controlled by the existing line-height calculation, and text hit boxes
stay within their line. Tests compare pixels for split versus combined Hebrew
runs, cover mixed font sizes, and verify separate lines do not overlap.

Against pinned WPT `078ddfbdf50e1444e3de9f3f47de93bee84e28c0`, the CSS2
linebox and CSS inline subsets remained 81/232 passing with no lost passing
cases, using the pinned fonts and shared references. Two already-failing
`text-box-trim` cases have higher differing-pixel counts: the float/clear/br
case 13993 to 16056, and the tall-line case 26400 to 33600. These properties
remain unsupported. Baseline alignment in lines containing replaced elements
or inline blocks, complete parent-strut behavior, and explicit inline
vertical alignment remain incomplete.

## Update: CSS custom properties (var()) + image/webfont robustness

`var()` support (CSS Variables 1): custom properties (`--*`) parse with
case-sensitive names, inherit by default, and are resolved per element in
`donnatella-css/src/cascade.rs` (`resolve_variables`). References between
custom properties are followed with cycle detection; `var(--name, fallback)`
fallbacks nest arbitrarily (parenthesis-balanced). A declaration whose
`var()` cannot be resolved becomes invalid at computed-value time: it falls
back to the inherited value for inherited properties, otherwise it is
dropped. Shorthand expansion is skipped for values containing `var()` (the
reference cannot be split at parse time; substitution happens later and
consumers read the shorthand directly). Not yet supported: `@property`
registration/typed custom properties, var() inside `@media`/`@supports`
preludes, and animating custom properties.

WPT `css/css-variables` reftests: **125/179 (69%)** at width 800
(`sh tools/wpt/run_reftests.sh ~/git/wpt ./target/debug/donnatella-dump OUT 800 css/css-variables`).

Real-site fixes found while diagnosing apple.com:
- `decode_image` falls back to a transparent bitmap of the GIF logical
  screen size when the `image` crate rejects a GIF — color-table-less 1x1
  lazy-load placeholders (Apple's `data:image/gif;base64,R0lGODlh...`) now
  decode; apple.com went from 1 to 52 decoded images.
- `install_webfonts` validates font magic bytes (sfnt/OTTO/ttcf/wOFF/wOF2)
  before caching and drops invalid cached files, so CDN 404/"Access Denied"
  HTML is never registered with fontconfig as a font.

apple.com remains partially rendered: the promo ribbon and section heights
now resolve via var(), but the global nav (flexbox), hero grid sections,
CSS `transform` centering, and Apple's lazy-image/reveal scripts
(`import.meta` syntax errors in boa) are still outstanding.

## HTML script elements

HTML and XHTML scripts expose `HTMLScriptElement`. Its `text` property reads
the immediate text and CDATA children. The interface reflects source,
type, legacy language and event attributes, and script loading flags.
`HTMLScriptElement.supports()` recognizes `classic` and `module`.

Parser scripts recognize the JavaScript MIME aliases and HTML4
`language` and `for`/`event` rules. Classic scripts with `nomodule` are
skipped. Deferred external classics and non-async modules execute in
document order after parser classics, with the document interactive.
Classic scripts expose `document.currentScript` during execution, including
across nested insertion. Modules return null. Dynamic inline classics
execute during insertion, while dynamic external scripts run through the
task pump. Successful and failed resource loads dispatch `load` and
`error`; HTTP error response bodies are ignored.

A prepared script runs at most once. HTML fragments and DOMParser
documents keep scripts inert when inserted, cloned, imported, or adopted.
The document reports loading, interactive, and complete states and
dispatches the corresponding `readystatechange` events.

The parser still constructs the full tree before running scripts.
Parser async scripts run after `DOMContentLoaded`, and external loading
uses the synchronous resource loader. Streaming parser execution,
`document.write()`, CSS blocking of parser scripts, fetch policy attributes,
and full module graph scheduling remain open.

At WPT `078ddfbdf`, 993 of 994 selected script assertions passed using a
headless testharness shim and loopback resources. The remaining case changes
a prepared script while a stylesheet blocks the parser. An isolated GTK
and HTTP fixture verified script ordering, `currentScript`, inert markup,
and dynamic script load and error events in HTML4, HTML5, XHTML, and a live
iframe. The 404 script response body did not run in any of the four cases.

## Update: ES modules (`<script type="module">`) + import.meta

`type="module"` scripts now parse and evaluate as ES modules via boa's
`Module` API instead of being evaluated as classic scripts (previously every
module failed with `SyntaxError: expected token '.', got '{' in import.meta`).
New `donnatella-js/src/module_loader.rs` implements boa's `ModuleLoader`:
specifiers resolve against the referrer module's URL (stored as the source
path), fetches go through the page's resource loader (now `Rc`-shared with
the classic-script path), modules are cached by absolute URL, and
`import.meta.url` is set via the `init_import_meta` hook. Dynamic `import()`
in classic scripts uses the same loader. Module load/link/evaluate failures
reject the module promise, are reported to the console, and do not stop
later scripts. apple.com's four module scripts now parse and run; its
remaining script errors are missing DOM bindings (IntersectionObserver,
matchMedia, MutationObserver, event constructors, fetch, URL, ...), not
module syntax. Not yet supported: import maps, bare specifiers, JSON/CSS
module attributes, top-level await across the load boundary.

## Update: matchMedia, IntersectionObserver, DOM prototype chain

- `window.matchMedia(query)` returns a MediaQueryList with live `matches`
  (evaluated with the CSS media-query engine against the script viewport),
  `media`, `onchange`, and `addEventListener`/`removeEventListener`/
  `addListener`/`removeListener`. `JsEngine::pump_media_queries` (run from
  the timer and animation-frame pumps) fires `change` when a resize flips
  the result.
- `IntersectionObserver` with `observe`/`unobserve`/`disconnect`/
  `takeRecords`, `root`, `rootMargin` (px, 1-4 values) and `threshold`
  (number or array). `JsEngine::pump_intersection_observers` measures
  targets with the same on-demand layout `getBoundingClientRect` uses and
  delivers entries (`isIntersecting`, `intersectionRatio`,
  `boundingClientRect`/`intersectionRect`/`rootBounds` DOMRect-shaped
  objects, `time`, `target`) on first observation and on state/threshold
  changes. Root bounds are document coordinates at scroll 0; scroll
  tracking is not yet wired.
- `Node`/`Element`/`HTMLElement` are now real constructors with a
  prototype chain (Node <- Element <- HTMLElement); generic elements root
  at `HTMLElement.prototype`, text nodes at `Node.prototype`, and the
  specialized interface prototypes (HTMLTableElement etc.) chain from
  `HTMLElement.prototype`, so `instanceof` works across the hierarchy.
  Node-type constants (ELEMENT_NODE ...) live on the constructors.
- Added `performance.now()`/`timeOrigin`, scroll stubs (scrollTo/scrollBy/
  scroll, scrollX/scrollY/pageXOffset/pageYOffset = 0) and an
  `AbortController` stub (signal.aborted flips on abort()).

apple.com script errors dropped from 7 to 4; the remainder are inside
specific scripts (the globalfooter browserify prelude, inline-media module
internals, one timer callback) and need per-script tracing.

## Update: script error tracing, reflection, observers, events (apple.com 7 -> 0 errors)

- **Error tracing**: classic scripts evaluate with their URL as the boa
  source path (`eval_named`), so uncaught errors and their `.stack` traces
  name the file and line/column, including inside later timer/event
  callbacks. `report_error` appends the JS stack to the console message.
- **Attribute reflection**: present content attributes get live
  getter/setter accessors on the element wrapper (camelCase property names,
  `data-*` excluded), so `el.hreflang`, `el.sandbox`, ... read and write
  through to the DOM. A live `dataset` snapshot getter backs `data-*`.
- **`DOMMatrix` stub** (`matrix.rs`): parses `none`/`matrix()`/`matrix3d()`/
  `translate*`/`scale*`, exposes `a`-`f`, `m11`-`m44` (m41/m42 = 2D
  translation), `is2D`/`isIdentity` and chainable approximate arithmetic
  methods. Instances root at a real `DOMMatrix.prototype` so
  `instanceof DOMMatrix` works. Transform *arithmetic* is approximate.
- **`NodeList` global**: `querySelectorAll`/`childNodes` results are arrays
  rooted at `NodeList.prototype` (which chains from `Array.prototype`, so
  `forEach`/`map`/spread keep working — a deliberate superset of the spec,
  where NodeList is not an Array). `item(i)` returns null out of range.
  `HTMLCollection` already existed for class/table collections.
- **`ResizeObserver`**: constructor with callback, `observe`/`unobserve`/
  `disconnect`/`takeRecords`; `JsEngine::pump_resize_observers` (run from
  the timer and animation-frame pumps) delivers the initial notification
  after `observe` and on box-size changes. Entries carry `target`,
  `contentRect` and `borderBoxSize`/`contentBoxSize`; all report the layout
  border box (content/padding boxes are not tracked separately).
  `IntersectionObserver` and `ResizeObserver` instances now root at real
  prototypes, so `instanceof` works for both.
- **`Event`/`CustomEvent` constructors** with real prototypes
  (`CustomEvent.prototype` chains from `Event.prototype`): `type`,
  `bubbles`/`cancelable`/`composed` options, `detail`, `target`/
  `currentTarget`, `preventDefault` (respects `cancelable`),
  `stopPropagation`, `timeStamp`. `dispatchEvent(event)` now accepts event
  objects (the legacy string form still works), sets `target` (window for
  `window.dispatchEvent`, the cached document wrapper for
  `document.dispatchEvent`, the element otherwise) and `currentTarget`,
  calls listeners, and returns false when a cancelable event was
  prevented. Propagation is still target + document listeners only — no
  capture phase, no full bubble path for script-dispatched events.
- **Focus model**: `element.focus()`/`blur()` track the focused node on the
  host and dispatch `focus`/`focusin`/`blur`/`focusout`;
  `document.activeElement` returns the focused element, else `<body>`,
  else null; `document.hasFocus()` returns true. There is no real
  keyboard-focus ring or tab-order navigation yet.

With these, apple.com's scripts run with **zero uncaught errors** (down
from 7): the gallery's `instanceof DOMMatrix`/`NodeList` checks, the
global header's `ResizeObserver` font-size observer, and the homepage's
`CustomEvent` text-zoom dispatch all work. Remaining apple.com rendering
gaps are layout/paint issues (flexbox/grid coverage, lazy-loaded images,
SF Pro webfonts blocked by Akamai for non-browser UAs, woff2 unsupported),
not script errors. Still missing bindings include MutationObserver, fetch,
URL/URLSearchParams, CSS.supports, FileReader,
customElements and MouseEvent/KeyboardEvent constructors.

## Update: CSS transforms (2D, paint-time)

- `transform` parses `none`, `translate()`/`translateX()`/`translateY()`,
  `scale()`/`scaleX()`/`scaleY()`, `rotate()` (deg/rad/turn/grad),
  `skew()`/`skewX()`/`skewY()` and `matrix()`, including space-separated
  function lists that compose left-to-right (post-multiplication, per
  spec). 3D functions, `calc()` and perspective are not supported; an
  unparseable value drops the declaration.
- `transform-origin` parses 1-2 components (lengths, percentages, and the
  left/right/top/bottom/center keywords); default 50% 50%.
- Application is **paint-time only**: `paint_box` draws the box and its
  whole subtree through the composed cairo matrix. Layout positions,
  `getBoundingClientRect`, `offsetWidth` and hit testing do **not** reflect
  transforms (documented deviation). Percentages in `translate` resolve
  against the border box (x against width, y against height).
- Degenerate matrices (zero determinant, e.g. `scale(0)`) paint nothing —
  cairo rejects non-invertible matrices.
- `getComputedStyle(el).transform` returns the resolved
  `matrix(a, b, c, d, e, f)` string (or `none`), so scripts reading
  computed transforms (apple.com's gallery feeds it to `DOMMatrix`) get
  real values. em lengths there resolve against the default font size.
- Tests: `crates/donnatella-layout/tests/transforms.rs` (9 tests: parsing,
  matrix math, origin handling, list composition, layout-unaffected).

## Update: browser-like request headers and content decoding

- `Referer` is sent on subresource fetches (stylesheets, fonts, images,
  scripts) and on navigations (previous page URL). Front ends set it per
  page worker thread via `donnatella_net::set_thread_referer`. It follows
  `strict-origin-when-cross-origin`, also across redirects: the same origin
  gets the address without credentials or fragment, other origins only the
  origin, and HTTPS to HTTP nothing. `Referrer-Policy` is not read. This unblocks CDNs that refuse requests without a
  Referer — apple.com's `/wss/fonts` CSS endpoint 404s without one, which
  was the root cause of the SF Pro webfont failure (45 SF Pro faces now
  download and register).
- `Accept-Language: en-US,en;q=0.9` is sent by default (Client field
  `accept_language`); sites negotiate localized content on it.
- `Accept` is configurable per client (`Client::accept`); image fetches
  send a browser-like image list. Default remains `*/*`.
- `Origin` is sent on POST, derived from the page URL.
- `Content-Encoding: gzip`/`deflate` response bodies are decoded
  (flate2), so servers that compress anyway no longer corrupt CSS, fonts
  or images. Requests send `Accept-Encoding: gzip, deflate`
  (no brotli decoder). CSS background images now use the page's own computed
  styles, so `@media` height conditions select them like any other property.
- Deliberately not sent: `Sec-Fetch-*` (bot-scoring speculative; wrong
  values are riskier than none), `Upgrade-Insecure-Requests`,
  `Connection: keep-alive` (we send `close`; connections are not reused).

## Update: woff/woff2 webfont decoding

- Fontconfig on the target systems only applies app fonts in sfnt form;
  raw woff/woff2 files registered but never matched. `fontdecode.rs` now
  converts compressed fonts before registration:
  - **woff1** is decoded in pure Rust (header + table directory parse,
    zlib decompress per table via flate2, sfnt rebuild with original
    table checksums and a recomputed `head.checkSumAdjustment`).
  - **woff2** is decoded with the system `woff2_decompress` tool when
    present (brotli + glyf/loca transform reversal is not reimplemented);
    without the tool the raw woff2 is registered as before, which works
    on freetype builds with woff2 support.
- HTTP/2 connections are shared by all GET requests to an origin, and
  HTTP/1.1 connections are kept alive for up to 30 s. A GET is repeated once
  if a kept connection turns out to be closed; POST always uses a new one.
- The browser keeps a private HTTP cache (RFC 9111) on disk, with `max-age`,
  `Expires`, `Age`, `no-store`, `no-cache`, `Vary` and revalidation by `ETag`
  or `Last-Modified`. Reloading revalidates the document. Not supported:
  heuristic freshness (such responses are revalidated), `stale-while-revalidate`,
  range requests, and several `Vary` variants of one URL (the last one wins).
- The browser paints markup and stylesheets once before scripts run. Unlike
  other browsers it does so even if a script in `<head>` is still pending, so
  a page may briefly show content that its scripts then change. Images are
  added to that view as they arrive.
- Async scripts run between `DOMContentLoaded` and `load`, after the browser's
  first full paint, instead of as soon as each one has been fetched.
- The font cache now stores decoded sfnt under a `.font` name, invalidating
  raw-compressed caches from earlier versions.
- Verified: woff1-only and woff2-only `@font-face` pages render in the
  actual font (SF Pro Display ultralight) instead of the fallback.
- Known limitation: a `@font-face` whose CSS `font-family` alias differs
  from the font's internal name table still does not match (fontconfig
  indexes by internal names); apple.com uses matching names so it is
  unaffected. Alias support needs name-table rewriting or fontconfig
  substitution rules.

## Update: selector lists, grid items and box sizing

Found with bing.com.

- A selector list now ranks each element by the most specific selector that
  matches it. `.menu, #x { display: none }` no longer hides `.menu` with the
  ID's specificity.
- Text in a CSS grid was invisible: items were laid out twice on one box.
  Inline elements and form controls placed directly in a grid are now items of
  their own instead of being dropped.
- `auto` grid columns share the leftover width when `justify-content` is at its
  default. An explicit `start` is treated the same way (deviation).
- Horizontal and vertical margins of `inline-block` boxes take room on the line.
- `auto` margins center an absolutely or fixed positioned box between its
  offsets.
- A control whose border the author sets to zero gets no default outline, and
  `min-`/`max-` sizes apply to textareas, selects and checkboxes.

WPT reftests over the 19 CSS directories: 3178 passes before, 3165 after (58
gained, 71 lost), measured on a base of 3a2b70a, before the last item above. Most losses are in
`css-grid`. The seven inspected had passed only because neither image drew the
content under test; the rest are not inspected.

`grid-area` now accepts fewer than four values.

Still missing: subgrid named-line inheritance, atomic inline-level
`inline-grid`, and complete vertical-writing/intrinsic sizing.

## Update: native lazy-image hydration

- `hydrate_lazy_pictures` mirrors what page lazy-load scripts do, so images
  load without depending on each site's scroll framework:
  - `<picture>` elements carrying a placeholder `data:image/gif;base64,`
    source (markers vary: `data-lazy`, `data-anim-lazy-image`, ...) with a
    `<noscript>` next sibling are hydrated by parsing the noscript HTML and
    prepending its `<source>` elements to the picture, then removing the
    placeholder — exactly apple.com's `loadPicture`. Idempotent: only
    pictures still containing a placeholder are hydrated.
  - `<img>`/`<source>` with `data-src`/`data-srcset` but no real attribute
    get the data attribute copied over.
- Front ends call it after scripts run and before image selection/layout
  (dump) or on the paint copy each render (browser). apple.com hydrates 51
  pictures; gallery tiles that were empty gray cells now show the real
  product photography. Tiles whose content is positioned by apple's scroll
  animation framework (carousels) may still need that JS.
- Tests: `crates/donnatella-render/tests/lazy.rs`.
and inline SVG (see below).

## Update: inline SVG

Found with bing.com and duckduckgo.com. An `<svg>` element in an HTML page is a
replaced box sized from `width`, `height` and `viewBox`, and painted by the
built-in rasterizer with the page's computed `color`, `fill`, `stroke` and
related properties, including `currentColor` and `fill-rule`.

Deviations: the rasterizer draws the same basic shape set as for SVG images, so
text, gradients, masks and `<use>` are not drawn. Path data is now read by the
SVG grammar (packed numbers, repeated commands, `S`/`T` reflection and true
arcs), for SVG images too. An SVG with only a `viewBox` is at most 300px wide instead of filling its
container. A percentage height on a picture inside a flex container now resolves against
the container's definite height. Content of a `<button>` is still not laid out, so icons inside
buttons are missing.

## Update: Enter in a search textarea

bing.com and duckduckgo.com use a `<textarea>` as the search box and send it
from a `keydown` handler. Main-page key events are not delivered to scripts
yet, so as a stand-in (deviation from HTML) Enter submits the form of a
textarea with `enterkeyhint="search"` or `type="search"`. Shift+Enter adds a
line; in iframes it submits too.

## Update: key events, `URL` and `DocumentType`

Keys pressed in a focused control of a page with scripts are delivered to it as
`keydown` and `keyup` with `key`, `keyCode`, `which` and the modifier flags;
`preventDefault` on `keydown` cancels the default action. Keys pressed with no
control focused, and Ctrl/Alt/Meta combinations, are still not delivered, and
there is no `code` or `keypress`. In iframes `shiftKey` is always false.

`URL` and `URLSearchParams` are provided over the network stack's parser.
Deviations: no IDNA or IPv4 normalization, percent-encoding is one common set
for path, query and fragment, and there is no `URL.createObjectURL`.
`DocumentType` is exposed and the doctype node inherits from it. The search
textarea stand-in above remains as the default action of Enter.

## Update: common script objects

A probe of commonly used names led to these: `Intl` (boa's bundled ICU data,
about 15 MB of binary), `atob`/`btoa`, `TextEncoder`/`TextDecoder` (UTF-8
only), `structuredClone`, `crypto.getRandomValues`/`randomUUID`,
`MessageChannel`, `requestIdleCallback`, `reportError`, `EventTarget`, the
common event constructors, `fetch` with `Headers`, `Request` and
`Response` (text bodies, same limits as `XMLHttpRequest`), and the DOM
conveniences (`append`, `before`, `replaceWith`, `replaceChild`,
`insertAdjacent*`, `toggleAttribute` and the like). `URL` setters now take
only their own component.

Still missing: `MutationObserver`, `customElements`, `Range`, `Selection`,
`TreeWalker`, `WebSocket`, `EventSource`, `Worker`, `BroadcastChannel`,
`window.postMessage`, streams, `indexedDB`, `caches`, `crypto.subtle`,
`FileReader`, `AbortSignal`, the other `classList` members, and most per-tag
`HTML*Element` interfaces.

`FileReader`, `AbortSignal`, the other `classList` members, text selection in
inputs, and per-tag properties on the `HTML*Element` and `SVGElement` interfaces (they
answer `instanceof` only).

`calc()` in lengths now multiplies and divides by numbers; nested `calc()`,
parentheses and mixed percentage arithmetic are still unsupported there.

## Update: flex/grid coverage and inherited line-height

- Flex shorthand now distinguishes an omitted numeric basis (`0%`) from a
  basis-only shorthand (`1 1`), accepts a unitless zero basis, and falls back
  to content sizing when a percentage basis has an indefinite main size.
  Element children are blockified as independent flex items, `inline-flex`
  is atomic in inline flow, row intrinsic widths include gaps, and definite
  `top`/`bottom` insets give auto-height absolute flex boxes a used height.
- `line-height` is inherited and propagated to ordinary and generated text
  runs. Besides correcting line boxes generally, this fixed wrapped-column
  reftests whose item heights determine where lines break (`gap-007-ltr` and
  `gap-007-rtl` now match their references exactly).
- Independent grids support `grid-template-areas`, rectangular-area
  validation, bare named-area placement, and implied `name-start`/`name-end`
  lines. Subgrid deliberately does not use an independent area map until
  subgrid line inheritance is implemented. `inline-grid` remains block-level;
  subgrid/baseline alignment, intrinsic track sizing, vertical writing, and
  dense-packing edge cases remain incomplete.

Clean-baseline A/B using `tools/wpt/run_reftests.sh` at an 800px viewport
(baseline `90cd2a0`, candidate `8ac7d9e` plus this patch):

| WPT directory | Baseline | Candidate | New passes | Regressions |
|---|---:|---:|---:|---:|
| `css/css-flexbox` | 168/629 | 329/629 | 161 | 0 |
| `css/css-grid` | 288/1465 | 291/1465 | 3 | 0 |

A box with no `z-index` of its own now rises with its highest descendant, so a
nested `z-index` is honoured against an ancestor's siblings; this is not full
stacking-context painting. `z-index` accepts `calc()`, and `min-height` and
`max-height` respect `box-sizing: border-box`.

A percentage or `em` `line-height` computes to a length on the declaring
element before inheritance; percentages previously laid text out with no height.

## Update: fixed-track subgrid inheritance

- Grid templates now preserve line names and the `subgrid` keyword. Direct,
  in-flow, horizontal-writing subgrids with zero used gap on both parent and
  child inherit fixed explicit parent track sizes and offsets, independently
  on rows and columns, including through nested subgrids. With no parent grid,
  `subgrid` uses `none` rather than fabricating an `auto` track. Used-zero gaps
  such as `0%` and `0em` do not disable inheritance.
- Local and inherited explicit line names work with fixed and `auto-fill`
  name-only repeats. Auto-fill uses complete patterns against the used span,
  then truncates or pads the local line list. Signed named occurrences and
  spans resolve end-first where required, hypothetical implicit lines are used
  for placement, and inherited-axis areas are clamped before occupancy is
  recorded. Named-area edges are recomputed for partial overlap at each nested
  scope. Firefox verified the hypothetical-overflow clamp behavior.
- Simple `grid: <rows> / <columns>` and grid placement shorthands expand before
  cascade selection, so source order and specificity work. Grid CSS-wide
  keywords resolve to computed longhand values instead of becoming line names.
  Variable-containing placement shorthands still supply unspecified longhands
  before explicit longhand overrides, and `parse_track_list` recursively
  discards nested template-only metadata as its compatibility API requires.
- Remaining limitations: collaborative auto/fr intrinsic sizing, implicit
  parent tracks, nonzero or differing subgrid gaps and subgrid-edge padding,
  absolute positioning/containment, orthogonal writing modes, `grid-template`,
  ASCII and auto-flow grid shorthand forms, and used-value CSSOM serialization.
  These cases must not be inferred to work from the fixed-track support above.
- Tests: `crates/donnatella-layout/tests/subgrid.rs` (13 tests),
  `crates/donnatella-css/tests/grid.rs` (6 tests), and regressions in
  `crates/donnatella-layout/tests/layout.rs` for variable placement shorthands
  and nested track metadata. All 67 workspace test targets and the workspace
  build pass at `14f4222`.
- WPT A/B at 800px used separate isolated binaries built from clean and
  candidate `14f4222` trees:

  | WPT directory | Baseline | Candidate | New passes | Lost passes |
  |---|---:|---:|---:|---:|
  | `css/css-grid/subgrid` | 24/70 | 24/70 | 8 | 8 |
  | `css/css-grid` | 291/1465 | 295/1465 | 25 | 21 |

  The focused losses are in deferred nonzero-gap, implicit-parent-track,
  vertical-writing, and subgrid-edge-padding cases. The only full-grid losses
  outside subgrid are two unsupported `display: grid-lanes` baseline tests that
  previously passed accidentally; no ordinary `display: grid` passes were lost.
  Raw totals include accidental matches in unsupported absolute, vertical,
  implicit-track, collaborative-sizing, baseline, and grid-lanes cases, so they
  are not treated as proof of full conformance.

## Update: content missing on cnn.com and other script-heavy pages

- CSS: media query range syntax, `@supports`, `@container` size queries
  (style, layout, restyle until sizes settle), `calc()`/`min()`/`max()`/
  `clamp()`, `place-*`, `justify-self`, `clip-path: inset()` and
  `aspect-ratio` on ordinary boxes.
- Percentage heights resolve against the containing block (for grid items the
  grid area, for flex items a definite container height), no longer against
  the viewport. Without a definite height they are `auto`.
- Flex and grid: stretched containers clamp to their min/max height; automatic
  margins of grid items take the free space; items that are not stretched
  shrink to fit; `justify-content: start/end` ignore reversed directions.
- `<button>` lays out element children. Backgrounds are painted once and keep
  their rounded corners; a second, square pass used to double transparency.
- Scripts: `MutationObserver`, `CSS.supports`, `Element.animate` (finishes at
  once), `classList.replace`/`forEach`, `document.contains`, media `load` and
  `canPlayType`.
- Script measurements: a page that has used up its layout time gets elements
  added since the last layout measured on their own, with only their ancestors
  around them. Sizes are right for dialogs; positions of in-flow elements are
  approximate.
- WPT at 800px, before (`33fb947`) and after:

  | WPT directory | Before | After |
  |---|---:|---:|
  | `css/css-grid/subgrid` | 24/70 | 24/70 |
  | `css/css-grid` | 295/1465 | 296/1465 |
  | `css/css-flexbox` | 329/629 | 356/629 |

- Known gaps on cnn.com: container query units, baselines of lines that mix
  text and inline blocks, cross-origin XHR (weather box), and a few empty lead
  images.

## Update: subgrids with automatic tracks, gaps and padding

- Subgrids inherit any parent track (fixed, `auto`, `fr`, implicit) and their
  contents take part in sizing automatic ones. Different gaps, `gap: normal`,
  aligned tracks and the subgrid's own margin, border and padding are
  accounted for. This replaces the limits listed under "fixed-track subgrid
  inheritance"; `@supports` now reports `subgrid`.
- All grids: `grid-column: span N` without an end line, items that span
  several tracks grow automatic ones, named lines in ordinary templates,
  `repeat(auto-fill, ...)` counts whole patterns, `grid-gap`, `grid-row-gap`
  and `grid-column-gap`, and `inline-grid` shrinks to fit.
- Still missing: absolute positioning in grid areas, subgrids with another
  writing direction than their parent, baselines, `grid-template`, and
  `display: grid-lanes`.
- WPT at 800px, before (`85955e0`) and after. Tests in `css-grid/grid-lanes`
  use an unsupported display type, so they pass or fail by accident:

  | WPT directory | Before | After |
  |---|---:|---:|
  | `css/css-grid/subgrid` | 24/70 | 39/70 |
  | `css/css-grid` without `grid-lanes` | 134 | 168 |
  | `css/css-grid` | 296/1465 | 303/1465 |
  | `css/css-flexbox` | 356/629 | 356/629 |

## Update: node methods called on other nodes

Common node methods (`matches`, `closest`, `getAttribute`, `querySelector` and
the others shared by all nodes) act on their `this` value, so jQuery's
`.is()` and `.filter()` work. YouTube embeds do not play: there is no Media
Source Extensions support (`MediaSource`).
