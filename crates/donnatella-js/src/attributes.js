// `Attr` nodes and `element.attributes`. The tree stores attributes as plain
// name and value pairs; `raw(element)` lists them as
// [namespace, prefix, localName, value] and these objects are views of it.
(function (raw, remove) {
  const global = globalThis;
  const { Node, Element, DOMException } = global;
  const states = new WeakMap(); // Attr -> { element, namespace, prefix, local, value, document }
  const nodes = new WeakMap(); // element -> Map(key -> Attr)
  const maps = new WeakMap(); // element -> NamedNodeMap
  const fail = (name, message) => { throw new DOMException(message, name); };
  const illegal = () => { throw new TypeError('Illegal constructor'); };
  const interfaceFor = (name, parent) => {
    const type = function () { illegal(); };
    Object.defineProperty(type, 'name', { value: name, configurable: true });
    if (parent) {
      type.prototype = Object.create(parent.prototype, {
        constructor: { value: type, writable: true, configurable: true },
      });
      Object.setPrototypeOf(type, parent);
    }
    Object.defineProperty(type.prototype, Symbol.toStringTag, { value: name, configurable: true });
    Object.defineProperty(global, name, { value: type, writable: true, configurable: true });
    return type;
  };
  const Attr = interfaceFor('Attr', Node);
  const NamedNodeMap = interfaceFor('NamedNodeMap');

  const stateOf = (attr) => states.get(attr) || fail('TypeError', 'Expected an Attr');
  const keyOf = (namespace, local) => (namespace || '') + '\u0000' + local;
  const qualified = (prefix, local) => (prefix ? prefix + ':' + local : local);
  const nullable = (value) => (value === null || value === undefined || value === '' ? null : String(value));
  const isHtml = (element) => element.namespaceURI === 'http://www.w3.org/1999/xhtml'
    && element.ownerDocument.contentType === 'text/html';
  const attached = (element) => {
    let map = nodes.get(element);
    if (!map) nodes.set(element, (map = new Map()));
    return map;
  };
  const make = (state) => {
    const attr = Object.create(Attr.prototype);
    states.set(attr, state);
    return attr;
  };
  // the one Attr object for an attribute the element has
  const nodeFor = (element, [namespace, prefix, local, value]) => {
    const map = attached(element);
    const key = keyOf(namespace, local);
    let attr = map.get(key);
    if (!attr) {
      attr = make({ element, namespace, prefix, local, value, document: element.ownerDocument });
      map.set(key, attr);
    }
    return attr;
  };
  const list = (element) => raw(element).map((entry) => nodeFor(element, entry));
  const findEntry = (element, name) => {
    const wanted = isHtml(element) ? String(name).toLowerCase() : String(name);
    return raw(element).find(([, prefix, local]) => qualified(prefix, local) === wanted);
  };
  const findEntryNS = (element, namespace, local) => raw(element)
    .find((entry) => entry[0] === nullable(namespace) && entry[2] === String(local));
  const named = (element, name) => { const e = findEntry(element, name); return e ? nodeFor(element, e) : null; };
  const namedNS = (element, namespace, local) => {
    const entry = findEntryNS(element, namespace, local);
    return entry ? nodeFor(element, entry) : null;
  };
  // an Attr that leaves its element keeps the value it had
  const detach = (element, namespace, local, value) => {
    const map = nodes.get(element);
    const attr = map && map.get(keyOf(namespace, local));
    if (!attr) return;
    const state = states.get(attr);
    state.value = value;
    state.element = null;
    map.delete(keyOf(namespace, local));
  };
  const removeEntry = (element, entry) => {
    detach(element, entry[0], entry[2], entry[3]);
    remove(element, entry[0], entry[2]);
  };
  const owner = (state) => {
    const element = state.element;
    if (element && !findEntryNS(element, state.namespace, state.local)) {
      attached(element).delete(keyOf(state.namespace, state.local));
      state.element = null;
    }
    return state.element;
  };
  const read = (state) => {
    const element = owner(state);
    if (element) state.value = findEntryNS(element, state.namespace, state.local)[3];
    return state.value;
  };
  const write = (state, value) => {
    state.value = String(value);
    const element = owner(state);
    if (element) element.setAttributeNS(state.namespace, qualified(state.prefix, state.local), state.value);
  };

  const getters = {
    namespaceURI: (s) => s.namespace,
    prefix: (s) => s.prefix,
    localName: (s) => s.local,
    name: (s) => qualified(s.prefix, s.local),
    nodeName: (s) => qualified(s.prefix, s.local),
    nodeType: () => 2,
    ownerElement: owner,
    ownerDocument: (s) => (s.element ? s.element.ownerDocument : s.document),
    baseURI: (s) => (s.element ? s.element.ownerDocument : s.document).baseURI,
    specified: () => true,
    parentNode: () => null,
    parentElement: () => null,
    previousSibling: () => null,
    nextSibling: () => null,
    firstChild: () => null,
    lastChild: () => null,
    childNodes: () => [],
    isConnected: () => false,
  };
  for (const [name, get] of Object.entries(getters)) {
    Object.defineProperty(Attr.prototype, name, {
      get() { return get(stateOf(this)); }, enumerable: true, configurable: true,
    });
  }
  for (const name of ['value', 'nodeValue', 'textContent']) {
    Object.defineProperty(Attr.prototype, name, {
      get() { return read(stateOf(this)); },
      set(value) { write(stateOf(this), value === null && name !== 'value' ? '' : value); },
      enumerable: true, configurable: true,
    });
  }
  const methods = (target, table) => {
    for (const [name, value] of Object.entries(table)) {
      Object.defineProperty(target, name, { value, writable: true, enumerable: true, configurable: true });
    }
  };
  methods(Attr.prototype, {
    hasChildNodes() { return false; },
    contains(other) { return other === this; },
    getRootNode() { return this; },
    normalize() {},
    cloneNode() {
      const s = stateOf(this);
      return make({ ...s, element: null, value: read(s) });
    },
    isSameNode(other) { return other === this; },
    isEqualNode(other) {
      if (!states.has(other)) return false;
      const a = stateOf(this);
      const b = stateOf(other);
      return a.namespace === b.namespace && a.local === b.local && read(a) === read(b);
    },
  });

  const setNode = (element, attr) => {
    const state = stateOf(attr);
    const current = owner(state);
    if (current && current !== element) fail('InUseAttributeError', 'The attribute belongs to another element');
    const entry = findEntryNS(element, state.namespace, state.local);
    const old = entry ? nodeFor(element, entry) : null;
    if (old === attr) return attr;
    const value = read(state);
    if (entry) detach(element, entry[0], entry[2], entry[3]);
    element.setAttributeNS(state.namespace, qualified(state.prefix, state.local), value);
    state.element = element;
    state.value = value;
    attached(element).set(keyOf(state.namespace, state.local), attr);
    return old;
  };
  const removeNamed = (element, name) => {
    const entry = findEntry(element, name);
    if (!entry) fail('NotFoundError', 'No such attribute');
    const attr = nodeFor(element, entry);
    removeEntry(element, entry);
    return attr;
  };
  const removeNamedNS = (element, namespace, local) => {
    const entry = findEntryNS(element, namespace, local);
    if (!entry) fail('NotFoundError', 'No such attribute');
    const attr = nodeFor(element, entry);
    removeEntry(element, entry);
    return attr;
  };

  const elements = new WeakMap(); // NamedNodeMap -> element
  const elementOf = (map) => elements.get(map) || fail('TypeError', 'Expected a NamedNodeMap');
  methods(NamedNodeMap.prototype, {
    item(index) { return list(elementOf(this))[index >>> 0] || null; },
    getNamedItem(name) { return named(elementOf(this), name); },
    getNamedItemNS(namespace, local) { return namedNS(elementOf(this), namespace, local); },
    setNamedItem(attr) { return setNode(elementOf(this), attr); },
    setNamedItemNS(attr) { return setNode(elementOf(this), attr); },
    removeNamedItem(name) { return removeNamed(elementOf(this), name); },
    removeNamedItemNS(namespace, local) { return removeNamedNS(elementOf(this), namespace, local); },
  });
  Object.defineProperty(NamedNodeMap.prototype, 'length', {
    get() { return raw(elementOf(this)).length; }, enumerable: true, configurable: true,
  });
  Object.defineProperty(NamedNodeMap.prototype, Symbol.iterator, {
    value: Array.prototype[Symbol.iterator], writable: true, configurable: true,
  });

  const index = (key) => (typeof key === 'string' && /^(0|[1-9]\d*)$/.test(key) ? Number(key) : -1);
  const attributes = (element) => {
    let proxy = maps.get(element);
    if (proxy) return proxy;
    const own = (target, key) => {
      const at = index(key);
      if (at >= 0) return list(element)[at];
      if (typeof key !== 'string' || key in target) return undefined;
      return named(element, key) || undefined;
    };
    proxy = new Proxy(Object.create(NamedNodeMap.prototype), {
      get(target, key, receiver) {
        const found = own(target, key);
        return found !== undefined ? found : Reflect.get(target, key, receiver);
      },
      has: (target, key) => own(target, key) !== undefined || Reflect.has(target, key),
      ownKeys(target) {
        const all = list(element);
        const keys = all.map((attr, at) => String(at));
        for (const attr of all) {
          if (!keys.includes(attr.name) && !(isHtml(element) && /[A-Z]/.test(attr.name))) keys.push(attr.name);
        }
        return keys.concat(Reflect.ownKeys(target).filter((key) => !keys.includes(key)));
      },
      getOwnPropertyDescriptor(target, key) {
        const found = own(target, key);
        if (found === undefined) return Reflect.getOwnPropertyDescriptor(target, key);
        return { value: found, writable: false, enumerable: index(key) >= 0, configurable: true };
      },
      set(target, key, value, receiver) {
        return index(key) < 0 && Reflect.set(target, key, value, receiver);
      },
    });
    elements.set(proxy, element);
    maps.set(element, proxy);
    return proxy;
  };

  const validName = (name) => {
    if (!/^[^\t\n\f\r \u0000/=>]+$/.test(name)) fail('InvalidCharacterError', 'Invalid attribute name');
  };
  Object.defineProperty(Element.prototype, 'attributes', {
    get() { return attributes(this); }, enumerable: true, configurable: true,
  });
  methods(Element.prototype, {
    hasAttributes() { return raw(this).length > 0; },
    getAttributeNames() { return raw(this).map(([, prefix, local]) => qualified(prefix, local)); },
    hasAttributeNS(namespace, local) { return !!findEntryNS(this, namespace, local); },
    getAttributeNode(name) { return named(this, name); },
    getAttributeNodeNS(namespace, local) { return namedNS(this, namespace, local); },
    setAttributeNode(attr) { return setNode(this, attr); },
    setAttributeNodeNS(attr) { return setNode(this, attr); },
    removeAttributeNode(attr) {
      const state = stateOf(attr);
      if (owner(state) !== this) fail('NotFoundError', 'The attribute is not on this element');
      removeEntry(this, findEntryNS(this, state.namespace, state.local));
      return attr;
    },
    removeAttributeNS(namespace, local) {
      const entry = findEntryNS(this, namespace, local);
      if (entry) removeEntry(this, entry);
    },
  });

  const document = global.Document.prototype;
  methods(document, {
    createAttribute(name) {
      let local = String(name);
      validName(local);
      if (this.contentType === 'text/html') local = local.toLowerCase();
      return make({ element: null, namespace: null, prefix: null, local, value: '', document: this });
    },
    createAttributeNS(namespace, name) {
      const probe = this.createElementNS(namespace, name);
      return make({
        element: null, namespace: nullable(namespace), prefix: probe.prefix,
        local: probe.localName, value: '', document: this,
      });
    },
  });
})
