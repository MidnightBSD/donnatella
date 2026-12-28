// `navigator` and `window` members that Firefox has, installed after web.js.
// Only what can behave truthfully belongs here: pages test for a name and then
// rely on it, so an API the engine cannot back is better left undefined.
(function () {
  'use strict';
  const global = globalThis;
  const define = (target, name, value) => {
    if (target && !(name in target)) {
      Object.defineProperty(target, name, { value, writable: true, configurable: true });
    }
  };
  const getter = (target, name, get, set) => {
    if (target && !(name in target)) {
      Object.defineProperty(target, name, { get, set, configurable: true });
    }
  };
  // readonly in spirit, but a page's own `var` of the same name must win
  const replaceable = (name, get, set) => getter(global, name, get, set || function (value) {
    Object.defineProperty(global, name, { value, writable: true, configurable: true });
  });
  const noop = () => {};
  const illegal = () => { throw new TypeError('Illegal constructor'); };
  const interfaceFor = (name, parent) => {
    if (name in global) return global[name];
    const type = function () { illegal(); };
    Object.defineProperty(type, 'name', { value: name, configurable: true });
    if (parent) Object.setPrototypeOf(type.prototype, parent.prototype);
    Object.defineProperty(type.prototype, Symbol.toStringTag, { value: name, configurable: true });
    define(global, name, type);
    return type;
  };
  const adopt = (object, name) => {
    if (object) Object.setPrototypeOf(object, interfaceFor(name).prototype);
  };

  // ---- events ----
  const event = (name) => {
    if (name in global || typeof global.Event !== 'function') return;
    const type = {
      [name]: function (kind, init) {
        const made = new global.Event(kind, init);
        for (const key of Object.keys(init || {})) {
          if (!['bubbles', 'cancelable', 'composed'].includes(key)) {
            Object.defineProperty(made, key, { value: init[key], enumerable: true, configurable: true });
          }
        }
        Object.setPrototypeOf(made, type.prototype);
        return made;
      },
    }[name];
    Object.setPrototypeOf(type.prototype, global.Event.prototype);
    define(global, name, type);
  };
  ['AnimationEvent', 'BeforeUnloadEvent', 'ClipboardEvent', 'CloseEvent', 'CompositionEvent', 'DragEvent',
    'MediaQueryListEvent', 'MessageEvent', 'PageTransitionEvent', 'PromiseRejectionEvent', 'TransitionEvent'].forEach(event);

  // ---- abort ----
  const abortError = (name, message) => new global.DOMException(message, name);
  class AbortSignal extends global.EventTarget {
    #aborted = false; #reason = undefined;
    // signals made by any() that follow this one, and what such a signal follows
    #dependents = []; #sources = null;
    constructor(key) {
      if (key !== abortError) illegal();
      super();
      this.onabort = null;
    }
    get aborted() { return this.#aborted; }
    get reason() { return this.#reason; }
    throwIfAborted() { if (this.#aborted) throw this.#reason; }
    static #abort(signal, reason) {
      if (signal.#aborted) return;
      signal.#aborted = true;
      signal.#reason = reason === undefined ? abortError('AbortError', 'The operation was aborted.') : reason;
      // every follower is aborted before any listener hears of it
      const followers = signal.#dependents.filter((follower) => !follower.#aborted);
      for (const follower of followers) {
        follower.#aborted = true;
        follower.#reason = signal.#reason;
      }
      for (const each of [signal, ...followers]) AbortSignal.#announce(each);
    }
    static #announce(signal) {
      const made = new global.Event('abort');
      if (typeof signal.onabort === 'function') {
        try { signal.onabort.call(signal, made); } catch (error) { global.reportError(error); }
      }
      signal.dispatchEvent(made);
    }
    static abort(reason) {
      const signal = new AbortSignal(abortError);
      AbortSignal.#abort(signal, reason);
      return signal;
    }
    static timeout(milliseconds) {
      const signal = new AbortSignal(abortError);
      setTimeout(() => AbortSignal.#abort(signal, abortError('TimeoutError', 'The operation timed out.')), milliseconds);
      return signal;
    }
    static any(signals) {
      const list = Array.from(signals);
      if (!list.every((source) => source && #aborted in source)) throw new TypeError('Expected AbortSignals');
      const signal = new AbortSignal(abortError);
      const aborted = list.find((source) => source.#aborted);
      if (aborted) {
        AbortSignal.#abort(signal, aborted.#reason);
        return signal;
      }
      signal.#sources = new Set();
      for (const source of list) {
        for (const root of source.#sources || [source]) {
          if (signal.#sources.has(root)) continue;
          signal.#sources.add(root);
          root.#dependents.push(signal);
        }
      }
      return signal;
    }
    static controller() {
      return class AbortController {
        #signal = new AbortSignal(abortError);
        get signal() { return this.#signal; }
        abort(reason) { AbortSignal.#abort(this.#signal, reason); }
      };
    }
  }
  define(global, 'AbortSignal', AbortSignal);
  // replaces the inert native placeholder
  Object.defineProperty(global, 'AbortController', { value: AbortSignal.controller(), writable: true, configurable: true });

  const send = global.fetch;
  if (send) {
    // the request itself still runs to completion; its result is dropped
    global.fetch = function fetch(input, init) {
      const signal = (init && init.signal) || (input && input.signal);
      if (!signal) return send(input, init);
      if (signal.aborted) return Promise.reject(signal.reason);
      return new Promise((resolve, reject) => {
        signal.addEventListener('abort', () => reject(signal.reason));
        send(input, init).then(resolve, reject);
      });
    };
  }

  // ---- tree walking ----
  const NodeFilter = interfaceFor('NodeFilter');
  Object.assign(NodeFilter, {
    FILTER_ACCEPT: 1, FILTER_REJECT: 2, FILTER_SKIP: 3, SHOW_ALL: 0xffffffff, SHOW_ELEMENT: 1,
    SHOW_ATTRIBUTE: 2, SHOW_TEXT: 4, SHOW_CDATA_SECTION: 8, SHOW_PROCESSING_INSTRUCTION: 64,
    SHOW_COMMENT: 128, SHOW_DOCUMENT: 256, SHOW_DOCUMENT_TYPE: 512, SHOW_DOCUMENT_FRAGMENT: 1024,
  });
  const filtering = new WeakSet();
  const judge = (walker, node) => {
    if (!(walker.whatToShow & (1 << (node.nodeType - 1)))) return 3;
    const filter = walker.filter;
    if (!filter) return 1;
    if (filtering.has(walker)) throw new global.DOMException('The filter is already running', 'InvalidStateError');
    filtering.add(walker);
    try {
      // the result is converted to an unsigned short, so `true` accepts
      return (typeof filter === 'function' ? filter(node) : filter.acceptNode(node)) & 0xffff;
    } finally {
      filtering.delete(walker);
    }
  };
  // the node after `node` in document order, staying inside `root`
  const following = (root, node, children) => {
    if (children && node.firstChild) return node.firstChild;
    for (let at = node; at && at !== root; at = at.parentNode) {
      if (at.nextSibling) return at.nextSibling;
    }
    return null;
  };
  const preceding = (root, node) => {
    if (node === root) return null;
    let at = node.previousSibling;
    if (!at) return node.parentNode;
    while (at.lastChild) at = at.lastChild;
    return at;
  };
  class Traversal {
    constructor(root, whatToShow, filter) {
      if (!root || typeof root.nodeType !== 'number') throw new TypeError('Expected a root node');
      this.root = root;
      this.whatToShow = whatToShow === undefined ? 0xffffffff : whatToShow >>> 0;
      this.filter = filter || null;
    }
  }
  class TreeWalker extends Traversal {
    constructor(...args) { super(...args); this.currentNode = this.root; }
    #take(node) { if (node) this.currentNode = node; return node; }
    nextNode() {
      let node = this.currentNode;
      let children = true;
      while ((node = following(this.root, node, children))) {
        const verdict = judge(this, node);
        if (verdict === 1) return this.#take(node);
        children = verdict !== 2;
      }
      return null;
    }
    previousNode() {
      let node = this.currentNode;
      while (node !== this.root) {
        let sibling = node.previousSibling;
        while (sibling) {
          let verdict = judge(this, sibling);
          while (verdict !== 2 && sibling.lastChild) {
            sibling = sibling.lastChild;
            verdict = judge(this, sibling);
          }
          if (verdict === 1) return this.#take(sibling);
          node = sibling;
          sibling = node.previousSibling;
        }
        node = node.parentNode;
        if (!node) return null;
        if (judge(this, node) === 1) return this.#take(node);
      }
      return null;
    }
    parentNode() {
      for (let node = this.currentNode; node !== this.root && (node = node.parentNode);) {
        if (judge(this, node) === 1) return this.#take(node);
      }
      return null;
    }
    #child(first) {
      const down = first ? 'firstChild' : 'lastChild';
      const along = first ? 'nextSibling' : 'previousSibling';
      let node = this.currentNode[down];
      while (node) {
        const verdict = judge(this, node);
        if (verdict === 1) return this.#take(node);
        if (verdict === 3 && node[down]) { node = node[down]; continue; }
        while (node && !node[along]) node = node.parentNode === this.currentNode ? null : node.parentNode;
        node = node && node[along];
      }
      return null;
    }
    firstChild() { return this.#child(true); }
    lastChild() { return this.#child(false); }
    #sibling(next) {
      const along = next ? 'nextSibling' : 'previousSibling';
      const down = next ? 'firstChild' : 'lastChild';
      let node = this.currentNode;
      while (node !== this.root) {
        let sibling = node[along];
        while (sibling) {
          node = sibling;
          const verdict = judge(this, node);
          if (verdict === 1) return this.#take(node);
          sibling = verdict !== 2 && node[down] ? node[down] : node[along];
        }
        node = node.parentNode;
        if (!node || node === this.root || judge(this, node) === 1) return null;
      }
      return null;
    }
    nextSibling() { return this.#sibling(true); }
    previousSibling() { return this.#sibling(false); }
  }
  class NodeIterator extends Traversal {
    constructor(...args) {
      super(...args);
      this.referenceNode = this.root;
      this.pointerBeforeReferenceNode = true;
    }
    #move(forward) {
      let node = this.referenceNode;
      let before = this.pointerBeforeReferenceNode;
      do {
        if (before === forward) before = !forward;
        else node = forward ? following(this.root, node, true) : preceding(this.root, node);
        if (!node) return null;
      } while (judge(this, node) !== 1);
      this.referenceNode = node;
      this.pointerBeforeReferenceNode = before;
      return node;
    }
    nextNode() { return this.#move(true); }
    previousNode() { return this.#move(false); }
    detach() {}
  }
  define(global, 'TreeWalker', TreeWalker);
  define(global, 'NodeIterator', NodeIterator);
  for (const [made, name] of [[TreeWalker, 'TreeWalker'], [NodeIterator, 'NodeIterator']]) {
    Object.defineProperty(made.prototype, Symbol.toStringTag, { value: name, configurable: true });
  }
  define(document, 'createTreeWalker', (root, show, filter) => new TreeWalker(root, show, filter));
  define(document, 'createNodeIterator', (root, show, filter) => new NodeIterator(root, show, filter));

  // ---- geometry values ----
  const number = (value, otherwise) => (value === undefined ? otherwise : Number(value));
  class DOMPointReadOnly {
    constructor(x, y, z, w) { this.x = number(x, 0); this.y = number(y, 0); this.z = number(z, 0); this.w = number(w, 1); }
    static fromPoint(p = {}) { return new this(p.x, p.y, p.z, p.w); }
    toJSON() { return { x: this.x, y: this.y, z: this.z, w: this.w }; }
  }
  class DOMRectReadOnly {
    constructor(x, y, width, height) {
      this.x = number(x, 0); this.y = number(y, 0); this.width = number(width, 0); this.height = number(height, 0);
    }
    get top() { return Math.min(this.y, this.y + this.height); }
    get bottom() { return Math.max(this.y, this.y + this.height); }
    get left() { return Math.min(this.x, this.x + this.width); }
    get right() { return Math.max(this.x, this.x + this.width); }
    static fromRect(r = {}) { return new this(r.x, r.y, r.width, r.height); }
    toJSON() {
      const { x, y, width, height, top, right, bottom, left } = this;
      return { x, y, width, height, top, right, bottom, left };
    }
  }
  define(global, 'DOMPointReadOnly', DOMPointReadOnly);
  define(global, 'DOMPoint', class DOMPoint extends DOMPointReadOnly {});
  define(global, 'DOMRectReadOnly', DOMRectReadOnly);
  define(global, 'DOMRect', class DOMRect extends DOMRectReadOnly {});

  // ---- FileReader ----
  class FileReader extends global.EventTarget {
    #generation = 0;
    constructor() {
      super();
      this.readyState = 0;
      this.result = null;
      this.error = null;
      for (const kind of ['loadstart', 'progress', 'load', 'abort', 'error', 'loadend']) this['on' + kind] = null;
    }
    #emit(kind) {
      const made = new global.Event(kind);
      if (typeof this['on' + kind] === 'function') {
        try { this['on' + kind].call(this, made); } catch (error) { global.reportError(error); }
      }
      this.dispatchEvent(made);
    }
    #read(blob, convert) {
      if (this.readyState === 1) throw abortError('InvalidStateError', 'Already reading');
      if (!blob || typeof blob.bytes !== 'function') throw new TypeError('Expected a Blob');
      const generation = ++this.#generation;
      this.readyState = 1;
      this.result = null;
      this.error = null;
      blob.bytes().then((bytes) => {
        if (generation !== this.#generation) return;
        this.#emit('loadstart');
        this.result = convert(bytes, blob);
        this.readyState = 2;
        this.#emit('load');
        this.#emit('loadend');
      }, (error) => {
        if (generation !== this.#generation) return;
        this.error = error;
        this.readyState = 2;
        this.#emit('error');
        this.#emit('loadend');
      });
    }
    readAsText(blob) { this.#read(blob, (bytes) => new global.TextDecoder().decode(bytes)); }
    readAsArrayBuffer(blob) { this.#read(blob, (bytes) => bytes.slice().buffer); }
    readAsBinaryString(blob) { this.#read(blob, (bytes) => Array.from(bytes, (b) => String.fromCharCode(b)).join('')); }
    readAsDataURL(blob) {
      this.#read(blob, (bytes) => 'data:' + (blob.type || 'application/octet-stream') + ';base64,'
        + btoa(Array.from(bytes, (b) => String.fromCharCode(b)).join('')));
    }
    abort() {
      if (this.readyState !== 1) return;
      this.#generation++;
      this.readyState = 2;
      this.#emit('abort');
      this.#emit('loadend');
    }
  }
  for (const [name, value] of [['EMPTY', 0], ['LOADING', 1], ['DONE', 2]]) {
    define(FileReader, name, value);
    define(FileReader.prototype, name, value);
  }
  define(global, 'FileReader', FileReader);

  // ---- window ----
  replaceable('clientInformation', () => global.navigator);
  let windowName = '';
  replaceable('name', () => windowName, (value) => { windowName = String(value); });
  let status = '';
  replaceable('status', () => status, (value) => { status = String(value); });
  replaceable('length', () => document.querySelectorAll('iframe, frame').length);
  replaceable('opener', () => null);
  for (const name of ['screenX', 'screenY', 'screenLeft', 'screenTop', 'mozInnerScreenX', 'mozInnerScreenY']) {
    replaceable(name, () => 0);
  }
  const scrollRoom = (size, view) => Math.max(0, (document.documentElement ? document.documentElement[size] : 0) - global[view]);
  replaceable('scrollMaxX', () => scrollRoom('scrollWidth', 'innerWidth'));
  replaceable('scrollMaxY', () => scrollRoom('scrollHeight', 'innerHeight'));
  getter(global, 'fullScreen', () => false);
  getter(global, 'crossOriginIsolated', () => false);
  getter(global, 'originAgentCluster', () => false);
  const BarProp = interfaceFor('BarProp');
  for (const name of ['locationbar', 'menubar', 'personalbar', 'scrollbars', 'statusbar', 'toolbar']) {
    const bar = Object.create(BarProp.prototype, { visible: { value: true, enumerable: true } });
    replaceable(name, () => bar);
  }

  // no dialogs, popups or window management: each behaves as a browser
  // that refuses the request
  for (const name of ['focus', 'blur', 'close', 'stop', 'moveBy', 'moveTo', 'resizeBy', 'resizeTo',
    'captureEvents', 'releaseEvents']) {
    define(global, name, noop);
  }
  define(global, 'open', (url) => {
    if (url !== undefined && `${url}` !== '') {
      try { new global.URL(`${url}`, document.baseURI); }
      catch (error) { throw new global.DOMException('Invalid URL', 'SyntaxError'); }
    }
    return null;
  });
  define(global, 'find', () => false);
  define(global, 'print', () => console.warn('print() is not supported'));
  define(global, 'scrollByLines', (lines) => global.scrollBy(0, 16 * lines));
  define(global, 'scrollByPages', (pages) => global.scrollBy(0, global.innerHeight * pages));

  // messages to this window only
  define(global, 'postMessage', function postMessage(message, target, transfer) {
    const origin = global.location.origin;
    let wanted = target !== null && typeof target === 'object' ? target.targetOrigin : target;
    if (wanted === undefined) wanted = '/';
    const data = global.structuredClone(message);
    if (wanted !== '*' && wanted !== '/' && new global.URL(wanted).origin !== origin) return;
    setTimeout(() => {
      global.dispatchEvent(new global.MessageEvent('message', { data, origin, source: global, ports: [] }));
    }, 0);
  });

  const viewport = new global.EventTarget();
  for (const [name, get] of Object.entries({
    width: () => global.innerWidth, height: () => global.innerHeight, scale: () => 1,
    offsetLeft: () => 0, offsetTop: () => 0,
    pageLeft: () => global.scrollX || 0, pageTop: () => global.scrollY || 0,
  })) getter(viewport, name, get);
  viewport.onresize = null;
  viewport.onscroll = null;
  replaceable('visualViewport', () => viewport);

  // ---- document ----
  const nodeConstants = {
    ELEMENT_NODE: 1, ATTRIBUTE_NODE: 2, TEXT_NODE: 3, CDATA_SECTION_NODE: 4, ENTITY_REFERENCE_NODE: 5,
    ENTITY_NODE: 6, PROCESSING_INSTRUCTION_NODE: 7, COMMENT_NODE: 8, DOCUMENT_NODE: 9, DOCUMENT_TYPE_NODE: 10,
    DOCUMENT_FRAGMENT_NODE: 11, NOTATION_NODE: 12, DOCUMENT_POSITION_DISCONNECTED: 1,
    DOCUMENT_POSITION_PRECEDING: 2, DOCUMENT_POSITION_FOLLOWING: 4, DOCUMENT_POSITION_CONTAINS: 8,
    DOCUMENT_POSITION_CONTAINED_BY: 16, DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC: 32,
  };
  const nodes = [global.Node, global.Node && global.Node.prototype, document].filter(Boolean);
  for (const target of nodes) {
    for (const [name, number] of Object.entries(nodeConstants)) define(target, name, number);
  }
  const chain = (node) => {
    const up = [];
    for (let at = node; at; at = at === document ? null : at.parentNode) up.unshift(at);
    return up;
  };
  const roots = new WeakMap();
  let rootCount = 0;
  const order = (root) => roots.get(root) || roots.set(root, ++rootCount).get(root);
  const compareDocumentPosition = function (other) {
    if (other === this) return 0;
    const mine = chain(this);
    const theirs = chain(other);
    if (mine[0] !== theirs[0]) return 1 | 32 | (order(mine[0]) < order(theirs[0]) ? 4 : 2);
    let i = 1;
    while (mine[i] && mine[i] === theirs[i]) i++;
    if (!mine[i]) return 16 | 4;
    if (!theirs[i]) return 8 | 2;
    const siblings = Array.from(mine[i - 1].childNodes);
    return siblings.indexOf(mine[i]) < siblings.indexOf(theirs[i]) ? 4 : 2;
  };
  // disconnected trees are ordered consistently, by when they were first seen
  if (global.Node) define(global.Node.prototype, 'compareDocumentPosition', compareDocumentPosition);
  define(document, 'compareDocumentPosition', compareDocumentPosition);
  const cloneNode = function (deep = false) {
    const xml = this.contentType !== 'text/html';
    const copy = xml ? this.implementation.createDocument(null, '') : this.implementation.createHTMLDocument();
    while (copy.firstChild) copy.removeChild(copy.firstChild);
    if (deep) {
      for (const child of this.childNodes) {
        copy.appendChild(child.nodeType === 10
          ? copy.implementation.createDocumentType(child.name, child.publicId, child.systemId)
          : copy.importNode(child, true));
      }
    }
    return copy;
  };
  if (global.Document) define(global.Document.prototype, 'cloneNode', cloneNode);
  define(document, 'cloneNode', cloneNode);
  // documents made by scripts have the prototype's members only
  for (const name of ['parentNode', 'parentElement', 'ownerDocument', 'nextSibling', 'previousSibling',
    'nodeValue', 'textContent', 'location']) {
    if (global.Document) getter(global.Document.prototype, name, () => null);
  }

  for (const name of ['parentNode', 'parentElement', 'ownerDocument', 'nextSibling', 'previousSibling',
    'nodeValue', 'textContent']) {
    getter(document, name, () => null);
  }
  const elements = () => Array.from(document.childNodes).filter((node) => node.nodeType === 1);
  getter(document, 'children', elements);
  getter(document, 'firstElementChild', () => elements()[0] || null);
  getter(document, 'lastElementChild', () => elements().pop() || null);
  const all = (selector) => Array.from(document.querySelectorAll(selector));
  getter(document, 'anchors', () => all('a[name]'));
  getter(document, 'embeds', () => all('embed'));
  getter(document, 'plugins', () => all('embed'));
  getter(document, 'applets', () => []);

  const reflect = (property, element, attribute) => getter(document, property,
    () => (element() && element().getAttribute(attribute)) || '',
    (value) => { if (element()) element().setAttribute(attribute, String(value)); });
  reflect('dir', () => document.documentElement, 'dir');
  const body = () => document.body;
  for (const [property, attribute] of [['bgColor', 'bgcolor'], ['fgColor', 'text'], ['linkColor', 'link'],
    ['vlinkColor', 'vlink'], ['alinkColor', 'alink']]) {
    reflect(property, body, attribute);
  }
  getter(document, 'designMode', () => 'off', noop);
  const opened = new Date();
  getter(document, 'lastModified', () => {
    const two = (n) => String(n).padStart(2, '0');
    return `${two(opened.getMonth() + 1)}/${two(opened.getDate())}/${opened.getFullYear()} `
      + `${two(opened.getHours())}:${two(opened.getMinutes())}:${two(opened.getSeconds())}`;
  });

  // no editing commands, full screen, pointer lock or picture in picture
  for (const name of ['execCommand', 'queryCommandEnabled', 'queryCommandIndeterm', 'queryCommandState',
    'queryCommandSupported']) {
    define(document, name, () => false);
  }
  define(document, 'queryCommandValue', () => '');
  for (const name of ['fullscreen', 'fullscreenEnabled', 'pictureInPictureEnabled', 'mozFullScreen',
    'mozFullScreenEnabled']) {
    getter(document, name, () => false);
  }
  for (const name of ['fullscreenElement', 'mozFullScreenElement', 'pointerLockElement',
    'pictureInPictureElement']) {
    getter(document, name, () => null);
  }
  define(document, 'exitFullscreen', () => Promise.reject(new TypeError('Not in full screen')));
  define(document, 'exitPointerLock', noop);
  // `write` appends, so there is no stream to reopen
  define(document, 'open', () => document);
  for (const name of ['close', 'clear', 'captureEvents', 'releaseEvents']) define(document, name, noop);
  define(document, 'hasStorageAccess', () => Promise.resolve(true));
  define(document, 'requestStorageAccess', () => Promise.resolve());

  // fonts are fetched by the renderer, so scripts are never kept waiting
  const fonts = new global.EventTarget();
  Object.setPrototypeOf(fonts, interfaceFor('FontFaceSet', global.EventTarget).prototype);
  Object.assign(fonts, {
    status: 'loaded', size: 0, onloading: null, onloadingdone: null, onloadingerror: null,
    check: () => true, load: () => Promise.resolve([]), forEach: noop,
  });
  fonts.ready = Promise.resolve(fonts);
  getter(document, 'fonts', () => fonts);

  // ---- interfaces of the singletons ----
  adopt(global.history, 'History');
  adopt(global.screen, 'Screen');
  adopt(global.location, 'Location');
  adopt(global.crypto, 'Crypto');
  adopt(global.performance, 'Performance');
  // the methods belong to Storage.prototype, where pages wrap them
  const Storage = interfaceFor('Storage');
  const areas = new WeakMap();
  const area = (object) => {
    const found = areas.get(object);
    if (!found) throw new TypeError('Illegal invocation');
    return found;
  };
  for (const storage of [global.localStorage, global.sessionStorage]) {
    if (!storage) continue;
    const own = {};
    for (const name of ['getItem', 'setItem', 'removeItem', 'clear', 'key']) {
      own[name] = storage[name];
      delete storage[name];
    }
    own.length = Object.getOwnPropertyDescriptor(storage, 'length').get;
    delete storage.length;
    areas.set(storage, own);
    adopt(storage, 'Storage');
  }
  for (const [name, needed] of [['getItem', 1], ['setItem', 2], ['removeItem', 1], ['clear', 0], ['key', 1]]) {
    define(Storage.prototype, name, function (...args) {
      const own = area(this);
      if (args.length < needed) throw new TypeError(`${name} requires ${needed} arguments`);
      if (name === 'key') return own.key(args[0] >>> 0);
      return own[name](...args.map((value) => `${value}`));
    });
  }
  // stored keys are also properties of the storage area
  const named = (object) => {
    const own = areas.get(object);
    // a property of the object or its prototypes hides a key of the same name
    const item = (key) => (typeof key === 'string' && !(key in object) ? own.getItem(key) : null);
    const proxy = new Proxy(object, {
      get: (target, key) => {
        const value = item(key);
        return value === null ? Reflect.get(target, key) : value;
      },
      set: (target, key, value) => {
        if (typeof key !== 'string') return Reflect.set(target, key, value);
        own.setItem(key, `${value}`);
        return true;
      },
      has: (target, key) => item(key) !== null || Reflect.has(target, key),
      deleteProperty: (target, key) => {
        if (item(key) === null) return Reflect.deleteProperty(target, key);
        own.removeItem(key);
        return true;
      },
      defineProperty: (target, key, descriptor) => {
        if (typeof key !== 'string') return Reflect.defineProperty(target, key, descriptor);
        if (!('value' in descriptor)) return false;
        own.setItem(key, `${descriptor.value}`);
        return true;
      },
      getOwnPropertyDescriptor: (target, key) => {
        const value = item(key);
        return value === null ? Reflect.getOwnPropertyDescriptor(target, key)
          : { value, writable: true, enumerable: true, configurable: true };
      },
      ownKeys: (target) => {
        const keys = Array.from({ length: own.length() }, (_, index) => own.key(index))
          .filter((key) => key !== null && !(key in target));
        return keys.concat(Reflect.ownKeys(target));
      },
    });
    areas.set(proxy, own);
    return proxy;
  };
  for (const name of ['localStorage', 'sessionStorage']) {
    if (global[name]) global[name] = named(global[name]);
  }
  getter(Storage.prototype, 'length', function () { return area(this).length(); });

  // ---- ARIA reflection ----
  if (global.Element) {
    const element = global.Element.prototype;
    const lower = (value) => value.replace(/[A-Z]/g, (letter) => letter.toLowerCase());
    const reflect = (property, attribute, convert) => {
      getter(element, property, function () { return convert(this.getAttribute(attribute)); }, function (value) {
        if (value === null || value === undefined) this.removeAttribute(attribute);
        else this.setAttribute(attribute, `${value}`);
      });
    };
    for (const name of ['', 'BrailleLabel', 'BrailleRoleDescription', 'ColCount', 'ColIndex', 'ColIndexText',
      'ColSpan', 'Description', 'KeyShortcuts', 'Label', 'Level', 'Placeholder', 'PosInSet', 'Relevant',
      'RoleDescription', 'RowCount', 'RowIndex', 'RowIndexText', 'RowSpan', 'SetSize', 'ValueMax',
      'ValueMin', 'ValueNow', 'ValueText']) {
      if (name) reflect(`aria${name}`, `aria-${lower(name)}`, (value) => value);
      else reflect('role', 'role', (value) => value);
    }
    // property, keywords, value when absent, value when unrecognised, value when empty
    const boolean = ['true', 'false'];
    for (const [name, keywords, absent, invalid, empty] of [
      ['Atomic', boolean, null, 'false', 'false'],
      ['AutoComplete', ['inline', 'list', 'both', 'none'], 'none', 'none'],
      ['Busy', boolean, 'false', 'false', 'false'],
      ['Checked', ['true', 'false', 'mixed'], null, null, null],
      ['Current', ['page', 'step', 'location', 'date', 'time', 'true', 'false'], 'false', 'true', 'false'],
      ['Disabled', boolean, 'false', 'false', 'false'],
      ['Expanded', boolean, null, null, null],
      ['HasPopup', ['true', 'false', 'menu', 'dialog', 'listbox', 'tree', 'grid'], null, 'false'],
      ['Hidden', boolean, 'false', 'false', 'false'],
      ['Invalid', ['true', 'false', 'spelling', 'grammar'], 'false', 'true', 'false'],
      ['Live', ['polite', 'assertive', 'off'], 'off', 'off'],
      ['Modal', boolean, 'false', 'false', 'false'],
      ['MultiLine', boolean, 'false', 'false', 'false'],
      ['MultiSelectable', boolean, 'false', 'false', 'false'],
      ['Orientation', ['horizontal', 'vertical'], null, null, null],
      ['Pressed', ['true', 'false', 'mixed'], null, null, null],
      ['ReadOnly', boolean, 'false', 'false', 'false'],
      ['Required', boolean, 'false', 'false', 'false'],
      ['Selected', boolean, null, null, null],
      ['Sort', ['ascending', 'descending', 'other', 'none'], 'none', 'none'],
    ]) {
      reflect(`aria${name}`, `aria-${lower(name)}`, (value) => {
        if (value === null) return absent;
        if (value === '' && empty !== undefined) return empty;
        const keyword = lower(value);
        return keywords.includes(keyword) ? keyword : invalid;
      });
    }
  }

  // ---- navigator ----
  const navigator = global.navigator;
  if (!navigator) return;
  const Navigator = interfaceFor('Navigator');
  // as in Firefox, the members live on the prototype
  for (const name of Object.getOwnPropertyNames(navigator)) {
    const found = Object.getOwnPropertyDescriptor(navigator, name);
    if (!found.configurable) continue;
    delete navigator[name];
    const get = found.get || (() => found.value);
    Object.defineProperty(Navigator.prototype, name, { get, enumerable: true, configurable: true });
  }
  Object.setPrototypeOf(navigator, Navigator.prototype);

  const value = (name, result) => getter(Navigator.prototype, name, () => result);
  value('appCodeName', 'Mozilla');
  value('productSub', '20100101');
  value('vendorSub', '');
  value('oscpu', navigator.platform);
  value('doNotTrack', 'unspecified');
  value('globalPrivacyControl', false);
  value('pdfViewerEnabled', false);
  const list = (type) => {
    const object = Object.create(interfaceFor(type).prototype);
    Object.assign(object, { length: 0, item: () => null, namedItem: () => null });
    if (type === 'PluginArray') object.refresh = noop;
    return object;
  };
  for (const [name, type] of [['plugins', 'PluginArray'], ['mimeTypes', 'MimeTypeArray']]) {
    const empty = list(type);
    Object.defineProperty(Navigator.prototype, name, { get: () => empty, enumerable: true, configurable: true });
  }
  define(Navigator.prototype, 'javaEnabled', () => false);
  define(Navigator.prototype, 'taintEnabled', () => false);
  define(Navigator.prototype, 'getGamepads', () => []);

  // same origin only, like the rest of script networking
  define(Navigator.prototype, 'sendBeacon', (url, data) => {
    const target = new global.URL(String(url), document.baseURI);
    if (!/^https?:$/.test(target.protocol)) throw new TypeError('sendBeacon needs an HTTP(S) URL');
    const text = data === undefined || data === null || typeof data === 'string'
      || data instanceof global.URLSearchParams;
    if (!global.fetch || !text || target.origin !== global.location.origin) return false;
    global.fetch(target.href, { method: 'POST', body: data }).catch(noop);
    return true;
  });

  // every permission is refused: nothing behind them is implemented
  const PermissionStatus = interfaceFor('PermissionStatus', global.EventTarget);
  const permissions = Object.create(interfaceFor('Permissions').prototype);
  permissions.query = (descriptor) => {
    if (!descriptor || !descriptor.name) return Promise.reject(new TypeError('Expected a permission name'));
    const status = new global.EventTarget();
    Object.setPrototypeOf(status, PermissionStatus.prototype);
    Object.assign(status, { name: String(descriptor.name), state: 'denied', onchange: null });
    return Promise.resolve(status);
  };
  value('permissions', permissions);
  const geolocation = Object.create(interfaceFor('Geolocation').prototype);
  const refuse = (success, failure) => {
    if (typeof success !== 'function') throw new TypeError('Expected a callback');
    if (failure) {
      setTimeout(() => failure({
        code: 1, message: 'Geolocation is not available',
        PERMISSION_DENIED: 1, POSITION_UNAVAILABLE: 2, TIMEOUT: 3,
      }), 0);
    }
  };
  geolocation.getCurrentPosition = refuse;
  geolocation.watchPosition = (success, failure) => { refuse(success, failure); return 0; };
  geolocation.clearWatch = noop;
  value('geolocation', geolocation);

  // dataset is a live view of the data-* attributes
  const DOMStringMap = interfaceFor('DOMStringMap');
  const datasets = new WeakMap();
  const attributeName = (key) => 'data-' + key.replace(/[A-Z]/g, (c) => '-' + c.toLowerCase());
  const propertyName = (name) => name.slice(5).replace(/-([a-z])/g, (m, c) => c.toUpperCase());
  const keys = (element) => element.getAttributeNames()
    .filter((name) => name.startsWith('data-') && !/[A-Z]/.test(name)).map(propertyName);
  const lookup = (element, key) => (typeof key === 'string' && !/-[a-z]/.test(key)
    ? element.getAttribute(attributeName(key)) : null);
  const dataset = (element) => {
    let map = datasets.get(element);
    if (map) return map;
    map = new Proxy(Object.create(DOMStringMap.prototype), {
      get(target, key, receiver) {
        const value = lookup(element, key);
        return value !== null ? value : Reflect.get(target, key, receiver);
      },
      set(target, key, value, receiver) {
        if (typeof key !== 'string') return Reflect.set(target, key, value, receiver);
        if (/-[a-z]/.test(key)) throw new DOMException('Invalid dataset property name', 'SyntaxError');
        element.setAttribute(attributeName(key), String(value));
        return true;
      },
      has: (target, key) => lookup(element, key) !== null || Reflect.has(target, key),
      deleteProperty(target, key) {
        if (lookup(element, key) === null) return Reflect.deleteProperty(target, key);
        element.removeAttribute(attributeName(key));
        return true;
      },
      defineProperty(target, key, descriptor) {
        if (typeof key !== 'string') return Reflect.defineProperty(target, key, descriptor);
        if (!('value' in descriptor)) return false;
        this.set(target, key, descriptor.value);
        return true;
      },
      ownKeys: (target) => [...new Set([...keys(element), ...Reflect.ownKeys(target)])],
      getOwnPropertyDescriptor(target, key) {
        const value = lookup(element, key);
        return value === null ? Reflect.getOwnPropertyDescriptor(target, key)
          : { value, writable: true, enumerable: true, configurable: true };
      },
    });
    datasets.set(element, map);
    return map;
  };
  Object.defineProperty(global.Element.prototype, 'dataset', {
    get() { return dataset(this); }, enumerable: true, configurable: true,
  });
}());
