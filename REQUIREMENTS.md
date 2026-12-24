# loom — Requirements

**loom** is a web rendering engine written from scratch in Rust. It renders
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
| F1 | Parse **HTML 5** (WHATWG tokenizer + tree construction: all insertion modes, implied `html`/`head`/`body`, error recovery, rawtext/RCDATA elements, foreign content for SVG/MathML, character references incl. full named-entity table and numeric refs). | Done (`loom-html`) |
| F2 | Parse **HTML 4** documents (tag-soup rules, HTML 4 void elements, HTML 4 doctype → quirks mapping). | Done (`loom-html`, `ParserMode::Html4`) |
| F3 | Parse **XHTML** as strict XML 1.0 with namespace resolution, predefined + numeric + internal entities, CDATA, comments, PIs; well-formedness errors reported with line/column. | Done (`loom-xml`) |
| F4 | Produce a **DOM** usable by CSS and ECMAScript: element/attribute/text/comment/doctype nodes, tree mutation, `getElementById`, `getElementsByTagName`, `textContent`, serialization. | Done (`loom-dom`) |
| F5 | Quirks-mode detection (no-quirks / limited-quirks / quirks) from the doctype. | Done |
| F6 | A basic front end to test parsing: `loom-dump` CLI (DOM tree / serialized HTML, modes html5/html4/xhtml). | Done (`apps/loom-dump`) |

### 2.2 CSS (phase 2)

| ID | Requirement |
|----|-------------|
| F7 | CSS tokenizer and parser for stylesheets (`<style>`, `style` attribute, external sheets) covering CSS 2.1 core plus the commonly used CSS 3 selectors/properties. | Done (`loom-css`) |
| F8 | Selector matching against the DOM (type, class, id, attribute, descendant/child/sibling combinators, pseudo-classes `:first-child`, `:hover`, etc.). | Done (`loom-css::selector`) |
| F9 | Cascade: origin order, specificity, `!important`, inheritance; computed-style resolution per element. | Done (`loom-css::cascade`) |
| F10 | Quirks-mode-dependent behavior where CSS requires it. | Partial (quirks stored on `Document`; unit quirks in layout phase) |

### 2.3 Layout and rendering (phase 3)

| ID | Requirement |
|----|-------------|
| F11 | Generate a box tree from the styled DOM (block, inline, inline-block, replaced, table basic, floats, positioning: static/relative/absolute/fixed). | Done, core scope (`loom-layout::box_tree`): block/inline boxes from the styled DOM; floats, tables, positioned layout deferred (see deviations). |
| F12 | Layout engine computing positions and sizes (block layout, line breaking, basic tables). | Done, core scope (`loom-layout::layout`): block layout + greedy inline line breaking, `text-align`, margin auto-centering; no margin collapsing. |
| F13 | Paint with **cairo + pango**: backgrounds, borders, text via pango layouts (with shaping/bidi), images, clipping, scrollable viewport. | Done, core scope (`loom-render`): cairo backgrounds/borders, pango text (shaping via pango); images/viewport clipping deferred. |
| F14 | Render headless to PNG (for tests) and to a GUI surface in the front end. | Done headless (`loom-render::render_to_png`, `loom-dump --render out.png`); GUI surface comes with the GTK4 front end (phase 6). |

### 2.4 Networking (phase 4)

| ID | Requirement |
|----|-------------|
| F15 | URL parsing (WHATWG-style: scheme, host, port, path, query, fragment; relative resolution against document URL). Done (`loom-net::url`, 12 unit tests). |
| F16 | HTTP **0.9**, **1.0**, **1.1** client over TCP: request/response, headers, chunked transfer coding, content encodings (gzip/deflate if feasible), redirects, basic caching headers. Done (`loom-net::http1` + `loom-net::client`; in-process server tests; content-encoding deferred). |
| F17 | **TLS** via rustls for `https`. Done (rustls + webpki-roots, self-signed test). |
| F18 | **HTTP/2** (h2c upgrade and over TLS via ALPN): streams, multiplexing, header compression (HPACK), flow control. Done via `h2` crate (`loom-net::h2client`; h2c prior-knowledge + ALPN tests). |
| F19 | **QUIC** (HTTP/3): connection, streams, TLS 1.3 integration. Done via `quinn` + `h3`/`h3-quinn` (`loom-net::h3`; in-process QUIC server test). |
| F20 | Resource loading integrated with the DOM (`<img>`, `<link>`, `<script src>`, CSS `url()`), with a loader abstraction so the engine works offline with injected content. Loader abstraction done (`loom-net::client::fetch` + `file://`); DOM wiring happens in phases 5–6. |

### 2.5 ECMAScript (phase 5)

| ID | Requirement |
|----|-------------|
| F21 | Execute ECMAScript in `<script>` elements and event handlers. Done (`loom-js` on Boa; inline + `src` via loader; `loom-dump --run-scripts`). |
| F22 | DOM bindings: `document`, element accessors, attributes, `textContent`/`innerHTML`, style mutation, event registration and dispatch (`addEventListener`, DOM events), timers (`setTimeout`/`setInterval`). Done: element surface includes `nodeType`/`nodeName`/`ownerDocument`/`children`/element siblings/`cloneNode`/`compareDocumentPosition`/`contains`/`querySelector(All)`/`matches`/`closest`/`classList`/`style`, document has `readyState`/`currentScript`/`scripts`/`implementation.createHTMLDocument`/`querySelector(All)`/`createDocumentFragment`/`createComment`, plus `navigator`/`screen`/`history`/`location` (all parts)/`getComputedStyle`/`requestAnimationFrame`/`Node` constants/`Event`/`Image`, `setTimeout`/`setInterval`/`clearTimeout`/`clearInterval` with chained-timer pumping (`pump_timers_until_quiet`); jQuery 3.7.1 and justjournal.com's full script set initialize and run (14 tests). |
| F23 | Script-driven changes trigger re-style, re-layout and re-paint. Done via the host dirty flag (`take_dirty`) + `loom-dump --run-scripts --render` demo; wired to live redraw in phase 6. |

