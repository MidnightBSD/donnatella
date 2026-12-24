# Compliance notes — donnatella (donnatella)

How the engine was checked against the classic Acid tests and the W3C CSS1
test suite, what passes, and what is known to deviate. Renderings were made
headlessly with `donnatella-dump --render` (cairo/pango) and pixel-checked with
ImageMagick; expected colors counted with a 6% fuzz tolerance.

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

## Known deviations (phase 3 scope)

- No table layout (`display: table*` treated as block), no margin
  collapsing, no `z-index` stacking (paint order = DOM order).
- Percentage heights resolve against the containing block width; `bottom`
  offsets against an infinite (viewport) containing block are ignored.
- `position: fixed` is anchored to the viewport at document origin (no
  scrolling support yet).
- CSS support: no `content`/generated content, no `@media` queries beyond
  parsing, no CSS3 (flex/grid parse as block).
