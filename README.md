# donnatella — a from-scratch web rendering engine in Rust

Donnatella renders HTML 4, HTML 5 and XHTML with CSS and ECMAScript, painting via
cairo + pango. It uses no existing rendering engine (no Chromium/Blink,
WebKit, KHTML, Gecko/Servo). Networking (HTTP/0.9, 1.0, 1.1, 2 and QUIC) is
its own stack. Target platforms: MidnightBSD, FreeBSD, Linux.
See [REQUIREMENTS.md](REQUIREMENTS.md) for the full requirements and phase
acceptance criteria.

## Architecture — modular crates

```
apps/
  donnatella-dump       CLI front end: parse a document, print DOM tree / serialized HTML
  donnatella-browser    GTK4 window front end (address bar + cairo drawing area)
crates/
  donnatella-dom        Arena-based DOM (nodes, elements, attributes, documents)
  donnatella-html       HTML tokenizer + tree construction (HTML5 and HTML4 modes)
  donnatella-xml        XML 1.0 parser (used for XHTML)
  donnatella-css        CSS tokenizer/parser, selector matching, cascade, computed style
  donnatella-layout     Box tree generation + block/inline layout
  donnatella-render     cairo + pango painting of the box tree
  donnatella-net        URL parsing, HTTP/0.9/1.0/1.1 client, HTTP/2, QUIC, TLS
  donnatella-js         ECMAScript engine bindings to the DOM
```

Each crate is independently buildable and testable (`cargo test -p donnatella-html`).
The engine core (`donnatella-dom` … `donnatella-js`) never depends on a UI toolkit; only
`apps/donnatella-browser` does.

## Phases

1. **Parsing & DOM** — `donnatella-dom`, `donnatella-html`, `donnatella-xml`, `donnatella-dump`. DONE:
   `cargo test` passes and `donnatella-dump` renders a DOM tree for sample documents.
2. **CSS** — `donnatella-css`: parse stylesheets, match selectors against the DOM,
   cascade + inheritance, computed styles. DONE: `cargo test -p donnatella-css` (20 tests).
3. **Layout & rendering** — `donnatella-layout` + `donnatella-render`: box tree, block/inline
   layout, paint with cairo/pango. DONE (core scope): `cargo test -p donnatella-layout -p donnatella-render`
   passes; headless PNG via `cargo run -p donnatella-dump -- page.html --render out.png --width 800`
   (GTK surface comes with the front end in phase 6).
4. **Networking** — `donnatella-net`: URL parsing/resolution, HTTP/0.9/1.0/1.1 over
   TCP, rustls TLS, HTTP/2 (`h2` crate, h2c + ALPN), HTTP/3 over QUIC
   (`quinn` + `h3`), redirects, `file://`. DONE: `cargo test -p donnatella-net`
   (20 unit + 13 integration tests, all passing).
5. **ECMAScript** — `donnatella-js`: Boa engine with DOM bindings (`document`,
   elements, attributes, `textContent`/`innerHTML`, `style`, events, timers),
   script execution with a dirty flag driving re-layout/re-paint. DONE:
   `cargo test -p donnatella-js` (14 tests); `donnatella-dump --run-scripts --render out.png`
   renders a JS-generated page to PNG.
6. **Browser front end** — `donnatella-browser`: GTK4 app (tabs, nav bar, URL entry,
   menu, status bar) wiring all of the above. DONE: `cargo run -p donnatella-browser`;
   pipeline runs on worker threads, page painted from a cairo surface via a
   gdk texture. Headless equivalent: `donnatella-dump --render out.png --run-scripts`.

## Build

```sh
cargo build
cargo test          # 140 tests across the workspace
cargo run -p donnatella-dump -- page.html --render out.png --run-scripts
cargo run -p donnatella-browser   # GTK4 front end (raphael-style UI)
```

Use `donnatella-dump --fetch https://example.com/ --render out.png` to
render an HTTP response with its headers and final URL after redirects.