### 2.6 Browser front end (phase 6)

| ID | Requirement |
|----|-------------|
| F24 | `loom-browser`: GTK4 application (window, address bar, viewport) that loads a URL via `loom-net`, parses via `loom-html`/`loom-xml`, styles via `loom-css`, lays out via `loom-layout`, paints via `loom-render`, runs scripts via `loom-js`. Done (`apps/loom-browser`: tabs, nav bar, URL entry, menu, status bar, per-tab history, worker-thread pipeline, cairo→gdk texture paint; smoke-tested under Xvfb). |
| F25 | Basic navigation: link clicks, form submission (GET), back/forward history. Partial: back/forward + URL entry + reload/home done; link-click hit testing and forms deferred (no hit testing in loom-layout yet). |

## 3. Non-functional requirements

| ID | Requirement |
|----|-------------|
| N1 | **Modularity**: engine crates never depend on a UI toolkit; only `apps/loom-browser` does. Each crate builds and tests standalone. |
| N2 | **Testability**: unit + integration tests per crate; parser conformance fixtures; headless PNG rendering tests for layout/paint. `cargo test` green on all targets. |
| N3 | **Safety**: `#![deny(unsafe_code)]` at the workspace level for engine crates; FFI confined to the cairo/pango binding layer in `loom-render` (via the `cairo`/`pango` binding crates, which are bindings, not engines). |
| N4 | **No network dependency at build/test time for engine crates** (phase 1 crates have zero external deps). |
| N5 | Performance: incremental re-layout on DOM/style mutation (avoid full relayout where practical); release profile `opt-level = 3`. |
| N6 | Robustness: malformed HTML must never panic (fuzz-tested parser); malformed XML returns structured errors; network errors surface as load failures, not crashes. |
| N7 | License: BSD-2-Clause (matches target platforms' packaging norms). |

## 4. Architecture

```
apps/
  loom-dump       CLI front end (parse + dump DOM / serialize)
  loom-browser    GTK4 window front end
crates/
  loom-dom        arena-based DOM shared by everything
  loom-html       HTML5/HTML4 tokenizer + tree builder
  loom-xml        XML 1.0 parser (XHTML)
  loom-css        CSS parse + match + cascade + computed style
  loom-layout     box tree + layout
  loom-render     cairo/pango painting
  loom-net        URL + HTTP/0.9/1.0/1.1/2 + QUIC + TLS
  loom-js         ECMAScript engine + DOM bindings
```

Data flow: `loom-net` fetch → `loom-html`/`loom-xml` parse → `loom-dom` →
`loom-css` styles → `loom-layout` boxes → `loom-render` pixels;
`loom-js` mutates the DOM and schedules re-layout/paint.

## 5. Phase plan and acceptance criteria

| Phase | Scope | Acceptance |
|-------|-------|------------|
| 1 | DOM, HTML5/HTML4/XHTML parsers, `loom-dump` | `cargo test` green; `loom-dump` prints correct DOM for fixture pages — **done** |
| 2 | `loom-css` | stylesheet + inline style parsing; selector matching; computed styles; tests per crate — **done** |
| 3 | `loom-layout` + `loom-render` | styled page → box tree → PNG (headless test compares layout metrics / pixels); pango text shaping |
| 4 | `loom-net` | fetch http/https URLs (0.9/1.0/1.1), then h2 and QUIC; integration test against local test servers |
| 5 | `loom-js` | run a script that mutates the DOM; observe re-render |
| 6 | `loom-browser` | open a URL in a GTK4 window, render, click a link |

## 6. Decisions (resolved)

- **D1** ECMAScript: embed **Boa** (pure-Rust ES engine, not a rendering
  engine) with loom DOM bindings. Resolved 2026: approved.
- **D2** HTTP/2 and QUIC: use protocol crates (`h2`, `quinn` or `quiche`)
  as byte-moving libraries; only parsing/layout/painting are hand-rolled.
  Resolved 2026: approved.
- **D3** Front-end toolkit: **GTK4**. Resolved 2026: approved.
- **D4** Front-end feature reference: the MidnightBSD **raphael** browser
  (`github.com/MidnightBSD/raphael`, Vala/GTK3/WebKitGTK — the current
  front end) is the UI feature reference for `loom-browser`. See §6.1.

### 6.1 Front-end feature reference — raphael (MidnightBSD browser)

`loom-browser` (GTK4, phase 6) should mirror raphael's UI feature set, backed
by the loom engine instead of WebKitGTK:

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
- **Data**: history + bookmarks database (sqlite in raphael; loom may use
  its own store), favicons.

Phase mapping: core chrome (tabs, nav bar, URL bar, side panel, status
bar) in phase 6; private mode, adblock, user scripts, dev tools as later
front-end extensions once phases 2–5 land.

## 7. Out of scope (for now)

- Full CSS3 layout modules (grid/flex are stretch goals after phase 3 core).
- Full ECMAScript conformance suite; ES5-level support first.
- HTTP/3 server side; push; WebRTC; service workers.
- Windows/macOS ports (design keeps them possible).
