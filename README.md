# loom — a from-scratch web rendering engine in Rust

Loom renders HTML 4, HTML 5 and XHTML with CSS and ECMAScript, painting via
cairo + pango. It uses no existing rendering engine (no Chromium/Blink,
WebKit, KHTML, Gecko/Servo). Networking (HTTP/0.9, 1.0, 1.1, 2 and QUIC) is
its own stack. Target platforms: MidnightBSD, FreeBSD, Linux.
See [REQUIREMENTS.md](REQUIREMENTS.md) for the full requirements and phase
acceptance criteria.

## Architecture — modular crates

```
apps/
  loom-dump       CLI front end: parse a document, print DOM tree / serialized HTML
  loom-browser    GTK4 window front end (address bar + cairo drawing area)
crates/
  loom-dom        Arena-based DOM (nodes, elements, attributes, documents)
  loom-html       HTML tokenizer + tree construction (HTML5 and HTML4 modes)
  loom-xml        XML 1.0 parser (used for XHTML)
  loom-css        CSS tokenizer/parser, selector matching, cascade, computed style
  loom-layout     Box tree generation + block/inline layout
  loom-render     cairo + pango painting of the box tree
  loom-net        URL parsing, HTTP/0.9/1.0/1.1 client, HTTP/2, QUIC, TLS
  loom-js         ECMAScript engine bindings to the DOM
```

Each crate is independently buildable and testable (`cargo test -p loom-html`).
The engine core (`loom-dom` … `loom-js`) never depends on a UI toolkit; only
`apps/loom-browser` does.

## Phases

1. **Parsing & DOM** — `loom-dom`, `loom-html`, `loom-xml`, `loom-dump`. DONE:
   `cargo test` passes and `loom-dump` renders a DOM tree for sample documents.
2. **CSS** — `loom-css`: parse stylesheets, match selectors against the DOM,
   cascade + inheritance, computed styles. DONE: `cargo test -p loom-css` (20 tests).
3. **Layout & rendering** — `loom-layout` + `loom-render`: box tree, block/inline
   layout, paint with cairo/pango. DONE (core scope): `cargo test -p loom-layout -p loom-render`
   passes; headless PNG via `cargo run -p loom-dump -- page.html --render out.png --width 800`
   (GTK surface comes with the front end in phase 6).
4. **Networking** — `loom-net`: URL parsing/resolution, HTTP/0.9/1.0/1.1 over
   TCP, rustls TLS, HTTP/2 (`h2` crate, h2c + ALPN), HTTP/3 over QUIC
   (`quinn` + `h3`), redirects, `file://`. DONE: `cargo test -p loom-net`
   (20 unit + 13 integration tests, all passing).
5. **ECMAScript** — `loom-js`: Boa engine with DOM bindings (`document`,
   elements, attributes, `textContent`/`innerHTML`, `style`, events, timers),
   script execution with a dirty flag driving re-layout/re-paint. DONE:
   `cargo test -p loom-js` (14 tests); `loom-dump --run-scripts --render out.png`
   renders a JS-generated page to PNG.
6. **Browser front end** — `loom-browser`: GTK4 app (tabs, nav bar, URL entry,
   menu, status bar) wiring all of the above. DONE: `cargo run -p loom-browser`;
   pipeline runs on worker threads, page painted from a cairo surface via a
   gdk texture. Headless equivalent: `loom-dump --render out.png --run-scripts`.

## Build

```sh
cargo build
cargo test          # 140 tests across the workspace
cargo run -p loom-dump -- page.html --render out.png --run-scripts
cargo run -p loom-browser   # GTK4 front end (raphael-style UI)
```
