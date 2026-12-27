# Node identity and cross-document moves

The JavaScript bindings currently use per-document arena IDs. An element
wrapper, its captured methods, collections, event listeners, form state and
render state can all retain the document and ID that existed when they were
created. Those IDs are not unique across documents. Consequently the browser
must not implement adoption by copying a subtree and returning a new wrapper,
or by passing a foreign ID to the destination arena.

Each `(host, node ID)` has a canonical weakly cached `NodeIdentity`, shared
by the wrapper and retained element operations. Its location is represented
separately from the identity. Element wrappers no longer store host and ID
snapshots; retained element methods, table collections, token lists, style
objects and canvas context bindings resolve the identity when used. Wrapper
and token-list cache keys use the stable identity. Native event dispatch and
scripted toggle event dispatch capture the propagation path before callbacks
and resolve each path node when visited. An internal test redirects identities
between existing nodes solely to verify those receivers; it is not adoption.
Changing a location remains unavailable to web content, and cross-document
insertion remains rejected.

The migration has five stages.

1. Finish resolving shared identities at every remaining boundary, including
   event targets, observers and asynchronous tasks, and handle script
   reentrancy during argument conversion. Eliminate any remaining stored
   host/ID snapshots that can outlive a call. Tests must exercise previously
   obtained methods and collections as well as fresh lookups.
2. The core DOM provides a checked cross-arena transfer to a detached
   destination subtree, including an old-to-new mapping for template
   contents and descendants. Source slots become non-reusable tombstones;
   DOM-owned per-node state is migrated or cleaned up. The operation checks
   topology and reserves its destination vectors before mutation. Integrate
   it into a larger transaction with destination insertion, wrapper/cache
   updates, host state, observer notifications and dirty flags; no JavaScript
   API may call the core transfer on its own yet.
3. Atomically update identity locations and the per-host identity indexes for
   the whole subtree. The wrapper cache follows the identity automatically.
   Keep wrappers stable across repeated moves. Separate JS contexts, including iframe
   runtimes, need an explicit cross-realm object and security design.
4. Migrate per-node listener and event-handler state, live collection roots,
   form/control state, image and canvas state, queued tasks and observer
   registrations. Preserve listeners and expandos, update `ownerDocument`,
   and ensure old-document collections immediately lose moved descendants.
   Decide how in-flight work is cancelled or retargeted rather than leaving
   it bound to a stale arena ID.
5. Enable DOM pre-insertion and `adoptNode` using the shared transaction, then
   enable table caption/head/foot assignment. Verify same-document and
   cross-document insertion, rejected cycles, detached trees, repeated moves,
   namespaced nodes, templates, events, collections and the pinned WPT cases.

`importNode` remains a separate copy operation and must not be used as an
implementation of these moves.
