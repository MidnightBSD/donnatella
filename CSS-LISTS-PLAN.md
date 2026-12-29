# CSS Lists compatibility plan

The [CSS Lists baseline](COMPLIANCE.md#css-lists) recorded
69 pixel matches across 160 static reftests at WPT
`078ddfbdf50e1444e3de9f3f47de93bee84e28c0`. Keep that revision pinned while
measuring fixes. The older harness reported 101/180 with different coverage and
tolerances. Some matches on both runs hid shared omissions, including reversed
ordinals and gradient markers.

Start with test infrastructure and list values, then move marker layout into the
box tree. Build one counter evaluator for ordered lists and generated content.
Keep this work in the CSS Lists worktree and coordinate changes to shared display
and block layout code with the grid work.

## Implementation status

- The fixed-viewport runner and nested-list parser correction are published.
- The current build matches 135/160 static tests with the pinned assets.
  The [implementation results](COMPLIANCE.md#css-lists)
  record individual test changes and remaining gaps.
- List shorthands, string values, relative image URLs, marker boxes, basic
  `::marker` styles, URL marker resources, and linear and centered radial
  gradient markers are implemented. Outside alignment, writing modes, and
  remaining gradient syntax still need work.
- HTML ordinals and CSS counter operations, including generated content, are
  wired into box construction. Integer counter declarations are validated before
  cascade selection with the same grammar the evaluator uses. Counter values
  using CSS math expressions and full generated list-item markers still need
  work. Collapsible spaces survive across generated and ordinary inline boxes.
- Predefined counter formats and the first custom counter-style systems are
  implemented. Remaining systems, descriptors, and image symbols are pending.
- The pinned ordered and unordered list HTML suite passes 38/38 assertions and
  23/23 reftests. The three computed counter property fixtures pass 24/30
  assertions. Their six CSS math expressions remain open along with the
  wider scripted, CSSOM, crash, and manual test suites.

## 0. Make the baseline repeatable

- Promote the static audit into a checked-in runner or extend
  `tools/wpt/run_reftests.sh`. Serve the pinned WPT tree over loopback, load its
  Ahem font, give `donnatella-dump` an explicit 800 × 600 layout viewport, and
  compare the resulting viewport captures. Apply reference relationships and
  declared fuzzy tolerances per the [WPT reftest rules](https://web-platform-tests.org/writing-tests/reftests.html).
- Record test identities, engine and WPT revisions, reference metrics, render
  errors, and skip reasons. Save images and diffs for failures. Establish a new
  comparison baseline on the same engine revision after any runner change.
- Add small independent fixtures that assert literal ordinal text, blue image
  pixels, and inside-marker line width. Use these alongside reftests whose two
  pages exercise the same browser feature.

Run the static suite from the repository root with Python 3 and ImageMagick.
For a sparse WPT checkout, materialize the asset directories alongside the
tests. The runner writes a new output directory with a TSV, PNGs, diffs,
resource logs, and independent controls.

```sh
WPT_REV=078ddfbdf50e1444e3de9f3f47de93bee84e28c0
mkdir -p /tmp/donnatella-wpt-source
git -C /path/to/wpt archive "$WPT_REV" css/css-lists css/support common resources fonts images \
  | tar -xf - -C /tmp/donnatella-wpt-source
cargo build --locked -p donnatella-dump
python3 tools/wpt/run_css_lists.py /tmp/donnatella-wpt-source \
  target/debug/donnatella-dump /tmp/donnatella-wpt-results --wpt-revision "$WPT_REV"
```

The fixed-viewport runner reproduced the 69 matches and 91 mismatches twice
on the pre-feature engine. All three independent controls exposed their
respective gaps, and the loopback server reported no resource errors.

**Acceptance.** Two runs agree on test identities and outcomes. Missing
resources and render errors are distinguishable from pixel differences. The
independent fixtures expose the known ordinal, image, and line-width bugs.

## 1. Parse and cascade list values

- Add typed parsing for `list-style-type`, `list-style-position`, and
  `list-style-image` using CSS tokens. Preserve quoted strings and custom
  identifiers, including escapes. Expand `list-style` into longhands before
  cascade precedence is resolved so resets, inheritance, declaration order, and
  `!important` work across shorthand and longhand declarations. Cover ambiguous
  `none` and invalid grammar. See [CSS Lists marker properties](https://drafts.csswg.org/css-lists-3/#marker-properties).
- Carry the computed values into `resolve_props` in
  `crates/donnatella-layout/src/box_tree.rs`. Reuse the CSS layer's handling of
  CSS-wide keywords where it is correct. Preserve image URLs relative to their
  declaring stylesheets, including imported stylesheets.

**Acceptance.** Add Rust assertions for relevant cases from `css-lists/parsing/`.
Verify quoted text survives unchanged and that conflicting shorthand and
longhand declarations produce the expected computed type, position, and image.
Run the browser-based CSSOM tests when phase 5 provides their harness.

## 2. Lay out marker boxes and support marker content

- Represent list-item status independently of inner and outer display modes.
  Support the valid block, inline, flow, and flow-root combinations in the
  [CSS Display grammar](https://drafts.csswg.org/css-display-3/#typedef-display-listitem).
- Put marker geometry in layout and remove marker positioning from
  `paint_list_marker`. Feed inside markers into `LineBuilder` before the
  item's contents so they contribute width, baseline, and wrapping. For outside
  markers, find the first eligible in-flow line or use the empty-item fallback.
  Resolve inline-start placement from direction and writing mode where
  supported. Verify clipping and painting order with focused fixtures.
- Extend CSS pseudo-element handling to `::marker` and apply the allowed
  properties. Start with default and literal content. Route generated counter
  content through phase 3. Share marker image resolution and decoding with the
  existing render resource pipeline. Cover URL images, gradients, intrinsic
  sizing, and fallback to the marker type if an image is unavailable.
  [CSS Lists marker boxes](https://drafts.csswg.org/css-lists-3/#markers).

**Acceptance.** Recover the eight static `list-style-type-string-*` tests and the
five static inline-list fixtures, or identify the separate layout dependency for
each remaining failure. Check `list-type-none-style-image.html` and confirm
that `list-style-image-gradients.html` actually paints blue markers. Compare the
full `outside-marker-*` family and isolate any writing-mode, multicolumn, or
float dependencies.

## 3. Resolve ordinals and CSS counters before layout

- Evaluate counters in document and pseudo-element order, before paint sorting
  or anonymous-box construction can change the sequence. Track scope by counter
  name and creator. Implement reset, increment, set, and lookup in specification
  order. Cover nested and sibling scopes, `display:none`, `display:contents`,
  explicit and implicit reversed starts, and integer boundaries.
  [CSS Lists counter scope and resolution](https://drafts.csswg.org/css-lists-3/#auto-numbering).
- Feed the implicit `list-item` counter and the HTML `ol[start]`,
  `ol[reversed]`, and `li[value]` presentational hints into the same evaluator.
  Preserve author CSS precedence over those hints. Use the resolved values for
  both default markers and generated `counter()` and `counters()` content in
  `::before`, `::after`, and `::marker`.
  [HTML rendering rules for lists](https://html.spec.whatwg.org/multipage/rendering.html#lists).

**Acceptance.** Assert the literal `7, 6, 5` sequence from
`li-value-reversed-001.html` and verify numbering follows document order when
stacking order differs. Re-run `li-value-reversed-*`, `counter-*`,
`counters-*`, `counters-scope-*`, and the implicit/explicit list-item cases.
Inspect resolved values before counting shared-render matches as fixed.

## 4. Format named and custom counter styles

- Use one formatter for marker numbering and generated content. Separate the
  counter representation from the prefix and suffix used by a default marker.
  Correct alphabetic numbering past 26, and add the predefined styles required
  by the current WPT failures, including Roman, Greek, Armenian, Georgian, and
  decimal-leading-zero.
- Parse `@counter-style` and add systems, descriptors, ranges, and fallback as
  exercised by CSS Lists and the relevant CSS Counter Styles fixtures. Detect
  cycles in `extends` and fallback chains and follow the specified fallback.
  [CSS Counter Styles](https://www.w3.org/TR/css-counter-styles-3/).

**Acceptance.** Run all 12 static `content-property/` fixtures and assert
representations directly for range boundaries and style fallback. Check the two
manual Armenian fixtures against their expected columns. Record the legacy
expectations for 7,000 and values above 9,999 separately from the current
specification.

## 5. Cover dynamic behavior and close out the suite

- Add a browser-backed WPT path for scripted reftests and testharness tests.
  Start with the existing browser and JS event loop. Wait for assets and
  `reftest-wait` completion, capture after the updated layout, and report
  timeouts and script errors. Collect actual testharness assertions for parsing
  and computed style. Record missing DOM, CSSOM, and Shadow DOM capabilities
  against the individual tests that need them.
- Verify recomputation when list items are inserted or removed and when
  attributes, display, styles, marker images, or counter declarations change.
  Include transitions, slot order, and crash cases as the relevant browser
  capabilities become available.

**Acceptance.** Report outcomes for the 45 scripted reftests, 38 testharness
documents, 17 crash tests, and two manual checks from the audit. Keep
infrastructure failures and prerequisites distinct from engine test failures.

## Verification for each implementation change

Run the affected Rust crate suites, the full pinned static `css-lists` run,
and targeted WPT regressions for any shared layout paths changed.
Run `cargo test --workspace --no-fail-fast` before integrating the series.
Record newly passing tests, regressions, and remaining blockers in
`COMPLIANCE.md` alongside each implementation change. Recheck any grid-related
failures against the grid work before changing shared grid behavior.
