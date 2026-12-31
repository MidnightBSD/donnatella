# AGENTS.md — donnatella

Donnatella is a **from-scratch web rendering engine in Rust**: HTML 4/5 + XHTML,
CSS, and ECMAScript, painted with system cairo + pango, with its own HTTP stack
(0.9 / 1.0 / 1.1 / 2 / QUIC). It must **not** use or wrap an existing rendering
engine (no Chromium/Blink, WebKit, KHTML, Gecko/Servo). Target platforms:
MidnightBSD, FreeBSD, Linux. See `REQUIREMENTS.md` (phases/acceptance) and
`COMPLIANCE.md` (what is supported and known deviations — keep it current).

## Layout

```
apps/
  donnatella-browser   GTK4 front end (tabs, URL bar, cairo drawing area)
  donnatella-dump      CLI front end: DOM tree / serialized HTML / headless PNG render
crates/
  donnatella-dom       arena DOM
  donnatella-html      HTML tokenizer + tree builder (html5 / html4 modes)
  donnatella-xml       XML 1.0 parser (XHTML)
  donnatella-css       tokenizer, parser, selectors, cascade, computed style, @font-face
  donnatella-layout    box tree + block/inline/table layout (no UI toolkit dependency)
  donnatella-render    cairo+pango painting, images (gif/jpeg/png/svg), webfonts
  donnatella-net       URL parsing, HTTP/0.9/1.0/1.1/2/QUIC, TLS, redirects, cookies
  donnatella-js        ECMAScript via boa with DOM bindings
  donnatella-storage   sqlite3-backed cookies + localStorage/sessionStorage
```

Engine crates never depend on a UI toolkit; only the two `apps/` do. The
workspace lints `unsafe_code = "deny"` (the fontconfig FFI in
`donnatella-render/src/webfont.rs` is the one `#[allow(unsafe_code)]` site).
Layout takes a `FontMetrics` trait: `MockMetrics` (8 px/char, line = 1.2 em) in
unit tests, `PangoMetrics` in the apps — so layout tests are deterministic and
toolkit-free.

## Build & test

**Rust version cap: 1.99.1** (what MidnightBSD ships). Code and dependencies
must build with it, even when the local stable toolchain is newer. Do not use
newer language or library features, or `cargo update` to a crate whose
`rust-version` is above 1.99.1.

```sh
cargo build --workspace
cargo test --workspace --no-fail-fast     # full suite (about 1,300 tests)
cargo test -p donnatella-layout             # per-crate
```

For everyday browsing and for any timing, use a release build; debug builds
are several times slower at style, layout and scripts:

```sh
cargo build --release -p donnatella-browser   # target/release/donnatella-browser
```

Headless render for visual checks (Pango metrics, real fonts):

```sh
./target/debug/donnatella-dump --render out.png --width 560 page.html
./target/debug/donnatella-dump --serialize page.html          # DOM dump
./target/debug/donnatella-dump --mode html4|xhtml page.html   # parser modes
./target/debug/donnatella-dump --run-scripts --render out.png page.html
./target/debug/donnatella-dump -h                             # all flags
```

Note: `--url URL` sets the base URL for relative links/CSS (use it when a
local file references remote resources). `--render` needs a file path, not a
URL.

Compliance references used while testing: https://acidtests.org/ (acid1–3),
https://www.w3.org/Style/CSS/Test/CSS1/current/sec55.htm and the W3C CSS
test suite. Record results/deviations in `COMPLIANCE.md`.

## Running the browser (on the user's X session)

The browser is a `GtkApplication` — **do not pass a URL as a CLI arg** (it exits
with "can not open files"). Launch it detached from the user's xterm so it
survives, then drive it with xdotool on `:0`:

