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

## Known deviations (phase 3 scope)

- No table layout (`display: table*` treated as block), no margin
  collapsing, no `z-index` stacking (paint order = DOM order).
- Percentage heights resolve against the containing block width; `bottom`
  offsets against an infinite (viewport) containing block are ignored.
- `position: fixed` is anchored to the viewport at document origin (no
  scrolling support yet).
- CSS support: no `content`/generated content, no `@media` queries beyond
  parsing, no CSS3 (flex/grid parse as block).
