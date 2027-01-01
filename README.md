# donnatella — a from-scratch web rendering engine in Rust

Donnatella renders HTML 4, HTML 5 and XHTML with CSS and ECMAScript, painting via
cairo + pango. It uses no existing rendering engine (no Chromium/Blink,
WebKit, KHTML, Gecko/Servo). Networking (HTTP/0.9, 1.0, 1.1, 2 and QUIC) is
its own stack. Target platforms: MidnightBSD, FreeBSD, Linux.
See [REQUIREMENTS.md](REQUIREMENTS.md) for the full requirements and phase
acceptance criteria, and [COMPLIANCE.md](COMPLIANCE.md) for what is supported
and the known deviations.

## Architecture — modular crates

```
apps/
  donnatella-dump       CLI front end: print DOM tree / serialized HTML, headless PNG render
  donnatella-browser    GTK4 front end (tabs, URL bar, cairo drawing area)
crates/
  donnatella-dom        Arena-based DOM (nodes, elements, attributes, documents)
  donnatella-html       HTML tokenizer + tree construction (HTML5 and HTML4 modes)
  donnatella-xml        XML 1.0 parser (used for XHTML)
  donnatella-css        CSS tokenizer/parser, selector matching, cascade, computed style
  donnatella-layout     Box tree generation + block/inline/table/flex/grid layout
  donnatella-render     cairo + pango painting of the box tree
  donnatella-net        URL parsing, HTTP/0.9/1.0/1.1 client, HTTP/2, QUIC, TLS, redirects, cookies
  donnatella-js         ECMAScript engine bindings to the DOM
  donnatella-storage    sqlite3-backed cookies + localStorage/sessionStorage
```

Each crate is independently buildable and testable (`cargo test -p donnatella-html`).
The engine crates never depend on a UI toolkit; only the apps do.

## Private browsing

Choose **New private window** or run `donnatella-browser --private`. Each
private window starts a separate process. Tabs in that window share temporary
website data. Close the window to end the session. Preferences, bookmarks and
saved downloads persist. Combine with `--no-scripting` to disable page scripts.

## Phases

1. **Parsing & DOM** — `donnatella-dom`, `donnatella-html`, `donnatella-xml`, `donnatella-dump`. DONE:
   `cargo test` passes and `donnatella-dump` renders a DOM tree for sample documents.
2. **CSS** — `donnatella-css`: parse stylesheets, match selectors against the DOM,
   cascade + inheritance, computed styles. DONE: `cargo test -p donnatella-css`.
3. **Layout & rendering** — `donnatella-layout` + `donnatella-render`: box tree, block/inline
   layout, paint with cairo/pango. DONE (core scope): `cargo test -p donnatella-layout -p donnatella-render`
   passes; headless PNG via `cargo run -p donnatella-dump -- page.html --render out.png --width 800`
   (GTK surface comes with the front end in phase 6).
4. **Networking** — `donnatella-net`: URL parsing/resolution, HTTP/0.9/1.0/1.1 over
   TCP, rustls TLS, HTTP/2 (`h2` crate, h2c + ALPN), HTTP/3 over QUIC
   (`quinn` + `h3`), redirects, `file://`. DONE: `cargo test -p donnatella-net`.
5. **ECMAScript** — `donnatella-js`: Boa engine with DOM bindings (`document`,
   elements, attributes, `textContent`/`innerHTML`, `style`, events, timers),
   script execution with a dirty flag driving re-layout/re-paint. DONE:
   `cargo test -p donnatella-js`; `donnatella-dump --run-scripts --render out.png`
   renders a JS-generated page to PNG.
6. **Browser front end** — `donnatella-browser`: GTK4 app (tabs, nav bar, URL entry,
   menu, status bar) wiring all of the above. DONE: `cargo run -p donnatella-browser`;
   pipeline runs on worker threads, page painted from a cairo surface via a
   gdk texture. Headless equivalent: `donnatella-dump --render out.png --run-scripts`.
7. **Interaction** — hit testing, link navigation, form submission, hover link
   preview. DONE.
8. **Flexbox** — `display: flex` / `inline-flex`. DONE.
9. **Grid and horizontal scrolling** — `display: grid` / `inline-grid`. DONE.

"Done" refers to each phase's acceptance criteria, not full conformance with the
standards; [COMPLIANCE.md](COMPLIANCE.md) lists the gaps.

## Build

Requirements:

- Rust. The project is capped at **1.99.1** (the version on MidnightBSD): code
  and dependencies must build with it.
- Development packages for GTK 4.22 or newer (browser), cairo, pango,
  fontconfig and sqlite3.

```sh
cargo build
cargo test --workspace
cargo run -p donnatella-dump -- page.html --render out.png --run-scripts
cargo run -p donnatella-browser   # GTK4 front end
```

### Audio and video

Playback in the browser is off by default. It needs the `media` feature, the
GStreamer development packages (core, app and video libraries) to build, and
the GStreamer plugins for the wanted codecs to run:

```sh
cargo run --release -p donnatella-browser --features media
```

Only self-contained files (for example a direct `.mp4`) play. Media Source
Extensions are not supported, so sites that depend on them, such as YouTube,
do not play.

### Fetching from the command line

Use `donnatella-dump --fetch https://example.com/ --render out.png` to
render an HTTP response with its headers and final URL after redirects.