```sh
# from the user's xterm window (id 23068676):
cd /usr/home/laffer1/git/web && ./target/debug/donnatella-browser >/tmp/donna.log 2>&1 &
# find the browser window and navigate:
BWID=$(DISPLAY=:0 xdotool search --onlyvisible --class donnatella-browser | tail -1)
DISPLAY=:0 xdotool windowactivate $BWID
DISPLAY=:0 xdotool key ctrl+l
DISPLAY=:0 xdotool type --delay 40 'https://www.midnightbsd.org/'
DISPLAY=:0 xdotool key Return
# screenshot:
xwd -id $BWID -silent -out /tmp/x.xwd && convert /tmp/x.xwd /tmp/shot.png
```

Useful test pages while hacking: `/tmp/mbs.html` (midnightbsd.org snapshot),
`/tmp/table*.html` (table features). Compare against the Firefox tab on the
same URL when unsure what "correct" looks like.

## Per-user data

Locations follow the XDG Base Directory Specification; get them from
`donnatella_storage::dirs` and create them with `dirs::create` (mode 0700)
instead of reading the environment. The paths below are the defaults.

- Cookies + persistent `localStorage`: `~/.local/share/donnatella/donnatella.sqlite`
  (system sqlite3 via rusqlite). `sessionStorage` is in-memory only.
- Downloaded webfonts (`@font-face`): `~/.cache/donnatella/fonts/`, registered
  with fontconfig as app fonts before `PangoMetrics::new()` is called.
- HTTP cache: `~/.cache/donnatella/http/`, at most 256 MiB, one file per
  response. Not used for pages loaded in private mode. Safe to delete anytime.
- "Save Download" starts in the user's `XDG_DOWNLOAD_DIR` (`user-dirs.dirs`).

## Environment gotchas (MidnightBSD m5)

- cargo 1.99.1, gtk4-rs 0.11, pango 1.58, cairo-rs 0.22.
- **BSD sed**: in-place edits are `sed -i '' ...` (no `sed -i ...`).
- Shell is **dash**: no `${var:0:2}`, `echo ===` fails (use `echo` alone or
  printf), heredocs work, python3 standalone is denied.
- 32 GB RAM — crashes are not memory pressure; look for real bugs first.
- gtk4-rs 0.11 has **no** `connect_size_allocate`; the browser tracks the
  viewport height from the scrolled window's `height()` in the resize handler
  (see `PageState.viewport_height`) because `%` heights need it.

## Git conventions

- Identity: Luke / `luke@foolishgames.com`.
- For AI-assisted commits, every AI agent must credit **itself**: use your
  own name, model and vendor address in both the generation note and the
  co-author trailer. Do not copy them from the examples below, from earlier
  commits in `git log`, or from another agent. Examples:
  - OpenAI GPT-6.2 Sol: `Generated by GPT-6.2 Sol.` and
    `Co-authored-by: GPT-6.2 Sol <noreply@openai.com>`
  - Anthropic Claude Sonnet 5.6: `Generated by Claude Sonnet 5.6.` and
    `Co-authored-by: Claude Sonnet 5.6 <noreply@anthropic.com>`
  - Mistral Vibe: `Generated by Mistral Vibe (<model>).` and
    `Co-authored-by: Mistral Vibe <vibe@mistral.ai>`
- The GitHub repo (`https://github.com/MidnightBSD/donnatella`) uses the
  SHA-256 object format; the remote keeps a single branch, `master`
  (its default HEAD), so after committing push only:
  `git push origin master`
- WPT conformance: `tools/wpt/run_reftests.sh WPT_ROOT ./target/debug/donnatella-dump OUT 800 <css dirs...>`
  (sparse WPT clone outside the repo, e.g. `~/git/wpt`; needs ImageMagick
  `compare`/`convert`; results land in `tools/wpt/last-run/` and COMPLIANCE.md).
