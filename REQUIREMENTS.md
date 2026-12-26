# donnatella — Requirements

**donnatella** is a web rendering engine written from scratch in Rust. It renders
HTML 4, HTML 5 and XHTML documents with CSS and ECMAScript support, paints
with cairo and pango, and fetches resources over its own HTTP stack
(HTTP/0.9, 1.0, 1.1, 2.0 and QUIC). It is a library with a separate front
end, split into independently usable and testable crates.

Target platforms: **MidnightBSD, FreeBSD, Linux**.

---

## 1. Hard constraints

| ID | Requirement |
|----|-------------|
| C1 | No existing rendering engines: no Chromium/Blink, WebKit, KHTML, Gecko/Servo layout or paint code. All parsing, layout and painting are original. |
| C2 | Written in Rust. |
| C3 | Rendering is done with **cairo** and **pango** (system libraries via pkg-config). |
| C4 | The engine is a **library**; the front end is a **separate** program that links the library. |
| C5 | The codebase is split into **modular libraries** that can be used and tested independently (one crate each; `cargo test -p <crate>` must work per crate). |
| C6 | Initial target platforms: MidnightBSD, FreeBSD, Linux (amd64). Code must build on all three; platform-specific shims go in small, isolated modules. |

## 2. Functional requirements

### 2.1 Document parsing (phase 1 — done)

| ID | Requirement | Status |
|----|-------------|--------|
| F1 | Parse **HTML 5** (WHATWG tokenizer + tree construction: all insertion modes, implied `html`/`head`/`body`, error recovery, rawtext/RCDATA elements, foreign content for SVG/MathML, character references incl. full named-entity table and numeric refs). | Done (`donnatella-html`) |
| F2 | Parse **HTML 4** documents (tag-soup rules, HTML 4 void elements, HTML 4 doctype → quirks mapping). | Done (`donnatella-html`, `ParserMode::Html4`) |
| F3 | Parse **XHTML** as strict XML 1.0 with namespace resolution, predefined + numeric + internal entities, CDATA, comments, PIs; well-formedness errors reported with line/column. | Done (`donnatella-xml`) |
| F4 | Produce a **DOM** usable by CSS and ECMAScript: element/attribute/text/comment/doctype nodes, tree mutation, `getElementById`, `getElementsByTagName`, `textContent`, serialization. | Done (`donnatella-dom`) |
| F5 | Quirks-mode detection (no-quirks / limited-quirks / quirks) from the doctype. | Done |
| F6 | A basic front end to test parsing: `donnatella-dump` CLI (DOM tree / serialized HTML, modes html5/html4/xhtml). | Done (`apps/donnatella-dump`) |

### 2.2 CSS (phase 2)

| ID | Requirement |
|----|-------------|
| F7 | CSS tokenizer and parser for stylesheets (`<style>`, `style` attribute, external sheets) covering CSS 2.1 core plus the commonly used CSS 3 selectors/properties. | Done (`donnatella-css`) |
| F8 | Selector matching against the DOM (type, class, id, attribute, descendant/child/sibling combinators, pseudo-classes `:first-child`, `:hover`, etc.). | Done (`donnatella-css::selector`) |
| F9 | Cascade: origin order, specificity, `!important`, inheritance; computed-style resolution per element. | Done (`donnatella-css::cascade`) |
| F10 | Quirks-mode-dependent behavior where CSS requires it. | Done (quirks stored on `Document`; unitless lengths parse as px per the quirks rule; see COMPLIANCE.md) |

### 2.3 Layout and rendering (phase 3)

| ID | Requirement |
|----|-------------|
| F11 | Generate a box tree from the styled DOM (block, inline, inline-block, replaced, table basic, floats, positioning: static/relative/absolute/fixed). | Done, core scope (`donnatella-layout::box_tree`): block/inline boxes from the styled DOM; floats, tables, positioned layout deferred (see deviations). |
| F12 | Layout engine computing positions and sizes (block layout, line breaking, basic tables). | Done, core scope (`donnatella-layout::layout`): block layout + greedy inline line breaking, `text-align`, margin auto-centering; no margin collapsing. |
| F13 | Paint with **cairo + pango**: backgrounds, borders, text via pango layouts (with shaping/bidi), images, clipping, scrollable viewport. | Done, core scope (`donnatella-render`): cairo backgrounds/borders, pango text (shaping via pango); images/viewport clipping deferred. |
| F14 | Render headless to PNG (for tests) and to a GUI surface in the front end. | Done headless (`donnatella-render::render_to_png`, `donnatella-dump --render out.png`); GUI surface comes with the GTK4 front end (phase 6). |

### 2.4 Networking (phase 4)

