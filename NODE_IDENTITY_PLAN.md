# Node identity and cross-document moves

JavaScript elements share a canonical `NodeIdentity` across their wrappers,
retained operations, and live collections. Its location points to the
document host and arena ID. Checked transfers reindex that identity in the
destination host. Source slots become non-reusable tombstones. The original
JavaScript object, its expandos, listeners, event handlers, and descendant
wrappers retain their identity across repeated moves.

Adoption and pre-insertion work across documents exposed by the same script
context. The engine validates the destination before transferring nodes.
Implicit fragment insertion leaves its wrapper in the original document.
Owned shadow roots and template children follow a moved host. Form and
canvas state follow the moved nodes. The source clears focus and picker
requests for detached nodes and the destination reevaluates image requests.
An in-flight event keeps its original path and finds the current registration
of each listener when invoking it. Common setters recheck node locations
after converting arguments that can execute JavaScript.

Detached XML and HTML documents created through `DOMParser` exercise this
path, as do table caption, head and foot assignment and `document.body`
replacement. `importNode()` copies nodes and their attributes separately.

Remaining work includes documents and wrappers across independent iframe
script contexts, the dedicated document for template content, attribute
node wrappers, custom-element adoption reactions, and cross-document
observation behavior. Additional checks should cover argument conversion
and event-driven moves in the remaining bindings, adoption through select
collection APIs, and WPT cases that depend on missing DOM constructors and
methods.