- WPT script (testharness.js) tests:
  `python3 -I tools/wpt/run_testharness.py WPT_ROOT DUMP OUT.tsv <dirs...>`
  runs 8 at a time with `dump --run-scripts --wait`; use a release build.
  Add `tools` to the sparse checkout (`git sparse-checkout add tools`) so the
  runner can use WPT's own server, which runs the tests' Python handlers.
  `OUT.tsv` lines are `test, passed/total, status, failures (JSON)`.
- Work on `master`; keep `COMPLIANCE.md` updated in the same commit as the
  feature/test that changes rendering behavior.
  It describes the current state only: edit the section that covers your
  change (including removing gaps you closed). Do not append dated "Update"
  sections, bug-fix narratives or test-run logs; put those in the commit message.

## Code pointers

- UA stylesheet: `crates/donnatella-layout/src/lib.rs` (`UA_STYLESHEET`). Defaults
  that HTML attributes must be able to distinguish from author CSS (e.g. td
  padding 1px, td valign middle) are applied in `box_tree.rs` at box-build time,
  not in the UA sheet.
- `ResolvedProps` lives in `crates/donnatella-layout/src/box_tree.rs`;
  `resolve_props` maps `ComputedStyle` → typed props there.
- Table layout is `layout_table_f` in `crates/donnatella-layout/src/layout.rs`
  (grid placement, auto/fixed column widths, border-collapse conflict
  resolution, rules/cellpadding, captions, vertical-align).
- HTML5 tree construction table modes: `crates/donnatella-html/src/tree/table.rs`;
  insertion-mode reset: `.../tree/mod.rs` (`reset_insertion_mode`).
- CSS `@import` expansion resolves each sheet against its own URL:
  `donnatella_css::expand_imports(css, base_url, resolve, loader)`.
- Painting: `crates/donnatella-render/src/lib.rs` (`paint_box`, per-side borders
  with dash styles in `border_px`/border painting).
- `display: inline-block` on non-replaced elements = `BoxKind::InlineBlock`,
  shrink-to-fit in `LineBuilder::flush` via `InlineItem.ibox` (was `Replaced`
  300x150 before the google.com fix). Form controls paint as white bordered
  fields with `BoxNode::control_label`. Debug box tree:
  `cargo run -p donnatella-layout --example boxes -- page.html --width 1024
  --css page.css --filter input`.
- Flexbox (phase 8): `layout_flex_f` in `crates/donnatella-layout/src/layout.rs`
  (dispatched from `layout_block_f` for `Display::Flex`/`InlineFlex`);
  flex props parsed in `resolve_props` (`flex` shorthand, `flex-*`,
  `justify-content`, `align-*`, `order`). Reverse directions are handled
  by mirroring positions, not by re-running the algorithm.
- Block-in-inline: an inline element with block-level children is promoted
  to block-level in `box_tree.rs` (`build_children_with`) — otherwise inline
  flattening drops the block children. UA sheet has `center { display:
  block }`, `input[type=hidden]`/`[hidden] { display: none }`.
- JS errors are isolated per script/callback: `run_document_scripts`,
  `pump_timers` and `dispatch_event` push `Uncaught …` to
  `DomHost::console_log` (devtools Console tab; `donnatella-dump
  --run-scripts` prints it as `[console.error] …` and now also loads
  external `src=` scripts via `--url`).
- Interaction (phase 7): `donnatella_layout::hit_test(&box_tree, x, y)` returns the
  deepest element box at a point (visibility-aware); text-run boxes carry their
  originating element. The browser keeps the latest `BoxTree` in
  `PageState::tree` (filled by the render worker) and handles clicks/motion in
  `apps/donnatella-browser/src/main.rs` (`handle_click` → ancestor `<a href>` or
  submit button → `forms::build_submission_with_files`; `handle_motion` → status-bar link preview).
  HTML valueless attributes (`checked`, `selected`, ...) tokenize to `""`
  (see `AfterAttributeName` in `donnatella-html/src/tokenizer.rs`).
  Parser gotcha: `in_button_scope(target)` must treat `button` as a scope
  *boundary*, not a target — otherwise a `<div>` inside `<button>` pops
  body/html and ejects the rest of the page (bit yahoo.com).
  Layout gotcha: `position: absolute` with `bottom:` and an indefinite
  containing-block height must fall back to the static position, never
  produce `inf` geometry (cairo then fails with "Invalid Size").
  Note: `hit_test` treats zero-size boxes (line boxes are laid out width 0)
  as transparent containers — their children are still hit-tested.
