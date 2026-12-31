// Common web platform objects that need nothing from the engine beyond the DOM
// bindings already installed. `random(n)` returns n random bytes; `supports` is
// `CSS.supports`; `mutations` is the log of DOM changes (see mutation.rs);
// `decoder` makes the decoder behind a `TextDecoder` (see text_decoder.rs).
(function (random, supports, mutations, decoder, parsePiAttributes, copyPlatform, stageTransfer, commitTransfers, portHooks) {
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

  // ---- strings and bytes ----
  const B64 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
  const invalid = () => { throw new Error('InvalidCharacterError'); };
  define(global, 'btoa', (input) => {
    const s = String(input);
    let out = '';
    for (let i = 0; i < s.length; i += 3) {
      const [a, b, c] = [0, 1, 2].map((k) => (i + k < s.length ? s.charCodeAt(i + k) : 0));
      if (a > 255 || b > 255 || c > 255) invalid();
      const n = (a << 16) | (b << 8) | c;
      const have = Math.min(3, s.length - i);
      out += B64[n >> 18] + B64[(n >> 12) & 63] + (have > 1 ? B64[(n >> 6) & 63] : '=') + (have > 2 ? B64[n & 63] : '=');
    }
    return out;
  });
  define(global, 'atob', (input) => {
    let s = String(input).replace(/[\t\n\f\r ]/g, '');
    if (s.length % 4 === 0) s = s.replace(/==?$/, '');
    if (s.length % 4 === 1 || /[^A-Za-z0-9+/]/.test(s)) invalid();
    let out = '';
    let bits = 0;
    let held = 0;
    for (const c of s) {
      held = ((held << 6) | B64.indexOf(c)) & 0xffffff;
      bits += 6;
      if (bits >= 8) {
        bits -= 8;
        out += String.fromCharCode((held >> bits) & 255);
      }
    }
    return out;
  });

  class TextEncoder {
    get encoding() { return 'utf-8'; }
    encode(input = '') {
      const bytes = [];
      for (const ch of String(input).toWellFormed()) {
        const c = ch.codePointAt(0);
        if (c < 0x80) bytes.push(c);
        else if (c < 0x800) bytes.push(0xc0 | (c >> 6), 0x80 | (c & 63));
        else if (c < 0x10000) bytes.push(0xe0 | (c >> 12), 0x80 | ((c >> 6) & 63), 0x80 | (c & 63));
        else bytes.push(0xf0 | (c >> 18), 0x80 | ((c >> 12) & 63), 0x80 | ((c >> 6) & 63), 0x80 | (c & 63));
      }
      return new Uint8Array(bytes);
    }
    encodeInto(input, target) {
      let read = 0;
      let written = 0;
      for (const ch of String(input)) {
        const bytes = this.encode(ch);
        if (written + bytes.length > target.length) break;
        target.set(bytes, written);
        written += bytes.length;
        read += ch.length;
      }
      return { read, written };
    }
  }
  class TextDecoder {
    #decoder;
    constructor(label = 'utf-8', options = {}) {
      const fatal = !!(options && options.fatal);
      const ignoreBOM = !!(options && options.ignoreBOM);
      this.#decoder = decoder(`${label}`, fatal, ignoreBOM);
      Object.defineProperties(this, {
        fatal: { value: fatal, enumerable: true },
        ignoreBOM: { value: ignoreBOM, enumerable: true },
      });
    }
    get encoding() { return this.#decoder.encoding; }
    decode(input, options = {}) {
      if (input !== undefined && !ArrayBuffer.isView(input) && !(input instanceof ArrayBuffer)
          && Object.prototype.toString.call(input) !== '[object SharedArrayBuffer]') {
        throw new TypeError('Expected an ArrayBuffer or a view of one');
      }
      return this.#decoder.decode(input, !!(options && options.stream));
    }
  }
  define(global, 'TextEncoder', TextEncoder);
  define(global, 'TextDecoder', TextDecoder);

  const cloneError = (message) => new global.DOMException(message || 'The value cannot be cloned', 'DataCloneError');
  // whether `v` has the internal slot the method reads, whatever its prototype says
  const branded = (method, v) => {
    try { method.call(v); return true; } catch { return false; }
  };
  const boxed = [Boolean, Number, String, BigInt].map((type) => type.prototype.valueOf);
  const slot = (type, name) => Object.getOwnPropertyDescriptor(type.prototype, name).get;
  const regExpSource = slot(RegExp, 'source');
  const dateValue = Date.prototype.getTime;
  const mapSize = slot(Map, 'size');
  const setSize = slot(Set, 'size');
  const bufferLength = slot(ArrayBuffer, 'byteLength');
  const errorTypes = { Error, EvalError, RangeError, ReferenceError, SyntaxError, TypeError, URIError };
  const unclonable = ['WeakMap', 'WeakSet', 'WeakRef', 'Promise', 'FinalizationRegistry'];
  const arrayFrom = Array.from.bind(Array);
  const arrayMap = Function.prototype.call.bind(Array.prototype.map);
  const CloneMap = Map;
  const seenHas = Function.prototype.call.bind(Map.prototype.has);
  const seenGet = Function.prototype.call.bind(Map.prototype.get);
  const seenSet = Function.prototype.call.bind(Map.prototype.set);
  define(global, 'structuredClone', (value, options) => {
    const seen = new CloneMap();
    const transfer = arrayFrom((options && options.transfer) || []);
    // a transferred port is replaced by a new one that takes over its end
    const ports = [];
    for (const entry of transfer) {
      if (seenHas(seen, entry)) throw cloneError('The transfer list contains a duplicate');
      const end = portEnd(entry);
      if (end === undefined) {
        seenSet(seen, entry, stageTransfer(entry));
        continue;
      }
      if (end === null) throw cloneError('The port has already been transferred');
      ports.push(entry);
      seenSet(seen, entry, new MessagePort());
    }
    const clone = (v) => {
      if (typeof v === 'function' || typeof v === 'symbol') throw cloneError();
      if (v === null || typeof v !== 'object') return v;
      if (seenHas(seen, v)) {
        if (seenGet(seen, v) === null) seenSet(seen, v, stageTransfer(v, true));
        return seenGet(seen, v);
      }
      const keep = (out) => { seenSet(seen, v, out); return out; };
      const platform = copyPlatform(v);
      if (platform !== undefined) return keep(platform);
      const properties = (out) => {
        for (const k of Object.keys(v)) {
          // a getter run for an earlier property may have removed this one
          if (!Object.prototype.hasOwnProperty.call(v, k)) continue;
          Object.defineProperty(out, k, { value: clone(v[k]), writable: true, enumerable: true, configurable: true });
        }
        return out;
      };
      if (Array.isArray(v)) return properties(keep(new Array(v.length)));
      for (const valueOf of boxed) {
        if (branded(valueOf, v)) return keep(Object(valueOf.call(v)));
      }
      if (branded(dateValue, v)) return keep(new Date(dateValue.call(v)));
      if (v !== RegExp.prototype && branded(regExpSource, v)) {
        // the constructor escapes a slash again
        return keep(new RegExp(regExpSource.call(v).replace(/\\\//g, '/'), v.flags));
      }
      if (branded(bufferLength, v)) {
        if (!v.resizable) return keep(v.slice(0));
        const out = keep(new ArrayBuffer(v.byteLength, { maxByteLength: v.maxByteLength }));
        new Uint8Array(out).set(new Uint8Array(v));
        return out;
      }
      if (ArrayBuffer.isView(v)) {
        const buffer = clone(v.buffer);
        const View = v instanceof DataView ? DataView
          : global[Object.prototype.toString.call(v).slice(8, -1)] || v.constructor;
        return keep(new View(buffer, v.byteOffset, v instanceof DataView ? v.byteLength : v.length));
      }
      if (branded(mapSize, v)) {
        const out = keep(new Map());
        for (const [k, item] of Array.from(Map.prototype.entries.call(v))) out.set(clone(k), clone(item));
        return out;
      }
      if (branded(setSize, v)) {
        const out = keep(new Set());
        for (const item of Array.from(Set.prototype.values.call(v))) out.add(clone(item));
        return out;
      }
      if (v instanceof Error) {
        const type = Object.prototype.hasOwnProperty.call(errorTypes, v.name) ? errorTypes[v.name] : Error;
        const out = keep(Object.create(type.prototype));
        const put = (k, item) => Object.defineProperty(out, k, { value: item, writable: true, configurable: true });
        const message = Object.getOwnPropertyDescriptor(v, 'message');
        if (message && 'value' in message) put('message', String(message.value));
        if (Object.prototype.hasOwnProperty.call(v, 'cause')) put('cause', clone(v.cause));
        if (typeof v.stack === 'string') put('stack', v.stack);
        return out;
      }
      if (global.File && v instanceof global.File) {
        return keep(new global.File([v], v.name, { type: v.type, lastModified: v.lastModified }));
      }
      if (global.Blob && v instanceof global.Blob) return keep(v.slice(0, v.size, v.type));
      if (global.DOMException && v instanceof global.DOMException) {
        return keep(new global.DOMException(v.message, v.name));
      }
      const kind = Object.prototype.toString.call(v).slice(8, -1);
      if (unclonable.includes(kind)) throw cloneError();
      // platform objects, the window and nodes among them, are not serializable
      if (v === global || (global.Node && v instanceof global.Node)
          || (global.EventTarget && v instanceof global.EventTarget) || (global.Event && v instanceof global.Event)) {
        throw cloneError();
      }
      return properties(keep({}));
    };
    const out = clone(value);
    const others = transfer.filter((entry) => !ports.includes(entry));
    if (others.length) commitTransfers(others, arrayMap(others, entry => seenGet(seen, entry)));
    for (const port of ports) MessagePort.move(MessagePort.release(port), seenGet(seen, port));
    return out;
  });

  if (!global.crypto) define(global, 'crypto', {});
  define(global.crypto, 'getRandomValues', (array) => {
    if (!ArrayBuffer.isView(array) || array.byteLength > 65536) throw new TypeError('Expected an integer typed array');
    new Uint8Array(array.buffer, array.byteOffset, array.byteLength).set(random(array.byteLength));
    return array;
  });
  define(global.crypto, 'randomUUID', () => {
    const b = Array.from(random(16));
    b[6] = (b[6] & 15) | 64;
    b[8] = (b[8] & 63) | 128;
    const h = b.map((v) => v.toString(16).padStart(2, '0')).join('');
    return `${h.slice(0, 8)}-${h.slice(8, 12)}-${h.slice(12, 16)}-${h.slice(16, 20)}-${h.slice(20)}`;
  });

  // ---- scheduling and messaging ----
  define(global, 'requestIdleCallback', (callback) =>
    setTimeout(() => callback({ didTimeout: false, timeRemaining: () => 50 }), 1));
  define(global, 'cancelIdleCallback', (id) => clearTimeout(id));
  define(global, 'reportError', (error) => console.error('Uncaught ' + error));

  class EventTarget {
    #listeners = new Map();
    addEventListener(type, listener, options) {
      if (!listener) return;
      const list = this.#listeners.get(type) || [];
      if (!list.some((l) => l.listener === listener)) list.push({ listener, once: !!(options && options.once) });
      this.#listeners.set(type, list);
    }
    removeEventListener(type, listener) {
      const list = this.#listeners.get(type) || [];
      this.#listeners.set(type, list.filter((l) => l.listener !== listener));
    }
    dispatchEvent(event) {
      for (const entry of [...(this.#listeners.get(event.type) || [])]) {
        if (entry.once) this.removeEventListener(event.type, entry.listener);
        try {
          if (typeof entry.listener === 'function') entry.listener.call(this, event);
          else entry.listener.handleEvent(event);
        } catch (error) { global.reportError(error); }
      }
      return !event.defaultPrevented;
    }
  }
  define(global, 'EventTarget', EventTarget);

  // ---- message channels ----
  // An end of a channel outlives the port object that holds it: transferring
  // a port leaves its end to a new port, which may belong to another document.
  // Messages wait in the end's queue until its port has been started.
  class MessagePort extends EventTarget {
    #end = null;
    #onmessage = null;
    static pair() {
      const a = MessagePort.adopt({ peer: null, queue: [] });
      const b = MessagePort.adopt({ peer: null, queue: [] });
      a.#end.peer = b.#end;
      b.#end.peer = a.#end;
      return [a, b];
    }
    // the end of a port (null once transferred); throws for anything else
    static endOf(port) { return port.#end; }
    static adopt(end) { return MessagePort.move(end, new MessagePort()); }
    // take the end away from its port, which is then of no use
    static release(port) {
      const end = port.#end;
      port.#end = null;
      end.drain = null;
      end.started = false;
      return end;
    }
    static move(end, port) {
      port.#end = end;
      end.home = global;
      end.started = false;
      end.drain = () => {
        while (port.#end === end && end.started && end.queue.length) {
          const [message, ends, from] = end.queue.shift();
          // a value made in another document is copied into this one
          const data = from === global ? message : global.structuredClone(message);
          const ports = Object.freeze(ends.map((transferred) => MessagePort.adopt(transferred)));
          const event = {
            type: 'message', data, target: port, currentTarget: port, origin: '', lastEventId: '',
            source: null, ports,
          };
          if (port.#onmessage) {
            try { port.#onmessage.call(port, event); } catch (error) { global.reportError(error); }
          }
          port.dispatchEvent(event);
        }
      };
      return port;
    }
    postMessage(message, options) {
      const end = this.#end;
      const list = options && typeof options[Symbol.iterator] === 'function' ? options : options && options.transfer;
      const transfer = Array.from(list || []);
      const ports = transfer.filter((entry) => portEnd(entry) !== undefined);
      for (const port of ports) {
        const moving = portEnd(port);
        if (port === this || moving === null || (end && moving === end.peer) || ports.indexOf(port) !== ports.lastIndexOf(port)) {
          throw cloneError('The port cannot be transferred');
        }
      }
      const data = global.structuredClone(message, { transfer: transfer.filter((entry) => !ports.includes(entry)) });
      const ends = ports.map((port) => MessagePort.release(port));
      const to = end && end.peer;
      if (!to) return;
      to.queue.push([data, ends, global]);
      setTimeout(() => { if (to.drain) to.drain(); }, 0);
    }
    get onmessage() { return this.#onmessage; }
    set onmessage(handler) {
      this.#onmessage = typeof handler === 'function' ? handler : null;
      this.start();
    }
    start() {
      const end = this.#end;
      if (!end || end.started) return;
      end.started = true;
      setTimeout(() => { if (end.drain) end.drain(); }, 0);
    }
    close() {
      const end = this.#end;
      if (!end) return;
      if (end.peer) end.peer.peer = null;
      end.peer = null;
      end.queue.length = 0;
    }
    get [Symbol.toStringTag]() { return 'MessagePort'; }
  }
  // the end held by a port, null for a port that was transferred, and
  // undefined for anything that is not a port
  const portEnd = (value) => {
    if (value === null || typeof value !== 'object') return undefined;
    try { return MessagePort.endOf(value); } catch { return undefined; }
  };
  define(global, 'MessagePort', MessagePort);
  define(global, 'MessageChannel', class MessageChannel {
    constructor() { [this.port1, this.port2] = MessagePort.pair(); }
  });
  // for window.postMessage, which hands ports from one document to another
  portHooks(
    (value) => {
      const end = portEnd(value);
      if (end === null) throw cloneError('The port has already been transferred');
      return end !== undefined;
    },
    (port) => MessagePort.release(port),
    (end) => MessagePort.adopt(end),
  );

  // ---- style declarations ----
  // Declarations are made natively, with CSSStyleProperties.prototype.
  class CSSStyleDeclaration {
    constructor() { throw new TypeError('Illegal constructor'); }
  }
  class CSSStyleProperties extends CSSStyleDeclaration {}
  define(global, 'CSSStyleDeclaration', CSSStyleDeclaration);
  define(global, 'CSSStyleProperties', CSSStyleProperties);

  // ---- event interfaces ----
  if (typeof global.Event === 'function') {
    for (const name of ['KeyboardEvent', 'InputEvent', 'TouchEvent', 'MessageEvent',
      'ProgressEvent', 'StorageEvent']) {
      if (name in global) continue;
      const holder = {
        [name]: function (type, init) {
          const event = new global.Event(type, init);
          for (const key of Object.keys(init || {})) {
            if (!['bubbles', 'cancelable', 'composed'].includes(key)) {
              Object.defineProperty(event, key, { value: init[key], enumerable: true, configurable: true });
            }
          }
          Object.setPrototypeOf(event, holder[name].prototype);
          return event;
        },
      };
      Object.setPrototypeOf(holder[name].prototype, global.Event.prototype);
      define(global, name, holder[name]);
    }
  }

  // ---- DOM conveniences over the basic node operations ----
  const toNode = (value) => (value !== null && typeof value === 'object' ? value : document.createTextNode(String(value)));
  const insertAll = (parent, items, before) => {
    for (const item of items) parent.insertBefore(toNode(item), before);
  };
  const parentNode = {
    append(...items) { insertAll(this, items, null); },
    prepend(...items) { insertAll(this, items, this.firstChild); },
    replaceChildren(...items) {
      while (this.firstChild) this.removeChild(this.firstChild);
      insertAll(this, items, null);
    },
  };
  const childNode = {
    before(...items) { if (this.parentNode) insertAll(this.parentNode, items, this); },
    after(...items) { if (this.parentNode) insertAll(this.parentNode, items, this.nextSibling); },
    replaceWith(...items) {
      const parent = this.parentNode;
      if (!parent) return;
      insertAll(parent, items, this);
      if (!items.includes(this)) parent.removeChild(this);
    },
  };
  // the DOM standard's "locate a namespace"
  const XML_NAMESPACE = 'http://www.w3.org/XML/1998/namespace';
  const XMLNS_NAMESPACE = 'http://www.w3.org/2000/xmlns/';
  const namespaceElement = (node) => {
    switch (node.nodeType) {
      case 1: return node;
      case 9: return node.documentElement;
      case 10: case 11: return null;
      case 2: return node.ownerElement;
      default: return node.parentElement;
    }
  };
  const locateNamespace = (node, prefix) => {
    let element = namespaceElement(node);
    if (!element) return null;
    if (prefix === 'xml') return XML_NAMESPACE;
    if (prefix === 'xmlns') return XMLNS_NAMESPACE;
    for (; element; element = element.parentElement) {
      if (element.namespaceURI !== null && (element.prefix || null) === prefix) return element.namespaceURI;
      for (const attribute of Array.from(element.attributes)) {
        if (attribute.namespaceURI !== XMLNS_NAMESPACE) continue;
        if (prefix === null ? attribute.prefix === null && attribute.localName === 'xmlns'
          : attribute.prefix === 'xmlns' && attribute.localName === prefix) return attribute.value || null;
      }
    }
    return null;
  };
  const nodeMethods = {
    replaceChild(node, child) {
      if (node !== child) {
        this.insertBefore(node, child);
        this.removeChild(child);
      }
      return child;
    },
    contains(other) {
      for (let node = other; node; node = node.parentNode) if (node === this) return true;
      return false;
    },
    isSameNode(other) { return this === other; },
    lookupNamespaceURI(prefix) {
      return locateNamespace(this, prefix === undefined || prefix === '' ? null : prefix);
    },
    isDefaultNamespace(namespace) {
      return locateNamespace(this, null) === (namespace === undefined || namespace === '' ? null : namespace);
    },
    lookupPrefix(namespace) {
      if (!namespace) return null;
      for (let element = namespaceElement(this); element; element = element.parentElement) {
        if (element.namespaceURI === namespace && element.prefix !== null) return element.prefix;
        for (const attribute of Array.from(element.attributes)) {
          if (attribute.prefix === 'xmlns' && attribute.value === namespace) return attribute.localName;
        }
      }
      return null;
    },
    isEqualNode(other) {
      if (!other || this.nodeType !== other.nodeType || this.nodeName !== other.nodeName) return false;
      if (this.nodeType === 1) {
        if (this.attributes.length !== other.attributes.length) return false;
        for (const { name, value } of Array.from(this.attributes)) {
          if (other.getAttribute(name) !== value) return false;
        }
      } else if (this.nodeValue !== other.nodeValue) {
        return false;
      }
      const a = this.childNodes;
      const b = other.childNodes;
      return a.length === b.length && Array.from(a).every((n, i) => n.isEqualNode(b[i]));
    },
    normalize() {
      for (const child of Array.from(this.childNodes)) {
        if (child.nodeType === 3) {
          if (!child.data) { this.removeChild(child); continue; }
          let next = child.nextSibling;
          while (next && next.nodeType === 3) {
            child.data += next.data;
            this.removeChild(next);
            next = child.nextSibling;
          }
        } else {
          child.normalize();
        }
      }
    },
  };
  const install = (target, methods) => {
    for (const [name, method] of Object.entries(methods)) define(target, name, method);
  };
  const proto = (name) => global[name] && global[name].prototype;
  const fragmentProto = Object.getPrototypeOf(document.createDocumentFragment());
  install(proto('Node'), nodeMethods);
  install(document, nodeMethods);
  for (const target of [proto('Element'), fragmentProto, document]) install(target, parentNode);
  for (const target of [proto('Element'), proto('CharacterData'), proto('DocumentType')]) install(target, childNode);

  const element = proto('Element');
  install(element, {
    toggleAttribute(name, force) {
      const has = this.hasAttribute(name);
      const want = force === undefined ? !has : !!force;
      if (want && !has) this.setAttribute(name, '');
      if (!want && has) this.removeAttribute(name);
      return want;
    },
    getAttributeNames() { return Array.from(this.attributes, (a) => a.name); },
    insertAdjacentElement(position, node) {
      const parent = this.parentNode;
      switch (String(position).toLowerCase()) {
        case 'beforebegin': if (!parent) return null; parent.insertBefore(node, this); break;
        case 'afterbegin': this.insertBefore(node, this.firstChild); break;
        case 'beforeend': this.appendChild(node); break;
        case 'afterend': if (!parent) return null; parent.insertBefore(node, this.nextSibling); break;
        default: throw new SyntaxError('Invalid position: ' + position);
      }
      return node;
    },
    insertAdjacentText(position, text) { this.insertAdjacentElement(position, document.createTextNode(String(text))); },
    insertAdjacentHTML(position, html) {
      const outside = /^(beforebegin|afterend)$/i.test(position);
      const context = outside ? this.parentNode : this;
      const holder = document.createElement(context && context.nodeType === 1 && context.localName !== 'html' ? context.localName : 'body');
      holder.innerHTML = String(html);
      const fragment = document.createDocumentFragment();
      while (holder.firstChild) fragment.appendChild(holder.firstChild);
      this.insertAdjacentElement(position, fragment);
    },
  });

  // ---- MutationObserver ----
  const observers = new Set();
  const collect = () => {
    const wanted = [];
    for (const observer of observers) observer._list(wanted);
    const reactions = mutations.reactions;
    for (const [record, inside] of mutations.take(wanted.map(([node]) => node), !!reactions)) {
      if (reactions) reactions(record);
      const offers = new Map();
      for (const index of inside) {
        const [, options, observer] = wanted[index < 0 ? -1 - index : index];
        if (index >= 0 && !options.subtree) continue;
        if (!offers.has(observer)) offers.set(observer, []);
        offers.get(observer).push(options);
      }
      for (const [observer, options] of offers) observer._offer(record, options);
    }
  };
  const notify = () => {
    collect();
    if (mutations.react) mutations.react();
    for (const observer of [...observers]) observer._deliver();
  };
  class MutationObserver {
    #callback; #targets = new Map(); #records = [];
    constructor(callback) {
      if (typeof callback !== 'function') throw new TypeError('MutationObserver needs a callback');
      this.#callback = callback;
      Object.defineProperties(this, {
        _list: { value: (list) => { for (const [node, options] of this.#targets) list.push([node, options, this]); } },
        _offer: { value: (record, options) => this.#offer(record, options) },
        _deliver: { value: () => this.#deliver() },
      });
    }
    observe(target, options) {
      if (!target || typeof target.nodeType !== 'number') throw new TypeError('observe needs a node');
      const wanted = { ...options };
      if (wanted.attributes === undefined && (wanted.attributeFilter || wanted.attributeOldValue)) wanted.attributes = true;
      if (wanted.characterData === undefined && wanted.characterDataOldValue) wanted.characterData = true;
      if (!wanted.childList && !wanted.attributes && !wanted.characterData) {
        throw new TypeError('observe needs childList, attributes or characterData');
      }
      if (wanted.attributeFilter) wanted.attributeFilter = Array.from(wanted.attributeFilter, String);
      // changes made before this call are not for this observer
      if (observers.size) collect();
      this.#targets.set(target, wanted);
      observers.add(this);
      mutations.watch(notify);
    }
    disconnect() {
      this.#targets.clear();
      this.#records = [];
      observers.delete(this);
      if (!observers.size && !mutations.reactions) mutations.watch(null);
    }
    takeRecords() {
      collect();
      return this.#records.splice(0);
    }
    #offer(record, matching) {
      let wanted = false;
      let old = false;
      for (const options of matching) {
        if (!options[record.type]) continue;
        if (record.type === 'attributes' && options.attributeFilter
          && (record.attributeNamespace !== null || !options.attributeFilter.includes(record.attributeName))) continue;
        wanted = true;
        old ||= !!(record.type === 'attributes' ? options.attributeOldValue : options.characterDataOldValue);
      }
      if (wanted) this.#records.push(old ? record : { ...record, oldValue: null });
    }
    #deliver() {
      if (!this.#records.length) return;
      try {
        this.#callback.call(this, this.#records.splice(0), this);
      } catch (error) {
        global.reportError(error);
      }
    }
  }
  define(global, 'MutationObserver', MutationObserver);
  // for custom_elements.js, which reads the same log of changes
  mutations.collect = collect;
  mutations.start = () => mutations.watch(notify);

  // ---- animations ----
  // Nothing is drawn while an animation runs. It takes its real time, then
  // `finish` fires and a forwards fill leaves the last keyframe in place.
  const running = new Set();
  const finalStyles = (keyframes, reversed) => {
    const frames = Array.isArray(keyframes) ? keyframes : [];
    const styles = {};
    if (frames.length) {
      Object.assign(styles, frames[reversed ? 0 : frames.length - 1]);
    } else {
      for (const [name, values] of Object.entries(keyframes || {})) {
        styles[name] = Array.isArray(values) ? values[reversed ? 0 : values.length - 1] : values;
      }
    }
    for (const name of ['offset', 'easing', 'composite']) delete styles[name];
    return styles;
  };
  class Animation extends global.EventTarget {
    #timer; #left; #started; #resolve; #reject; #saved = null; #target; #styles; #fills;
    constructor(target, keyframes, options) {
      super();
      const timing = typeof options === 'object' && options ? options : { duration: options };
      const duration = Number(timing.duration) || 0;
      const iterations = timing.iterations === undefined ? 1 : Number(timing.iterations);
      this.#target = target;
      this.#styles = finalStyles(keyframes, timing.direction === 'reverse');
      this.#fills = timing.fill === 'forwards' || timing.fill === 'both';
      this.#left = Math.max(0, (Number(timing.delay) || 0) + (duration ? duration * iterations : 0) + (Number(timing.endDelay) || 0));
      this.id = timing.id || '';
      this.playState = 'idle';
      this.playbackRate = 1;
      this.onfinish = null;
      this.oncancel = null;
      this.effect = { target, getKeyframes: () => Array.from(Array.isArray(keyframes) ? keyframes : []), getTiming: () => ({ ...timing }) };
      this.ready = Promise.resolve(this);
      this.#renew();
      this.play();
    }
    #renew() {
      this.finished = new Promise((resolve, reject) => { this.#resolve = resolve; this.#reject = reject; });
      this.finished.catch(() => {});
    }
    #notify(type) {
      const event = new global.Event(type);
      if (typeof this['on' + type] === 'function') this['on' + type].call(this, event);
      this.dispatchEvent(event);
    }
    get currentTime() { return this.#started === undefined ? null : performance.now() - this.#started; }
    set currentTime(value) {}
    play() {
      if (this.playState === 'running') return;
      if (this.playState === 'finished') this.#renew();
      this.playState = 'running';
      this.#started = performance.now();
      running.add(this);
      if (Number.isFinite(this.#left)) this.#timer = setTimeout(() => this.finish(), this.#left);
    }
    pause() {
      if (this.playState !== 'running') return;
      clearTimeout(this.#timer);
      this.#left = Math.max(0, this.#left - (performance.now() - this.#started));
      this.playState = 'paused';
    }
    finish() {
      if (this.playState === 'finished') return;
      clearTimeout(this.#timer);
      this.#left = 0;
      this.playState = 'finished';
      running.delete(this);
      if (this.#fills && !this.#saved) this.#saved = this.#apply(this.#styles);
      this.#resolve(this);
      this.#notify('finish');
    }
    cancel() {
      if (this.playState === 'idle') return;
      const pending = this.playState !== 'finished';
      clearTimeout(this.#timer);
      this.playState = 'idle';
      running.delete(this);
      if (this.#saved) this.#apply(this.#saved);
      this.#saved = null;
      if (pending) {
        this.#reject(new Error('AbortError'));
        this.#notify('cancel');
      }
    }
    // Sets the given inline styles and returns the ones they replace.
    #apply(styles) {
      const old = {};
      for (const [name, value] of Object.entries(styles)) {
        old[name] = this.#target.style[name] || '';
        this.#target.style[name] = String(value);
      }
      return old;
    }
    commitStyles() { this.#apply(this.#styles); }
    persist() {}
    reverse() { this.play(); }
    updatePlaybackRate(rate) { this.playbackRate = rate; }
  }
  define(global, 'Animation', Animation);
  install(element, {
    animate(keyframes, options) { return new Animation(this, keyframes, options); },
    getAnimations(options) {
      const inside = !!(options && options.subtree);
      return [...running].filter(({ effect: { target } }) => target === this || (inside && this.contains(target)));
    },
  });
  define(document, 'getAnimations', () => [...running]);

  const reflectString = (target, property, attribute) =>
    getter(target, property, function () { return this.getAttribute(attribute) || ''; },
      function (value) { this.setAttribute(attribute, String(value)); });
  const html = proto('HTMLElement');
  reflectString(html, 'lang', 'lang');
  reflectString(html, 'accessKey', 'accesskey');
  // the value is kept apart from the attribute once a script sets it
  const nonces = new WeakMap();
  getter(html, 'nonce', function () {
    return nonces.has(this) ? nonces.get(this) : this.getAttribute('nonce') || '';
  }, function (value) { nonces.set(this, String(value)); });
  const reflectKeyword = (target, property, attribute, keywords) =>
    getter(target, property, function () {
      const value = (this.getAttribute(attribute) || '').toLowerCase();
      return keywords.includes(value) ? value : '';
    }, function (value) { this.setAttribute(attribute, String(value)); });
  reflectKeyword(html, 'enterKeyHint', 'enterkeyhint',
    ['enter', 'done', 'go', 'next', 'previous', 'search', 'send']);
  reflectKeyword(html, 'inputMode', 'inputmode',
    ['none', 'text', 'tel', 'url', 'email', 'numeric', 'decimal', 'search']);
  getter(html, 'hidden', function () {
    const value = this.getAttribute('hidden');
    return value?.toLowerCase() === 'until-found' ? 'until-found' : value !== null;
  }, function (value) {
    if (typeof value === 'symbol') throw new TypeError('Cannot convert a Symbol to a string');
    if (value != null && typeof value !== 'string' && typeof value !== 'boolean' && typeof value !== 'number') {
      value = String(value);
    }
    if (typeof value === 'string' && value.toLowerCase() === 'until-found') {
      this.setAttribute('hidden', 'until-found');
    } else if (value) {
      this.setAttribute('hidden', '');
    } else {
      this.removeAttribute('hidden');
    }
  });
  getter(html, 'tabIndex', function () {
    const value = parseInt(this.getAttribute('tabindex'), 10);
    if (!Number.isNaN(value)) return value || 0;
    return /^(a|area|button|input|select|textarea|iframe|summary)$/.test(this.localName) ? 0 : -1;
  }, function (value) { this.setAttribute('tabindex', String(value)); });
  // ---- innerText ----
  const SVG = 'http://www.w3.org/2000/svg';
  const neverShown = new Set(['defs', 'pattern', 'mask', 'clipPath', 'marker', 'symbol']);
  // elements whose children are not shown as text
  const contentless = new Set(['audio', 'canvas', 'embed', 'iframe', 'img', 'input', 'meter', 'object',
    'progress', 'textarea', 'video']);
  const textStyle = (element) => global.getComputedStyle(element);
  const textChildren = (node, style, items) => {
    const name = node.localName;
    if (contentless.has(name)) return;
    // a select shows its options only, a closed details its summary
    const only = name === 'select' ? ['option', 'optgroup'] : name === 'optgroup' ? ['option']
      : name === 'details' && !node.open ? ['summary'] : null;
    for (let child = node.firstChild; child; child = child.nextSibling) {
      if (only && !only.includes(child.localName)) continue;
      textItems(child, style, items);
    }
  };
  // a list of strings and required line break counts
  const textItems = (node, style, items) => {
    if (node.nodeType === 3) {
      if (style.visibility && style.visibility !== 'visible') return;
      let text = node.data;
      if (style.textTransform === 'uppercase') text = text.toUpperCase();
      else if (style.textTransform === 'lowercase') text = text.toLowerCase();
      else if (style.textTransform === 'capitalize') {
        text = text.replace(/(^|\s)(\S)/g, (whole, space, letter) => space + letter.toUpperCase());
      }
      const mode = style.whiteSpace || 'normal';
      text = text.replace(/\r\n?/g, '\n');
      if (mode.startsWith('pre') && mode !== 'pre-line') items.push({ text, preserved: true });
      else if (mode === 'break-spaces') items.push({ text, preserved: true });
      else if (mode === 'pre-line') {
        text.split('\n').forEach((line, index) => {
          if (index) items.push({ text: '\n', preserved: true });
          items.push({ text: line.replace(/[ \t]+/g, ' ') });
        });
      } else items.push({ text: text.replace(/[ \t\n\f]+/g, ' ') });
      return;
    }
    if (node.nodeType !== 1) return;
    const name = node.localName;
    if (node.namespaceURI === SVG && neverShown.has(name)) return;
    const own = textStyle(node);
    const display = own.display || 'inline';
    if (display === 'none') return;
    if (name === 'br') {
      items.push({ text: '\n', preserved: true });
      return;
    }
    const outOfFlow = /^(left|right)$/.test(own.cssFloat) || /^(absolute|fixed)$/.test(own.position);
    const breaks = name === 'p' && (!own.visibility || own.visibility === 'visible') ? 2
      : outOfFlow || /^(block|flex|grid|flow-root|list-item|table|table-caption)$/.test(display) || name === 'option' || name === 'optgroup' ? 1 : 0;
    const atomic = display.startsWith('inline-');
    if (breaks) items.push(breaks);
    if (atomic) items.push({ text: '', open: true });
    if (contentless.has(name)) items.push({ text: '', atomic: true });
    else textChildren(node, own, items);
    if (atomic) items.push({ text: '', close: true });
    if (breaks) items.push(breaks);
    const followed = (tag) => {
      for (let next = node.nextElementSibling; next; next = next.nextElementSibling) {
        if (textStyle(next).display === tag) return true;
      }
      return false;
    };
    if (display === 'table-cell' && followed('table-cell')) items.push({ text: '\t', preserved: true });
    if (display === 'table-row' && followed('table-row')) items.push({ text: '\n', preserved: true });
  };
  const textJoin = (items) => {
    let out = '';
    let required = 0;
    // a collapsible space is written once text follows it on the same line
    let space = false;
    let start = true;
    const write = (text) => {
      if (required && out) out += '\n'.repeat(required);
      required = 0;
      out += text;
    };
    for (const item of items) {
      if (typeof item === 'number') {
        required = Math.max(required, item);
        space = false;
        start = true;
      } else if (item.open) {
        if (space) write(' ');
        space = false;
        start = true;
      } else if (item.close) {
        space = false;
        start = false;
      } else if (item.atomic) {
        if (space) write(' ');
        space = false;
        start = false;
      } else if (item.preserved) {
        if (!item.text) continue;
        const breaking = item.text.startsWith('\n');
        if (space && !breaking) write(' ');
        space = false;
        write(item.text);
        start = /[\n\t]$/.test(item.text);
      } else {
        let text = item.text;
        if (text.startsWith(' ')) {
          if (!start) space = true;
          text = text.slice(1);
        }
        if (!text) continue;
        const trailing = text.endsWith(' ');
        if (trailing) text = text.slice(0, -1);
        if (space) write(' ');
        write(text);
        space = trailing;
        start = false;
      }
    }
    return out;
  };
  const beingRendered = (element) => {
    if (!element.isConnected) return false;
    for (let at = element; at && at.nodeType === 1; at = at.parentNode) {
      if (textStyle(at).display === 'none') return false;
    }
    return true;
  };
  const innerText = (element) => {
    if (!beingRendered(element)) return element.textContent;
    const items = [];
    textChildren(element, textStyle(element), items);
    return textJoin(items);
  };
  // text as nodes, with `br` for each line break
  const textLines = (value) => {
    const fragment = document.createDocumentFragment();
    `${value}`.split(/\r\n|\r|\n/).forEach((line, index) => {
      if (index) fragment.appendChild(document.createElement('br'));
      if (line) fragment.appendChild(document.createTextNode(line));
    });
    return fragment;
  };
  getter(html, 'innerText', function () { return innerText(this); }, function (value) {
    const text = value === null ? '' : value;
    this.replaceChildren(textLines(text));
  });
  const mergeText = (node) => {
    const next = node.nextSibling;
    if (next && next.nodeType === 3) {
      node.data += next.data;
      next.remove();
    }
  };
  getter(html, 'outerText', function () { return innerText(this); }, function (value) {
    value = value === null ? '' : value;
    const parent = this.parentNode;
    if (!parent) throw new global.DOMException('The element has no parent', 'NoModificationAllowedError');
    const next = this.nextSibling;
    const previous = this.previousSibling;
    const fragment = textLines(value);
    if (!fragment.firstChild) fragment.appendChild(document.createTextNode(''));
    parent.replaceChild(fragment, this);
    if (next && next.previousSibling && next.previousSibling.nodeType === 3) mergeText(next.previousSibling);
    if (previous && previous.nodeType === 3) mergeText(previous);
  });

  // ---- processing instruction pseudo-attributes, read from the data ----
  const piStart = ':A-Z_a-z\\u00C0-\\u00D6\\u00D8-\\u00F6\\u00F8-\\u02FF\\u0370-\\u037D\\u037F-\\u1FFF'
    + '\\u200C-\\u200D\\u2070-\\u218F\\u2C00-\\u2FEF\\u3001-\\uD7FF\\uF900-\\uFDCF\\uFDF0-\\uFFFD\\u{10000}-\\u{EFFFF}';
  const piName = `[${piStart}][${piStart}\\-.0-9\\u00B7\\u0300-\\u036F\\u203F-\\u2040]*`;
  const xmlChars = /^[\t\n\r\u0020-\uD7FF\uE000-\uFFFD\u{10000}-\u{10FFFF}]*$/u;
  const piAttributes = (data) => new Map(parsePiAttributes(data));
  const setPiAttributes = (node, attributes) => {
    node.data = Array.from(attributes, ([name, value]) => `${name}="${value.replace(/&/g, '&amp;')
      .replace(/"/g, '&quot;').replace(/</g, '&lt;').replace(/>/g, '&gt;')}"`).join(' ');
  };
  const piCheckName = (name) => {
    if (!new RegExp(`^${piName}$`, 'u').test(name)) {
      throw new global.DOMException('Invalid attribute name', 'InvalidCharacterError');
    }
  };
  if (proto('ProcessingInstruction')) {
    install(proto('ProcessingInstruction'), {
      hasAttributes() { return piAttributes(this.data).size > 0; },
      getAttributeNames() { return Array.from(piAttributes(this.data).keys()); },
      getAttribute(name) { return piAttributes(this.data).get(String(name)) ?? null; },
      hasAttribute(name) { return piAttributes(this.data).has(String(name)); },
      setAttribute(name, value) {
        if (arguments.length < 2) throw new TypeError('Not enough arguments');
        name = String(name);
        value = String(value);
        piCheckName(name);
        if (!xmlChars.test(value)) {
          throw new global.DOMException('Invalid attribute value', 'InvalidCharacterError');
        }
        setPiAttributes(this, piAttributes(this.data).set(name, value));
      },
      removeAttribute(name) {
        const attributes = piAttributes(this.data);
        if (attributes.delete(String(name))) setPiAttributes(this, attributes);
      },
      toggleAttribute(name, force) {
        name = String(name);
        piCheckName(name);
        const attributes = piAttributes(this.data);
        if (attributes.has(name)) {
          if (force === undefined || !force) {
            attributes.delete(name);
            setPiAttributes(this, attributes);
            return false;
          }
          return true;
        }
        if (force === undefined || force) {
          setPiAttributes(this, attributes.set(name, ''));
          return true;
        }
        return false;
      },
    });
  }

  const characterData = proto('CharacterData');
  // the part of a node's data that an offset and count name
  const span = (node, args, needed, offset, count) => {
    if (args.length < needed) throw new TypeError('Not enough arguments');
    const from = offset >>> 0;
    if (from > node.data.length) throw new global.DOMException('The offset is past the end of the data', 'IndexSizeError');
    return [from, Math.min(node.data.length, from + (count >>> 0))];
  };
  getter(characterData, 'length', function () { return this.data.length; });
  install(characterData, {
    substringData(offset, count) {
      const [from, to] = span(this, arguments, 2, offset, count);
      return this.data.slice(from, to);
    },
    appendData(text) {
      if (arguments.length < 1) throw new TypeError('appendData requires an argument');
      this.data += `${text}`;
    },
    insertData(offset, text) {
      if (arguments.length < 2) throw new TypeError('insertData requires two arguments');
      this.replaceData(offset, 0, text);
    },
    deleteData(offset, count) {
      if (arguments.length < 2) throw new TypeError('deleteData requires two arguments');
      this.replaceData(offset, count, '');
    },
    replaceData(offset, count, text) {
      const [from, to] = span(this, arguments, 3, offset, count);
      this.data = this.data.slice(0, from) + `${text}` + this.data.slice(to);
    },
  });

  // ---- legacy selector matching ----
  if (global.Element) {
    define(global.Element.prototype, 'webkitMatchesSelector', function webkitMatchesSelector(selectors) {
      if (arguments.length < 1) throw new TypeError('A selector is required');
      return this.matches(selectors);
    });
  }

  // ---- legacy Event members ----
  if (global.Event) {
    getter(global.Event.prototype, 'srcElement', function () { return this.target; });
    getter(global.Event.prototype, 'returnValue', function () { return !this.defaultPrevented; },
      function (value) { if (!value) this.preventDefault(); });
  }

  // ---- JSON ----
  // the engine refuses an escaped surrogate that has no partner, which JSON
  // allows: such text is parsed again with those escapes held aside
  const parseJson = JSON.parse;
  const surrogateEscape = /(^|[^\\])((?:\\\\)*)\\u([dD][89a-fA-F][0-9a-fA-F]{2})/g;
  const heldAside = /\uE000\uE001([dD][89a-fA-F][0-9a-fA-F]{2})/g;
  const restore = (text) => text.replace(heldAside, (_, hex) => String.fromCharCode(parseInt(hex, 16)));
  const parseWithSurrogates = (source, reviver) => {
    let held = source;
    // twice, as neighbouring escapes share the character before them
    for (let pass = 0; pass < 2; pass++) held = held.replace(surrogateEscape, '$1$2\\uE000\\uE001$3');
    const walk = (value) => {
      if (typeof value === 'string') return restore(value);
      if (Array.isArray(value)) return value.map(walk);
      if (value === null || typeof value !== 'object') return value;
      return Object.fromEntries(Object.entries(value).map(([key, child]) => [restore(key), walk(child)]));
    };
    const revive = (holder, key) => {
      const value = holder[key];
      if (value !== null && typeof value === 'object') {
        for (const child of Object.keys(value)) {
          const revived = revive(value, child);
          if (revived === undefined) delete value[child];
          else value[child] = revived;
        }
      }
      return reviver.call(holder, key, value);
    };
    const parsed = walk(parseJson(held));
    return typeof reviver === 'function' ? revive({ '': parsed }, '') : parsed;
  };
  const { parse } = {
    parse(text, reviver) {
      const source = `${text}`;
      try {
        return parseJson(source, reviver);
      } catch (error) {
        if (!/\\u[dD][89a-fA-F]/.test(source)) throw error;
        return parseWithSurrogates(source, reviver);
      }
    },
  };
  Object.defineProperty(JSON, 'parse', { value: parse, writable: true, configurable: true });

  // ---- document and window ----
  getter(document, 'visibilityState', () => 'visible');
  getter(document, 'hidden', () => false);

  getter(global, 'outerWidth', () => global.innerWidth);
  getter(global, 'outerHeight', () => global.innerHeight);
  getter(global, 'isSecureContext', () => /^(https|file):$/.test(global.location.protocol));
  if (global.navigator) {
    getter(global.navigator, 'onLine', () => true);
    getter(global.navigator, 'hardwareConcurrency', () => 4);
    getter(global.navigator, 'maxTouchPoints', () => 0);
    getter(global.navigator, 'webdriver', () => false);
  }

  if (!global.CSS) define(global, 'CSS', {});
  define(global.CSS, 'supports', supports);
  define(global.CSS, 'escape', (value) => Array.from(String(value), (c, i) => {
    const code = c.codePointAt(0);
    if (code === 0) return '\ufffd';
    if (code < 32 || code === 127 || (/[0-9]/.test(c) && (i === 0 || (i === 1 && String(value)[0] === '-')))) {
      return '\\' + code.toString(16) + ' ';
    }
    if (i === 0 && c === '-' && String(value).length === 1) return '\\-';
    return code >= 128 || /[-_0-9a-zA-Z]/.test(c) ? c : '\\' + c;
  }).join(''));

  const performance = global.performance;
  if (performance) {
    const entries = [];
    const add = (entry) => { entries.push(entry); return entry; };
    const named = (name) => entries.filter((e) => e.name === name);
    define(performance, 'mark', (name) =>
      add({ name: String(name), entryType: 'mark', startTime: performance.now(), duration: 0 }));
    define(performance, 'measure', (name, from, to) => {
      const at = (mark, otherwise) => {
        const found = typeof mark === 'string' ? named(mark).pop() : undefined;
        return found ? found.startTime : otherwise;
      };
      const start = at(from, 0);
      return add({ name: String(name), entryType: 'measure', startTime: start, duration: at(to, performance.now()) - start });
    });
    define(performance, 'getEntries', () => entries.slice());
    define(performance, 'getEntriesByType', (type) => entries.filter((e) => e.entryType === type));
    define(performance, 'getEntriesByName', (name) => named(name));
    define(performance, 'clearMarks', () => {});
    define(performance, 'clearMeasures', () => {});
  }

  // ---- per-tag element interfaces ----
  // Elements share one prototype, so these answer `instanceof` from the
  // namespace and tag name.
  if (typeof global.Element === 'function') {
    const HTML = 'http://www.w3.org/1999/xhtml';
    const SVG = 'http://www.w3.org/2000/svg';
    const face = (name, parent, matches) => {
      if (name in global) return global[name];
      const type = function () { throw new TypeError('Illegal constructor'); };
      type.prototype = Object.create(parent.prototype, { constructor: { value: type, configurable: true } });
      Object.defineProperty(type, 'name', { value: name, configurable: true });
      Object.defineProperty(type, Symbol.hasInstance, {
        value: (node) => node instanceof global.Element && matches(node.namespaceURI, node.localName),
      });
      define(global, name, type);
      return type;
    };
    const html = global.HTMLElement || face('HTMLElement', global.Element, (ns) => ns === HTML);
    const svg = face('SVGElement', global.Element, (ns) => ns === SVG);
    face('SVGSVGElement', svg, (ns, tag) => ns === SVG && tag === 'svg');
    const tags = {
      Anchor: 'a', Area: 'area', Audio: 'audio', Body: 'body', BR: 'br', Button: 'button',
      Canvas: 'canvas', Div: 'div', DList: 'dl', Form: 'form', Head: 'head', Heading: 'h1 h2 h3 h4 h5 h6',
      HR: 'hr', Html: 'html', IFrame: 'iframe', Image: 'img', Input: 'input', Label: 'label', LI: 'li',
      Link: 'link', Meta: 'meta', OList: 'ol', Option: 'option', Paragraph: 'p', Pre: 'pre',
      Script: 'script', Select: 'select', Source: 'source', Span: 'span', Style: 'style', Table: 'table',
      TableCell: 'td th', TableRow: 'tr', Template: 'template', TextArea: 'textarea', Title: 'title',
      UList: 'ul', Video: 'video',
    };
    for (const [name, list] of Object.entries(tags)) {
      const set = new Set(list.split(' '));
      face(`HTML${name}Element`, html, (ns, tag) => ns === HTML && set.has(tag));
    }
  }

  // ---- fetch ----
  // headers a script may not put on a request: the browser controls them
  const forbiddenRequestHeader = (name, value) => (
    /^(proxy-|sec-)|^(accept-charset|accept-encoding|access-control-request-headers|access-control-request-method|connection|content-length|cookie2?|date|dnt|expect|host|keep-alive|origin|referer|set-cookie|te|trailer|transfer-encoding|upgrade|via)$/.test(name)
    // a method override must not smuggle in a forbidden method
    || (/^x-(http-method-override|http-method|method-override)$/.test(name)
      && value.split(',').some((method) => /^(connect|trace|track)$/i.test(method.trim())))
  );
  const headerName = (name) => {
    name = `${name}`;
    if (!/^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/.test(name)) throw new TypeError(`Invalid header name: ${name}`);
    return name.toLowerCase();
  };
  // WebIDL's `sequence<sequence<ByteString>> or record<ByteString, ByteString>`
  const byteString = (value) => {
    const text = `${value}`;
    if (/[^\x00-\xff]/.test(text)) throw new TypeError('Not a byte string');
    return text;
  };
  const headerPairs = (init) => {
    if (init === null || (typeof init !== 'object' && typeof init !== 'function')) {
      throw new TypeError('Headers are given as a sequence or a record');
    }
    if (init[Symbol.iterator] != null) {
      return Array.from(init, (pair) => {
        const parts = pair === null || typeof pair !== 'object' ? [] : Array.from(pair);
        if (parts.length !== 2) throw new TypeError('A header is a name and a value');
        return parts;
      });
    }
    const pairs = [];
    for (const key of Reflect.ownKeys(init)) {
      if (!Object.getOwnPropertyDescriptor(init, key)?.enumerable) continue;
      pairs.push([byteString(key), byteString(init[key])]);
    }
    return pairs;
  };
  const headerValue = (name, value) => {
    const key = headerName(name);
    value = `${value}`.replace(/^[\t\n\r ]+|[\t\n\r ]+$/g, '');
    if (/[\0\r\n]|[^\x00-\xff]/.test(value)) throw new TypeError(`Invalid header value for ${name}`);
    return [key, value];
  };
  let nextHeadersAreForRequest = false;
  let nextHeadersAreForResponse = false;
  let nextRequestIsNoCors = false;
  // what another origin may be sent without being asked first
  const safelisted = (name, value) => value.length <= 128 && (
    name === 'accept' ? !/[\0-\x08\x0a-\x1f"():<>?@[\\\]{}\x7f]/.test(value)
      : name === 'accept-language' || name === 'content-language' ? /^[0-9A-Za-z *,\-.;=]*$/.test(value)
        : name === 'content-type' && !/[\0-\x08\x0a-\x1f"():<>?@[\\\]{}\x7f]/.test(value)
          && /^(application\/x-www-form-urlencoded|multipart\/form-data|text\/plain)\s*(;|$)/i.test(value));
  class Headers {
    #map = new Map();
    #request = nextHeadersAreForRequest;
    // scripts neither see nor set a response's cookies
    #response = nextHeadersAreForResponse;
    #noCors = nextRequestIsNoCors;
    // `Set-Cookie` values stay separate, as commas occur inside them
    #cookies = [];
    constructor(init) {
      nextHeadersAreForRequest = false;
      nextHeadersAreForResponse = false;
      nextRequestIsNoCors = false;
      if (init === undefined) return;
      for (const [name, value] of headerPairs(init)) this.append(name, value);
    }
    append(name, value) {
      const [key, text] = headerValue(name, value);
      const joined = this.#map.has(key) ? `${this.#map.get(key)}, ${text}` : text;
      if (this.#request && forbiddenRequestHeader(key, joined)) return;
      if (this.#response && key.startsWith('set-cookie')) return;
      if (this.#noCors && !safelisted(key, joined)) return;
      this.#map.set(key, joined);
      if (key === 'set-cookie') this.#cookies.push(text);
    }
    set(name, value) {
      const [key, text] = headerValue(name, value);
      if (this.#request && forbiddenRequestHeader(key, text)) return;
      if (this.#response && key.startsWith('set-cookie')) return;
      if (this.#noCors && !safelisted(key, text)) return;
      this.#map.set(key, text);
      if (key === 'set-cookie') this.#cookies = [text];
    }
    getSetCookie() { return [...this.#cookies]; }
    get(name) { return this.#map.get(headerName(name)) ?? null; }
    has(name) { return this.#map.has(headerName(name)); }
    delete(name) {
      const key = headerName(name);
      this.#map.delete(key);
      if (key === 'set-cookie') this.#cookies = [];
    }
    forEach(callback, thisArg) { for (const [n, v] of this.entries()) callback.call(thisArg, v, n, this); }
    *entries() {
      // read again at each step, as the headers may change between them
      for (let at = 0; ; at += 1) {
        const all = [...this.#map].sort(([a], [b]) => (a < b ? -1 : 1)).flatMap(([name, value]) => (
          name === 'set-cookie' ? this.#cookies.map((cookie) => [name, cookie]) : [[name, value]]));
        if (at >= all.length) return;
        yield all[at];
      }
    }
    *keys() { for (const [n] of this.entries()) yield n; }
    *values() { for (const [, v] of this.entries()) yield v; }
  }
  for (const name of ['entries', 'keys', 'values']) {
    const generate = Headers.prototype[name];
    Object.defineProperty(Headers.prototype, name, {
      value() { return Object.defineProperty(generate.call(this), Symbol.toStringTag, { value: 'Iterator' }); },
      writable: true, configurable: true,
    });
  }
  Object.defineProperty(Headers.prototype, Symbol.iterator, {
    value: Headers.prototype.entries, writable: true, configurable: true,
  });

  // the request machinery underneath carries text, so bytes are decoded to send them
  const readAll = async (stream) => {
    const reader = stream.getReader();
    const chunks = [];
    let length = 0;
    for (;;) {
      const { value, done } = await reader.read();
      if (done) break;
      if (!(value instanceof Uint8Array)) throw new TypeError('Body chunk is not a Uint8Array');
      chunks.push(value);
      length += value.length;
    }
    const all = new Uint8Array(length);
    let at = 0;
    for (const chunk of chunks) { all.set(chunk, at); at += chunk.length; }
    return all;
  };
  // bytes are matched as one character each, then each part's are decoded
  const readMultipart = (bytes, boundary, form) => {
    let data = '';
    for (let at = 0; at < bytes.length; at += 8192) {
      data += String.fromCharCode.apply(null, bytes.subarray(at, at + 8192));
    }
    const encode = (text) => Uint8Array.from(text, (c) => c.charCodeAt(0));
    const decode = (text) => new TextDecoder().decode(encode(text));
    const bad = () => new TypeError('Malformed multipart body');
    const parts = ('\r\n' + data).split('\r\n--' + boundary);
    if (parts.length < 2) throw bad();
    for (const part of parts.slice(1)) {
      if (part.startsWith('--')) return;
      const split = part.indexOf('\r\n\r\n');
      if (!part.startsWith('\r\n') || split < 0) throw bad();
      const head = part.slice(2, split);
      const name = /content-disposition:[^\r\n]*?;\s*name="([^"]*)"/i.exec(head);
      if (!name) throw bad();
      const file = /content-disposition:[^\r\n]*?;\s*filename="([^"]*)"/i.exec(head);
      const body = part.slice(split + 4);
      if (file) {
        const kind = /content-type:\s*([^\r\n]*)/i.exec(head);
        form.append(decode(name[1]), new global.File([encode(body)], decode(file[1]),
          { type: kind ? kind[1].trim() : 'text/plain' }));
      } else {
        form.append(decode(name[1]), decode(body));
      }
    }
    throw bad();
  };
  // a form as the body it is sent as; the boundary is lowercase because a
  // Blob's type is
  const multipart = (form) => {
    const boundary = `----donnatellaformboundary${Math.random().toString(36).slice(2)}${Math.random().toString(36).slice(2)}`;
    const quoted = (text) => text.replace(/\n/g, '%0A').replace(/\r/g, '%0D').replace(/"/g, '%22');
    const lines = (text) => text.replace(/\r\n|\r|\n/g, '\r\n');
    const parts = [];
    for (const [name, value] of form) {
      parts.push(`--${boundary}\r\nContent-Disposition: form-data; name="${quoted(lines(name))}"`);
      if (typeof value === 'string') parts.push(`\r\n\r\n${lines(value)}\r\n`);
      else {
        parts.push(`; filename="${quoted(value.name)}"\r\nContent-Type: ${value.type || 'application/octet-stream'}\r\n\r\n`,
          value, '\r\n');
      }
    }
    parts.push(`--${boundary}--\r\n`);
    return new global.Blob(parts, { type: `multipart/form-data; boundary=${boundary}` });
  };
  if (global.XMLHttpRequest) {
    const sendBytes = global.XMLHttpRequest.prototype.send;
    Object.defineProperty(global.XMLHttpRequest.prototype, 'send', {
      value: function send(body) {
        return sendBytes.call(this, global.FormData && body instanceof global.FormData ? multipart(body) : body);
      },
      writable: true, configurable: true, enumerable: true,
    });
  }
  class Body {
    #text = '';
    #bytes = null;
    #used = false;
    #none;
    #stream = null;
    #source = false; // the body was given as a stream
    #type = '';
    #aborted = null; // why the request behind a response was given up
    #controller = null;
    constructor(body) {
      this.#none = body === null || body === undefined;
      if (this.#none) return;
      if (global.FormData && body instanceof global.FormData) body = multipart(body);
      if (global.ReadableStream && body instanceof global.ReadableStream) {
        if (body.locked) throw new TypeError('Body stream is locked');
        this.#stream = body;
        this.#source = true;
      } else if (global.Blob && body instanceof global.Blob) {
        this.#stream = body.stream();
        this.#source = true;
        this.#type = body.type;
      } else if (body instanceof ArrayBuffer) {
        this.#bytes = new Uint8Array(body.slice(0));
      } else if (ArrayBuffer.isView(body)) {
        this.#bytes = new Uint8Array(body.buffer.slice(body.byteOffset, body.byteOffset + body.byteLength));
      } else {
        this.#text = String(body);
        this.#type = global.URLSearchParams && body instanceof global.URLSearchParams
          ? 'application/x-www-form-urlencoded;charset=UTF-8' : 'text/plain;charset=UTF-8';
      }
    }
    _setType(headers) {
      if (this.#type && !headers.has('content-type')) headers.set('content-type', this.#type);
    }
    #encode() { return this.#bytes ? this.#bytes.slice() : new TextEncoder().encode(this.#text); }
    get body() {
      if (this.#none) return null;
      if (!this.#stream) {
        // null prototypes: a page's Object.prototype has no say in the engine's streams
        this.#stream = new global.ReadableStream({
          __proto__: null,
          type: 'bytes',
          // reading through the stream uses the body up
          pull: (controller) => {
            this.#controller = controller;
            if (this.#aborted) {
              controller.error(this.#aborted.reason);
              return;
            }
            this.#used = true;
            const bytes = this.#encode();
            if (bytes.length) controller.enqueue(bytes);
            controller.close();
          },
        }, { __proto__: null });
        if (this.#used) this.#stream.getReader();
      }
      return this.#stream;
    }
    get bodyUsed() { return this.#used; }
    get _text() { return this.#bytes ? new TextDecoder().decode(this.#bytes) : this.#text; }
    // what is sent over the network: nothing, text, bytes, or a promise of bytes
    _payload() {
      if (this.#none) return null;
      if (this.#source) return this.#take((bytes) => bytes);
      return this.#bytes ? this.#bytes.slice() : this.#text;
    }
    // what a copy of this body is made from
    _fork() {
      if (this.#used || (this.#stream && this.#stream.locked)) throw new TypeError('Body already read');
      if (this.#none) return null;
      if (!this.#source) return this.#bytes ? this.#bytes : this.#text;
      const [kept, copy] = this.#stream.tee();
      this.#stream = kept;
      return copy;
    }
    // the fetch behind this body was aborted: what is unread is lost
    _abort(reason) {
      if (this.#none) return;
      this.#aborted = { reason };
      if (this.#controller && !this.#used) this.#controller.error(reason);
    }
    // the body moves to a request made from this one
    _transfer() {
      const content = this._fork();
      if (content !== null) this.#used = true;
      return content;
    }
    #take(convert) {
      if (this.#aborted) return Promise.reject(this.#aborted.reason);
      if (this.#used || (this.#stream && this.#stream.locked)) {
        return Promise.reject(new TypeError('Body already read'));
      }
      if (this.#none) return Promise.resolve(this.#encode()).then(convert);
      // a consumed body leaves its stream locked
      if (this.#source) {
        this.#used = true;
        return readAll(this.#stream).then(convert);
      }
      // made before the body counts as used, or it would come locked already
      this.body.getReader();
      this.#used = true;
      return Promise.resolve(this.#encode()).then(convert);
    }
    text() { return this.#take((b) => new TextDecoder().decode(b)); }
    json() { return this.#take((b) => JSON.parse(new TextDecoder().decode(b))); }
    bytes() { return this.#take((b) => b); }
    formData() {
      const type = this.headers.get('content-type') || '';
      const essence = type.split(';')[0].trim().toLowerCase();
      return this.#take((bytes) => {
        const form = new global.FormData();
        if (essence === 'application/x-www-form-urlencoded') {
          const text = new TextDecoder('utf-8', { ignoreBOM: true }).decode(bytes);
          for (const [name, value] of new global.URLSearchParams('&' + text)) form.append(name, value);
          return form;
        }
        const boundary = /;\s*boundary=(?:"([^"]+)"|([^;\s]+))/i.exec(type);
        if (essence !== 'multipart/form-data' || !boundary) throw new TypeError('The body is not form data');
        readMultipart(bytes, boundary[1] ?? boundary[2], form);
        return form;
      });
    }
    arrayBuffer() { return this.#take((b) => b.buffer); }
    blob() {
      const type = (this.headers.get('content-type') || '').toLowerCase();
      return this.#take((b) => new global.Blob([b], { type }));
    }
  }
  // attributes scripts can read but not assign
  const expose = (object, values) => {
    for (const [name, value] of Object.entries(values)) {
      Object.defineProperty(object, name, { value, enumerable: true, configurable: true });
    }
  };
  const oneOf = (value, allowed, what) => {
    if (!allowed.includes(value)) throw new TypeError(`Invalid ${what}: ${value}`);
    return value;
  };
  const NULL_BODY = [101, 103, 204, 205, 304];
  class Request extends Body {
    constructor(input, init = {}, copying = false) {
      init = init ?? {};
      const from = input instanceof Request ? input : null;
      const url = from ? null : new URL(String(input), document.baseURI);
      if (url && (url.username || url.password)) throw new TypeError('A request URL cannot hold credentials');
      if (init.window !== undefined && init.window !== null) throw new TypeError('window can only be null');
      let method = String(init.method ?? (from ? from.method : 'GET'));
      if (!/^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/.test(method) || /^(connect|trace|track)$/i.test(method)) {
        throw new TypeError(`Invalid method: ${method}`);
      }
      if (/^(delete|get|head|options|post|put)$/i.test(method)) method = method.toUpperCase();
      const mode = init.mode === undefined ? (from ? from.mode : 'cors')
        : oneOf(`${init.mode}`, ['same-origin', 'no-cors', 'cors'], 'mode');
      const credentials = init.credentials === undefined ? (from ? from.credentials : 'same-origin')
        : oneOf(`${init.credentials}`, ['omit', 'same-origin', 'include'], 'credentials mode');
      const cache = init.cache === undefined ? (from ? from.cache : 'default')
        : oneOf(`${init.cache}`, ['default', 'no-store', 'reload', 'no-cache', 'force-cache', 'only-if-cached'], 'cache mode');
      const redirect = init.redirect === undefined ? (from ? from.redirect : 'follow')
        : oneOf(`${init.redirect}`, ['follow', 'error', 'manual'], 'redirect mode');
      if (cache === 'only-if-cached' && mode !== 'same-origin') {
        throw new TypeError('only-if-cached needs a same-origin request');
      }
      if (mode === 'no-cors' && !/^(GET|HEAD|POST)$/.test(method)) {
        throw new TypeError(`${method} cannot be sent without CORS`);
      }
      const body = init.body ?? null;
      const inherited = body === null && from ? (copying ? from._fork() : from._transfer()) : null;
      if ((body !== null || inherited !== null) && /^(GET|HEAD)$/.test(method)) {
        throw new TypeError(`A ${method} request cannot have a body`);
      }
      super(body ?? inherited);
      // read first: a getter here could construct Headers and take the flag
      const given = init.headers || (from && from.headers) || undefined;
      nextHeadersAreForRequest = true;
      nextRequestIsNoCors = mode === 'no-cors';
      const headers = new Headers(given);
      // another origin's URL may not be claimed as the referrer
      let referrer = init.referrer ?? (from ? from.referrer : 'about:client');
      if (referrer !== '' && referrer !== 'about:client') {
        const named = new URL(`${referrer}`, document.baseURI);
        // the document's own origin, which `<base>` does not change
        referrer = named.href === 'about:client' || named.origin !== location.origin
          ? 'about:client' : named.href;
      }
      const referrerPolicy = oneOf(`${init.referrerPolicy ?? (from ? from.referrerPolicy : '')}`,
        ['', 'no-referrer', 'no-referrer-when-downgrade', 'same-origin', 'origin', 'strict-origin',
          'origin-when-cross-origin', 'strict-origin-when-cross-origin', 'unsafe-url'], 'referrer policy');
      expose(this, {
        url: from ? from.url : url.href,
        method, headers, mode, credentials, cache, redirect, referrer, referrerPolicy,
        destination: '',
        integrity: `${init.integrity ?? (from ? from.integrity : '')}`,
        keepalive: Boolean(init.keepalive ?? (from ? from.keepalive : false)),
        // its own signal, which follows the one it is given
        signal: ((source) => (source ? global.AbortSignal.any([source]) : new global.AbortController().signal))(
          init.signal !== undefined ? init.signal : from && from.signal),
      });
      this._setType(headers);
    }
    clone() { return new Request(this, {}, true); }
  }
  class Response extends Body {
    constructor(body, init = {}) {
      init = init ?? {};
      const status = init.status === undefined ? 200 : init.status & 0xffff;
      if (status < 200 || status > 599) throw new RangeError(`Invalid status: ${init.status}`);
      const statusText = init.statusText === undefined ? '' : `${init.statusText}`;
      if (!/^[\t\x20-\x7e\x80-\xff]*$/.test(statusText)) throw new TypeError('Invalid status text');
      if (body !== null && body !== undefined && NULL_BODY.includes(status)) {
        throw new TypeError(`A ${status} response cannot have a body`);
      }
      super(body);
      const given = init.headers;
      nextHeadersAreForResponse = true;
      const headers = new Headers(given);
      expose(this, { status, statusText, headers, url: '', redirected: false, type: 'default' });
      this._setType(headers);
    }
    get ok() { return this.status >= 200 && this.status < 300; }
    clone() {
      const copy = new Response(null);
      const source = new Response(this._fork(), { headers: this.headers });
      Object.setPrototypeOf(source, Object.getPrototypeOf(copy));
      const { status, statusText, headers, url, redirected, type } = this;
      expose(source, { status, statusText, headers: new Headers(headers), url, redirected, type });
      return source;
    }
    static json(data, init = {}) {
      const response = new Response(JSON.stringify(data), init);
      if (!new Headers(init.headers).has('content-type')) response.headers.set('content-type', 'application/json');
      return response;
    }
  }
  Object.defineProperties(Response, {
    error: { value: function error() {
      const response = new Response(null);
      expose(response, { status: 0, type: 'error' });
      return response;
    }, writable: true, configurable: true },
    redirect: { value: function redirect(url, status = 302) {
      const location_ = new URL(String(url), document.baseURI).href;
      if (![301, 302, 303, 307, 308].includes(Number(status))) throw new RangeError(`Not a redirect status: ${status}`);
      return new Response(null, { status: Number(status), headers: { Location: location_ } });
    }, writable: true, configurable: true },
  });
  define(global, 'Headers', Headers);
  define(global, 'Request', Request);
  define(global, 'Response', Response);
  if (typeof global.XMLHttpRequest === 'function') {
    define(global, 'fetch', (input, init) => new Promise((resolve, reject) => {
      const request = new Request(input, init);
      const signal = request.signal;
      // sending uses the body up, whether or not the request then goes ahead
      const payload = request.method === 'GET' || request.method === 'HEAD' ? null : request._payload();
      if (signal && signal.aborted) {
        if (payload instanceof Promise) payload.catch(() => {});
        reject(signal.reason);
        return;
      }
      let response = null;
      // the request itself still runs to completion; its result is dropped
      if (signal) {
        signal.addEventListener('abort', () => {
          reject(signal.reason);
          if (response) response._abort(signal.reason);
        });
      }
      const xhr = new global.XMLHttpRequest();
      xhr.open(request.method, request.url);
      xhr._credentials = request.credentials;
      xhr._sameOriginOnly = request.mode === 'same-origin';
      xhr._referrer = request.referrer === 'about:client' ? undefined : request.referrer;
      xhr._referrerPolicy = request.referrerPolicy;
      for (const [name, value] of request.headers) xhr.setRequestHeader(name, value);
      xhr._manualRedirect = request.redirect !== 'follow';
      xhr.onload = () => {
        // the engine hands over an unfollowed redirect as an empty status 0
        if (xhr._manualRedirect && xhr.status === 0) {
          if (request.redirect === 'error') {
            reject(new TypeError('Redirected although the request refuses redirects'));
            return;
          }
          const opaque = new Response(null);
          response = opaque;
          expose(opaque, { status: 0, type: 'opaqueredirect', url: request.url });
          resolve(opaque);
          return;
        }
        const headers = xhr.getAllResponseHeaders().split('\r\n').filter(Boolean)
          .map((line) => [line.slice(0, line.indexOf(':')), line.slice(line.indexOf(':') + 1).trim()]);
        const empty = request.method === 'HEAD' || NULL_BODY.includes(xhr.status);
        response = new Response(empty ? null : xhr._bytes, { headers });
        // no type is made up for a response the server sent without one
        if (!headers.some(([name]) => name.toLowerCase() === 'content-type')) response.headers.delete('content-type');
        // the server's status is taken as it is, whatever scripts may construct
        expose(response, {
          status: xhr.status,
          statusText: xhr.statusText,
          url: xhr.responseURL || request.url,
          redirected: !!xhr.responseURL && xhr.responseURL !== request.url.split('#')[0],
          type: new URL(request.url).origin === location.origin ? 'basic' : 'cors',
        });
        resolve(response);
      };
      xhr.onerror = () => reject(new TypeError('NetworkError when attempting to fetch resource'));
      // a Blob or stream body has to be read before it can be sent
      if (payload instanceof Promise) payload.then((bytes) => xhr.send(bytes), reject);
      else xhr.send(payload);
    }));
  }
})
