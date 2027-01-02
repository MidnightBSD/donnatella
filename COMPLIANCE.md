# Compliance notes — donnatella

What the engine supports **today** and where it deviates from the standards or
from other browsers. Anything not listed should not be assumed to work.

**Keeping this file current:** edit the section that covers your change so it
describes the new state. Do not append dated "Update" entries, bug-fix stories
or test-run logs; git history and commit messages hold those.

## HTML and DOM

### HTML parsing and element coverage

- Parser coverage includes all 91 HTML 4.01 element names (Strict, Transitional, Frameset). In HTML4 mode, `isindex` serializes as its generated form.
- XML documents with a [recognized XHTML or MathML public doctype](https://html.spec.whatwg.org/multipage/xhtml.html#parsing-xml-documents) resolve named character references from the built-in HTML table unless marked standalone. Internal entity declarations take precedence. DTD and external entity URLs are never fetched. All 2,125 semicolon-terminated names from the pinned WPT data decode correctly for each of the 11 recognized public identifiers.
- Tabs and frames display an inert XML error document with the parser's line and column when a non-file response declares an XML media type and is malformed. XML detection by filename or declaration can still recover as HTML, including local files. Malformed XML in an `object` uses its existing fallback.
- Adoption agency recovery, formatting reconstruction and per-template insertion modes are implemented.
- HTML5 doctype classification uses the standard public and system identifiers for quirks and limited-quirks mode. HTML 4.01 Transitional and Frameset doctypes in this parser mode use quirks with a missing or empty system identifier and limited quirks with a nonempty one.
- A table start tag can stay inside an open paragraph in quirks mode. In standards and limited quirks modes it closes the paragraph when it is in button scope.
- HTML tree construction in the GTK browser and `donnatella-dump --run-scripts` pauses to run blocking scripts, including in live HTML frames. GTK uses an initial snapshot for prefetch and early painting. Parsing resumes in the source document when a script adopts an open element into another document. `document.write()` and `writeln()` throw on XML documents.
- HTML4 mode expands `isindex` into a form (browser selects it for HTML 4.0/4.01 public doctypes). XHTML 1.0 Transitional and Frameset keep the element and add a prompt and field, including in an active `noframes` body. Submission uses the form submission encoding. HTML5 and XHTML Strict leave it alone.
- `<template>` contents live in an inert `DocumentFragment` (`template.content`). All 127 pinned template tree-builder cases match with scripting enabled and disabled, for 254 checks. The pinned template owner-document fixture passes 123/123 assertions across the four ordinary-document cases, the 112 HTML-element cases without a browsing context, and the three fetched iframe-resource cases. Its generated browsing-context sweep times out in the headless runner on both `90bca36` and the template owner-document build.

### Character encoding

- Precedence: BOM, HTTP charset, HTML `meta` (prescan and late head declaration), inheritance from a same-origin parent frame/object; else UTF-8 if valid, otherwise Windows-1252. XML uses its declaration or UTF-16 signature, default UTF-8.
- `document.characterSet`/`charset`/`inputEncoding` report the result.
- The DOM stores UTF-8, so unpaired UTF-16 surrogates are not preserved.
- Open: the visual-order bidi layout rules for ISO-8859-8.

### Document and DOM elements

- `HTMLHtmlElement`/`HeadElement`/`BodyElement`, live `document.head`/`body`, checked document mutations with `DOMException`.
- Legacy body `bgcolor`, `text` and `background` are presentation hints. The body’s `link`, `alink` and `vlink` define document-level CSS link system colors. Links use the active color while pressed in top-level pages, live child documents and static frames. Anchors in nested static iframe previews use this styling and follow same-document fragments on release over the pressed anchor, including through intermediate live frames. Releasing elsewhere cancels navigation. Top-level HTTP(S) anchor navigations in the current browser session can change text ink through `VisitedText` and `:visited`. This uses the source origin and schemeful top-level site, with no private-mode lookup or recording. Frame painting, persistent history, same-document fragment visits, and additional visited paint properties remain open.
- `document.title`, `HTMLTitleElement.text` and `HTMLMetaElement` reflection; standalone SVG titles.
- `base` `href`/`target` drive `baseURI`, links, images and navigation. Only HTML elements can supply the base, including for non-fetchable URLs exposed to scripts. The document keeps the first base URL across same-document address changes and freezes a new URL when the first `href` changes or another base becomes first. The base element's own `href` getter continues to resolve against the current fallback URL. An explicit empty link target navigates the current context. At WPT revision `078ddfbdf`, the tested base fixtures pass 13/14 assertions. The older `base_multiple.html` expects an empty target to inherit from `base`, which differs from the [current HTML target algorithm](https://html.spec.whatwg.org/multipage/semantics.html#the-base-element).
- `q`/`blockquote` `cite`, `ins`/`del` `cite`/`dateTime`, `time`, `data`; anchor/area URL properties and `relList`; `map.areas`; `div align`, `pre width`.
- `document.anchors` is a live collection of HTML anchors with a `name` attribute. `document.embeds` and `document.plugins` share one live collection of HTML embeds.
- `document.images`, `document.links` and `document.scripts` are live collections of HTML images, HTML anchor and area elements with `href`, and HTML scripts respectively.
- `DocumentFragment`, `importNode` (documents rejected). Open: Attr-node imports, scoped custom element registries.
- `element.attributes` is a `NamedNodeMap` of `Attr` nodes (`getAttributeNode`, `setAttributeNode`, `createAttribute` and their namespace forms). `childNodes`, `children` and `getElementsByTagName`/`ClassName` are live.
- URL parsing gaps (anchor/area setters): special vs non-special URLs, IPv4 normalization, IDNA, percent-encoding.
- `createElementNS`, `adoptNode` and `importNode` keep wrapper identity (listeners are not copied). Template contents use one inert owner `Document` per associated `Document`; nested templates and nodes created through that inert document reuse it. Its `defaultView` is null and its URL/base URI are `about:blank`. Creating, querying, removing and replacing children through the inert document stay separate from the active document. Adoption and import give template descendants the destination template owner document. Open: importing or adopting `Attr` nodes, cross-realm iframe adoption.

#### Window named access and window relationships

- IDs and legacy `name`s (`embed`, `form`, `img`, `object`) resolve on `window` and as bare identifiers. For `frame` and `iframe`, named access and browser navigation use the live connection's target name. Changing the element's `name` updates that target name. Assigning the child Window's `name` updates it without changing the element attribute. A new document in the same child connection keeps the name. Removing the frame retires its name, and reinsertion starts a new connection.
- `parent`, `top`, `frameElement`, initial `about:blank` documents and cross-origin `SecurityError`s work.
- At WPT revision `078ddfbdf`, `window-named-properties.html` passes 7/7 assertions (previously 5/7). A GTK loopback smoke test also verifies that a scripted link reaches the renamed iframe while preserving its WindowProxy.
- Indexed child access is described under Framesets. Open: top-level `window.name` across document navigations and named tabs, historical names on child history traversal, scripted target names for `object` and `embed`, cross-origin access to named child windows, `window.open` and opener relationships, and cross-origin child `location` writes to an ancestor.

### Meta refresh and `Refresh` header

- Tabs and live child documents honor the first valid refresh directive and replace the history entry. Retained static iframe previews also honor meta and HTTP refresh, including URL-less `srcdoc` refresh, within the current preview. Meta refresh is ignored in shadow roots and script-blocking sandboxes. HTTP Refresh still applies in those sandboxes.
- Meta refresh destinations resolve against the document base and use the document encoding for URL queries. Paths and fragments use UTF-8.
- A parser-inserted refresh resolves its destination using the base available when the element was inserted, including in markup written by a script. A later base in the same parser segment does not change the destination.
- Embedded refresh applies the initiating document’s referrer policy from its HTTP response or referrer meta element. For `srcdoc`, the referrer source comes from the containing document. Opaque sandboxes send no `Referer`. Redirect responses can update the request policy for subsequent hops.
- Gaps: legacy non-ASCII header URL bytes. Standalone previews without a browser worker have no refresh timer.

### Stylesheet elements

- `<style>` and `<link rel=stylesheet>` cascade in document order; `disabled`, media, preferred/alternate sets, HTTP `Default-Style`, `load`/`error` events. Stylesheet link requests and reflected URLs use the document encoding for query strings on web URLs, with UTF-8 for the path and fragment. External CSS decodes using its BOM, HTTP charset, exact leading `@charset`, or the link's charset/document encoding in that order. Imports inherit the importing sheet's encoding as their fallback. Pinned CSS Syntax charset WPT at `078ddfbdf` improved from 7/20 to 20/20 for HTML link fixtures.
- Redirected linked and imported stylesheets resolve nested imports and stylesheet-relative image URLs against the response URL. The linked sheet's CSSOM `href` retains the requested URL.
- Font sources in `@font-face` resolve relative to the declaring stylesheet, including linked and imported responses reached through redirects.
- Initial iframe documents process linked stylesheet and preload tasks in their own document. Their stylesheet requests inherit the initiating page's resource policy, and the owning element receives its own load or error event.
- Inline styles connected to a detached document receive load or error events. Imports with unresolvable URLs are discarded. Detached documents lack a resource loader, so a resolved import reports an error without a request. After adoption into a live document, styles use that document’s loader.
- XHTML `xml-stylesheet` processing instructions in the prolog load external CSS and expose `ProcessingInstruction.sheet`. CSS honors the instruction's charset fallback, media, and preferred or alternate set. Moving the instruction or editing its pseudo-attributes updates the association. Stylesheet instructions inside the DTD, inside the document element, and after the document element do not load CSS. The three pinned XHTML `xml-stylesheet` WPT fixtures at `078ddfbdf` pass all seven assertions.
- CSSOM: `sheet`, live `document.styleSheets`, `CSSRuleList` with `insertRule`/`deleteRule`/`addRule`/`removeRule`, `MediaList`; cross-origin rules throw `SecurityError`.
- An element's `style` returns a stable live declaration. Assigning to `element.style` forwards to that declaration's `cssText`, including when clearing inline styles between layout reads. Style declarations are `CSSStyleProperties` objects, and `in` answers true for standard CSS property names, which pages use for feature detection.
- The browser’s Page style menu switches among associated titled stylesheets for the top-level document and restores its preferred set through Page default. Untitled sheets continue to apply, subject to disabled state and media; the selection survives same-document navigation and resets when a new document loads.
- Open: full parser/render blocking; nested rule lists; imported sheet objects; shadow-root sheet lists; constructed sheets; CORS stylesheet requests; advanced media query evaluation; CSS rule parsing has incomplete selector/at-rule validation.

### Text-level and legacy elements

- UA defaults cover text-level elements, including smaller, baseline-shifted `sub`/`sup` text runs with line boxes expanded for shifted text and the yellow highlight for `mark`, and legacy `listing`, `plaintext`, `xmp`, `menu`, `dir` and `center`. `plaintext` is a block with monospace, preserved whitespace in both HTML and XHTML; HTML parsing treats everything after its start tag as text. Author `font-size`, `line-height`, and `vertical-align` declarations override these defaults. Inline ancestor background colors paint behind flattened text runs; transparent nested inline backgrounds preserve the ancestor color. Legacy attributes cover `align` on paragraphs and headings, `hr` customization, `br clear`, and whitespace-preserving soft wrapping with `pre wrap`.
- Default margins for paragraphs, headings, block quotes, preformatted blocks and horizontal rules follow the writing mode. An `address` has italic text without a default margin. HTML4, HTML5 and XHTML vertical fixtures match references with explicit physical margins in both vertical directions. At WPT revision `078ddfbdf`, all five `hr` reftests and both `br` reftests match pixel for pixel with scripts enabled on the test pages.
- At WPT revision `078ddfbdf`, the paragraph and horizontal-rule interface checks pass, the horizontal-rule style and overflow fixtures pass 20/20 assertions, and `headings-styles.html` passes 561/561. The two additional bidi line-break references match pixel for pixel with scripts enabled.
- Overlong inline text stays aligned to the inline start, including wrapped bidi isolates. At WPT revision `078ddfbdf`, `bdi-neutral-wrapped.html` matches its reference pixel for pixel.
- `search` and `hgroup` use `HTMLElement` with UA defaults of `display: block` and `unicode-bidi: isolate`.
- `font` hints work in all modes. In HTML4 and XHTML Transitional/Frameset, `basefont` supplies document-order defaults for layout and for the color, font family and font size returned by `getComputedStyle()`. Updates to connected elements take effect on subsequent reads.
- `title` tooltips (hover, Shift+F1; Escape dismisses), including embedded documents.
- `q` and CSS generated quotes use Unicode CLDR 48.2 locale delimiters, including script and region variants, with English quotation marks as the fallback. German for Switzerland and Liechtenstein keeps the established guillemets. At WPT revision `078ddfbdf`, all 46 quote reftests match pixel for pixel, including the first-letter and first-line cases.
- `blink` alternates about every 500 ms (dump keeps the visible phase).
- `marquee` has an inline-block viewport with forced overflow clipping and supports legacy size, spacing, and color attributes. Its default width fills the containing block, while the clipped contents contribute no min-content width. GTK pages animate marquees in the main document, live embedded browsing contexts, and retained scriptless previews for `scroll`, `slide`, and `alternate` in all four directions. `start()` and `stop()` resume and freeze playback in live documents. Visual geometry and hit testing follow the moving contents while offset geometry and surrounding layout stay fixed. Scroll and slide endpoints follow Firefox and Chromium.
- `wbr` is an optional break point. The pinned WPT reference matches pixel for pixel with Ahem loaded.
- The legacy `nobr` element suppresses soft wrapping across its inline descendants; author `white-space` rules can restore wrapping.
- `noscript` fallback with `--no-scripting` in the GTK browser and the dump tool, and in sandboxed iframes without script permission. The GTK flag applies to every tab and descendant in that instance.

### Interactive elements

#### `details` / `summary`
- Click and keyboard activation, named groups, `open`/`name`, `toggle` events (`ToggleEvent`), `::details-content`.
- `display: contents` on `details` and `summary` removes their boxes while keeping their inline content in flow.
- A direct fragment navigation or initial URL fragment opens closed `details` ancestors before scrolling in live documents. Targets within the first `summary` preserve that disclosure’s state.
- Live fragment navigation also reveals `hidden=until-found` ancestors. It dispatches a trusted, bubbling `beforematch` event before clearing each attribute, in order from the target outward. A handler that removes the element or changes its hidden state stops that reveal. Containers in the `until-found` state keep their own box while their contents are skipped. `HTMLElement.hidden` reflects the `until-found` state.
- CSSOM exposes the live style of `::details-content` and its generated `::before` and `::after` boxes, including the visibility change when `open` changes.
- Layout queries can measure descendants of skipped disclosure content, including nested closed disclosures. The measured descendants remain excluded from painting, hit testing and the surrounding layout. The pinned `closed-details-layout-apis.tentative.html` passes, and fixed-size and scrolled geometry probes match Chromium.

#### `dialog`
- `show`/`showModal`/`close`/`requestClose`, `closedBy`, `beforetoggle`/`toggle`, modal top layer and backdrop, `method=dialog`, autofocus and focus restoration. Both opening methods dismiss auto and hint popovers above the dialog's flat-tree popover ancestor before focusing the dialog. Manual popovers remain open. The restoration target is captured before popover closing handlers run. A dialog opened as a popover by its own opening event remains a popover when `showModal()` returns.
- The pinned `dialog-form-submission.html` WPT passes 7/8 assertions. Its remaining case sets `returnValue` to `undefined`, then calls `form.submit()` without a submitter and expects an empty string. The current form submission algorithm supplies a null result with no submitter, and closing the dialog preserves its existing value in that case. Web IDL converts the assigned value to the string `"undefined"`. Donnatella preserves that string, while Chromium and Firefox return an empty string in the same probe. [HTML form submission](https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#form-submission-algorithm) · [Dialog closing](https://html.spec.whatwg.org/multipage/interactive-elements.html#close-the-dialog) · [Web IDL](https://webidl.spec.whatwg.org/#idl-DOMString) · [WHATWG issue 13462](https://github.com/whatwg/html/issues/13462)
- Open: scroll-aware fixed positioning and continuous animation across dump renders.

### Links and navigation

- `target`/`base target`, named tabs, `rel=noopener|noreferrer`, sandbox navigation rules, scripted `click()`.
- `download`: Save As, `referrerpolicy`, sandbox `allow-downloads`; buffered, 64 MiB cap. No streaming or resume; attachment handling only for links with `download`.
- Links are in Tab order with `tabindex`.
- Alt+Shift access keys activate commands in the focused live document, including live child documents. Links, labels and form controls use trusted click activation, and options pick or toggle selection with trusted `input` and `change` events when selectedness changes. `accessKeyLabel` exposes the first single-character token. Assignment does not check keyboard-layout availability or assign alternate shortcuts for collisions. Activation prefers the first eligible element in shadow-including tree order and checks flat-tree focus restrictions such as hidden and inert ancestors; CSS visibility is checked when focusing a control. A fieldset legend delegates to the first control or command in its fieldset in tree order, including controls nested inside the legend. Static child previews remain open.
- Fragments (`:target`, legacy named anchors, Back/Forward) work at top level and in child documents.
- Top-level same-document fragment changes from links, the address bar, and script dispatch `hashchange`. Browser history traversal dispatches `popstate` before `hashchange` when the fragment changes.
- Top-level `pushState` and `replaceState` update the address and store structured state without a fetch or fragment event. `history.back()`, `forward()` and `go()` traverse the same history as the toolbar. Entries from the current document restore state without rebuilding the page. Traversal from another document can reload the backing resource of a rewritten URL and restore its state.
- Top-level `location.reload()` and `history.go(0)` revalidate HTTP(S) GET documents and preserve the current history entry on a same-URL response.
- Tab history entries restore horizontal and vertical offsets for the viewport and in-page CSS scroll regions on traversal and reload. `history.scrollRestoration` selects automatic or manual restoration per tab entry. Live regions keep their element identity. On a fresh render, saved regions match by element ID or DOM path and clamp to the available scroll range. Scripted scrolling during a fresh destination render takes precedence.
- Open: `javascript:` URLs, scripted targets in deeper nested contexts, retrying region restoration for content added after the destination layout, a back-forward cache for full document state, scripted reload of POST or non-network documents, and blob URLs. Tabs opened from a sandbox require `allow-popups-to-escape-sandbox`.

### Images

- `picture`, `srcset`, `sizes` (including `auto`), density, `currentSrc`, `decode()`, legacy `align`/`hspace`/`vspace`/`border`, `loading=lazy` (tabs, live frames and live nested object/embed documents). Reflected HTML `img.src` and `input.src`, selected image requests and image preloads use the node document's encoding when parsing URL queries. This also applies to selected `srcset` and picture sources. URL paths and fragments use UTF-8.
- Empty or unparseable image sources complete with an asynchronous error without making a request. An unconfigured image stays silent, and a detached lazy image with a failed source waits for connection. Images attached directly under `html` participate in layout and viewport-based lazy loading.
- An image with no configured source or alternate text has zero intrinsic size. Authored CSS and HTML dimensions still size its box.
- Baseline-aligned inline images use the containing block's font and line height for the line strut in standards mode, including empty-source and successfully loaded images whose own font and line height differ. In quirks and limited-quirks modes, an image-only line uses the image margin box. Text on the same line supplies its own baseline. Eight geometry checks match Chromium and Firefox, and all six pinned image-fallback WPT assertions pass.
- Replacing a configured image source rejects outstanding `decode()` promises for the superseded request, including changes before the decode microtask. Reassigning the same source preserves those promises. A decode checks the frame's live connection before binding to an image request and before settling it.
- Image requests decode the body even on an HTTP error status. A supported image still paints, and live image elements dispatch `load`. An invalid image body remains a load failure.
- Image and picture source selection supports the tentative two-dimensional `contain`/`cover` sizes syntax and paired width and height descriptors. Lazy `sizes=auto` selection uses the CSS content box and computed `object-fit`.
- HTML images, including `picture` sources, paint `object-fit` and `object-position` inside the content box. Natural-size fitting uses density-adjusted dimensions, and positioning supports lengths, percentages, and physical edge offsets.
- External SVG images use the fitted rectangle as their viewport, with optional natural dimensions, `viewBox`, and `preserveAspectRatio`. Nonrepeating SVG element backgrounds draw into their resolved background tiles.
- Markup and dynamic `link rel=preload as=image` use `imagesrcset`, `imagesizes`, `media`, and `type` to select one image. Live links dispatch load or error and share the decoded resource cache with ordinary image requests. Other `preload` and `modulepreload` links also fire `load`, or `error` for a stylesheet that cannot be fetched; of those, only stylesheets are fetched early.
- Final HTTP `Link` response fields preload images in top-level GTK documents, live embedded documents, retained static previews, and dump renders or script runs with `--fetch`. Responsive candidates use the receiving document’s initial viewport and device pixel ratio and share its ordinary image cache. Opaque sandboxed frames and previews send no referrer on image requests.
- Live iframe documents expose a device pixel ratio derived from the iframe element’s CSS zoom. Live and static iframe descendants use that ratio and their unzoomed viewport dimensions for responsive image selection and preloads.
- Open: general CSS zoom on other elements and fully zoom-aware iframe borders and padding. HTTP Link preloads from 103 Early Hints, preloads with explicit integrity/referrer attributes, Resource Timing entries, fitting other replaced elements, `decoding` and `fetchPriority` scheduling, lazy loading in static embedded previews, and the full asynchronous request lifecycle.
- The headless dump loads images eagerly.

### Scrolling

- `overflow` on the root element, or else on the HTML `body`, is taken as the viewport's: that box does not clip its contents, so a popup positioned past the end of a short page is shown. The value itself is not applied to the viewport, which always scrolls when the page is larger (`overflow: hidden` on `body` does not stop scrolling).
- `scrollTop`/`Left`, `scrollTo`/`By`, `scrollIntoView` (instant), GTK wheel scrolling of CSS scrollports in the top-level document and in presented live iframes, including nested iframes. The wheel moves eligible CSS ancestors in each axis before a viewport. At an iframe boundary the search resumes at the embedding element in its parent document. An iframe with `scrolling=no` can still scroll internal CSS boxes and passes unused movement to the enclosing view. A discrete tick that moves an iframe viewport keeps that axis in the viewport until the next tick. Surface-unit wheel input can pass any unused part of the delta to the embedding document. Scroll ranges use the padding edge inside the scrollport border.
- `overscroll-behavior` supports the physical and logical axes. GTK wheel input stops chaining on the axis contained by `contain` or `none`, including at hidden and zero-range CSS scrollports. Live iframe viewport containment comes from the child document’s root element. The embedding iframe and an ordinary body box do not set the viewport policy. Mixed-axis overflow still uses the existing `clip` to `hidden` normalization.
- Open: smooth scrolling, scroll snap, scroll margins/padding, overscroll containment for keyboard scrolling, overscroll affordances, cross-document wheel gesture latching, CSS scrollbar controls, negative offsets for reversed scroll origins, wheel events from native input, and CSS wheel scrolling in static child previews. Offset geometry stays layout-relative.

### Forms-related display elements

- `output` (value/defaultValue/reset, `htmlFor`, `labels`); native reset works from reconstructed page state.
- `progress` and `meter` default to native appearance with 10em and 5em inline sizes respectively, and a 1em block size. The fill runs from inline start towards inline end in horizontal, vertical, and sideways writing modes. Both honor `appearance: none`. The 20 pinned WPT gauge comparisons cover native orientation, sizing, and appearance changes. Indeterminate progress pulses along its inline axis in the selected GTK tab, including in embedded documents. GTK's reduced-motion and animation settings retain a static indicator, as does headless rendering.
- GTK exposes top-level `progress` and `meter` as read-only accessible ranges, including HTML labels, ARIA names and descriptions, and live value updates. Indeterminate progress omits the numeric GTK properties. The proxies are view children. Visible gauges in presented frames, iframes, and embedded HTML documents appear under named document groups, including nested groups. Position and visibility follow child viewport and CSS overflow clipping. Embedded documents with no visible gauges have no group in this gauge-specific accessibility view.
- `datalist`, `optgroup` (with `legend`), `option`.
- `fieldset`/`legend`: border gap, `align`, `justify-self`. Signed block-axis margins constrain legend centering and reserve space using its margin box. The rendered legend uses blockified layout while keeping its computed `display` and its outer border box in CSSOM, including for `display: ruby`. A legend with an internal ruby display still groups its descendant ruby bases and annotations after blockification. The three pinned legend display fixtures pass 105/105 assertions with an extended debug harness timeout. The legend display reftest still differs on the ruby rows. Exact annotation metrics and reserved line height for duplicate ruby text remain incomplete. HTML4 and XHTML Transitional/Frameset support bottom and side-border legends. Side legends remain unrotated and reserve available fieldset content width; exceptionally wide legends can overflow. Flex fieldsets use their specified flex base before min/max constraints and redistribute free space after min/max clamping. Wrapping and automatic-height columns use the constrained hypothetical item size. The pinned horizontal XHTML fieldset reftest improved from AE 535 to 369 (threshold 328), with differences confined to the text-plus-fieldset and fractional-growth rows; its vertical counterpart improved from AE 362 to 82. Unsupported vertical content, advanced overflow, and full stacking of positioned legend descendants remain open. A grid fieldset accepts `grid-template` on its content and stretches automatic rows within a definite height. The pinned grid-template propagation reference matches pixel for pixel.

- Horizontal flex, inline-flex, grid and inline-grid fieldsets format their content in an anonymous flex or grid box whether a legend renders or not. A rendered legend sits over the border. The pinned `flex-legend-float-abspos.html` passes all four assertions, including changes to legend eligibility.
- Vertical and sideways block, flex, inline-flex, grid, and inline-grid fieldsets place their rendered legend on the logical block-start border. A grid fieldset sets aside that space for the legend while sizing and placing its anonymous grid in the remaining content box. Its default inline minimum includes the grid columns and their gaps. A flexible fieldset gives the anonymous inner flex container the remaining block space and retains the legend outside the flex item list. A no-wrap flex row’s default inline minimum includes its items and gaps. Basic Latin legend text wraps to its available inline size, subject to its intrinsic minimum. Legend alignment and the border cutout follow the physical axes, and the default fieldset minimum applies to its inline size. The pinned `fieldset-vertical.html` matches pixel for pixel. The vertical and sideways flex matrix matches Chromium and Firefox across all 128 layout cases and all 96 automatic-size cases.
- In positioned block fieldsets and horizontal flex and grid fieldsets, absolute descendants in the content use the padding edges after allowing for the rendered legend. Absolute descendants inside the legend itself use the outer fieldset's padding edges unless another ancestor establishes their containing block. The rendered legend and its descendants stay outside the content scrollport. The content padding edges determine scroll ranges, clipping, and hit testing. Block, flex, and grid fieldsets include trailing padding in the in-flow scroll extent even without a rendered legend. Grid fieldsets include definite item widths, their min/max constraints and outer edges in the default min-content width. Explicit fieldset minimums can override the default. The pinned `legend-abspos-containing-block.tentative.html` passes 5/5 assertions, and `fieldset-overflow-cssomview.html` passes 1/1. Zero-level absolute and contained fixed descendants of a rendered legend paint above ordinary fieldset content when the legend path has no intervening clip or stacking boundary. The ordinary legend content keeps its paint phase. The pinned `absolute-fixed-in-legend.html` and `fieldset-containing-block.html` match pixel for pixel; the latter exercises a fixed descendant clipped by an inverted fieldset. With relative stylesheets loaded, the pinned static fieldset sweep passes 33/36 references, up from 32/36 before vertical legend placement. Firefox also differs from the three remaining references, `fieldset-painting-order.html`, `legend-display-rendering.html`, and `legend-tall.html`, at 800 × 600.

### Canvas

- 2D: rects, paths, clipping, transforms, state, opacity, text (Pango), linear/radial/conic gradients, `drawImage` (canvas, decoded HTML and SVG images, and ImageBitmap), `ImageData` (sRGB 8-bit), `toDataURL`/`toBlob` (PNG, JPEG), origin tainting.
- `createPattern()` snapshots a canvas, decoded HTML or SVG image, or ImageBitmap and supports two-axis, single-axis and nonrepeating fills and strokes, including text. `CanvasPattern.setTransform()` accepts a 2D matrix dictionary. Painting honors global alpha and image smoothing. Unclean sources taint their destination when painted.
- `createImageBitmap()` captures canvases, decoded HTML and SVG images, ImageData and other ImageBitmaps, and decodes raster Blobs by their contents. It supports signed cropping with transparent padding, resizing and vertical flipping. Bitmap promises settle in a later task. `close()` clears the bitmap dimensions and prevents further drawing or pattern creation. Existing patterns retain their snapshots, and origin cleanliness is preserved through bitmap copies and Canvas 2D operations. Resizing a decoded SVG preserves vector detail. SVG images without natural dimensions use the requested width and height as the source viewport. Window `structuredClone()` copies clean ImageBitmaps or moves them when listed for transfer, detaching the sender. Frame `postMessage()` also copies or moves ImageBitmaps into the receiving window realm. Both APIs reject tainted and detached ImageBitmaps. Embedded color profile and EXIF orientation options and ImageBitmap worker messaging remain unsupported.
- The focused pinned ImageBitmap group passes 23/24 assertions, including all four OffscreenCanvas crops entirely outside the source. The SVG resize reftest matches pixel for pixel. The scripted SVG resize test still expects different pixels for its rectangular artwork at different quality settings, which Firefox also fails. All 60 pinned Canvas pattern, compositing, and reset assertions pass, including failed and zero-sized SVG image sources.
- Window `OffscreenCanvas` supports a 2D context with independent backing pixels and the same per-document allocation budget as HTML canvas. Assigning either dimension resets pixels and drawing state while retaining the context object. Offscreen canvases can source `drawImage()`, `createPattern()`, and `createImageBitmap()`. Its 2D context supports opaque backing with `alpha: false`. `transferToImageBitmap()` preserves drawing state while replacing the pixels and retaining their origin provenance in the result. `convertToBlob()` snapshots a clean bitmap, encodes PNG or JPEG asynchronously, and falls back to PNG for other types. Other context options and context-loss events remain unsupported.
- `HTMLCanvasElement.transferControlToOffscreen()` supports main-thread placeholders before a DOM canvas acquires a context. The placeholder publishes pixels and intrinsic dimensions on rendering updates. Its width and height content attributes remain independent of the offscreen bitmap. CSS sizing, Canvas image sources, and HTML canvas exports use the published frame, including origin taint. Same-agent `structuredClone()` can transfer a context-free OffscreenCanvas, including its placeholder link and queued frame. The sender is detached, and the recipient retains the bitmap dimensions and backing. Cross-window messaging and worker transfers for OffscreenCanvas remain unsupported.
- Missing: WebGL, video image sources, Blob streams, CORS-enabled readback, float16/wide color, CSS Color 4 gradient interpolation.
- Partial: font serialization and CSS-inherited font settings; hanging/ideographic baselines are approximated.

## Forms and interaction

### Form controls

Supported:

- Text-like inputs, password (masked, real value submitted), textarea (separate live and default values, `rows`/`cols`, `maxLength`/`minLength`, `textLength`, reflected `required`/`readOnly`, `wrap=hard` for submission, overridable `wrap=off` rendering without soft line breaks, `dirname`), checkbox, radio groups, reset, disabled (including fieldset descendants), readonly, labels, Tab/Shift+Tab. Rendering clears focus from a newly disabled control or its active customizable select option, and the top-level GTK view clears the corresponding native keyboard target. The first legend’s controls remain eligible when their fieldset is disabled.
- Both `form.reset()` and activation of a reset control fire a trusted, bubbling, cancelable `Event` on the form before restoring defaults. Canceling the event preserves live values. The event does not cross a shadow boundary.
- Checkbox and radio checkedness is independent of the `checked` attribute and resets to the current default. Scripted clicks, dispatched mouse clicks, and direct native pointer and keyboard activation expose updated state during listeners, restore it if canceled, and fire trusted `input` then `change` on successful activation. Native activation works in tabs and live child documents. Checkbox indeterminate state is exposed in the DOM, selectors and painting. Radio groups follow form-owner changes from ID edits, insertion, and disconnection.
- `:default` matches the first submit button owned by each form in tree order, checkboxes and radios with a `checked` attribute, and options with a `selected` attribute. The selector tracks owner and attribute changes.
- Scripted label activation forwards clicks to its current associated control and respects cancellation, disabled state, and interactive descendants. Calling `focus()` on a label without its own focus target forwards to its associated control. Primary mouse activation dispatches trusted press and release events on the label or its hit descendants in top-level pages and live frames. A label with its own focus target receives focus on an uncanceled press. After the label click, the browser focuses the currently associated control before dispatching its trusted click, with checkbox and radio pre-activation and cancellation. Interactive descendants retain their own activation. Holding the pointer down on a label in the top-level document or a live frame also matches its associated control against `:active`. Native label forwarding preserves the click’s PointerEvent interface, trust, pointer type and ID, click count, client coordinates, and modifier keys. Five pinned label WPT fixtures pass 55/55 assertions in GTK. Native interaction probes also pass in HTML 4.01 and XHTML Transitional. Full pointer streams, capture, and device contact tracking remain open.
- Textarea intrinsic dimensions use `cols` and `rows` with the active font and line height. CSS padding, border and box sizing determine the outer dimensions, and painted text is clipped to the content box.
- Input and textarea hints honor `::placeholder` color, opacity, font and background-color styling. CSSOM exposes the computed pseudo-element style. Other placeholder typesetting overrides remain open.
- Text selection: `selectionStart/End/Direction`, `select()`, `setSelectionRange()`, `setRangeText()` (UTF-16 offsets). Email inputs support selecting their rendered text while their range APIs remain unavailable. In top-level and live child documents, Left/Right and Shift+Left/Right move by extended grapheme clusters in logical order. Backspace and Delete remove a whole cluster from a collapsed selection. Caret and highlight painting, click placement, Home/End with optional Shift, and Ctrl+A are supported.
- Ctrl+C, Ctrl+X, and Ctrl+V use the system plain-text clipboard for focused text controls in the top-level document and live frames. Clipboard events and editing events can cancel the default action. Password selections cannot be copied or cut, and a paste is discarded if its document or control loses focus.
- Email inputs expose international domains as ASCII in `value`, validation, and form submission. Native editing keeps the entered text and reports `badInput` when a user-entered domain cannot be converted.
- Numeric, range and temporal inputs: step validation, `valueAsNumber`, `valueAsDate`, `stepUp()`/`stepDown()`. Range follows writing mode and direction, with click, drag and keys. Its datalist draws tick marks for enabled numeric values within the bounds that match the step, including after list or option changes. Native pickers for date, month, week, time, datetime-local and color (including Display P3 and `alpha`; the preview is sRGB).
- Select: native chooser (single and multiple), live `options`/`selectedOptions`, `add`/`remove`/indexed writes, cross-document adoption of inserted options and optgroups, rich option markup and `selectedcontent` parsing and mirroring. The selected option label honors `text-transform`. A `size="0"` single-select displays and submits its first option on initialization and when changed from a list size; the `size` content attribute still reflects as `0`. Firefox differs on live changes from a list size, leaving the selection empty.
- Datalist: prefix-matched popup (keyboard and pointer) in top-level and live child documents, including nested objects and embeds. `input.list` and `datalist.options` are exposed.
- File inputs: native chooser, `FileList`, `File` reads, `C:\fakepath\` value; script-built `DataTransfer` lists. File inputs with a split selector button remain in the Tab order of embedded documents.
- `input[type=hidden]` stays non-rendered under author display rules; the generic `[hidden]` presentation can be overridden by author CSS.
- Image submit buttons with image sizing and `alt` fallback. Native and dispatched mouse clicks on a rendered image select coordinates relative to its content box, including clicks on its padding or border. Form submission and `FormData(form, submitter)` expose the selected coordinates. Implicit keyboard submission in top-level and live child documents dispatches a trusted `PointerEvent` to the default button and uses the image’s selected coordinates. Legacy `align`, `hspace`, `vspace` and `border` apply only while the input is an image button.
- `showPicker()` for temporal, color, file, datalist and select (needs user activation; origin checks apply).

Gaps:

- Native pointer dragging selects textarea and single-line text input contents in the top-level page and live embedded documents. Dragging beyond a scrollable text edge autoscrolls the field while preserving the anchor and selection direction. Dragging beyond the outer viewport scrolls the page while retaining the original control, including controls in live embedded documents. A drag across the original live frame’s viewport edge inside the page scrolls that frame, including nested frames, when the frame permits scrolling.
- Up and Down move the textarea caret by visual line, including wrapping, and retain its horizontal position through subsequent vertical moves. Home and End move to the current visual line's edges. At a shared soft-wrap offset, End and vertical movement keep the caret on the intended visual line and expose the exact UTF-16 selection endpoint. Shift extends selection with these keys, including in read-only textareas. GTK smoke tests cover the top-level page and direct and nested iframes.
- Static child previews lack selection. Editing an explicit selection that splits a surrogate pair yields U+FFFD. Clipboard support is limited to native keyboard editing and plain text.
- `appearance: base-select` (also `base`) renders in-page listboxes for selects with a display size above one. Options, optgroups, legends and separators participate in layout with their own CSS boxes. Group and option labels, rich option descendants, scrollports, and the `::checkmark` pseudo-element are supported. Direct pointer activation changes live selection and dispatches `input` and `change`. Disabled choices are skipped, and appearance changes preserve option identity and selection.
- In-page customizable listboxes focus the first enabled selected option or first enabled option when entered by Tab. Arrow, Home, End, Page Up, Page Down, and typeahead move option focus and scroll it into view. Enter or Space toggles the focused option and fires trusted selection events. Static embedded previews use native controls.
- Single-select dropdowns with base appearance on both the select and `::picker(select)` show a CSS-styled anchored top-layer picker with live option content. The trigger can render an authored button and `selectedcontent`, and `::picker-icon` styles its indicator. Click, `showPicker()`, and Space, Enter or the arrow keys on the focused select open the picker. Options can be chosen with a click or Space/Enter, and Escape, Tab and clicks outside dismiss the picker. Showing a dialog or an unrelated automatic popover also dismisses it, and a manual popover can coexist with it. The GTK chooser is the fallback when the picker pseudo-element does not opt in. Advanced positioning, filtering, and customizable multiple dropdowns remain open.
- HTML5 `<select>` parsing follows the current standard, so four tentative WPT cases expecting `<input>` to stay inside a select fail.
- Native `DataTransfer` drag-and-drop remains open.
- Activation does not propagate between browsing contexts.

### Submission and validation

Supported:

- GET and POST (URL-encoded, multipart, plain text), externally associated controls, `formtarget`/`target`/`base target`, new and named tabs, named iframes and objects. Top-level forms can submit to a connected named iframe before its first paint.
- Without a default button, implicit submission runs only from a form’s sole blocking input. This includes forms in shadow trees and inputs associated through `form`. Search textareas can activate a default button. Enter inserts a newline in a search textarea when the form has no default button.
- Scripted submissions from distinct forms retain separate planned navigations, including to named sibling frames. The top-level page sends the latest queued request for each existing target. A later submission of the same form replaces its pending navigation, as defined by the current HTML Standard. The older `form-double-submit-multiple-targets.html` WPT expects each target of a single form to navigate and fails under per-form replacement.
- URL-encoded submissions use the first encoding in `accept-charset`, else the document's (UTF-16 pages send UTF-8), with numeric character references for unmappable characters; multipart and plain text are UTF-8. In the CLI dump tool only `GET` submissions into a named frame navigate.
- Form `action` and submitter `formAction` use the document encoding for the action URL query in both reflection and submission. POST still serializes the body using its selected submission encoding. At WPT revision `078ddfbdf`, the six scoped legacy form URL assertions and the GTK POST action encoding fixture pass.
- Native activation and `requestSubmit()` dispatch a trusted `SubmitEvent` with a read-only `submitter`. Direct `submit()` bypasses that event. The constructor, `method=dialog`, `FormData` and the `formdata` event are supported. Native and scripted submissions dispatch `formdata` before reading the method and closing a dialog. Detaching the form during that event aborts the submission. Changing a submitter’s form owner during either event keeps the original form and the submitter’s active overrides. The entry list reflects ownership when it is constructed.
- Submissions use the selected `accept-charset` or document encoding, including the encoding name in hidden `_charset_` controls. HTML4 and XHTML accept comma-separated encoding lists. `new FormData(form)` uses UTF-8 for `_charset_`.
- `form.elements`, `document.forms`, `labels`, `RadioNodeList`, named access; form ownership set by the parser survives table foster placement and moves.
- Constraint validation: required, custom errors, email/URL type, user-edited text length, number and date/time ranges, step, `pattern`; `checkValidity()`, `reportValidity()`, `invalid` events, `:in-range`/`:out-of-range` and validity selectors. Interactive validation focuses an uncanceled invalid control and shows a browser prompt in top-level and live embedded documents. Queued embedded prompts are discarded if later script changes make their document snapshot stale; unrelated document changes can also suppress a queued prompt.

Gaps:

- `FormData` cannot preserve unpaired UTF-16 surrogates.
- The pinned `SubmitEvent.window.js` passes 6/7 assertions. Trusted submit events stay inside their shadow tree under the published algorithm. The remaining test expects composed dispatch from the [WHATWG reference-target proposal](https://github.com/whatwg/html/pull/10995).
- In GTK, the full pinned `form-submission-algorithm.html` passes 14/14 with an extended harness timeout for the debug build. The two navigation-cancellation cases and the two reassociation cases also pass as pairs under the default timeout.
- POST is sent over HTTP/1.x only. A GET into an embedded target may be re-fetched on relayout.

### Shadow DOM, commands and related DOM APIs

Supported:

- Shadow DOM: declarative roots, `attachShadow`, named and manual slots, `slotchange`, flat-tree rendering, `:host`, `:host()`, `::slotted()`, event retargeting and `composedPath()`.
- `moveBefore()`, `DOMParser`, `XMLSerializer`, XML creation APIs.
- `ToggleEvent`; button `command`/`commandForElement` with dialog and popover commands; dialog autofocus, focus delegation and focus restoration.
- HTML popover state, `:popover-open`, top-layer painting, show/hide/toggle methods, and button and input invokers. Auto and hint popovers support Escape and outside-click dismissal. Manual popovers stay open until explicitly closed.

Gaps:

- Shadow styling: no linked stylesheets or `@import` in shadow trees, `:host-context()` or `::part()`. Many `css-shadow` and `shadow-dom` reftests still fail.
- Commands and popover invokers are inert in embedded documents with scripting disabled. Popover anchor positioning and some stack, focus-order, and reentrant transition cases are incomplete.
- Native focus and wheel events lack typed `relatedTarget`; legacy UI event initializers are missing.
- `XMLSerializer`: no Attr nodes or legacy namespace/prefix output; quoting of attribute values follows the draft rule, which some XHTML WPT cases reject.

## Frames and embedded content

### Iframes

- HTML and XHTML child documents via `src` or `srcdoc`, with `contentWindow`, `contentDocument`, `getSVGDocument()`, origin checks, stable window proxies, `parent`/`top`/`frameElement`, and load events. Synchronous initial `about:blank` documents start in quirks mode with an `html` root containing `head` and `body`. Plain-text responses display as literal, preformatted document text. Authored `frame` and `iframe` `src` URLs use the embedding document's character encoding for query parameters, including in the reflected property.
- HTTP 204 and 205 GET responses cancel live iframe and legacy frame navigation. The existing document or initial blank remains active and the canceled navigation does not fire a frame load event.
- Images assigned by script to an iframe's initial document can load before its `srcdoc` navigation commits. Their handlers can remove or retarget the iframe.
- Scripts run in a separate global per frame, kept across resize and repaint. `sandbox` controls scripts, origin, forms, popups, downloads and top navigation. Network documents cannot load local files.
- Child interaction: links, targets, form controls and submission, file, select, datalist and picker popups, focus, keyboard and wheel scrolling, overlay scrollbars (`scrolling`), `:target` and fragments.
- `frameborder=0` (or an invalid value) removes the border; author CSS overrides.
- Legacy `align` sets float or inline vertical alignment.
- `loading=lazy` defers loading until near the viewport (nested included); eager frames load before the parent's `load`. Successive eager iframe insertions and source changes can start even when a slow previous frame has extended the adaptive repaint delay.

- Rendered nested iframes in live child documents have live browsing contexts, including `srcdoc`, sandboxed scripts and origin settings, controls, and child history. Native and scripted forms submit to the same context, live named siblings, or the immediate parent, subject to sandbox restrictions. History traversal restores POST responses without resubmission.
- Lazy nested iframe navigations resume near the viewport without delaying the containing document’s load. Script-disabled parents load their nested frames eagerly and pass their script restrictions to descendants. Same-origin ancestors can read the committed descendant documents.
- In headless script runs with `--wait`, the frame task pump runs timers in initial iframe windows, including frame windows that stay on their initial `about:blank` document.

Gaps:

- Nested iframes inside static documents use static previews. Fragment links and declarative refresh work in those previews. Embedded rendering limits are 8 levels, 128 documents and 16 million pixels, with separate static caches for document responses and images, each capped at 128 entries or 16 MiB.
- `javascript:` frame URLs remain unsupported.
- Script access to pending lazy contexts and the full asynchronous navigation lifecycle are incomplete.
- Keyboard events in children lack full release timing.

### Framesets

- HTML 4.01 and XHTML framesets, nested, with pixel, percentage and relative tracks; named targets; scripts, `contentWindow`/`contentDocument` and `frame.src` navigation as for iframes. The top-level frameset provides the alternate body when the browser uses its `noframes` fallback. The alternate body keeps the original document head and response metadata. XHTML fallback retains XML parsing and namespaces. The normal UA stylesheet hides `noframes` in HTML and XHTML, and author CSS can override its display.
- A frameset document loaded into a live frame, iframe or object uses its own viewport for track sizing and has live child windows. This also applies to framesets in `srcdoc` and to script-disabled sandboxed parents. Embedded load completion waits for the child documents, and a frameset without allocated frames can use its `noframes` body. CSSOM reports the viewport and track bounds for framesets and frames. Each divider reserves 6 CSS pixels by default. The frameset's `border` sets the gutter width and `frameborder=0` removes gutters from the set and its descendants. Tracks divide the space left after reserving all gutters. A gutter between two frames with `frameborder=0` remains blank and can still be dragged. Dragging resizes the two adjacent panes without reloading them, and adjoining `noresize` frames lock the divider.
- Script geometry reads in a live embedded window resolve the current embedding layout, including ancestor size changes in the same task. The viewport dimensions match the renderer's replaced box sizing, which still has gaps for iframe padding, borders and border-box sizing. Hidden frameset rectangles are empty, and a retained iframe window keeps its last viewport while hidden. Repainting a changed viewport dispatches a trusted `resize` event to its Window.
- Dragging a frameset divider resizes only its two adjoining tracks, keeping nonadjacent track sizes fixed. A frame with `noresize` disables dividers along its edges. A nested frame can lock an enclosing frameset divider where it shares that edge, independently of whether the edge draws a border. Per-edge `frameborder` is supported. A `frameset frameborder` overrides descendants (browser-compatibility behaviour, not HTML 4).

### Child navigation, history and window access

- Children support `location` assignment, `assign`, `replace`, `hash`, `hashchange`, `popstate`, per-context session history (including POST receipts without resubmission), `pushState`/`replaceState` with structured state.
- Scripted form submissions in direct live children can navigate the top and multiple new tabs in one event handler or timer callback. The browser checks the source document again after input handlers run. A sandboxed direct frame that allows forms can submit within its own frame.
- Live child history restores viewport and in-page CSS scroll region positions on traversal and reload for direct iframe, frame, object, and embed documents and nested live iframe, object, and embed documents. Each entry's `history.scrollRestoration` mode selects automatic or manual restoration. Live scroll regions keep element identity. Recreated documents resolve regions by verified ID or DOM path and clamp offsets to their new scroll ranges.
- `window[index]` and `frames[index]` expose the live child windows in connection order. `window.length` counts child browsing contexts in the document tree, excluding shadow-tree frames and fallback-only objects. Numeric indices participate in property reflection and stay stable across navigation of the same child.
- Cross-origin parents can navigate a child, read its `closed` and frame count, and reach its indexed child proxies. The child documents and unrelated window properties remain protected by the origin checks.
- At WPT revision `078ddfbdf`, the headless runner passes 23/23 assertions from `window-indexed-properties.html`, `window-indexed-properties-strict.html`, and `window-indexed-access-vs-named-access.html` (previously 13/23). The two inherited-base tests `base_about_blank.html` and `base_srcdoc.html` also pass in the headless runner and in the GTK browser with a minimal assertion reporter.
- `postMessage` queues trusted `MessageEvent` delivery to live child and parent windows, including across origins. It snapshots the sender origin and WindowProxy, clones the message before queuing it, and checks the requested origin and document at delivery. The scope covers primitive values, arrays, ordinary objects (including cycles), dates, and array buffers, including resizable buffers. At WPT revision `078ddfbdf` the focused same-window and iframe messaging fixtures pass 5/5 assertions in the headless runner (previously 2/5) and in GTK. A GTK loopback smoke test confirms that a frame at another port can reply and that a message aimed at the wrong origin is dropped. Cross-window messages can transfer fixed and resizable `ArrayBuffer` objects, detaching them from the sender after serializing the payload. The pinned `postMessage_crosssite.sub.htm` assertion passes in GTK between pages served on `127.0.0.1` and `localhost`.
- Scripted reload revalidates HTTP(S) GET documents in direct iframe, frame, object, and embed browsing contexts and in nested live iframe, object, and embed documents. Scripted reload also recreates live iframe `srcdoc` documents from their retained source. The current history entry retains its state.

Gaps:

- History traversal across documents does not restore script or form state.
- Scripted reload of other non-network documents and POST responses is unsupported.
- A `MessagePort` in the transfer list of `window.postMessage`, of another port's `postMessage` or of `structuredClone` is handed over: the receiver gets a new port in `event.ports` (or in place of the old one in a clone) and the sender's is of no further use. Messages wait until the receiving port is started. A port that is only mentioned inside a message sent to another window, and not found through `event.ports`, is not supported. Cloning of maps, sets, typed-array views, and other remaining platform objects are unsupported. Cross-origin `focus`/`blur`/`close` remain unsupported.
- A cross-origin child cannot write an ancestor's location.
- Window proxies keep reflected properties configurable and reject non-configurable definitions.

### Object and embed

- `object` and `embed` load HTML, XHTML, XML, SVG, plain text and raster images in the top-level and live child documents, with scripts, `contentDocument`, `getSVGDocument()`, `load`/`error` events and object fallback. Objects also have `contentWindow`. Plain-text responses preserve the text, use the response charset or BOM, and ignore apparent markup declarations.
- The committed child is visible to the parent before the child runs its document scripts. For object and embed documents, the initial `Window.name` comes from the element’s name at context creation and survives later attribute changes. At WPT revision `078ddfbdf`, all six assertions in `object-attributes.html` and `object-handler.html` pass in the GTK browser (previously three). The `embed-hidden-attribute.html` reftest also matches pixel for pixel in the browser viewport.
- Live nested objects and embeds accept pointer and keyboard input, Tab traversal of links and form controls, native pickers, GET/POST submission and their own history. `location.reload()` and `history.go(0)` revalidate HTTP(S) GET documents while preserving the current history entry, its state and the WindowProxy.
- Same-context scripted links and GET forms also work when triggered by timers. Nested links and forms can target the embedding context by its own non-reserved creation-time name, including POST. Unsandboxed nested links and GET/POST forms can navigate their immediate parent through `_parent` or the parent context’s creation-time name, including from timers. Unsandboxed links and GET/POST forms can target an existing live object or embed sibling by its creation-time name in the same containing document. Back and forward traversal restore the viewport offset of each live nested document history entry.
- Scripted link activations and form submissions triggered by native event handlers use the same parent and named sibling routing as activations triggered by timers.
- Distinct planned forms in one nested live document can navigate its own frame and a named sibling in the same script task. A batch can also navigate the top document and multiple new tabs. Each external request is checked against its source document and effective sandbox before dispatch.
- Links and GET/POST forms in deeply nested live documents follow explicit or default `_top` and `_blank` targets. Form submissions also require the inherited sandbox to permit forms. The same routing handles native activation and scripted activation from native event handlers, timers, and jobs. The browser validates the full source document path and applies the inherited sandbox policy. `allow-top-navigation-by-user-activation` requires existing transient activation in the source document. Popups from sandboxed frames require both popup permissions because sandboxed auxiliary windows are still unsupported.
- Navigation inside live nested objects and embeds can display supported raster images and plain text. Raster history entries retain the decoded response for traversal. The generated raster document places its image as a block at the viewport origin.
- `URL.createObjectURL` and `revokeObjectURL` register and revoke local Blob or File data. Live `iframe`, `object`, and `embed` sources consume these URLs with the blob’s MIME type and the creator’s origin. Revocation and document unload prevent subsequent loads. At WPT revision `078ddfbdf`, all ten assertions in the frame, object, and embed `getSVGDocument()-content-type` fixtures pass in GTK.
- `area`, `noembed` and `rp` are hidden by the default stylesheet. Mapped regions receive focus through their rendered images.
- Script geometry in top-level and live child documents uses the current loaded object image or document dimensions, including in load handlers. Its fallback children regain their geometry when the resource is replaced by fallback.
- Static iframe previews paint objects and embeds without scripts. The legacy `embed[hidden]` defaults to zero dimensions, including in CSSOM when no resource produces a box. Author CSS can override the dimensions.
- `object` and `embed` apply legacy `align`, `hspace` and `vspace` as overridable presentation hints. `object` also applies `border`.
- HTML 4 / XHTML `<object declare>` stays dormant until a fragment reference activates it. Same-document links in static iframe previews can activate declarations, including previews reached through a live nested object or embed.
- Reflected and loaded `object[data]` and `embed[src]` use the document encoding for URL queries. HTML4 and XHTML `object` resolve relative resource requests against the legacy `codebase` attribute. A nonempty legacy `classid` selects fallback for the unsupported implementation, including when `data` is present. HTML5 ignores `classid`.
- When a connected `object` changes its resource and switches from a loaded child document to an image or fallback, the former child receives `pagehide` before the new representation's load or error event. Synchronous style and layout queries leave selection to the render worker.
- In the browser, HTML4 and XHTML `object standby` can replace fallback during initial top-level object fetches and HTTP(S) object loads in child documents, including script-disabled sandboxed frames and retained static iframe previews. Later HTTP(S) source changes also show standby in live documents. Asynchronous fetches leave the page interactive and defer dependent load events.

Gaps:

- No plugins (other than the audio/video path below).
- Standalone previews rendered without a live browser worker lack standby text. `param` attributes reflect in the DOM. Runtime object references require an implementation that consumes them.
- Nested content: no POST resubmission on reload. Some navigation targets and resource types, including PDF, audio and video documents, are unsupported.
- Blob URL consumers include live frame, object, and embed resources, HTML images including picture candidates, and image-map cursors in live documents within the creating page’s same-origin contexts. Loaded HTML images retain their decoded pixels after revocation, while new loads of the revoked URL fail. Top-level blob navigation and general resource fetching remain open.

### Applets

`applet` shows its fallback (or `alt` in HTML 4 and XHTML Transitional/Frameset), applies legacy `align`, `hspace` and `vspace` as overridable presentation hints, and exposes `HTMLAppletElement`. `document.applets` returns a per-document empty `HTMLCollection`. Java execution is not supported.

### Image maps

- Image, frame, and iframe `longDesc` reflect the description URL. GTK opens these descriptions in a fresh tab from the right-click menu, the browser’s Page descriptions menu, or the page’s Menu key / Shift+F10 shortcut. Descriptions resolve in the declaring document, including in presented child frames.
- Client-side `usemap` on images (rect, circle, poly, default), hover preview, click, Tab/Enter; clicks dispatch to the matched `area` (also without `href`) and cancellation is honored; server-side `ismap` (in child documents too). HTML 4 / XHTML accept absolute and relative references to maps in the same document and also support `usemap` on image objects, with shaped links in block content. Maps in external documents remain unsupported. HTML5 uses hash-name references and ignores `usemap` on `object`.
- HTML 4 and XHTML image submit buttons can use a same-document map. Areas use the decoded image’s content box, excluding its padding and border. Clicking an area follows the map’s activation rules. Clicking outside its areas submits the button’s image coordinates. XHTML maps can be referenced by ID, including in XHTML Strict. HTML5 image button clicks retain the ordinary submit action.
- HTML 4 and XHTML map regions resolve percentage x and y coordinates against the displayed image content width and height. A percentage circle radius uses the smaller dimension. Hit testing, focus bounds, and focus painting share that geometry, including when the image size changes. HTML5 retains its floating-point list rules.
- `document.elementFromPoint()` resolves matching image-map regions using the displayed image and the current map attributes. Areas continue to have empty CSSOM rectangles. Pinned WPT (`078ddfbdf`) now passes all 66 assertions in the coordinate, shape, processing and offset fixtures, up from 24.
- Legacy maps with block content use their shaped links for hit testing and DOM focus eligibility. An active area without a hyperlink can still receive DOM focus when it has an explicit `tabindex`.
- Native mouse motion sends trusted boundary and move events to the hit region in the top-level document and live child documents, including regions without a link. Image-map cursors honor the region’s keyword or ordered image URLs with optional hotspots, including `area:hover` rules. The region inherits its default cursor from the displayed image. The pinned image-cursor WPT passes. Cursor `image-set()` and embedded hotspot metadata remain unsupported.
- Maps work in iframes, frames, objects and retained nested object/embed documents. Live nested hover previews use the leaf document's viewport, base URL and navigation restrictions. Tab and Shift+Tab reach nested map regions, with Enter dispatched to the focused region. Keyboard focus outlines follow the region's shape and are clipped to its displayed image and embedded viewports.

## Audio and video

Optional `media` feature (GStreamer, plus codec plugins): `cargo build -p donnatella-browser --features media`. Without it nothing plays.

Supported:

- Top-level document: `controls` (play/pause, seek bar), `autoplay`, `preload`, `muted`, `loop`, `source` selection, multiple players, posters.
- Script: `play()`, `pause()`, `load()` (stops playback), `canPlayType()`, `currentTime` seeking, `paused`, `duration`, `ended`, `readyState`, `seeking`, `seekable`, media events.
- `object`/`embed` with an explicit audio or video MIME type play on click.
- `source` and `track` have inline computed display by default. Their metadata remains outside the picture and media fallback layout. Media `src` on `audio`, `video` and `source` and `video poster` use the owning HTML document’s query encoding for reflection and resource selection.
- WebVTT: tracks and cue/region APIs, CORS loading, positioning, regions (with scroll-up), ruby, `::cue` and `::cue-region` from document and file styles, `:past`/`:future`. HTML `track.src` reflection and WebVTT requests use the owning document’s query encoding.

Gaps:

- Only self-contained files; the whole resource is downloaded even for metadata preload. No Media Source Extensions or streaming manifests, so YouTube and similar do not play.
- Up to four automatic loads at once per page.
- Playback and media scripting are limited to the top-level document.
- No plugin formats or autoplay for `object`/`embed`.
- No lazy poster loading or `object-fit`.
- WebVTT styling: no CSS animations or transitions, cascade layers, `@import` or resource loads, or other unlisted properties; timestamp selectors ignore fonts.
- Track requests apply the selected CORS credentials mode and SameSite cookie rules.
- Some WPT media and cue visual reftests still fail.

## Scripting

### Script loading and execution

Supported: classic scripts (including HTML4 `language` and `for`/`event` rules, `nomodule` skipping), deferred and async scripts, ES modules with `import.meta.url` and dynamic `import()`, dynamically inserted scripts, `document.currentScript`, `load`/`error` and `readystatechange` events, and inert scripts in fragments and `DOMParser` documents. `HTMLScriptElement.supports()` recognizes `classic`, `module`, and `importmap`. Uncaught errors are reported per script and callback, with stack traces, without stopping the page.

- `document.write()` and `writeln()` convert all arguments in order and parse them as one string. `writeln()` adds a newline. In GTK and `donnatella-dump`, writes during HTML parsing feed the active parser at its insertion point and preserve partial tokens across calls. Parser-blocking external scripts encountered during a write wait until the caller returns. Parser-driven mutation observers run before the next blocking script.
- External classic scripts use the byte order mark, the response's `Content-Type` charset, the script element's `charset` at preparation, then the document encoding. GTK caches the response bytes and charset so each script can decode a shared URL with a different fallback encoding. External JavaScript module source text uses UTF-8. Reflected HTML `script.src` and classic or module entry requests use the document encoding when parsing URL queries. Paths, fragments and imported module specifiers use UTF-8. At WPT revision `078ddfbdf`, the three classic-script charset fixtures improve from 5/10 to 10/10, and the three module charset fixtures pass all 13 assertions.
- Dynamic imports from external classic scripts use the final response URL for same-origin and CORS-readable responses. A cross-origin no-CORS response uses `about:blank` as its base, including redirects that leave and return to the document origin. HTTP classic scripts with `crossorigin` and HTTP modules use CORS-aware loading in GTK and the dump tool. Classic scripts support anonymous and credentialed CORS. Module requests currently use anonymous CORS, including dependencies. GTK speculatively fetches classic scripts without `crossorigin` and same-origin module entry points, with separate fetch modes. At WPT revision `078ddfbdf`, `dynamic-import/alpha/base-url.sub.html` passes all 8 assertions. Cross-origin error reporting still uses conservative document-wide muting.
- Inline import maps register in document order, including maps added by script. Import resolution and `import.meta.resolve()` use normalized URLs, the most specific matching scope and prefix, and null or invalid addresses block resolution. Later maps preserve existing rules and already-resolved specifiers. External import maps fire a script error event without a fetch. Import-map integrity metadata and full parse-error event reporting remain open.
- External module elements and imports share one module record per requested URL in their realm. Relative imports and `import.meta.url` use the final response URL after redirects. Two different request URLs that redirect to the same response retain separate records.
- Fetched JavaScript modules require a JavaScript MIME type for HTTP and data responses. Direct file and byte-only embedder loads can proceed without a type header. An ASCII case-insensitive `type=module` match requires the keyword without surrounding whitespace. The GTK script cache honors explicit `no-store` and `no-cache` directives so an import can retry a response that failed MIME validation.
- `document.open()` clears and reuses the HTML document and its window, detaches old nodes with one child-list mutation record, and clears listeners and handlers on the replaced tree and window. Without an insertion point, a write can implicitly open a stream. External and module scripts suppress these destructive writes while they run. `document.close()` supplies EOF to a script-created parser, then the document advances through `interactive`, `DOMContentLoaded`, `complete`, and `load`. These operations also work on detached HTML documents. Load waiting for arbitrary subresources, navigation and unload cancellation, full cross-realm entry-document URL and history updates, and the three-argument popup overload remain incomplete.
- In the browser, async scripts run between `DOMContentLoaded` and `load`, after the first full paint, not as each one arrives. External loading is synchronous.
- Markup and stylesheets are painted before scripts run, even with a script pending in `<head>`, so content may show before a script changes it.
- Script fetch-policy attributes, full module-graph scheduling, JSON/CSS module attributes and top-level await across the load boundary are not supported.
- A script that never returns stops its page responding.
- After `DOMContentLoaded` the browser runs timers, inserted scripts and async scripts in slices of about 100 ms and paints in between.
- String handlers passed to `setTimeout()` and `setInterval()` run as classic scripts in the timer window, with the initiating script’s base URL. Function timers pass optional callback arguments and use their timer window’s `WindowProxy` as the receiver. Both kinds share the cancellation queue and use Web IDL signed-long conversion for delays and cancellation IDs. Timer string compilation uses the JS host policy hook. CSP and Trusted Types enforcement and credential inheritance for timer dynamic imports remain open.
- Detached iframe windows expose inert timer methods to callers with the same origin as the last document. After argument conversion, timer creation returns zero without scheduling a callback. Cross-origin access remains restricted.
- Uncaught timer exceptions dispatch cancelable window `ErrorEvent`s and invoke legacy `onerror`. Ordinary function timers report in the callback’s realm. Unmuted events currently use the reporting document’s URL and zero line and column numbers. Opaque classic script loads conservatively mute timer details across the document’s realm agent. Bound and proxy callbacks use muted reporting in the timer window until their defining realms can be resolved.
- Scripts may nest 5,000 calls.
- `donnatella-dump --run-scripts` also answers requests, for up to 5 s, before it renders.

### Events and user input

The browser keeps each page's script engine and live document until navigation. Clicks, form submits, `input`/`change`, focus events and `load` reach listeners and handler attributes; events propagate through capture and bubble phases and can be canceled. Timers keep running in the order they are due (script changes repaint at most four times a second, less often on pages that are slow to paint).

- Native pointer input dispatches `click`; top-level and live child content also receive `mousemove`, `mouseover`, `mouseout`, `mouseenter` and `mouseleave`. Primary mouse presses and releases on enabled buttons, submit, reset and image inputs, checkboxes and radios dispatch trusted `mousedown` and `mouseup` in top-level pages and live frames. Focus follows an uncanceled press, and activation waits for release over the same control. Canceling the press suppresses its focus default while the release and click remain independent. `dblclick` and `contextmenu` remain open. CSS hover matches the indicated elements and their flat-tree ancestors through the nearest top-layer element. The pinned `hover-002.html` and `hover-toplayer-001.html` fixtures pass all five assertions.
- Primary mouse input on text fields and textareas dispatches a trusted press before focus and caret placement. Canceling the press suppresses its focus and selection defaults while allowing subsequent mouseup and click. On same-document release, mouseup follows the hit target and a click follows the shared ancestor of press and release. Selection remains bound to the original field throughout the drag. Focused WPT selection and input-type fixtures pass 52/52 assertions, and native probes cover top-level, direct-frame, and nested-frame controls. Releasing a press from a live frame over an ancestor page, sibling frame, or descendant frame dispatches mouseup and, if the pressed text control remains eligible, click on the initiating document’s root. This follows Chromium, including when the press was canceled. Client coordinates are projected into the initiating document and can lie outside its viewport.
- `keydown`/`keyup` reach scripts only from a focused control, for keys that edit text or have a default action. There is no `keypress` or `code`, and `altKey`/`metaKey` are always false.
- Enter in a `<textarea>` with `enterkeyhint="search"` or `type="search"` submits its form (deviation from HTML); Shift+Enter adds a line.
- `alert()` writes to the console, `confirm()` always returns `true`, and `prompt()` returns an empty string; no dialog is shown.
- Listener options `capture`, `once`, `passive` and `signal` work.
- `on…` handler attributes and properties work on elements, `document` and `window`; `window.onerror` gets uncaught errors, without line or column numbers, and cannot keep them out of the console. Once a page has run any script fetched over the network it is told only "Script error.", as the origin that answered is not known.

### Script APIs

| Area | Supported | Limits |
|---|---|---|
| Built-ins | ECMAScript via boa with legacy built-ins and `Intl`; `atob`/`btoa`, `structuredClone`, `crypto.getRandomValues`/`randomUUID`, `requestIdleCallback`, `reportError` | `TextEncoder` is UTF-8 only; a link query is written in the page's character set, a form submission always in UTF-8 |
| DOM | Interface prototype chain, attribute reflection (ARIA strings and enumerations included; ARIA element references are not), `setHTML`, `setHTMLUnsafe` and the positional and streaming `…HTML` methods with a `sanitizer` dictionary (no `Sanitizer` objects; streaming parses the text received so far again on each write), processing instruction attributes (the HTML parser still makes comments of `<?…>`), `innerText`/`outerText` from computed styles (no `::first-line` or locale casing), `elementFromPoint` (`elementsFromPoint` lists only the hit element and its ancestors), `dataset`, `classList`, `append`/`before`/`replaceWith`/`insertAdjacent*`, `MutationObserver`, `attachShadow` | Many per-tag `HTML*Element`/`SVGElement` interfaces only answer `instanceof`. The common members of `Node`, `Element` and `HTMLElement` are on their prototypes, so a script can take a getter or method from there; each node also has them as own properties, so replacing one on a prototype does not change what a plain property read returns. Called on something that is not a node, the prototype members return `undefined` where the standard throws a `TypeError` |
| Observers | `IntersectionObserver` and `ResizeObserver` with their entry interfaces, `matchMedia` | `IntersectionObserver` root bounds ignore scrolling; `ResizeObserver` reports the border box for content and padding boxes too |
| Network | `XMLHttpRequest` (`timeout`, `withCredentials`), `fetch` with `Headers`/`Request`/`Response` (redirect modes, referrer options) in top-level and live embedded HTTP(S) documents; bodies are sent and received as bytes (`arraybuffer`, `blob`, `document`, `json` and `text` response types, `overrideMimeType`, `responseXML`); cross-origin requests follow CORS (preflight, exposed headers, credentials modes, no `https` to `http`) | No `mode: 'no-cors'` responses; opaque request origins send no cookies; script networking from non-HTTP(S) documents remains unsupported; a response arrives whole, not as a stream; `XMLHttpRequest` with `sync` cannot send a `Blob`; `formData()` reads only urlencoded and multipart bodies |
| URL | `URL`, `URLSearchParams` | No IDNA or IPv4 normalization; one percent-encoding set for path, query and fragment; no `createObjectURL` |
| Messaging | `MessageChannel`, `MessagePort`, `window.postMessage` to the same window and between live parent and child windows | Cross-window messages support primitive values, arrays, ordinary objects, dates, and array buffers. Cross-window transfers support `ArrayBuffer` and `MessagePort`. Further object data types and transferables are unsupported. Port events are plain objects, not `MessageEvent` instances. No `BroadcastChannel`, `WebSocket`, `EventSource` or `Worker` |
| Animation and matrices | `Element.animate`, `DOMMatrix` | Animations finish at once; `DOMMatrix` arithmetic is approximate |
| Cancellation | `AbortController`, `AbortSignal` (`abort`, `timeout`, `any`) | An aborted `fetch` rejects but its request still completes |
| `navigator` | Firefox's shape: a `Navigator` interface with identity strings, `languages`, `sendBeacon`, `javaEnabled`, empty `plugins`/`mimeTypes`, `permissions` and `geolocation` (both always refuse) | No `serviceWorker`, `clipboard`, `mediaDevices`, `storage`, `locks`, `credentials`, `mediaSession` or `mediaCapabilities`; `sendBeacon` is same-origin text only |
| `window` | `name`, `status`, `length`, `clientInformation`, `visualViewport`, screen position and scroll limits | `open()` returns `null`; `focus`, `blur`, `close`, `stop`, `print` and move/resize do nothing; no `on…` handler properties beyond the events raised |
| `document` | Node members, `compareDocumentPosition`, `children`, `anchors`, `embeds`, body color and `dir` reflection, `lastModified`, `fonts` | `fonts` always reports loaded; `execCommand` and full screen refuse; no `evaluate` (XPath) |
| Traversal and files | `TreeWalker`, `NodeIterator`, `NodeFilter`, `FileReader`, `DOMRect`, `DOMPoint` | |
| Ranges | `Range`, `StaticRange`, `createRange`, `getSelection()`/`Selection`, `selectionchange`, `splitText`, `wholeText` | Ranges follow insertions, removals and text edits, but only the 64 most recently created ones; a script selection is not painted and page text cannot be selected with the pointer |

`customElements` supports autonomous elements and customized built-ins (`extends`/`is`): `define`, `get`, `getName`, `upgrade`, `whenDefined`, the connected, disconnected and attribute-changed callbacks (run before the DOM call returns), `:defined`, and `attachInternals` with ARIA defaults, `states`, validity and `formAssociatedCallback`. Missing: `adoptedCallback`, `:state()`, and the rest of form association (submitting the value, `form.elements`, `:disabled` and the reset and disabled callbacks); elements in a detached tree (including `innerHTML` there) upgrade only when connected or passed to `upgrade`; closed shadow roots declared in markup are not reached.

Streams (`ReadableStream` including byte sources and BYOB readers, `WritableStream`, `TransformStream`, the queuing strategies and text encoder/decoder streams) are implemented. Byte stream `tee()` reads through a default reader, and streams cannot be transferred. `Response.body` streams the text body.

Not implemented: `indexedDB`, `caches`, `cookieStore`, `crypto.subtle`, Media Source Extensions (so YouTube embeds do not play).

Layout measurements (`offset*`, `client*`, `getBoundingClientRect`, `getClientRects`, scroll properties, `window.innerWidth`/`Height`) lay the page out on demand:

- `getComputedStyle` returns read-only live values for elements and the supported box pseudo-elements. Element queries cover geometry and selected properties, with an inline-style fallback. Pseudo-element queries use their own cascade and generated-box geometry where available. Computed declarations are empty for elements outside the flat tree or inside frames without layout boxes. Property defaults and serialization remain partial.
- Computed `writing-mode` reports the cascaded keyword in lowercase and defaults to `horizontal-tb`, including on tables and supported pseudo-elements.
- Mouse, pointer and wheel events expose `x` and `y` as client-coordinate aliases. `pageX` and `pageY` include document scroll. During dispatch, `offsetX` and `offsetY` use the event target's padding edge where layout provides its box and otherwise use page coordinates. Native click offsets round to the nearest CSS pixel. Outside dispatch they use page coordinates. Transformed pointer hit testing and per-fragment offset origins remain open.
- `Element.checkVisibility()` checks for a layout box and hidden content in the flat tree, with optional opacity and CSS visibility checks. `content-visibility: hidden` skips the contents of supported block and atomic inline containers. The layout engine does not skip offscreen `content-visibility: auto` contents.
- `offsetParent` recognizes HTML `td`, `th` and `table` ancestors of static elements, including inline elements with text runs. Offsets use the selected table ancestor's padding edge and ignore scroll offsets. Layout and paint containment establish offset parents for fixed descendants and for absolute descendants, alongside positioned ancestors. Fixed elements without a containing ancestor use the viewport. Transformed offset parents, flat-tree traversal, and empty inline fragments remain open.
- `::file-selector-button` has a live computed style and a separate rendered button alongside the selected-file summary. The button honors supported font, color, background, border, padding, size and display styles. Inline-block minimum sizing, complex bidi filenames and button-specific hover remain limited.
- After two seconds of layout on one page, scripts see old results; elements added later are measured with only their ancestors, so in-flow positions are approximate.
- Images not yet loaded and webfonts not yet installed are measured without them.

## CSS, layout and painting

### CSS cascade, selectors and values

| Area | Supported | Gaps and deviations |
|---|---|---|
| Selectors | `:not()`, `:is()`, `:where()`, `:has()` with descendant, child, and sibling relations, `::before`/`::after`, `::marker`, foreground color on `::first-letter` and `::first-line` in normal inline flow, `:dir()`, `:lang()`, `:link`, `:active`, `:hover` in live GTK documents, `\|name` for no namespace; each element ranks a selector list by its most specific match | `:focus` parses but never matches in documents. The visited state only affects foreground text paint in the browser, while selector and computed-style APIs report the unvisited state. Non-color `::first-letter` and `::first-line` properties remain unsupported. |
| At-rules | `@import` (each sheet resolves against its own URL), `@media` (`not`/`only`/`and`, range syntax, `all`/`screen`, width, height, orientation, `device-*`), `@supports`, `@container` size queries, `@font-face` | No `@keyframes`/CSS animations or transitions, no `@page`. `@layer` blocks apply without layer ordering. Container query units are unsupported. |
| Custom properties | Case-sensitive names, inheritance, nested fallbacks, cycle detection; an unresolvable `var()` is invalid at computed-value time | `@property` supplies `inherits` and `initial-value` (document stylesheets only; `syntax` is not enforced). No `var()` in `@media`/`@supports` preludes, no animation of custom properties. |
| Lengths | `px`, `em`, `rem`, `ex`, `pt`, `pc`, `in`, `cm`, `mm`, `%`, `vw`/`vh`/`vmin`/`vmax` and their small, large, and dynamic variants, `calc()`/`min()`/`max()`/`clamp()` | The desktop uses one page viewport for the physical viewport units. Logical viewport units, `ch`, and `lh` are unsupported. Unitless lengths parse as px in every mode. |

- Adjacent and subsequent sibling selectors ignore intervening text and comments, including indentation between table rows.
- Logical margins and size constraints cascade against their physical equivalents and follow direction and writing mode.
- Outlines on painted boxes support width, line style, color, and positive, negative or inset offsets. Solid, dashed, dotted and double outlines follow the supported circular border radii. Relief outlines use rectangular edges. Automatic outline colors use the accent color when available. Outlines on flattened inline boxes and native automatic focus-ring shapes remain incomplete.
- `display` participates in origin ranking, so normal author declarations override normal UA defaults even when the UA selector is more specific. The UA-important `input[type=hidden]` rule preserves that input state; the generic `[hidden]` rule stays author-overridable.
- The `font` shorthand cascades a number, length, percentage or `normal` after `/` as `line-height`. Omitting it resets `line-height` to `normal`. Math functions and custom property substitution in the shorthand do not expand to this longhand. Percentage and `em` `line-height` compute to a length on the declaring element.
- In the pinned CSS2 font tests `font-029.xht` through `font-032.xht` and `font-043.xht`, Ahem's natural line height differs from the test's explicit `1em`. All five renders match pixel for pixel when the reference also specifies `1em`.

### Box model and block layout

Supported: block and inline flow, `inline-block` (shrink-to-fit), `list-item`, `display: contents`, `box-sizing`, `min`/`max-width`/`height`, `aspect-ratio`, block-in-inline (the inline element is promoted to a block), canvas background propagation from the root.

- Margins collapse between adjacent in-flow blocks, through empty blocks and across adjoining parent edges. Anonymous table cells retain their own formatting context and contain the resulting margin strut. A parent edge whose adjoining child has `clear` remains a limitation. At WPT revision `078ddfbdf`, the anonymous table-cell margin reference matches exactly, and 51 of 89 CSS2 margin-collapse references pass, up from 23.
- Percentage heights resolve against the containing block (grid area, definite flex container, definite cell). Without a definite height they are `auto`.
- Floats and `clear`: auto-width floats shrink to fit, nest, take margins and wrap when a row is full. Lines are shortened beside floats. Boxes with their own formatting context (`overflow` other than `visible`, `display: flow-root`, tables, flex and grid containers) contain their floats and stand beside outer floats, or move below when they do not fit.
- Ordinary vertical and sideways block flow places supported in-flow block children along the horizontal block axis. Orthogonal inline-blocks use those physical dimensions in horizontal lines. Basic Latin inline content wraps and rotates using the vertical inline formatter. Upright glyph layout remains limited, as do floats, positioned descendants, complex inline content, and mixed formatting contexts. A focused WPT writing-mode sweep passes 24/54 references, up from 2/54, with all prior matches retained. Six float references still fail and differ by more pixels.
- In horizontal block containers, non-normal `align-content` prevents margin collapse with children, contains floats and aligns the laid-out contents as a unit. This covers start, center, end, distribution fallbacks and safe or unsafe overflow. In horizontal tables, explicit cell `align-content` takes precedence over `vertical-align`. Vertical writing modes, fragmentation and static positioning of out-of-flow descendants inside aligned blocks remain limited.
- Images keep aspect ratio with `height: auto`; `min`/`max` sizes apply.

### Positioning, stacking and transforms

- Relative percentage insets use the definite containing dimension. With an indefinite dimension, the entire percentage-dependent inset behaves as `auto`, including mixed `calc()` lengths. Flex items use the container, grid items use their grid area, and descendants of definite horizontal table cells use the final cell content box. The focused dynamic positioning and block flex WPT cases pass 18/18 assertions. The separate inline-label flex case still fails.
- `relative`, `absolute` and `fixed` with offsets. Absolute boxes use the padding box of the nearest positioned block, including flex, grid, table and cell ancestors; `auto` margins center between offsets; opposite offsets stretch an `auto` size.
- Physical `inset` and logical `inset-block` and `inset-inline` expand to their longhands in the cascade and CSSOM. Logical edges follow the element's writing mode and direction. The four physical longhands accept unitless offsets in quirks-mode style declarations. Quirks-mode `@supports` conditions still apply standards-mode inset syntax. The CSS Tables reftests at WPT revision `078ddfbdf` pass 142/192, including the absolute-table inset reference. Legacy prefixed `horizontal-bt` mapping remains open.
- `position: sticky` is unsupported.
- Positioned inline elements do not form containing blocks.
- Block-level absolute and fixed boxes in horizontal block flow use their normal-flow cursor and the parent's inline-start edge for auto insets. Explicit insets still resolve against the positioned containing block or viewport. Inline, grid, and vertical block-flow static placement remain limited.
- At WPT revision `078ddfbdf`, this makes eight CSS table references pixel exact and gains eleven matches across CSS Position and the CSS2 `abspos` and `positioning` directories. The scripted list-marker reference matches before and after with scripts enabled. It loses its accidental match in the scripts-off sweep.
- `bottom` against an indefinite containing-block height falls back to that position.
- `position: fixed` uses the viewport at the document origin unless an ancestor with layout containment, paint containment, or a supported filter supplies the positioning area. `contain: layout`, `paint`, `content`, and `strict` establish absolute and fixed positioning areas on supported block and atomic inline boxes. Paint containment clips descendants at the rectangular padding edge, including for hit testing. Rounded clip edges, `overflow-clip-margin`, and transform-established positioning areas remain unsupported.
- At WPT revision `078ddfbdf`, all four targeted layout and paint containment positioning references match pixel for pixel. The scripts-off CSS Containment sweep improves from 228/434 to 253/434. The 15 dynamic references that lose their scripts-off match all match exactly with their scripts and required reftest event enabled.
- `z-index` (including `calc()`) sets the stack level of positioned boxes and flex or grid items, including static items. An explicit level, fixed position, opacity, a transform, clipping, layout containment or a supported filter makes a stacking context that keeps descendant levels within it. Descendants of other boxes are painted and hit-tested at their level from the context around them. At the same level, positioned block-flow siblings paint in tree order, and flex and grid items paint in order-modified tree order with out-of-flow children at order zero. Top-layer entries retain their entry order. The pinned `flexbox-items-as-stacking-contexts-001.xhtml` reference matches pixel for pixel. Full descendant interleaving across stacking contexts remains unsupported.
- 2D `transform` (`translate`, `scale`, `rotate`, `skew`, `matrix`) and `transform-origin` are **paint-time only**: geometry APIs and hit testing ignore them. No 3D or perspective. `calc()` is unsupported. Non-invertible matrices paint nothing. `getComputedStyle().transform` returns a `matrix()` string, resolving `em` against the default font size.

### Backgrounds, borders and effects

Supported: background color; one image layer (`url()`, linear and radial gradients, repeating forms) with repeat, position and size; per-side border width, style and color; `border-radius`; `opacity`; `visibility`; `overflow` clipping and scrolling; `clip-path: inset()`; `text-decoration` (underline, overline, line-through).

- Solid backgrounds support rectangular `background-clip` using `border-box`, `padding-box`, or `content-box`, including the geometry keywords in a single-layer `background` shorthand. Image layers, background origins and rounded inner clip edges remain open.
- `box-shadow` supports layered outer and inset shadows, offsets, blur, spread, current color, and circular corner radii. Blur uses a bounded mask and a Gaussian approximation. Inline fragments do not yet paint shadows.
- Logical border shorthands and longhands map to physical sides using the element's writing mode and direction. Logical and physical declarations share the cascade.
- CSS `filter: invert()` applies to the composited subtree of a block or atomic inline box and preserves alpha. Numeric and percentage amounts and lists of inversions are supported. At pinned WPT revision `078ddfbdf`, four targeted filter references match pixel for pixel, including inversion with scaling. Other filter functions, SVG filter graphs, and applying filters to fragmented inline boxes are open.
- With relative resources resolved against the fixture URL, the pinned scripts-off filter-effects sweep goes from 185/413 to 183/413. It gains two matches and loses four previously matching pairs. Three losses cover CSS animations or backdrop filters that the engine does not yet implement. The fourth, `dynamic-filter-changes-001.html`, matches pixel for pixel when served over loopback HTTP with scripts enabled.
- No multiple background layers, conic gradients, or `text-shadow`.
- Explicit radial centers and radii and gradient interpolation hints are incomplete.
- Rectangular `inset`, `outset`, `ridge`, and `groove` borders use relief shading, including the outset table edge and inset cell edges from the HTML `border` attribute. At WPT revision `078ddfbdf`, `ridge-default.html` differs from its solid-border mismatch reference as expected. `dashed`, `dotted` and `double` are drawn.
- Rounded borders are stroked as a curve only for uniform widths and equal radii.
- `clip-path: inset()` ignores `round`.
- Text decoration lines keep the originating box’s color through in-flow descendants, including descendants with a legacy `font` color or `text-decoration: none`. Nested decorations can contribute their own lines and colors. The focused pinned propagation reftests improve from 4/10 to 9/10 exact matches, and all four legacy font-color references remain exact with scripts enabled. Lines still paint across entire text runs. [CSS Text Decoration](https://drafts.csswg.org/css-text-decor-3/#text-decoration-color-property)

### Text and inline layout

Supported: `text-indent` (first line), `letter-spacing`, `word-spacing`, `text-transform`, `text-align` and `text-align-last` including justify, `white-space` including `break-spaces` and inherited inline wrapping behavior, Unicode line-break opportunities, fallback-font baseline alignment, and inline image baseline alignment with the parent font strut, including failed or empty sources.

- Horizontal text lines in standards mode use the containing block's font and line height for their minimum height and baseline. In quirks and limited-quirks modes, text controls line height and a `<br>` only adds its own height to an empty line, following Chromium's blank-line behavior. All four assertions in the pinned `blocks-ignore-line-height.html` fixture pass, up from zero. A comparison of 303 static CSS2 line-box and CSS Ruby references retains all 93 pixel-exact matches. Ten existing mismatches shrink and 25 grow, with a maximum increase of 109 pixels.

- `word-spacing` affects layout widths but is not applied to glyph painting.
- Short left-to-right words can kern across compatible inline text fragments with unchanged glyphs, cluster ownership and interior positions. The resulting advances drive both intrinsic sizing and line fitting, while paint and hit testing retain each text fragment. Spacing and inline geometry boundaries stop joining. Cross-fragment ligatures, combining clusters, bidi and vertical shaping, and preserved whitespace still use separately shaped fragments.
- Unicode break opportunities across styled runs, and some whitespace modes, are partial.
- Adjacent ordinary baseline-aligned inline blocks on a line of their own use their last in-flow baseline or their bottom margin edge. The pinned `legend-position-relative.html` reference matches pixel for pixel. Lines mixing visible text with inline blocks, parent-strut behavior, and non-baseline inline `vertical-align` values remain incomplete.
- `text-box-trim` is unsupported.
- Vertical writing modes are incomplete across block, flex, grid, table and ruby layout.

#### Bidi and directionality

- The bidi algorithm is not run over every paragraph (see below).
- HTML `dir` (`ltr`, `rtl`, `auto`), implicit auto direction on `bdi`, first-strong detection, `:dir()` and the `dir` IDL attribute. Inline elements with a valid `dir` and the `bdi` element isolate their text. `bdo` defaults to an isolated override, and `pre[dir=auto]` defaults to plaintext. Author CSS can override these defaults.
- Pango resolves paragraph bidi order for right-to-left text, RTL paragraph bases, `bdi`, inline `unicode-bidi` styles and Unicode directional controls. This positions generated `q` marks correctly across styled runs in the Arabic, Farsi, and Hebrew WPT references. Line-end reset still covers only ASCII whitespace and isolate controls.
- Block `unicode-bidi: plaintext` derives direction from each paragraph's first strong character outside isolates. The direction restarts at `br` and preserved newlines, including breaks inside a styled inline. Soft wraps retain the paragraph's direction.
- Shadow-tree directionality is not implemented.

#### Ruby

- Supported: `ruby`/`rb`/`rt`/`rp`/`rtc` (omitted end tags included), multiple annotation levels, spanning annotations, horizontal `ruby-position`, basic vertical `ruby-position` and vertical text placement in `vertical-rl`/`vertical-lr`, simple horizontal `ruby-position: inter-character` annotations as vertical inline atoms with vertical intrinsic sizing and centered short content, `display: block ruby`, `ruby-align`, `text-justify`, autohiding, `visibility: collapse`.
- The focused Ahem inter-character comparison is pixel-exact against vertical inline-blocks when short annotations are centered as specified. A nested Bopomofo geometry check verifies vertical glyph flow and placement before the next base.
- Horizontal annotation levels use `ruby-position: alternate` by default. `alternate under` starts below the base, and subsequent alternating levels switch sides after either an automatic or an explicit interlinear level. CSSOM reports the base bounds for inline ruby. The four pinned placement and parsing fixtures improve from 9/21 to 21/21 assertions. Of 113 comparable static Ruby reftests, all 40 pixel-exact matches remain exact, three existing box-generation mismatches shrink, and two grow.
- In complex XHTML ruby, `rbc` groups the bases and `rbspan` on an `rt` inside `rtc` sets how many bases it annotates. Overlapping spans on multiple levels share the same tracks and stay together on a line. Longer annotations expand their covered base tracks. A comparison of 113 pinned static CSS Ruby references retains each differing-pixel count and all 40 pixel-exact matches.
- Focused vertical Ruby fixtures pass 8/8 assertions for base and annotation geometry and `over`/`under` placement, and 24/24 assertions for a multi-column sample. Adjacent bases advance along the inline axis. Annotation margins contribute their inline and block extents. A layout test covers positive top and bottom margins and a negative top margin in `vertical-rl` and `vertical-lr`. The pinned `ruby-annotation-with-margin.html` comparison falls from 4,350 differing pixels to 500, above its 384-pixel threshold. The other 140 static references retain their pixel-difference counts.
- Explicit `ruby-overhang: spaces` (including legacy `none`) is supported for horizontal inline ruby: its annotation keeps its size while the ruby advance and max-content contribution can consume adjacent text whitespace. The ruby shifts left only by any borrowed inline-start space, avoiding overlap with following nonspace text. Adjacent ruby columns share the available advance from an intervening whitespace item. Intrinsic sizing caps the forced-break discount at one line's allowance; exact widest-line selection for breaks nested in inline wrappers remains incomplete. `auto` currently uses conservative non-overlapping placement; punctuation spacing and vertical overhang remain incomplete. Deterministic layout tests verify a 16px advance reduction without resizing the annotation, one-sided and adjacent no-collision cases, and the forced-line discount bound. On 39 pinned overhang reftests, 20 pixel-difference counts shrink, 19 remain unchanged, and none increase; 1/39 is within the pass threshold. Across all 141 pinned static Ruby references, 20 counts shrink and 121 remain unchanged, with no regressions; 50/141 are within the pass threshold.
- The full decoration model, block-induced breaks and preserved base newlines remain incomplete. Inter-character annotations fall back to `over` in vertical writing; complex and multiple inter-character annotation levels remain unverified. `ruby-align: space-around` and default expansion at Latin word separators differ from references.

#### Legacy `blink`

The browser toggles `blink` content (generated content and embedded documents included) about every 500 ms without relayout. GTK paint checks cover HTML4, HTML5, XHTML, and a live iframe, with adjacent content still visible in both phases. Headless dumps show the visible phase.

### CSS Lists

- Inside markers take part in inline layout; outside markers are placed approximately at the item's top left.
- Markers: string values, URL images, linear and centered radial gradients, basic `::marker` `content`/color/font.
- Ordered-list `start` and `reversed` set counter reset hints, and `li[value]` sets a counter value hint. CSSOM exposes the cascaded counter properties, including author overrides. Marker numbering and generated `counter()` and `counters()` use the same values. On the pinned WPT revision, the three computed counter property fixtures improved from 0/30 to 24/30 assertions. The other six require counter math. The HTML list element group passes 38/38 assertions and 23/23 reftests.
- In HTML and XHTML, `type` sets a presentational hint on `ol`, `ul`, and `li`. Numbering codes are case-sensitive and bullet keywords are ASCII case-insensitive. Author CSS overrides the hints, and `getComputedStyle().listStyleType` reports the winning style.
- HTML lists use logical inline-start padding and omit default block margins when nested. Unordered markers default to disc, circle and square at successive nesting depths.
- List items default to `text-align: match-parent`. The computed alignment resolves the parent’s logical start or end using the parent’s direction. At WPT revision `078ddfbdf`, `li-text-align.html` passes 2/2 assertions and `text-align-computed.html` passes 7/7.
- In quirks mode, list items outside a list default to inside markers. Nested lists use normal marker placement and author declarations can override the defaults. The pinned `list-style-position-quirks-mode.html` reftest matches its reference pixel for pixel.
- Definition lists keep `dt` and `dd` in block flow; `dd` descriptions receive a 40px logical start indent by default, which author margins can override.
- Quote keywords honor `quotes` and the surrounding language. `quotes: auto` uses the formatting parent (skipping `display: contents`) and resolves its content language through the flat tree, including shadow hosts and slots. Nested `q` elements use `quotes: match-parent` by default, following Firefox. Author styles can select `auto`, a custom list of quote pairs, or `none`.
- Counter styles: Latin, Greek, Roman, Armenian, Georgian; author `@counter-style` with `extends` and text-based cyclic, fixed and symbolic systems.
- Missing: math functions in counter values, non-integer counters, custom `numeric`, `alphabetic` and `additive` counter styles, the `negative`, `pad` and `speak-as` descriptors, image symbols, other gradient syntax, full generated list-item markers, full outside-marker geometry and some writing-mode cases. See the [CSS Lists plan](CSS-LISTS-PLAN.md).

WPT static suite (`tools/wpt/run_css_lists.py`, revision `078ddfbdf50e1444e3de9f3f47de93bee84e28c0`): **135/160** pixel matches with the pinned WPT assets, including the shared image fixture. Logical padding fixed `outside-marker-with-text-indent.html`. Outside markers align to the first in-flow line's baseline, including when a descendant block's `align-content` shifts that line. Scripted reftests, testharness assertions, crash tests and manual checks are excluded from this count.

### Flexbox

- `flex`/`inline-flex`: basis, grow and shrink, wrapping, min/max clamping, `justify-content`, `align-*`, `place-*`, `order`, reverse directions, gaps, `flex-flow`, RTL row flow, anonymous items.
- Vertical and sideways flex containers use the logical inline axis for rows and the block axis for columns. Wrapping, reversed directions, and percentage gaps follow those axes. An orthogonal flex box with automatic physical width sizes it from its item or line extents. Orthogonal item intrinsic sizing and mixed writing-mode baselines remain incomplete. At WPT revision `078ddfbdf`, the focused flex writing-mode suite improves from 4/22 to 16/22 exact matches. All previous matches remain. The already-failing mixed-mode case `flexbox-writing-mode-012.html` has more differing pixels.
- Block flex containers resolve `width: min-content`, `max-content`, and `fit-content` through the shared block width calculation, including box sizing, margins and width limits.
- Absolutely positioned direct children use the flex content box and sole-item alignment for static positions on axes with two `auto` insets. Explicit insets use the positioned containing block. Static alignment supports reversed directions and vertical writing modes.
- Static cross-axis placement honors `safe` and `unsafe` self-alignment. Explicit safe alignment limits overflow using the positioned containing block when its writing mode is parallel to the flex container's.
- Flex rows with automatic height count their items' padding and borders once. At WPT revision `078ddfbdf`, `table-cell-width-0.html` now matches pixel for pixel at an 800px viewport. The preceding intrinsic flex width fix had reduced the difference from 106,823 to 36,520 pixels.
- The block flex width change brings the pinned headless reftest sweep from 482/959 to 483/959. `intrinsic-size/col-wrap-017.html` matches pixel for pixel and all previous passes remain.
- Incomplete: `flex-basis: content`, percentage margins, automatic overflow alignment in static positions, some nested-flex cases, and intrinsic size contributions in wrapping rows, columns and vertical writing modes.
- `justify-content: start`/`end` ignore reversed directions.

### Grid and subgrid

- `grid`/`inline-grid`: template tracks (lengths, percentages, `auto`, `fr`, `minmax`, min/max-content, `repeat` with `auto-fill`/`auto-fit`), auto tracks and flow (dense included), named lines and areas, spans, negative lines, gaps (and `grid-*gap` aliases), alignment, `grid-template` and the equivalent explicit `grid` shorthand forms, including named-area templates. Definite grid heights stretch automatic rows with `align-content: normal` or `stretch`.
- Vertical and sideways grids keep columns on the inline axis and rows on the block axis. Track sizes, gaps, named areas, and item alignment follow these axes, including opposite starting edges for RTL and reversed block flow. Orthogonal inline-grid boxes use the physical width of their rows. Vertical grid justification maps left and right to line edges, uses the item direction for self-start and self-end, and honors safe inline overflow alignment. Vertical subgrid and the full range of orthogonal intrinsic contributions remain incomplete.
- A stretched horizontal table without captions passes both auto dimensions to table layout so its cells share the used size. Grid item stretching respects content-box min/max height. The pinned `min-max-size-table-content-box.html` reference matches pixel for pixel.
- Horizontal right-to-left grids place columns from inline-start and distinguish physical `left` and `right` from logical `start`, `end`, `self-start`, and `self-end`. Safe inline item alignment falls back to inline-start on overflow, including in grid fieldsets. All 15 placement probes match Chrome and Firefox. A sweep of 325 static grid references improves from 196 to 197 pixel-exact matches with `grid-item-direction-rtl-001.html` passing. The existing `grid-justify-baseline-001.html` mismatch grows by 118 pixels. In the focused subgrid checks, `writing-directions-001.html` improves from 5,122 to 562 differing pixels and the out-of-flow `writing-directions-003.html` mismatch grows from 2,505 to 2,793 pixels.
- Direct `::before` and `::after` generated boxes participate as grid items with their own placement. At WPT revision `078ddfbdf`, the scripted `grid-placement-using-named-grid-lines-007.html` comparison improves from 90,000 differing pixels to a pixel-exact match.
- Subgrid: inherits fixed, `auto`, `fr` and implicit parent tracks, contributes to their sizing, handles its own gaps, margins, borders and padding, and inherits line names.
- Inline CSSOM validates and expands `grid-template` into its three longhands. It serializes the shorthand when the longhands can be represented together and respects their priorities. `CSS.supports()` uses the same template parser. Seven pinned template shorthand and subgrid parsing fixtures pass all 213 assertions.
- Missing: absolute positioning in grid areas, subgrid with a different writing direction from its parent, baseline alignment, `grid` shorthand auto-flow forms, `display: grid-lanes`, used-value serialization for subgrid, inline CSSOM handling of the full `grid` shorthand, and layout-time substitution for a variable standing in for an entire template.
- Incomplete: intrinsic track sizing and dense-packing edge cases. Percentages are not re-resolved after track sizing.
- `justify-content: start` on `auto` columns still stretches them like the default.

### Tables

Supported:

- CSS table display types with anonymous boxes, `inline-table`, automatic and `fixed` layout, `<col>`/`<colgroup>` widths, `colspan`, `rowspan` (bounded by row group; `0` spans to its end), header/footer group ordering. In explicitly sized automatic tables, single-column definite length cell widths are allocated before unconstrained columns when the constraints fit; column hints take precedence. Fixed layout divides definite first-row cell widths across spanned columns, includes padding and borders in content-box percentage hints, and gives explicit column widths precedence. Positive definite trailing column widths extend the grid beyond the cells present in a row; separate borders also add their spacing. Intrinsically sized tables honor definite column minimum and maximum widths while preserving cell min-content widths. Collapsed tables ignore used padding. Collapsed winning outer borders are shared between the table and the cells they touch. Tables with `width: auto` or `max-content` use automatic column sizing. In fixed mode `width: min-content` uses definite first-row and column widths. Table `width: fit-content` clamps available width to intrinsic bounds in automatic layout. Horizontal fixed tables shrink to their column and first-row hints, including first-row intrinsic content in auto and percentage tracks, subject to available space, caption minimums and width limits. This matches Chromium in the tested shrink-to-fit cases. Firefox fills the available width in those fixed-table cases.
- `border-collapse` with per-segment conflict resolution, joins and relief shading; collapsed inline-table borders paint over cell backgrounds. HTML tables in HTML4, HTML5 and XHTML default to separate borders with 2px spacing. The default is author-overridable and does not apply to elements using only CSS table display. Collapsed tables retain the computed spacing but use no gutters. `empty-cells` and RTL column order also work. Top and bottom captions from `caption-side` sit outside the grid border and background. HTML4 and XHTML Transitional/Frameset `caption align=left/right` reserve side space in the table wrapper. Relative horizontal percentage offsets on those side captions use the wrapper width.
- Fixed-layout table widths honor `box-sizing`. For a content-box width, table padding and winning outer borders add to the grid width, while intercell spacing is included in the width. The two pinned horizontal outer collapsed-border overflow references match pixel for pixel, including RTL.
- Absolutely positioned tables with automatic widths cap the available width at the containing block's width before applying intrinsic sizing. Explicit widths and intrinsic minimums can still overflow. The cap matches Chromium and the pinned negative-inset table reftests. Firefox allows the negative inset to increase the available width.
- In explicitly sized horizontal automatic tables, definite column minimums can grow the grid past its preferred width. A definite column maximum limits a definite column width hint, and a percentage maximum caps a percentage column width hint. Column width hints preserve cell minimums.
- In horizontal automatic and fixed tables, column and column-group calculations that combine a nonzero length with a percentage act as automatic width hints. Percentage-only calculations still contribute their percentage, and definite column minimums still apply in automatic layout.
- Horizontal fixed tables include definite column minimums in the grid width floor and constrain matching column or first-row width assignments. Columns with only a minimum still take an equal share of automatic track space. A percentage maximum caps a percentage column width. Explicit positive trailing width hints extend the fixed grid. Percentage column minimums are ignored, including mixed length-percentage minimums, as specified by CSS Tables. Chromium applies the tested fixed minimum and percentage maximum rules. Firefox ignores those limits in fixed mode and applies plain percentage minimums in automatic layout.
- In horizontal automatic layout, percentage widths on columns and nonspanning cells can increase the used width of a width-auto table. Width distribution starts from the track minimums, then resolves percentage targets, definite lengths and automatic preferred widths. Automatic tracks with originating cells take excess width in proportion to their preferred widths or equally if empty. Otherwise nonzero definite tracks take it in proportion to their preferred widths, followed by percentage tracks in proportion to their percentages.
- In horizontal automatic tables, zero or small definite cell widths preserve the cell's intrinsic minimum. Definite content-box widths include the cell's padding and borders in the preferred track width, using the winning half-borders for collapsed edges.
- In automatic tables, an inline-block with a definite width contributes its outer width to the cell's minimum and preferred widths. Its sizing accounts for `box-sizing`, definite width limits, padding, borders and margins.
- In horizontal automatic tables, spanning cells contribute their minimum and preferred outer widths to the columns they cover, accounting for gutters within the span. A spanning minimum grows length-constrained columns toward their preferred widths in proportion to the available room before distributing any remaining deficit to auto columns. Visible cells use the reduced column offsets after a column collapses, while contents of spanning cells are laid out before clipping. At WPT revision `078ddfbdf`, the GTK `col-span-limits.html` test passes all five assertions (previously three).
- `vertical-align` including baseline; percentage row, group and cell heights in definite tables. Horizontal table height distribution accounts for `box-sizing`, with border spacing inside the content box and outer borders and padding included only in the border box. Non-replaced cell children with vertical overflow set to `auto` or `scroll` and a percentage height that resolves against the cell contribute their minimum height during row sizing. Their percentage then resolves against the final cell height. Replaced children resolve percentage widths against the used cell content width after intrinsic track measurement. A rowspan distributes extra height proportionally across unconstrained rows with nonzero measured heights. Static baseline-aligned inline tables share the first row baseline with adjacent baseline text, replaced elements and inline blocks; empty inline tables use their bottom edge.
- `vertical-rl`, `vertical-lr`, `sideways-rl` and `sideways-lr` tables with supported cell dimensions and basic row and row-group styling place rows and columns on their physical block and inline axes. Fixed layout uses the table’s definite inline size and the first row’s pixel or percentage cell inline-size hints. In automatic layout, the table’s definite inline size can shrink cell hints down to their intrinsic minimums, while cell block-size minimums can expand the table. Fixed inline tracks ignore later cell sizes and allow thick internal collapsed borders to overflow the grid. Percentages in supported cells use automatic sizing during track measurement when the table block size is indefinite. Automatic dimensions are supported for empty cells, cells with one empty block child using pixel or automatic dimensions, and cells with one loaded block-level HTML image, or one baseline inline HTML image without authored vertical alignment when both the cell and image have zero line height, using automatic or pixel dimensions; these children must have no margins, padding or borders. The image cases use the default middle alignment. Cells with parallel normal-flow block children use their widest intrinsic inline contribution for column sizing. They lay out supported inline text and child edges at the assigned inline size before sizing rows. Empty block children also participate in synthesized block-end baseline alignment. A cell occupying one row with one empty block child can align a synthesized block-end baseline through `vertical-align: baseline` or `align-content: baseline`. Other cells require a definite pixel block size and an inline size that is either a pixel length or a percentage in fixed layout. Separate and collapsed borders support LTR and RTL; collapsed borders resolve table, row-group, row and cell edges through the border conflict grid. Spans grow existing tracks proportionally when needed; row spans apply in row and cell order and column spans apply shortest first with same-length constraints combined. Collapsed span interiors suppress crossing borders; all-zero spanned rows grow the last row while all-zero spanned columns divide space evenly. Spacing, cell box sizing and inline-table bounds follow those axes. Cell contents retain the engine's existing vertical-writing limitations.
- Vertical and sideways row and row-group block sizes set track minimums. Percentages resolve against the row budget of a definite table. Groups distribute additional space to automatic rows before growing constrained tracks, and row/group backgrounds use their physical areas and clip to originating cells. Relative offsets move supported rows and groups without changing track sizes. Collapsed borders use the unshifted grid boundaries.
- In vertical and sideways tables, expanded column and column-group spans follow the table's inline direction. CSS column height and logical inline size supply track hints. Automatic layout uses group defaults for otherwise automatic columns and distributes definite length and percentage hints on the inline axis. Fixed layout uses explicit column hints before first-row cell hints. Column backgrounds use the physical track area for image positioning and paint through their originating cells.
- Relative top and bottom captions use the table wrapper as their containing block. Their offsets move the caption and its contents while keeping the original space in flow. In the definite block axis, percentage offsets use the wrapper size including captions, as in Firefox. Chromium uses the grid size for those percentages.
- In horizontal tables, the largest outer minimum inline size of the top and bottom captions sets a lower bound on the grid width. Auto and fixed table layout distribute the added space to columns after accounting for grid borders, padding and spacing. A table without rows uses the same caption floor. Orthogonal captions in horizontal tables lay out supported vertical text and inline blocks along their own inline axis. They honor intrinsic heights such as `height: min-content` and reserve that height above or below the grid. Vertical inline-blocks with text use a synthesized baseline. The pinned caption fixture improves from 9/13 to 13/13 assertions. All three cyclic-caption assertions still pass. The static CSS and HTML table results remain 143/192 and 35/37, and the scripted caption-side border reference remains pixel-exact.
- In vertical and sideways tables, `caption-side:top` and `caption-side:bottom` place captions at block start and block end. The caption's minimum inline size can expand the table grid, while its block size adds to the wrapper. Captions with supported inline content wrap using their own writing mode, and horizontal captions retain horizontal block formatting. Table backgrounds and borders remain on the grid when the wrapper also includes captions. Visible caption overflow paints above the grid.
- Table, group, column, row and cell background layers (colors, images, gradients). Missing grid cells let the table background show through, per the CSS Tables missing-cell painting rules.
- Simple table cells in `vertical-rl` and `vertical-lr` lay out basic Latin letters and digits under `text-orientation: mixed`. Their inline tracks account for breakable spaces and nonbreaking spaces, then wrap the text at the assigned inline size. Wrapped lines advance along the physical block axis and use their first in-flow line’s baseline for alignment. Cells with supported ordinary parallel blocks use the first such line inside those blocks. Basic inline formatting preserves each run’s font, color, solid background and text decoration, and explicit line breaks are honored. Inline backgrounds cover the font box without its leading. Loaded baseline-aligned inline images and empty inline blocks with pixel or automatic dimensions can wrap together with supported text. The formatter keeps their physical dimensions and artwork, centers them on the central baseline in mixed vertical modes, and synthesizes their alphabetic baseline from the line-under edge in sideways modes. Fixed-size horizontal inline blocks retain the orientation of their content. Parallel inline blocks containing ordinary empty blocks retain their vertical child flow and use their intrinsic dimensions when their sizes are automatic. Simple Latin sideways cells use the alphabetic baseline. `sideways-lr` rotates glyphs counterclockwise and reverses the inline axis relative to `sideways-rl` for the same direction.
- Outlines paint around visible table row groups without changing grid geometry. Row groups use a rectangular outline in both horizontal and vertical table layout.
- HTML `table bordercolor` supplies the color for all four border sides. Author CSS can override individual sides or use a border shorthand. CSSOM exposes the computed side colors and their `border-color` shorthand.
- CSSOM exposes the computed border widths and styles of tables and cells before collapsed-border conflict resolution. Client geometry still follows the winning half-border.
- Normal-flow blocks resolve intrinsic width keywords. A `min-content` wrapper includes the margins and intrinsic minimum width of an enclosed automatic table, including definite-width blocks inside anonymous table cells. An automatic table's cell minimums take precedence over a smaller preferred or maximum width. HTML table elements use border-box sizing by default. On the supported vertical table path, definite table sizes can grow the tracks independently in both axes, and a smaller inline-size limit preserves the intrinsic cell sizes.
- `visibility: collapse` on rows, columns and groups. Vertical and sideways tables also compact their visible track offsets after measuring the complete grid. Their spanning cells retain the original inline layout and clip to the remaining physical cell box. Automatic layout honors definite cell inline minimums before compaction, including padding and borders. Vertical and sideways automatic layout also applies definite cell inline maximums. Collapsed borders follow the compacted grid. Hidden HTML table rows, columns and their groups retain their table display roles and default to collapsed visibility. Hidden tables, captions and cells default to `display: none`.
- HTML hints: `cellpadding`, `cellspacing`, `border`, `frame`, `rules`, `width`, `height`, `align`, `valign`, `bgcolor`. Table and cell `width` hints ignore zero, while column `width` and table `height` accept zero. Row and row-group `height` hints apply independently of display and remain author-overridable. The `cellspacing` hint uses HTML nonnegative-integer parsing and is inherited as `border-spacing`, including in non-rendered subtrees. The `cellpadding` hint uses the same integer rules and cascades independently on each padding side of associated cells. The `bgcolor` hint uses HTML legacy color parsing on tables, row groups, rows and cells. It participates in the cascade with author background declarations and is visible through computed style. Table `border` uses HTML nonnegative-integer parsing, defaults invalid values to 1px, and supplies outset table and inset cell edges through the CSS cascade. Recognized `rules` values use collapsed borders: `groups` draws row- and column-group boundaries, `rows` draws row boundaries, `cols` draws column boundaries, and `all` draws both. Author CSS can override the hints. With `border-collapse: separate`, `rules=cols` and `rules=all` retain their cell borders; row and group rules do not paint lines.
- On tables, row groups, rows and cells, the `background` hint resolves image URLs against the document base using the document encoding. It paints on the element's table background layer and is visible through computed `background-image`. Author background shorthands and longhands can override it.
- `valign` applies to cells, rows and row groups, using ASCII case-insensitive keywords. HTML4 and legacy XHTML also use the first column and its group as fallbacks for cells without a row or cell alignment.
- `align` on cells, rows and row groups aligns text and block descendants with a definite width and non-auto margins. Legacy column and group hints use the first column of a spanning cell. Cells support `nowrap`, including the fixed-width quirks exception.

- HTML4 and XHTML Transitional/Frameset tables support `align=char`, `char`, and pixel or percentage `charoff`, including inherited table, column-group, column, row-group, row, and cell hints. Automatic layout sizes single-column and spanning aligned cells from their combined measured prefixes and suffixes. The implicit column axis includes each cell’s own padding and borders. Explicit offsets start at the cell’s corresponding content edge.
- In HTML documents, direct `form` children of tables, row groups and rows are hidden by a user-agent important display rule. Controls in table cells can still belong to these forms. In XHTML documents the forms use the regular display cascade.

Other vertical tables still place rows and columns on horizontal-table axes; automatic cell dimensions with upright or mixed-script text, positioned inline descendants, inline-blocks with nested vertical text or unsupported block formatting, unavailable images, other replaced content, nested block formatting or unsupported child box styling, complex vertical and legacy side captions, row/group transforms, stacking contexts and alignment outside the supported simple-cell cases are not yet supported on the vertical path. Collapsed-border painting extends a wider opaque solid stem across the two narrower solid branches at a T-junction. Remaining layout gaps include other collapsed-border joins and conflicting colors at crossings, some collapsed gradient geometry, complex spans covering collapsed tracks on both axes, mixed row-height constraints, alignment involving mixed-script text and nested-table baselines in vertical tables, and inline-table baselines with positioned inline content or descendants, non-baseline alignment or ruby content. Auto-layout distribution of competing hints, percentage spans and mixed length-percentage cell widths, and some spanning or percentage intrinsic-size constraints remain unsupported. Legacy side-caption percentages use the available containing width. Cyclic sizing against the final wrapper remains open. Character alignment uses shaped positions within individual text runs; bidirectional ordering across runs, shaping across formatting boundaries, independent nested alignment hints, character-alignment intrinsic sizing with fixed track constraints, percentage offsets, breakable minimum widths, offsets smaller than the prefix, nested tables, non-text inline content and percentage cell edges, and locale decimal conventions beyond the supported common languages remain limited.

- Horizontal `width`, `min-width` and `max-width` accept `fit-content(<length-percentage>)` on blocks and tables. Auto table cells include fit-content width bounds in their intrinsic track contributions. The argument sets a margin-box limit between the intrinsic minimum and preferred sizes. Used percentages resolve against the containing block. During intrinsic measurement, a cyclic limit on the minimum resolves against zero and a cyclic limit on the maximum uses the max-content bound. All 20 pinned fit-content function reftests and all five table-cell minimum assertions pass. Fit-content bounds on fixed-layout cell widths, replaced elements and the vertical table path remain open.

#### Table DOM

- CSSOM validates and serializes `border-collapse`, `border-spacing`, `caption-side`, `empty-cells` and `table-layout`. Computed values account for inheritance, and computed border spacing uses absolute lengths. At WPT revision `078ddfbdf`, the 15 table-property parsing and computed-value fixtures improve from 17/40 to 40/40 assertions. The CSS and HTML table reftest results remain 143/192 and 35/37.
- Table, row-group, row and cell interfaces expose their members on the corresponding prototypes. Live `rows`, `tBodies` and `cells` maintain collection identity, including across adoption. Row and cell edits and caption/section replacement use DOM exceptions for invalid indices and hierarchies.
- Geometry reads on newly inserted HTML rows and cells can refresh a paused layout once per cooldown so the measurements include their complete table grid. At WPT revision `078ddfbdf`, `span-limits.html` passes all six assertions with an extended GTK debug timeout.
- Some other DOM APIs return array snapshots.

#### Table accessibility

- The GTK browser exposes visible HTML tables with rows, cells, headers, names, counts, spans and explicit or group header relations.
- With GTK 4.24.0, column headers appear as fillers over AT-SPI. Automatic header association and screen-reader navigation are not verified, and the rest of the page has no comparable coverage.

### Fonts and webfonts

- `@font-face` `url()` sources are downloaded to `~/.cache/donnatella/fonts/` and registered with fontconfig; files with bad magic bytes are rejected.
- WOFF1 is decoded internally; WOFF2 needs the system `woff2_decompress` tool, otherwise the raw file is registered and works only if freetype supports it.
- A `font-family` alias that differs from the font's internal name does not match.
- `local()` sources and `unicode-range` are ignored.

### Images and inline SVG

- A GIF the decoder rejects becomes a transparent bitmap of its logical screen size.
- Inline `<svg>` is sized from `width`/`height`/`viewBox` and painted with the page's `color`, `fill`, `stroke` and `fill-rule`; full path grammar.
- The SVG rasterizer (inline and image) draws basic shapes and paths only: no text, gradients, masks or `<use>`.
- An inline SVG with only a `viewBox` fills the containing block's width; with no definite width its intrinsic width is capped at 300px.
- `oklab()`, `oklch()`, `lab()`, `lch()`, `hwb()` and `color-mix()` (mixed in `srgb`, `srgb-linear`, `oklab` or `oklch`) are converted to sRGB; out-of-gamut channels are clipped.

### Scrolling and large pages

- Content wider than the viewport scrolls horizontally; layout stays at the visible width and painting is capped at 16384px wide.
- Very tall pages are clipped at the cairo/GDK surface limits.

## Networking, storage and security

### Networking

Supported: HTTP/0.9, 1.0, 1.1 and HTTP/2; TLS (rustls); redirects; `data:` and `file:` URLs; `gzip`/`deflate` decoding; connection reuse (HTTP/2 shared per origin, HTTP/1.1 kept alive); a private on-disk HTTP cache (RFC 9111) with `max-age`, `Expires`, `Age`, `no-store`, `no-cache`, `Vary` and `ETag`/`Last-Modified` revalidation.

- HTTP/3 (QUIC) exists in the network library but page loading never uses it.
- No brotli. woff2 fonts need the system `woff2_decompress` tool or a FreeType with woff2 support.
- Cache: no heuristic freshness, `stale-while-revalidate` or range requests; only one `Vary` variant per URL.
- `Referer` follows `strict-origin-when-cross-origin`; `Referrer-Policy` is not read. `Accept-Language` is `en-US,en;q=0.9`. No `Sec-Fetch-*` or `Upgrade-Insecure-Requests`.
- Proxies: HTTP (absolute-form requests for `http:`, `CONNECT` tunnels for `https:`, Basic proxy authentication) and SOCKS5 (the proxy resolves names; user name and password authentication). Chosen in Preferences: the environment's `http_proxy`, `https_proxy`, `all_proxy` and `no_proxy` (the default; `donnatella-dump` reads them too), none, or one proxy for both schemes with a list of hosts to reach directly. Loopback hosts are never proxied. Not supported: proxies reached over TLS, SOCKS4, proxy auto-configuration (PAC/WPAD), Digest/NTLM/Negotiate proxy authentication, and a prompt when a proxy answers 407. `no_proxy` networks are IPv4 only. The proxy password is stored unencrypted in the profile.
- No HTTP authentication.

### Storage

- Cookies (Domain, Path, Expires, Max-Age, Secure, HttpOnly) and per-origin `localStorage` persist in `~/.local/share/donnatella/donnatella.sqlite`; `sessionStorage` is in memory only.
- Cookies retain `SameSite=Strict|Lax|None`. Missing, unknown and pre-migration values use Lax. Sites include the scheme and registrable domain. Strict cookies require a same-site request. Lax also permits cross-site top-level GETs. Cross-site subresources can send and set only `SameSite=None; Secure` cookies over HTTPS, subject to credentials mode. Redirects retain cross-site status. The HTTP cache separates responses by cookie eligibility. There is no recent-cookie POST grace period.
- **New private window** or `--private` starts a separate browser process. Its tabs share an in-memory cookie jar and Web Storage, a separate connection pool and a temporary font directory. The HTTP disk cache and visited-link tracking are disabled. Private font sessions use locked directories under the per-user cache. Normal exit removes the session. The next launch reclaims abandoned directories without touching live sessions. Without an XDG cache or home directory, cleanup of the temporary fallback is limited to normal exit. Preferences, deliberately saved bookmarks and downloads persist. Each new private window starts a fresh session.

### Security

In place:

- `HttpOnly` cookies are invisible to scripts, which cannot replace or delete them or read `Set-Cookie`.
- Cookies with control characters are refused. A `Domain` on the Public Suffix List is refused, or limited to the host when it is the request host. The list is compiled in (`psl` crate) and updates only with a rebuild.
- Only pages loaded from disk may load `file:` stylesheets, background images, fonts, scripts, images and frames. HTTP redirects to `file:` are refused.
- A `GET` form submission with a filled password field is refused.
- Script requests use same-origin and CORS checks, including preflight and redirect checks. Modules and text tracks use their own CORS modes. Images, image preloads and media respect anonymous and credentialed `crossorigin` modes. Image caches separate request modes and responsive selections. CORS-authorized images remain readable in canvas. Network fonts use anonymous CORS and decoded font keys include the initiating origin.
- HSTS uses a profile-local SQLite host table. HTTPS responses set or clear `max-age` and `includeSubDomains`. HTTP responses and cached responses cannot refresh the policy. Profile open removes expired entries when SQLite is available for writes. HSTS updates and plaintext dispatch share a profile lock across processes. HTTP/2 checks queued plaintext frames again at socket write. Lookup errors or a newly active policy stop plaintext requests. HSTS persistence errors are logged separately from completed HTTP responses. Upgrades precede mixed-content checks, cache lookup and network access, including redirect hops. Private windows keep their own in-memory HSTS database.
- The built-in HSTS preload list covers exact hosts and flagged subdomains in every profile. Regenerate the bundled Chromium data using `crates/donnatella-net/preload/update.py` and rebuild to refresh it.
- TLS uses the system certificate authorities for TCP and QUIC, including `SSL_CERT_FILE` and `SSL_CERT_DIR` overrides. An empty trust store fails closed.
- HTTPS documents upgrade ordinary HTTP image and media requests to DNS hosts and block other insecure HTTP subresources, including redirects. Responsive images remain blockable. Loopback addresses and localhost names are exempt. Top-level HTTP navigation remains available for hosts without HSTS.
- Enforced `Content-Security-Policy` response fields and head meta policies intersect. The parser applies head policies to the initial document as a whole, including earlier markup. Source checks include `default-src`, script and style elements and attributes, images, fonts, media, connections, frames, objects, base URLs and form destinations. The network client rechecks typed requests on redirects, including the submitting document’s `form-action` alongside any frame or object policy. `upgrade-insecure-requests` upgrades HTTP subresources.
- Scripts and stylesheets enforce `X-Content-Type-Options: nosniff`. External classic and module scripts and linked stylesheets verify SHA-256/384/512 Subresource Integrity against response bytes using the strongest supported algorithm. Opaque responses cannot satisfy integrity metadata. Linked stylesheet requests honor `crossorigin`, with distinct cache entries for each mode and CSSOM access restricted to readable responses.
- Enforced and report-only policies generate document `securitypolicyviolation` events for source, inline and eval violations. Reports use `report-uri` or a `report-to` group in `Reporting-Endpoints`. Delivery is bounded and best effort, omits cookies, refuses redirects, and strips cross-origin paths. Persistent retries, source samples, line numbers and complete Reporting API support are absent.
- Embedded documents check every ancestor against CSP `frame-ancestors` or, when absent, `X-Frame-Options: DENY` or `SAMEORIGIN`. Meta elements cannot set embedding restrictions on their own document. Inline frames inherit their creator’s policy.

- Inline script and style elements support nonces and SHA-256/384/512 hashes. External classic and module script elements support nonce authorization, including redirects. With `strict-dynamic`, parser-inserted scripts (including `document.write`) cannot rely on host allowlists or `unsafe-inline`. Dynamically inserted scripts and imported modules must still satisfy every other enforced policy. When HTML, SVG or MathML elements connect to a document with an enforced or report-only CSP response header, their `nonce` attributes become empty. CSS selectors and DOM attribute reads still see the attribute, and the `.nonce` property retains its value. Meta-only policies leave the attribute visible.
- Response `sandbox` restricts scripts and forms and gives JavaScript realms opaque origins without site storage unless each applicable sandbox grants the corresponding permission. Restrictions propagate to nested frames. Sandboxed navigations check the target and user activation. Allowed new tabs inherit restrictions unless popup escape is granted. Sandboxed named popup targets open isolated tabs. JavaScript window creation remains unsupported.
- Trusted Types support includes `trustedTypes.createPolicy`, default conversion, branded HTML, script and script URL values, `trusted-types` and `require-trusted-types-for 'script'` enforcement on HTML parsing, document writes, script text and URLs, event attributes and string timers. Foreign-realm brands and string compilation by eval or Function under enforcement are rejected. Type metadata and support for indirect DOM operations are incomplete.

Limitations:

- CORS requests from opaque origins omit credentials.

## Browser features

- Bookmarks: a star at the end of the URL bar (or Ctrl+D) saves the current
  page, with its title as the default name, into a chosen folder; the star is
  filled when the address shown is saved. The Bookmarks menu lists saved pages
  by folder, with open, edit and remove; folders nest and can be added,
  renamed and removed (their contents move up a level). Folders cannot be
  moved or reordered. Persisted in the SQLite profile.
- Preferences (menu): the home page is the built-in one or an address the user
  gives; it opens in new tabs and from the home button. The network proxy is
  chosen there too (see Networking); a change applies to requests made after
  it is saved. Kept in the SQLite profile.
- URL bar search: input that is not an address goes to the chosen search
  engine, DuckDuckGo unless changed (Google, Bing, Yahoo, Yandex, Brave,
  Startpage, Ecosia, Mojeek, Qwant, Baidu, Naver, Yahoo! Japan, Seznam). A
  leading `?` always searches. No search suggestions and no custom engines.
- Printing (menu or Ctrl+P): prints the picture the tab shows, scaled to the
  paper width and cut into pages at blank rows where there are any. Text is
  printed as an image; there are no print style sheets (`@media print`,
  `@page`), no headers or footers, and `window.print()` does nothing.
- Find in page (menu or Ctrl+F; Enter, F3 or Ctrl+G for the next match, with
  Shift for the previous one; Escape closes): marks every place the phrase is
  painted in the tab and scrolls to the current one. Case is ignored unless
  "Match case" is set, and any white space matches any other. A phrase is
  found across inline elements and line wraps, but not across blocks. Not
  searched: text in form controls, list markers, text inside images,
  and frames and iframes. Text in a box scrolled by the page itself is
  marked where layout put it, and the box is not scrolled to show it. No
  whole-word or regular expression search.
- Tab favicons from `link rel=icon` (type, media and size considered; ICO and SVG), falling back to `/favicon.ico`. Chosen once per navigation.

## Real-site differences

Still open compared with Firefox:

| Site | Differences |
|---|---|
| General | Font metrics differ slightly |
| midnightbsd.org, justjournal.com | Only the general differences are known |
| cnn.com | No container query units; baselines of lines mixing text and inline blocks; the opening dialog appears about half a minute after opening; lead stories that are videos show an empty box without the `media` feature |
| yahoo.com | Header spacing differs even with site scripts disabled. Startup scripts can scroll after the reader has begun scrolling. |
| duckduckgo.com | The search pill and cards show their layered shadows in the saved homepage. The isolated headless run with site scripts enabled did not finish within 38 seconds. |
| bing.com | In the captured homepage, the search field now occupies its intended grid row and fits within the search bar. The live headless run still logs an inline script error. |
| mistral.ai | An absolutely positioned hero CTA can center against its flex container while keeping its explicit bottom inset. Individual `translate` and portions of the live hero rendering remain open. |
| apple.com | Carousel content positioned by its scroll-animation scripts may be missing |

Related general limits: the `font` shorthand ignores line height; `rem` outside `font-size` can assume a 16px root; `::placeholder` borders and background images are not painted; `<select>` is always 300px wide.

## Conformance testing

### Acid, CSS1 and unit tests

- [Acid tests](https://acidtests.org/): Acid 1, 2 and 3 render without crashing. Full pixel conformance for Acid 2 and 3 is not established.
- [CSS1 section 5.5](https://www.w3.org/Style/CSS/Test/CSS1/current/sec55.htm) (borders, float, clear): all 53 pages render without errors; pixels were only spot-checked.
- Unit tests: `crates/donnatella-layout/tests/` (`layout`, `floats`, `stacking`, `flex_grid_sizing`, `subgrid`, `table_*`, `inline_tables`, `transforms`), `crates/donnatella-css/tests/`, `crates/donnatella-render/tests/`.
- WPT reftests: `tools/wpt/run_reftests.sh`.
- WPT script tests: `tools/wpt/run_testharness.py`.

### Headless render performance

`tools/bench_render.py` renders the same local table-heavy, mixed-flow, positioned-box and vertical ruby pages at 900×768 with each build. It warms the executable file pages and renders each workload before measurement, rotates run order, and reports median CPU time, elapsed time, and per-process peak resident memory. Use the same build profile, machine, and CPU affinity for both builds. The JSON output retains individual samples so large changes can be distinguished from run-to-run variation.

```sh
python3 tools/bench_render.py --output /tmp/render-perf.json \
  baseline=/path/to/baseline/donnatella-dump candidate=./target/debug/donnatella-dump
```

First baseline, 2026-12-28. MidnightBSD 4.2, Intel Core i7-1260P, one logical CPU, dev binaries built with Cargo 1.99.1, seven measured runs per workload and revision. Each entry gives CPU seconds, elapsed seconds, and peak RSS in MiB.

| Workload | `65c9d77` | `adfbd87` | `fcf1fa8` |
|---|---:|---:|---:|
| Tables | 2.010 / 2.011 / 197.6 | 2.022 / 2.039 / 196.8 | 1.913 / 1.939 / 196.8 |
| Mixed flow | 1.464 / 1.465 / 164.4 | 1.474 / 1.476 / 164.4 | 1.465 / 1.467 / 164.4 |
| Positioned boxes | 1.280 / 1.286 / 137.4 | 1.272 / 1.276 / 137.4 | 1.278 / 1.280 / 137.4 |

Follow-up on 2026-12-29, with executable pages warmed for both builds on the same host and CPU. The seven-run medians use the same units and workload definitions.

| Workload | `a2a5c3d` | `84a0cc7` |
|---|---:|---:|
| Tables | 2.714 / 2.832 / 196.7 | 2.481 / 2.516 / 196.9 |
| Mixed flow | 1.697 / 1.700 / 164.2 | 1.761 / 1.765 / 164.2 |
| Positioned boxes | 1.443 / 1.454 / 137.4 | 1.518 / 1.627 / 137.5 |

An independent seven-run repeat of positioned boxes measured 2.049 and 2.056 CPU seconds, with elapsed times of 2.313 and 2.503 seconds. The CPU difference fell below 1%. The elapsed time was higher for the candidate in both runs.

A five-run follow-up against `8bcb258` with the physical viewport unit and generated grid item fixes measured CPU differences under 2% and elapsed differences under 5% on all three workloads. Peak resident memory varied by at most 0.1 MiB.

The next seven-run comparison used the same host, core, and build profile.

| Workload | `2b0e35c` | Live-site fixes |
|---|---:|---:|
| Tables | 1.796 / 1.797 / 198.2 | 1.853 / 1.873 / 198.4 |
| Mixed flow | 1.479 / 1.480 / 165.8 | 1.486 / 1.487 / 166.1 |
| Positioned boxes | 1.307 / 1.328 / 138.4 | 1.308 / 1.326 / 138.5 |

The HTML table default spacing change (`0ba2750` versus `e01f037`) measured 1.862 versus 1.804 CPU seconds for tables. The mixed-flow and positioned workloads stayed within 0.006 CPU seconds of baseline. Peak resident memory varied by at most 0.2 MiB across the seven-run medians.

The subsequent vertical-table sizing change measured CPU and elapsed time within 2% of `0ba2750` on all three workloads, with peak resident memory within 0.1 MiB.

In a seven-run comparison with the vertical-sizing build, the single-line vertical text change measured table CPU time at 1.990 seconds versus 2.143 seconds. Mixed-flow and positioned-box CPU time stayed within 2%, and peak resident memory varied by at most 0.2 MiB.

Adding wrapped vertical table text kept median CPU time within 2% of the single-line build across the same three workloads. Peak resident memory varied by at most 0.1 MiB.

The sideways-table change measured 1.787 CPU seconds for tables, 1.497 for mixed flow, and 1.312 for positioned boxes. The preceding vertical-table build measured 1.790, 1.545, and 1.320 seconds respectively. Peak resident memory medians matched within 0.1 MiB.

The legacy `basefont` computed-style change kept median CPU time within 1.1% across the same three headless workloads. Peak resident memory varied by at most 0.1 MiB.

Adding per-run formatting to vertical and sideways table cells kept median CPU time within 1.6% of the preceding sideways-table build across the three headless workloads. Peak resident memory medians matched within 0.1 MiB.

Relative to `2442795`, cascading `line-height` from `font` kept median CPU and elapsed time within 1% across the three headless workloads in seven runs. Peak resident memory medians differed by at most 0.1 MiB.

Against `aa97f3e`, the vertical table cell limits and fieldset positioning builds each kept median CPU and elapsed time within 1% across the three headless workloads in five runs. Peak resident memory medians differed by at most 0.3 MiB.

Against `b382212`, the flex and grid fieldset change kept median CPU and elapsed time within 1% of baseline across the three headless workloads in five runs. Peak resident memory medians differed by at most 0.1 MiB.

Against `09d187e`, the positioned painting change increased median table workload CPU time by 0.020 seconds and elapsed time by 0.024 seconds. The other workloads stayed within 0.006 seconds across five runs. Peak resident memory medians differed by at most 0.2 MiB.

Against the positioned painting build, aligning adjacent inline blocks increased median CPU and elapsed time by at most 0.035 seconds across the three headless workloads in five runs. Peak resident memory medians differed by at most 0.1 MiB.

In the repeat comparison against `2fd5c0e`, the containment build increased median CPU and elapsed time by less than 3% across the three headless workloads in five runs. Peak resident memory medians differed by at most 0.1 MiB.

Against `54c5410`, the combined inversion, legend margins, and frame navigation build changed median CPU and elapsed time by less than 2.5% across the three headless workloads in five runs. Peak resident memory medians differed by at most 0.2 MiB.

Resolving definite vertical inline-block sizes before layout lowered the median for a local 120-panel vertical text render from 0.405 s to 0.355 s in seven runs. The resulting image matches the prior vertical-flow build pixel for pixel. In a seven-run repeat of the three standard headless workloads, the integrated build stayed within 3% of `564f2f0` in median CPU and elapsed time. Peak resident memory medians differed by at most 0.1 MiB.

The vertical flex, text decoration, and label build against `c6110d9` took 0.015 s longer on the mixed workload and 0.052 s longer on the positioned workload in a seven-run comparison. The table workload completed 0.366 s faster. Peak resident memory medians differed by at most 0.4 MiB.

Against `f67fa00`, horizontal ruby alternation kept median CPU and elapsed time within 2% across the table, mixed, and positioned headless workloads in seven runs. Median peak resident memory differed by at most 0.1 MiB.

Against `6a9f9d5`, the iframe overscroll and adjacent frameset divider build changed median CPU time by −0.4% for tables, +0.4% for mixed layout, and +2.2% for positioned layout in seven runs. Median peak resident memory differed by at most 0.1 MiB.

Against `9520aed`, the combined physical and logical inset shorthand and relative inset sizing changes increased median CPU and elapsed time by less than 2% across all three headless workloads in seven runs. Median peak resident memory increased by at most 0.2 MiB.

Against `0105b3e`, adding Canvas patterns changed median CPU time by less than 0.4% across the three standard headless workloads in seven runs. These workloads exercise ordinary rendering without Canvas pattern painting.

Against `7d0f945`, reusing vertical ruby row layout lowered median debug CPU time from 0.164 s to 0.116 s on the 24-annotation benchmark in eleven runs. Median CPU changed by less than 1% on the other three workloads in seven runs. All per-test pixel differences stayed identical across 141 pinned static CSS Ruby references, with 49 passing, and the six focused geometry and parsing cases passed 53/53 assertions.

Three debug runs per workload comparing `a7f6f6d` and `b59628f` kept median CPU and elapsed time within 0.3% across the table, mixed flow, positioned boxes and vertical ruby renders. Peak resident memory medians changed by at most 0.1 MiB.

A GTK loopback test used four independent same-origin module entries with two dependencies each and added 150 ms to every script response. Across three debug runs per build, median completion was 2.518 s before the CORS changes, 2.965 s with speculative module loads disabled, and 2.627 s after restoring prefetch with CORS checks in `a7f6f6d`. The four entry requests started within 3 ms of one another in an independent run of that commit.

Against `05c4ed5`, horizontal ruby overhang kept median CPU and elapsed time within 1.8% across all four headless workloads in three debug runs. Median peak resident memory differed by at most 0.4 MiB.

Three debug runs per workload from `c53a73e` to `cceb615`, covering the XHTML `isindex`, form reset and base URL fixes, kept median CPU time within 1% across all four headless workloads. Median peak resident memory differed by at most 0.3 MiB.

In three debug runs per workload against `d03c808`, the detached inline stylesheet change kept median CPU and elapsed time within 1.4% across all four headless workloads. Median peak resident memory differed by less than 0.1 MiB.

A synthetic page with 72 articles and repeated split inline words measured 2.299 s of median debug CPU time before cross-fragment kerning and 2.344 s with the bounded joined-measurement cache, across three runs per build. All 141 static Ruby reference results retained the same pixel differences.

After the HTML tag audit work is complete, repeat the performance comparison with release builds and check browser startup, live page load, and interaction. Review the audited tag paths for security issues, including parsing, form submission, navigation, and embedded document boundaries.

### Web Platform Tests

`tools/wpt/run_reftests.sh WPT_ROOT DUMP_BIN OUT_DIR 800 [--run-scripts] [dirs…]` renders each `rel=match` reftest and its reference with `donnatella-dump` at the requested width and compares them with ImageMagick (5% fuzz, pass if differing pixels ≤ max(50, 0.2%)). The runner recognizes quoted and unquoted reference relations and resolves paths beginning with `/` against the WPT root. Scripts are off by default. `--run-scripts` gives both documents local file URLs, executes their scripts, and maps `/common/` support files into the checkout. Both modes map `/fonts/` and `/resources/` and skip testharness.js and `rel=mismatch` cases. Local `.xhtml` and `.xht` documents use the XML parser. Earlier runs that used the HTML parser for local XHTML files are not directly comparable. Raw output is `results.tsv` and `failures.txt` in `OUT_DIR`.

Most recent recorded score per directory. Rows were measured at different times and WPT revisions, so they are not summed. A match can be accidental when test and reference both omit an unsupported feature.

| WPT directory | Pass/total |
|---|---:|
| `css/CSS2` | 106/294 |
| `css/css-backgrounds` | 190/535 |
| `css/css-borders` | 87/210 |
| `css/css-box` | 6/7 |
| `css/css-conditional` | 54/114 |
| `css/css-display` | 47/84 |
| `css/css-flexbox` | 529/959 |
| `css/css-fonts` | 138/301 |
| `css/css-grid` (includes `subgrid` and unsupported `grid-lanes`) | 303/1465 |
| `css/css-grid/subgrid` | 39/70 |
| `css/css-images` | 185/482 |
| `css/css-lists` | 101/180 |
| `css/css-multicol` | 55/148 |
| `css/css-overflow` | 210/669 |
| `css/css-position` | 52/259 |
| `css/css-ruby` (static) | 50/141 |
| `css/css-shadow` (scripts on) | 22/69 |
| `css/css-tables` | 137/188 |
| `css/css-text` | 382/1292 |
| `css/css-ui` | 867/908 |
| `css/css-values` | 35/106 |
| `css/css-variables` | 125/179 |
| `css/css-writing-modes` | 71/214 |
| `html/rendering/non-replaced-elements/tables` (scripts on) | 40/40 |
| `shadow-dom` (scripts on) | 7/23 |

With the XML parser selected for local XHTML reftests at WPT revision `078ddfbdf`, 104/188 CSS table references matched (85/188 using the earlier HTML parser default). At the same revision, the HTML table suite matches 35/40 with scripts disabled and 40/40 under `--run-scripts`. The dynamic `bgcolor`, `border`, `cellspacing` and `rules` updates and the zero-width `col` match pixel for pixel after their scripts run.

At the same WPT revision, the table row height and percentage width fixes bring the CSS table sweep from 118/188 to 120/188. `percentage-sizing-of-table-cell-children-002.html` and `table-cell-width-0-excess-width-distribution.html` match pixel for pixel, and all previous passes remain.

`absolute-tables-008` through `absolute-tables-011` match their references pixel for pixel. The pinned script test `percentage-sizing-of-table-cell-children.html` passes all ten assertions.

Cell widths, flex cross sizes, automatic absolute table widths, and vertical cell baselines with background clipping bring the same CSS Tables sweep from 129/188 to 136/188. The HTML table sweep remains at 35/37. The cell-width and flex fixes improve the Flexbox sweep from 523/959 to 529/959. Each comparison retains all previous passes.

On `b8179e5`, the pinned HTML table rendering set matches all 37 references with the two dynamic fixtures run over loopback HTTP with scripts enabled. Both `table-column-width.html` and `table-attribute-rules-dynamic.html` are pixel-exact in that configuration. The two UTF-16 XHTML column-group fixtures also match exactly with the WPT blue image supplied at their expected relative path.

Layered shadows bring CSS Tables to 137/188 and the focused CSS Backgrounds shadow sweep from 13/39 to 28/39. The focused CSS UI outline sweep remains at 31/48. The scripts-off Flexbox absolute-position sweep improves from 10/19 to 16/19. Its dynamic `align-self` fixture loses an accidental scripts-off match and remains pixel exact with scripts enabled on both builds. Chromium matches the tentative safe alignment cases with an outer containing block. Firefox uses different positioning for those cases.

At WPT revision `078ddfbdf`, the disclosure and vertical table updates kept the same passing references in all three suites. In `display-contents-details.html`, the number of differing pixels fell from 16,519 to 190. The remaining differences are in the text raster, above the 150-pixel match threshold for that fixture.

The fixed-viewport static runner (800×600, per-test fuzz tolerances, includes mismatch references) is not comparable with the table above: `css/css-lists` 125/160, `css/css-tables` 62/155, CSS2 tables 43/250.

### Script tests (testharness.js)

`tools/wpt/run_testharness.py` runs testharness.js tests through `donnatella-dump`. With `tools/` checked out it serves them with WPT's own server, so Python handlers and `.sub.` helpers work; tests needing HTTPS, extra host names or workers are skipped or fail, and `testdriver` input actions are not implemented. A file that declares `<meta name=variant>` runs once per variant, and each counts as a run. Subtests passing in the last run (1318304/1331766 in all; 3618 of 6835 runs pass completely), at WPT commit 632168c8:

| WPT directory | Subtests passing |
|---|---:|
| `dom` | 42311/43662 |
| `html/dom` | 64922/65357 |
| `html/webappapis` | 812/1219 |
| `html/semantics` | 13904/19474 |
| `url` | 11075/11338 |
| `encoding` | 1139460/1139918 |
| `selection` | 33687/34428 |
| `custom-elements` | 3590/5003 |
| `fetch/api` | 1787/2266 |
| `shadow-dom` | 546/1121 |
| `FileAPI` | 543/701 |
| `domparsing` | 2131/2896 |
| `webidl` | 215/339 |
| `xhr` | 825/1246 |
| `js` | 112/142 |
| `webstorage` | 1224/1304 |
| `streams` | 1143/1302 |
| `hr-time` | 10/21 |
| `console` | 7/29 |

The counts are dominated by files with thousands of generated subtests (ranges, character encodings), and a file that stops early does not count the subtests it never ran.