- Form control interaction is managed by `FormState` in
  `apps/donnatella-browser/src/form_state.rs`. Persistent widget state is
  keyed by DOM path and reapplied after scripts on each render. Successful
  controls, ownership, and GET/POST encoding live in `forms.rs`. The
  browser's `load_request` sends normal navigation and form requests
  through the same worker and cookie jar. `form_widgets.rs` provides the
  GTK options popup and file chooser. The password mask is produced in the
  box tree so submission retains the typed value.
- Prefetching: after parsing, the page thread hands stylesheet, script and
  non-lazy image URLs to `apps/donnatella-browser/src/prefetch.rs` (6 worker
  threads); its loaders take a prefetched result first and otherwise fetch as
  before, so script and event order do not change. CSS backgrounds and
  webfonts are requested the same way once styles are known.
- Early paint: `apps/donnatella-browser/src/early_paint.rs` shows markup and
  stylesheets before scripts run (log: `phase=early`, `inbox EarlyPaint`), and
  its `Painter` thread repaints as images and CSS backgrounds arrive. It
  publishes no document or box tree, so clicks work only after the first full
  render (`inbox Rendered`). Async scripts and the window `load` event run
  after that render (`phase=loaded`).
- Connections: `crates/donnatella-net/src/client/pool.rs` shares one HTTP/2
  connection per origin and keeps idle HTTP/1.1 connections. Only GET/HEAD use
  it; requests with a `cancellation` or a forced version get their own.
- Proxies: `crates/donnatella-net/src/proxy.rs`. `connect_http` in `client.rs`
  is the one place connections are opened: it returns a socket to the server,
  through a tunnel if a proxy applies, or to an HTTP proxy that forwards
  `http:` requests (`http1_req` then writes the absolute address). `Client`
  takes its `proxy` from `proxy::default_settings()`, which the browser sets
  from Preferences (`preferences::apply_proxy`). Tests reach a proxy under a
  made-up host name, since loopback hosts are never proxied.
- HTTP cache: `crates/donnatella-net/src/client/cache.rs`, opt-in through
  `Client::cache`. In the browser, start from `page_client()`.
- Style matching: `RuleIndex` in `crates/donnatella-css/src/cascade.rs` buckets
  rules by the rightmost compound's id/class/type. A new selector feature that
  can match without those must land in `universal`.
- Styling a page again: `donnatella_layout::PageStyler` keeps the parsed
  stylesheets and container sizes. `style_alone` styles one element and its
  ancestors, for script measurements (`measure_alone` in
  `donnatella-js/src/geometry.rs`) on pages over their layout budget.
- Trial layouts are cached by `measure_trial` in `layout.rs`. A property that
  layout changes on a box before measuring it must be part of `TrialKey`.
- Custom properties: `CustomPropertyCache` in `cascade.rs` shares the resolved
  map between elements with the same parent map and declarations.
- Floats: `room_beside_floats` in `layout.rs` finds the free width at a height,
  for lines and for boxes with their own formatting context.
- Script requests: `crates/donnatella-js/src/xhr.rs` queues them for worker
  threads and `pump_timers` delivers the answers. The CORS rules are in
  `request_for_script` (`crates/donnatella-net/src/client/cors.rs`).
- Script-written platform objects: the `.js` files in
  `crates/donnatella-js/src/`, run in the order set in `web.rs`. Before adding a missing interface, check what
  pages test for: many replace a whole API if one name is absent.