| ID | Requirement |
|----|-------------|
| F15 | URL parsing (WHATWG-style: scheme, host, port, path, query, fragment; relative resolution against document URL). Done (`donnatella-net::url`, 12 unit tests). |
| F16 | HTTP **0.9**, **1.0**, **1.1** client over TCP: request/response, headers, chunked transfer coding, content encodings (gzip/deflate if feasible), redirects, basic caching headers. Done (`donnatella-net::http1` + `donnatella-net::client`; in-process server tests; content-encoding deferred). |
| F17 | **TLS** via rustls for `https`. Done (rustls + webpki-roots, self-signed test). |
| F18 | **HTTP/2** (h2c upgrade and over TLS via ALPN): streams, multiplexing, header compression (HPACK), flow control. Done via `h2` crate (`donnatella-net::h2client`; h2c prior-knowledge + ALPN tests). |
| F19 | **QUIC** (HTTP/3): connection, streams, TLS 1.3 integration. Done via `quinn` + `h3`/`h3-quinn` (`donnatella-net::h3`; in-process QUIC server test). |
| F20 | Resource loading integrated with the DOM (`<img>`, `<link>`, `<script src>`, CSS `url()`), with a loader abstraction so the engine works offline with injected content. Loader abstraction done (`donnatella-net::client::fetch` + `file://`); DOM wiring happens in phases 5–6. |

### 2.5 ECMAScript (phase 5)

| ID | Requirement |
|----|-------------|
| F21 | Execute ECMAScript in `<script>` elements and event handlers. Done (`donnatella-js` on Boa; inline + `src` via loader; `donnatella-dump --run-scripts`). |
| F22 | DOM bindings: `document`, element accessors, attributes, `textContent`/`innerHTML`, style mutation, event registration and dispatch (`addEventListener`, DOM events), timers (`setTimeout`/`setInterval`). Done: element surface includes `nodeType`/`nodeName`/`ownerDocument`/`children`/element siblings/`cloneNode`/`compareDocumentPosition`/`contains`/`querySelector(All)`/`matches`/`closest`/`classList`/`style`, document has `readyState`/`currentScript`/`scripts`/`implementation.createHTMLDocument`/`querySelector(All)`/`createDocumentFragment`/`createComment`, plus `navigator`/`screen`/`history`/`location` (all parts)/`getComputedStyle`/`requestAnimationFrame`/`Node` constants/`Event`/`Image`, `setTimeout`/`setInterval`/`clearTimeout`/`clearInterval` with chained-timer pumping (`pump_timers_until_quiet`); jQuery 3.7.1 and justjournal.com's full script set initialize and run (14 tests). |
| F23 | Script-driven changes trigger re-style, re-layout and re-paint. Done via the host dirty flag (`take_dirty`) + `donnatella-dump --run-scripts --render` demo; wired to live redraw in phase 6. |

### 2.6 Browser front end (phase 6)

| ID | Requirement |
|----|-------------|
| F24 | `donnatella-browser`: GTK4 application (window, address bar, viewport) that loads a URL via `donnatella-net`, parses via `donnatella-html`/`donnatella-xml`, styles via `donnatella-css`, lays out via `donnatella-layout`, paints via `donnatella-render`, runs scripts via `donnatella-js`. Done (`apps/donnatella-browser`: tabs, nav bar, URL entry, menu, status bar, per-tab history, worker-thread pipeline, cairo→gdk texture paint; smoke-tested under Xvfb). |
| F25 | Basic navigation: link clicks, form submission (GET), back/forward history. Done (phase 7): `donnatella-layout::hit_test` (deepest element box, visibility-aware), text runs carry their element, browser click handler walks ancestors to `<a href>` / submit buttons, GET form serialization (checkbox/radio default "on", selected option), hover shows absolute URL in the status bar. Tokenizer fixed so valueless attributes (`checked`, `selected`) get `""`. Live-verified on :0: link click A→B, back button, form submit `?q=hello+world&cb=on&choice=2`. |
| F26 | Form control interaction: clickable/focusable text inputs, typing, checkbox/radio toggle, Enter submits the enclosing form (GET). Done (phase 7b): browser keys controls by stable DOM path (child indices) in `PageState::{focus_path, input_values, checked_paths}`; `handle_click` focuses text-like controls and toggles checks; a capture-phase `EventControllerKey` routes keys to the focused control (printable chars append, BackSpace deletes, Enter submits via `form_get_url`, Esc blurs; Ctrl/Alt/Meta pass through); typed values/checked/focus are re-applied onto the post-script DOM in the render worker (`apply_control_state`), and the focused control paints a blue focus ring (`BoxNode.focused` set from the `focused` attribute, painted in `donnatella-render`). Fixed en route: `hit_test` no longer rejects on zero-size container boxes (line boxes are laid out with width 0, so clicks never reached text/controls inside lines). Live-verified on :0: google.com search box click → type "midnightbsd" → Enter → `google.com/search?...&q=midnightbsd&...`. Unit tests: path round-trip, control classification, apply+submit, url encoding (248 workspace tests green). |

