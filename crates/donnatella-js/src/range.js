// `Range`, `StaticRange` and `Selection`, as the DOM and Selection standards
// describe them, over the node tree. Ranges are not moved when the tree is
// changed by other code; offsets past the end of a node are clamped when read.
(function () {
  const global = globalThis;
  const { Node, Document, DOMException } = global;
  const fail = (name, message) => { throw new DOMException(message || name, name); };
  const define = (target, name, value) => {
    Object.defineProperty(target, name, { value, writable: true, configurable: true });
  };
  const methods = (target, table) => {
    for (const [name, value] of Object.entries(table)) {
      Object.defineProperty(target, name, { value, writable: true, enumerable: true, configurable: true });
    }
  };
  const getters = (target, table) => {
    for (const [name, get] of Object.entries(table)) {
      Object.defineProperty(target, name, { get, enumerable: true, configurable: true });
    }
  };
  const tag = (type, name) => {
    Object.defineProperty(type.prototype, Symbol.toStringTag, { value: name, configurable: true });
    define(global, name, type);
  };

  // ---- the tree ----
  const TEXT = 3;
  const CDATA = 4;
  const PI = 7;
  const COMMENT = 8;
  const DOCUMENT = 9;
  const DOCTYPE = 10;
  const FRAGMENT = 11;
  const isData = (node) => node.nodeType === TEXT || node.nodeType === CDATA
    || node.nodeType === PI || node.nodeType === COMMENT;
  const isText = (node) => node.nodeType === TEXT || node.nodeType === CDATA;
  const length = (node) => (node.nodeType === DOCTYPE ? 0
    : isData(node) ? node.data.length : node.childNodes.length);
  const indexOf = (node) => {
    let index = 0;
    for (let sibling = node.previousSibling; sibling; sibling = sibling.previousSibling) index += 1;
    return index;
  };
  const rootOf = (node) => {
    let root = node;
    while (root.parentNode) root = root.parentNode;
    return root;
  };
  const contains = (ancestor, node) => {
    for (let at = node; at; at = at.parentNode) if (at === ancestor) return true;
    return false;
  };
  const ancestors = (node) => {
    const chain = [];
    for (let at = node; at; at = at.parentNode) chain.unshift(at);
    return chain;
  };
  // tree order of two boundary points in one tree: -1, 0 or 1
  const compare = (node, offset, other, otherOffset) => {
    if (node === other) return offset === otherOffset ? 0 : offset < otherOffset ? -1 : 1;
    const a = ancestors(node);
    const b = ancestors(other);
    let depth = 0;
    while (depth < a.length && depth < b.length && a[depth] === b[depth]) depth += 1;
    if (depth === a.length) return indexOf(b[depth]) < offset ? 1 : -1;
    if (depth === b.length) return indexOf(a[depth]) < otherOffset ? -1 : 1;
    return indexOf(a[depth]) < indexOf(b[depth]) ? -1 : 1;
  };
  const following = (node) => {
    if (node.firstChild) return node.firstChild;
    for (let at = node; at; at = at.parentNode) if (at.nextSibling) return at.nextSibling;
    return null;
  };
  const afterSubtree = (node) => {
    for (let at = node; at; at = at.parentNode) if (at.nextSibling) return at.nextSibling;
    return null;
  };

  const requireNode = (node) => {
    if (!(node && typeof node.nodeType === 'number')) throw new TypeError('Expected a Node');
  };
  const offsetIn = (node, offset) => {
    requireNode(node);
    if (node.nodeType === DOCTYPE) fail('InvalidNodeTypeError');
    const wanted = offset >>> 0;
    if (wanted > length(node)) fail('IndexSizeError');
    return wanted;
  };

  // ---- ranges ----
  const states = new WeakMap(); // AbstractRange -> [startNode, startOffset, endNode, endOffset]
  const listeners = new WeakMap(); // Range -> function told of each change
  const raw = (range) => states.get(range) || fail('TypeError', 'Expected a Range');
  const bounds = (range) => {
    const state = raw(range);
    for (const at of [0, 2]) {
      const limit = length(state[at]);
      if (state[at + 1] > limit) state[at + 1] = limit;
    }
    return state;
  };
  const changed = (range) => {
    const listener = listeners.get(range);
    if (listener) listener();
  };
  const set = (range, startNode, startOffset, endNode, endOffset) => {
    const state = raw(range);
    state[0] = startNode;
    state[1] = startOffset;
    state[2] = endNode;
    state[3] = endOffset;
    changed(range);
  };

  const AbstractRange = function AbstractRange() { throw new TypeError('Illegal constructor'); };
  tag(AbstractRange, 'AbstractRange');
  getters(AbstractRange.prototype, {
    startContainer() { return bounds(this)[0]; },
    startOffset() { return bounds(this)[1]; },
    endContainer() { return bounds(this)[2]; },
    endOffset() { return bounds(this)[3]; },
    collapsed() { const s = bounds(this); return s[0] === s[2] && s[1] === s[3]; },
  });

  const subclass = (type, name) => {
    Object.setPrototypeOf(type, AbstractRange);
    Object.setPrototypeOf(type.prototype, AbstractRange.prototype);
    tag(type, name);
  };

  const Range = function Range() {
    if (!new.target) throw new TypeError("Range requires 'new'");
    states.set(this, [global.document, 0, global.document, 0]);
  };
  subclass(Range, 'Range');

  const StaticRange = function StaticRange(init) {
    if (!new.target) throw new TypeError("StaticRange requires 'new'");
    const members = ['endContainer', 'endOffset', 'startContainer', 'startOffset'];
    if (!init || members.some((name) => init[name] === undefined)) {
      throw new TypeError('StaticRange needs both boundary points');
    }
    for (const node of [init.startContainer, init.endContainer]) {
      requireNode(node);
      if (node.nodeType === DOCTYPE || node.nodeType === 2) fail('InvalidNodeTypeError');
    }
    states.set(this, [init.startContainer, init.startOffset >>> 0, init.endContainer, init.endOffset >>> 0]);
  };
  subclass(StaticRange, 'StaticRange');
  // a static range keeps its offsets even when they are out of bounds
  getters(StaticRange.prototype, {
    startContainer() { return raw(this)[0]; },
    startOffset() { return raw(this)[1]; },
    endContainer() { return raw(this)[2]; },
    endOffset() { return raw(this)[3]; },
    collapsed() { const s = raw(this); return s[0] === s[2] && s[1] === s[3]; },
  });

  const make = (startNode, startOffset, endNode, endOffset) => {
    const range = Object.create(Range.prototype);
    states.set(range, [startNode, startOffset, endNode, endOffset]);
    return range;
  };
  const commonAncestor = (range) => {
    const [start, , end] = bounds(range);
    let at = start;
    while (!contains(at, end)) at = at.parentNode;
    return at;
  };
  const setStartTo = (range, node, offset) => {
    const at = offsetIn(node, offset);
    const [, , end, endOffset] = bounds(range);
    if (rootOf(node) !== rootOf(end) || compare(node, at, end, endOffset) > 0) set(range, node, at, node, at);
    else set(range, node, at, end, endOffset);
  };
  const setEndTo = (range, node, offset) => {
    const at = offsetIn(node, offset);
    const [start, startOffset] = bounds(range);
    if (rootOf(node) !== rootOf(start) || compare(node, at, start, startOffset) < 0) set(range, node, at, node, at);
    else set(range, start, startOffset, node, at);
  };
  const parentOf = (node) => {
    requireNode(node);
    return node.parentNode || fail('InvalidNodeTypeError', 'The node has no parent');
  };
  const contained = (node, start, startOffset, end, endOffset) => rootOf(node) === rootOf(start)
    && compare(node, 0, start, startOffset) > 0 && compare(node, length(node), end, endOffset) < 0;

  // Shared by cloneContents and extractContents; `extract` moves the nodes
  // and cuts the data instead of copying.
  const contents = (range, extract) => {
    const [start, startOffset, end, endOffset] = bounds(range);
    const owner = start.nodeType === DOCUMENT ? start : start.ownerDocument;
    const fragment = owner.createDocumentFragment();
    if (start === end && startOffset === endOffset) return fragment;
    const slice = (node, from, to) => {
      const clone = node.cloneNode(false);
      clone.data = node.data.substring(from, to);
      fragment.appendChild(clone);
      if (extract) node.data = node.data.slice(0, from) + node.data.slice(to);
    };
    if (start === end && isData(start)) {
      slice(start, startOffset, endOffset);
      if (extract) set(range, start, startOffset, start, startOffset);
      return fragment;
    }
    let common = start;
    while (!contains(common, end)) common = common.parentNode;
    const children = Array.from(common.childNodes);
    const first = contains(start, end) ? null : children.find((child) => contains(child, start)) || null;
    const last = contains(end, start) ? null : children.find((child) => contains(child, end)) || null;
    const whole = children.filter((child) => contained(child, start, startOffset, end, endOffset));
    if (whole.some((child) => child.nodeType === DOCTYPE)) fail('HierarchyRequestError');
    let newNode = start;
    let newOffset = startOffset;
    if (!contains(start, end)) {
      let reference = start;
      while (reference.parentNode && !contains(reference.parentNode, end)) reference = reference.parentNode;
      newNode = reference.parentNode;
      newOffset = indexOf(reference) + 1;
    }
    if (first && isData(first)) {
      slice(start, startOffset, start.data.length);
    } else if (first) {
      const clone = first.cloneNode(false);
      fragment.appendChild(clone);
      clone.appendChild(contents(make(start, startOffset, first, length(first)), extract));
    }
    for (const child of whole) fragment.appendChild(extract ? child : child.cloneNode(true));
    if (last && isData(last)) {
      slice(end, 0, endOffset);
    } else if (last) {
      const clone = last.cloneNode(false);
      fragment.appendChild(clone);
      clone.appendChild(contents(make(last, 0, end, endOffset), extract));
    }
    if (extract) set(range, newNode, newOffset, newNode, newOffset);
    return fragment;
  };

  const START_TO_START = 0;
  const START_TO_END = 1;
  const END_TO_END = 2;
  const END_TO_START = 3;
  methods(Range.prototype, {
    setStart(node, offset) { setStartTo(this, node, offset); },
    setEnd(node, offset) { setEndTo(this, node, offset); },
    setStartBefore(node) { const parent = parentOf(node); setStartTo(this, parent, indexOf(node)); },
    setStartAfter(node) { const parent = parentOf(node); setStartTo(this, parent, indexOf(node) + 1); },
    setEndBefore(node) { const parent = parentOf(node); setEndTo(this, parent, indexOf(node)); },
    setEndAfter(node) { const parent = parentOf(node); setEndTo(this, parent, indexOf(node) + 1); },
    collapse(toStart = false) {
      const [start, startOffset, end, endOffset] = bounds(this);
      if (toStart) set(this, start, startOffset, start, startOffset);
      else set(this, end, endOffset, end, endOffset);
    },
    selectNode(node) {
      const parent = parentOf(node);
      const index = indexOf(node);
      set(this, parent, index, parent, index + 1);
    },
    selectNodeContents(node) {
      requireNode(node);
      if (node.nodeType === DOCTYPE) fail('InvalidNodeTypeError');
      set(this, node, 0, node, length(node));
    },
    compareBoundaryPoints(how, source) {
      const kind = ((Number(how) % 65536) + 65536) % 65536 || 0;
      if (kind > END_TO_START) fail('NotSupportedError');
      const mine = bounds(this);
      const theirs = bounds(source);
      if (rootOf(mine[0]) !== rootOf(theirs[0])) fail('WrongDocumentError');
      const a = kind === START_TO_END || kind === END_TO_END ? 2 : 0;
      const b = kind === END_TO_END || kind === END_TO_START ? 2 : 0;
      return compare(mine[a], mine[a + 1], theirs[b], theirs[b + 1]);
    },
    deleteContents() {
      const [start, startOffset, end, endOffset] = bounds(this);
      if (start === end && startOffset === endOffset) return;
      const cut = (node, from, to) => { node.data = node.data.slice(0, from) + node.data.slice(to); };
      if (start === end && isData(start)) {
        cut(start, startOffset, endOffset);
        set(this, start, startOffset, start, startOffset);
        return;
      }
      const remove = [];
      let node = start;
      while (node) {
        if (contained(node, start, startOffset, end, endOffset)) {
          remove.push(node);
          node = afterSubtree(node);
        } else {
          node = following(node);
        }
      }
      let newNode = start;
      let newOffset = startOffset;
      if (!contains(start, end)) {
        let reference = start;
        while (reference.parentNode && !contains(reference.parentNode, end)) reference = reference.parentNode;
        newNode = reference.parentNode;
        newOffset = indexOf(reference) + 1;
      }
      if (isData(start)) cut(start, startOffset, start.data.length);
      for (const doomed of remove) doomed.parentNode.removeChild(doomed);
      if (isData(end)) cut(end, 0, endOffset);
      set(this, newNode, newOffset, newNode, newOffset);
    },
    extractContents() { return contents(this, true); },
    cloneContents() { return contents(this, false); },
    insertNode(node) {
      requireNode(node);
      let [start, startOffset, end, endOffset] = bounds(this);
      if (start.nodeType === PI || start.nodeType === COMMENT
        || (isText(start) && !start.parentNode) || start === node) fail('HierarchyRequestError');
      let reference = isText(start) ? start : start.childNodes[startOffset] || null;
      const parent = reference ? reference.parentNode : start;
      if (node.nodeType === TEXT && parent.nodeType === DOCUMENT) fail('HierarchyRequestError');
      if (node.nodeType === DOCUMENT || contains(node, parent)) fail('HierarchyRequestError');
      const collapsed = start === end && startOffset === endOffset;
      if (isText(start)) {
        reference = start.splitText(startOffset);
        if (end === start) {
          end = reference;
          endOffset -= startOffset;
        } else if (end === parent && endOffset > indexOf(start)) {
          endOffset += 1;
        }
      }
      if (node === reference) reference = reference.nextSibling;
      if (node.parentNode) {
        if (node.parentNode === end && indexOf(node) < endOffset) endOffset -= 1;
        node.parentNode.removeChild(node);
      }
      let newOffset = reference ? indexOf(reference) : length(parent);
      const added = node.nodeType === FRAGMENT ? node.childNodes.length : 1;
      newOffset += added;
      if (end === parent && endOffset > newOffset - added) endOffset += added;
      parent.insertBefore(node, reference);
      if (collapsed) set(this, start, startOffset, parent, newOffset);
      else set(this, start, startOffset, end, endOffset);
    },
    surroundContents(parent) {
      requireNode(parent);
      const [start, , end] = bounds(this);
      const common = commonAncestor(this);
      for (const boundary of [start, end]) {
        for (let at = boundary; at !== common; at = at.parentNode) {
          if (!isText(at)) fail('InvalidStateError');
        }
      }
      if (parent.nodeType === DOCUMENT || parent.nodeType === DOCTYPE || parent.nodeType === FRAGMENT) {
        fail('InvalidNodeTypeError');
      }
      const fragment = this.extractContents();
      while (parent.firstChild) parent.removeChild(parent.firstChild);
      this.insertNode(parent);
      parent.appendChild(fragment);
      this.selectNode(parent);
    },
    cloneRange() { return make(...bounds(this)); },
    detach() {},
    isPointInRange(node, offset) {
      requireNode(node);
      const [start, startOffset, end, endOffset] = bounds(this);
      if (rootOf(node) !== rootOf(start)) return false;
      const at = offsetIn(node, offset);
      return compare(node, at, start, startOffset) >= 0 && compare(node, at, end, endOffset) <= 0;
    },
    comparePoint(node, offset) {
      requireNode(node);
      const [start, startOffset, end, endOffset] = bounds(this);
      if (rootOf(node) !== rootOf(start)) fail('WrongDocumentError');
      const at = offsetIn(node, offset);
      if (compare(node, at, start, startOffset) < 0) return -1;
      return compare(node, at, end, endOffset) > 0 ? 1 : 0;
    },
    intersectsNode(node) {
      requireNode(node);
      const [start, startOffset, end, endOffset] = bounds(this);
      if (rootOf(node) !== rootOf(start)) return false;
      const parent = node.parentNode;
      if (!parent) return true;
      const index = indexOf(node);
      return compare(parent, index, end, endOffset) < 0 && compare(parent, index + 1, start, startOffset) > 0;
    },
    toString() {
      const [start, startOffset, end, endOffset] = bounds(this);
      if (start === end && isText(start)) return start.data.substring(startOffset, endOffset);
      let text = isText(start) ? start.data.substring(startOffset) : '';
      for (let node = following(start); node; node = following(node)) {
        if (isText(node) && contained(node, start, startOffset, end, endOffset)) text += node.data;
      }
      if (isText(end)) text += end.data.substring(0, endOffset);
      return text;
    },
    createContextualFragment(markup) {
      let element = bounds(this)[0];
      if (element.nodeType !== 1) element = element.parentNode;
      const owner = bounds(this)[0].ownerDocument || bounds(this)[0];
      const context = owner.createElement(!element || element.nodeType !== 1 || element.localName === 'html'
        ? 'body' : element.localName);
      context.innerHTML = markup;
      const fragment = owner.createDocumentFragment();
      while (context.firstChild) fragment.appendChild(context.firstChild);
      return fragment;
    },
    getBoundingClientRect() {
      const node = commonAncestor(this);
      const element = node.nodeType === 1 ? node : node.parentNode;
      return element && element.nodeType === 1 ? element.getBoundingClientRect() : new global.DOMRect();
    },
    getClientRects() {
      return bounds(this)[0] === bounds(this)[2] && bounds(this)[1] === bounds(this)[3]
        ? [] : [this.getBoundingClientRect()];
    },
  });
  getters(Range.prototype, {
    commonAncestorContainer() { return commonAncestor(this); },
  });
  for (const target of [Range, Range.prototype]) {
    for (const [name, value] of Object.entries({ START_TO_START, START_TO_END, END_TO_END, END_TO_START })) {
      Object.defineProperty(target, name, { value, enumerable: true });
    }
  }

  // ---- text node methods ranges rely on ----
  if (global.Text) {
    methods(global.Text.prototype, {
      splitText(offset) {
        const at = offset >>> 0;
        if (at > this.data.length) fail('IndexSizeError');
        const owner = this.ownerDocument;
        const rest = this.nodeType === CDATA ? owner.createCDATASection(this.data.slice(at))
          : owner.createTextNode(this.data.slice(at));
        if (this.parentNode) this.parentNode.insertBefore(rest, this.nextSibling);
        this.data = this.data.slice(0, at);
        return rest;
      },
    });
    getters(global.Text.prototype, {
      wholeText() {
        let first = this;
        while (first.previousSibling && isText(first.previousSibling)) first = first.previousSibling;
        let text = '';
        for (let node = first; node && isText(node); node = node.nextSibling) text += node.data;
        return text;
      },
    });
  }

  // ---- selection ----
  const selections = new WeakMap(); // Document -> Selection
  const selectionStates = new WeakMap(); // Selection -> { document, range, backward, queued }
  const stateOf = (selection) => selectionStates.get(selection) || fail('TypeError', 'Expected a Selection');
  const announce = (state) => {
    if (state.queued) return;
    state.queued = true;
    global.setTimeout(() => {
      state.queued = false;
      state.document.dispatchEvent(new global.Event('selectionchange'));
    }, 0);
  };
  const adopt = (state, range, backward) => {
    if (state.range) listeners.delete(state.range);
    state.range = range;
    state.backward = !!backward;
    if (range) listeners.set(range, () => announce(state));
    announce(state);
  };
  // a range whose tree is no longer the document's has left the selection
  const current = (selection) => {
    const state = stateOf(selection);
    if (state.range && rootOf(bounds(state.range)[0]) !== state.document) adopt(state, null, false);
    return state;
  };
  const inDocument = (state, node) => rootOf(node) === state.document;
  const between = (state, anchor, anchorOffset, focus, focusOffset) => {
    const backward = compare(focus, focusOffset, anchor, anchorOffset) < 0;
    adopt(state, backward ? make(focus, focusOffset, anchor, anchorOffset)
      : make(anchor, anchorOffset, focus, focusOffset), backward);
  };
  const point = (state, which) => {
    const [start, startOffset, end, endOffset] = bounds(state.range);
    const atEnd = (which === 'focus') !== state.backward;
    return atEnd ? [end, endOffset] : [start, startOffset];
  };

  const Selection = function Selection() { throw new TypeError('Illegal constructor'); };
  tag(Selection, 'Selection');
  getters(Selection.prototype, {
    anchorNode() { const s = current(this); return s.range ? point(s, 'anchor')[0] : null; },
    anchorOffset() { const s = current(this); return s.range ? point(s, 'anchor')[1] : 0; },
    focusNode() { const s = current(this); return s.range ? point(s, 'focus')[0] : null; },
    focusOffset() { const s = current(this); return s.range ? point(s, 'focus')[1] : 0; },
    isCollapsed() { const s = current(this); return !s.range || s.range.collapsed; },
    rangeCount() { return current(this).range ? 1 : 0; },
    type() { const s = current(this); return !s.range ? 'None' : s.range.collapsed ? 'Caret' : 'Range'; },
    direction() {
      const s = current(this);
      return !s.range || s.range.collapsed ? 'none' : s.backward ? 'backward' : 'forward';
    },
  });
  methods(Selection.prototype, {
    getRangeAt(index) {
      const state = current(this);
      if (index >>> 0 !== 0 || !state.range) fail('IndexSizeError');
      return state.range;
    },
    addRange(range) {
      if (!(range instanceof Range)) throw new TypeError('Expected a Range');
      const state = current(this);
      if (!inDocument(state, bounds(range)[0]) || state.range) return;
      adopt(state, range, false);
    },
    removeRange(range) {
      if (!(range instanceof Range)) throw new TypeError('Expected a Range');
      const state = current(this);
      if (state.range !== range) fail('NotFoundError');
      adopt(state, null, false);
    },
    removeAllRanges() {
      const state = current(this);
      if (state.range) adopt(state, null, false);
    },
    empty() { this.removeAllRanges(); },
    collapse(node, offset = 0) {
      const state = current(this);
      if (node === null) { this.removeAllRanges(); return; }
      requireNode(node);
      const at = offsetIn(node, offset);
      if (!inDocument(state, node)) return;
      adopt(state, make(node, at, node, at), false);
    },
    setPosition(node, offset = 0) { this.collapse(node, offset); },
    collapseToStart() {
      const state = current(this);
      if (!state.range) fail('InvalidStateError');
      const [start, startOffset] = bounds(state.range);
      adopt(state, make(start, startOffset, start, startOffset), false);
    },
    collapseToEnd() {
      const state = current(this);
      if (!state.range) fail('InvalidStateError');
      const [, , end, endOffset] = bounds(state.range);
      adopt(state, make(end, endOffset, end, endOffset), false);
    },
    extend(node, offset = 0) {
      const state = current(this);
      requireNode(node);
      if (!inDocument(state, node)) return;
      if (!state.range) fail('InvalidStateError');
      const at = offsetIn(node, offset);
      const [anchor, anchorOffset] = point(state, 'anchor');
      between(state, anchor, anchorOffset, node, at);
    },
    setBaseAndExtent(anchor, anchorOffset, focus, focusOffset) {
      if (arguments.length < 4) throw new TypeError('setBaseAndExtent requires four arguments');
      const state = current(this);
      requireNode(anchor);
      requireNode(focus);
      const a = offsetIn(anchor, anchorOffset);
      const f = offsetIn(focus, focusOffset);
      if (!inDocument(state, anchor) || !inDocument(state, focus)) return;
      between(state, anchor, a, focus, f);
    },
    selectAllChildren(node) {
      const state = current(this);
      requireNode(node);
      if (node.nodeType === DOCTYPE) fail('InvalidNodeTypeError');
      if (!inDocument(state, node)) return;
      adopt(state, make(node, 0, node, node.childNodes.length), false);
    },
    deleteFromDocument() {
      const state = current(this);
      if (state.range) state.range.deleteContents();
    },
    containsNode(node, partial = false) {
      requireNode(node);
      const state = current(this);
      if (!state.range || !inDocument(state, node)) return false;
      const [start, startOffset, end, endOffset] = bounds(state.range);
      const first = compare(node, 0, start, startOffset);
      const last = compare(node, length(node), end, endOffset);
      if (!partial) return first >= 0 && last <= 0;
      return compare(node, 0, end, endOffset) <= 0 && compare(node, length(node), start, startOffset) >= 0;
    },
    modify() {},
    toString() {
      const state = current(this);
      return state.range ? state.range.toString() : '';
    },
  });

  const selectionFor = (document) => {
    if (document !== global.document) return null;
    let selection = selections.get(document);
    if (!selection) {
      selection = Object.create(Selection.prototype);
      selectionStates.set(selection, { document, range: null, backward: false, queued: false });
      selections.set(document, selection);
    }
    return selection;
  };
  methods(Document.prototype, {
    createRange() { return make(this, 0, this, 0); },
  });
  define(global.document, 'getSelection', () => selectionFor(global.document));
  define(Document.prototype, 'getSelection', function getSelection() { return selectionFor(this); });
  define(global, 'getSelection', () => selectionFor(global.document));
}())