- Busy pages: `JsEngine::set_task_slice` makes `pump_timers` and
  `pump_image_tasks` return early. In the browser use `repaint_page` for
  repaints the user did not cause; `rerender_page` cancels the render in
  progress. Intersection observers are measured less often when layout is
  expensive (`observation_delay` in `geometry.rs`).
- Page lifetime: `render_page` in the browser's `main.rs` starts one thread per
  page that owns the `JsEngine` (boa is not `Send`) and receives `PageCmd`s.
  Rendering paints a clone of the live document. User actions go to the page
  first (`page_runtime::activate`); the UI performs the default action when
  `InboxMsg::Activated` says it was not canceled. Typed values are written into
  the live document as changes only (`page_runtime::LiveForms`).
- Bookmarks: `apps/donnatella-browser/src/bookmarks.rs` builds the URL-bar star
  (with its editor popover) and the Bookmarks menu; the tables and folder
  rules are the `*bookmark*` methods of `donnatella_storage::Store`. The star
  follows the URL entry's text, so anything that sets the entry updates it.
- Preferences: `apps/donnatella-browser/src/preferences.rs` (window, home page,
  search engines, and `classify`, which decides whether URL-bar input is an
  address or a search); values are `Store::setting` keys. Printing:
  `print.rs` paginates the webview's texture for a `GtkPrintOperation`.
- Find in page: `donnatella_layout::find_text` (`crates/donnatella-layout/src/find.rs`)
  returns the painted areas of each match from a box tree.
  `apps/donnatella-browser/src/find.rs` is the bar; the web view draws the
  marks over the page picture (`set_find_marks`), so a search renders nothing.
  The drain loop calls `FindBar::repainted` after each render of a tab.
- View source (B2): menu → "View source" or Ctrl+U opens a read-only monospace
  window with the raw response body (`PageState::html`, the pre-parse source);
  `show_source` in `apps/donnatella-browser/src/main.rs`. The Ctrl+U / Ctrl+L
  key controllers use capture phase so the URL entry can't consume them.
- Devtools panel (B1) lives in `apps/donnatella-browser/src/devtools.rs`; toggle
  with F12 or menu → "Developer tools". Console messages flow
  `DomHost::console_log` → `devtools::console_inbox()` → console tab (100 ms UI
  tick). DOM inspector reads the per-page snapshot `PageState::dom`
  (Arc<Mutex<(version, Option<Document>)>>, filled by the render worker).
  Storage tab uses `Store::cookies_for_url` / `local_items` / `session_items`.
- CSS grid (phase 9): `layout_grid_f` in `crates/donnatella-layout/src/layout.rs`;
  track/line/flow types + `parse_track_list` in `box_tree.rs` (re-exported from
  `donnatella_layout`). Grid boxes map to `BoxKind::Block` containers.
  WPT css-grid: 297/1483 reftests pass — subgrid/baseline/intrinsic-sizing are
  the main remaining gaps.
- Horizontal scrolling (phase 9): the webview reports natural content width
  (`measure` + `set_size_request` in `show_pixels`, `content_width` Cell), the
  render worker paints at `max(viewport, content_width).min(16384)`, and the
  resize handler re-renders at the *scrolled window's* width (not the
  webview allocation) to avoid overflow feedback. Scroll keys (arrows,
  PageUp/Down, Home/End) are applied to the viewport adjustments in the window
  capture-phase key controller when no form control is focused — do not rely
  on GTK focus for the webview (`grab_focus` was unreliable), the explicit
  key handling is the mechanism. Scrolling visually works via GtkViewport
  translation; wheel + thumb drag + keys all verified on :0.
- Background processes started with `&` from a vibe bash call are reaped when
  the call/turn ends — for live browser testing, launch + interact + screenshot
  inside a SINGLE bash call, or launch from the user's own terminal.