## 3. Non-functional requirements

| ID | Requirement |
|----|-------------|
| N1 | **Modularity**: engine crates never depend on a UI toolkit; only `apps/donnatella-browser` does. Each crate builds and tests standalone. |
| N2 | **Testability**: unit + integration tests per crate; parser conformance fixtures; headless PNG rendering tests for layout/paint. `cargo test` green on all targets. |
| N3 | **Safety**: `#![deny(unsafe_code)]` at the workspace level for engine crates; FFI confined to the cairo/pango binding layer in `donnatella-render` (via the `cairo`/`pango` binding crates, which are bindings, not engines). |
| N4 | **No network dependency at build/test time for engine crates** (phase 1 crates have zero external deps). |
| N5 | Performance: incremental re-layout on DOM/style mutation (avoid full relayout where practical); release profile `opt-level = 3`. |
| N6 | Robustness: malformed HTML must never panic (fuzz-tested parser); malformed XML returns structured errors; network errors surface as load failures, not crashes. |
| N7 | License: BSD-2-Clause (matches target platforms' packaging norms). |

## 4. Architecture

```
apps/
  donnatella-dump       CLI front end (parse + dump DOM / serialize)
  donnatella-browser    GTK4 window front end
crates/
  donnatella-dom        arena-based DOM shared by everything
  donnatella-html       HTML5/HTML4 tokenizer + tree builder
  donnatella-xml        XML 1.0 parser (XHTML)
  donnatella-css        CSS parse + match + cascade + computed style
  donnatella-layout     box tree + layout
  donnatella-render     cairo/pango painting
  donnatella-net        URL + HTTP/0.9/1.0/1.1/2 + QUIC + TLS
  donnatella-js         ECMAScript engine + DOM bindings
```

Data flow: `donnatella-net` fetch → `donnatella-html`/`donnatella-xml` parse → `donnatella-dom` →
`donnatella-css` styles → `donnatella-layout` boxes → `donnatella-render` pixels;
`donnatella-js` mutates the DOM and schedules re-layout/paint.

## 5. Phase plan and acceptance criteria

| Phase | Scope | Acceptance |
|-------|-------|------------|
| 1 | DOM, HTML5/HTML4/XHTML parsers, `donnatella-dump` | `cargo test` green; `donnatella-dump` prints correct DOM for fixture pages — **done** |
| 2 | `donnatella-css` | stylesheet + inline style parsing; selector matching; computed styles; tests per crate — **done** |
| 3 | `donnatella-layout` + `donnatella-render` | styled page → box tree → PNG (headless test compares layout metrics / pixels); pango text shaping |
| 4 | `donnatella-net` | fetch http/https URLs (0.9/1.0/1.1), then h2 and QUIC; integration test against local test servers |
| 5 | `donnatella-js` | run a script that mutates the DOM; observe re-render |
| 6 | `donnatella-browser` | open a URL in a GTK4 window, render, click a link |
| 7 | Interaction: hit testing (`donnatella-layout::hit_test`), link-click navigation, form GET submission, hover status-bar link preview, devtools node highlight | click a link in the GTK4 window and land on the target page; submit a GET form; hover a link and see the URL in the status bar — **done** |
| 8 | CSS **flexbox** in `donnatella-layout`: `display: flex`/`inline-flex`, `flex-direction` (incl. reverse), `flex-wrap` (incl. wrap-reverse), `flex`/`flex-grow`/`flex-shrink`/`flex-basis`, `justify-content`, `align-items`/`align-self`, `align-content`, `order`; anonymous flex items for text runs | **done**: `layout_flex_f` in `donnatella-layout/src/layout.rs` (axis-abstracted §9 algorithm; reverse via mirroring), 11 unit tests, WPT `css/css-flexbox` 147/629 reftests (23%; rest mostly need Ahem metrics or sub-features), flex demo verified in browser on :0. Also fixed en route: block-in-inline children dropped (google.com rendered empty), `input[type=hidden]`/`[hidden]` UA rules, `center` UA block, per-script JS error isolation |
| 9 | CSS **grid** in `donnatella-layout` (`display: grid`/`inline-grid`, `grid-template-*`, `grid-auto-*`, `gap`, `justify-items`, item placement incl. spans and negative lines, anonymous grid items) + **horizontal scrolling** in the front end (content wider than the viewport gets an h-scrollbar; wheel / thumb drag / arrow & Page keys scroll) | **done**: `layout_grid_f` + `parse_track_list`/`GridTrack`/`GridLine` in `donnatella-layout/src/box_tree.rs` and `layout.rs` (spec-ordered auto-placement, track sizing incl. `fr`/`minmax`/`repeat`, 8 unit tests). Browser: `WebView` reports natural content width via `measure`/`set_size_request` so `GtkScrolledWindow` shows the h-scrollbar; the render worker paints at `max(viewport, content_width)`; scroll keys handled in the window capture-phase key controller when no form control is focused. WPT `css/css-grid` 297/1483 reftests (20%; remaining need subgrid/baseline/intrinsic-sizing). Live-verified on :0 with a 2000px stripe page: wheel-right, scrollbar-thumb drag, and Right/PageDown keys all scroll the content |

## 6. Decisions (resolved)

- **D1** ECMAScript: embed **Boa** (pure-Rust ES engine, not a rendering
  engine) with donnatella DOM bindings. Resolved 2026: approved.
- **D2** HTTP/2 and QUIC: use protocol crates (`h2`, `quinn` or `quiche`)
  as byte-moving libraries; only parsing/layout/painting are hand-rolled.
  Resolved 2026: approved.
- **D3** Front-end toolkit: **GTK4**. Resolved 2026: approved.
- **D4** Front-end feature reference: the MidnightBSD **raphael** browser
  (`github.com/MidnightBSD/raphael`, Vala/GTK3/WebKitGTK — the current
  front end) is the UI feature reference for `donnatella-browser`. See §6.1.

### 6.1 Front-end feature reference — raphael (MidnightBSD browser)

`donnatella-browser` (GTK4, phase 6) should mirror raphael's UI feature set, backed
by the donnatella engine instead of WebKitGTK:

- **Window chrome**: tab bar (new-tab button, per-tab close, icon-only /
  label tab modes, duplicate tab, mute tab, close other tabs), navigation
  bar (back, forward, reload, stop, homepage), URL bar with popover
  suggestions from history + bookmarks, downloads button, status bar,
  fullscreen toggle, side panel (bookmarks / history / downloads) with
  toggle, find-in-page bar, window overlay.
- **Menus**: new tab / new window / new private-browsing window, clear
  private data, preferences, shortcuts help, about; navigation actions;
  find, view source, save page, manage site data, print.
- **Privacy/productivity**: private browsing mode, adblock filter lists,
  cookie and script controls, session restore, speed dial page,
  user scripts/styles, web-app creation, tab switcher (overlay listing
  open tabs), download manager.
- **Data**: history + bookmarks database (sqlite in raphael; donnatella may use
  its own store), favicons.

Phase mapping: core chrome (tabs, nav bar, URL bar, side panel, status
bar) in phase 6; private mode, adblock, user scripts, dev tools as later
front-end extensions once phases 2–5 land.

## 7. Out of scope (for now)

- Full CSS3 layout modules (grid/flex are stretch goals after phase 3 core).
- Full ECMAScript conformance suite; ES5-level support first.
- HTTP/3 server side; push; WebRTC; service workers.
- Windows/macOS ports (design keeps them possible).

## 8. Backlog

| ID | Item | Notes |
|----|------|-------|
| B1 | **Developer tools inside `donnatella-browser`** — **done** (`apps/donnatella-browser/src/devtools.rs`, toggle with F12 or menu → "Developer tools"): (a) **console** panel showing JS `console.log/info/warn/error/debug` and uncaught exceptions (captured via `DomHost::console_log` sink in `donnatella-js`, drained through `devtools::console_inbox`); (b) **DOM inspector** — expand/collapse tree of the post-script DOM snapshot (`PageState::dom`, shared by the render worker), details pane with attributes + computed style (UA + author cascade) per selected node; (c) **storage viewer** — cookies / localStorage / sessionStorage for the current origin from the sqlite store (`cookies_for_url`, `local_items`, `session_items`, plus clear actions). | |
| B2 | **View page source** — **done**: menu → "View source (Ctrl+U)" in `donnatella-browser` opens a read-only monospace window (`show_source` in `apps/donnatella-browser/src/main.rs`) showing `PageState::html`, i.e. the raw pre-parse response body exactly as fetched (the load path already stashes it there). Ctrl+U uses a capture-phase key controller so the URL entry can't swallow it. Live-verified on :0: about:home (455 bytes) and file:///tmp/demo.html (176 bytes) raw source shown. | |
