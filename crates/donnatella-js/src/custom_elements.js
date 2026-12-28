// `customElements` for autonomous elements. Reactions run before the DOM
// operation that caused them returns, from the engine's log of changes.
(function (mutations) {
  'use strict';
  const global = globalThis;
  if (typeof global.HTMLElement !== 'function' || 'customElements' in global) return;
  const HTML = 'http://www.w3.org/1999/xhtml';
  const Native = global.HTMLElement;
  const prototype = Native.prototype;
  const create = document.createElement;
  const createNative = (name) => create.call(document, name);

  const byName = new Map();
  const byConstructor = new Map();
  const waiting = new Map();
  const states = new WeakMap();
  const shadows = new WeakMap();
  const shadowRoots = [];
  const overridden = new WeakMap();
  const queue = [];
  const USED = {};

  const fail = (name, message) => { throw new global.DOMException(message, name); };
  const guard = (callback) => {
    try { callback(); } catch (error) { global.reportError(error); }
  };

  // Element methods are properties of each element object, which would hide
  // the class's own. Move the ones the class overrides out of the way, leaving
  // them reachable through `super`.
  const unshadow = (element, constructor) => {
    for (let p = constructor.prototype; p && p !== prototype; p = Object.getPrototypeOf(p)) {
      for (const name of Object.getOwnPropertyNames(p)) {
        const own = name !== 'constructor' && Object.getOwnPropertyDescriptor(element, name);
        if (!own || !own.configurable || (!own.get && typeof own.value !== 'function')) continue;
        if (typeof own.value === 'function') {
          if (!overridden.has(element)) overridden.set(element, new Map());
          overridden.get(element).set(name, own.value);
          if (!(name in prototype)) {
            Object.defineProperty(prototype, name, {
              value(...args) {
                const native = overridden.get(this) && overridden.get(this).get(name);
                if (!native) throw new TypeError(name + ' is not a function');
                return native.apply(this, args);
              },
              writable: true, configurable: true,
            });
          }
        }
        delete element[name];
      }
    }
  };

  function HTMLElement() {
    const constructor = new.target;
    const definition = constructor && byConstructor.get(constructor);
    if (!definition) throw new TypeError('Illegal constructor');
    const stack = definition.stack;
    let element;
    if (stack.length) {
      element = stack[stack.length - 1];
      if (element === USED) fail('InvalidStateError', 'This element was already constructed');
      stack[stack.length - 1] = USED;
    } else {
      element = createNative(definition.name);
      states.set(element, { definition, ready: true, connected: false });
      mutations.defined(element);
      unshadow(element, constructor);
    }
    Object.setPrototypeOf(element, constructor.prototype);
    return element;
  }
  HTMLElement.prototype = prototype;
  for (const name of Object.getOwnPropertyNames(Native)) {
    if (!(name in HTMLElement)) Object.defineProperty(HTMLElement, name, Object.getOwnPropertyDescriptor(Native, name));
  }
  Object.defineProperty(prototype, 'constructor', { value: HTMLElement, writable: true, configurable: true });
  Object.defineProperty(global, 'HTMLElement', { value: HTMLElement, writable: true, configurable: true });

  const call = (element, callback, ...args) => {
    if (callback) guard(() => callback.apply(element, args));
  };
  const attributeChanged = (element, definition, name, old, value, namespace) =>
    call(element, definition.attributeChanged, name, old, value, namespace);
  const connect = (element, state) => {
    if (state.connected) return;
    state.connected = true;
    call(element, state.definition.connected);
  };

  const upgradeElement = (element, definition) => {
    if (states.has(element)) return;
    const state = { definition, ready: false, connected: false };
    states.set(element, state);
    unshadow(element, definition.constructor);
    definition.stack.push(element);
    try {
      if (Reflect.construct(definition.constructor, []) !== element) {
        throw new TypeError('The constructor returned another object');
      }
    } catch (error) {
      global.reportError(error);
      return;
    } finally {
      definition.stack.pop();
    }
    state.ready = true;
    mutations.defined(element);
    for (const { name, value, namespaceURI } of Array.from(element.attributes)) {
      if (definition.observed.has(name)) attributeChanged(element, definition, name, null, value, namespaceURI);
    }
    if (element.isConnected) connect(element, state);
  };

  // every element at or under `node`, shadow trees included
  const walk = (node, visit) => {
    if (!node || (node.nodeType !== 1 && node.nodeType !== 9 && node.nodeType !== 11)) return;
    const found = Array.from(node.querySelectorAll('*'));
    if (node.nodeType === 1) found.unshift(node);
    for (const element of found) {
      visit(element);
      const root = shadows.get(element);
      if (root) walk(root, visit);
    }
  };
  const lookup = (element) => element.namespaceURI === HTML && byName.get(element.localName);

  const arrived = (element) => {
    if (!element.isConnected) return;
    const state = states.get(element);
    if (state) {
      if (state.ready) connect(element, state);
    } else {
      const definition = lookup(element);
      if (definition) upgradeElement(element, definition);
    }
  };
  const left = (element) => {
    const state = states.get(element);
    if (!state || !state.connected) return;
    state.connected = false;
    call(element, state.definition.disconnected);
  };
  const handle = (record) => {
    if (record.type === 'childList') {
      // the fragment parser builds markup in a detached holder first
      if (!record.connected) return;
      for (const node of record.removedNodes) walk(node, left);
      for (const node of record.addedNodes) walk(node, arrived);
    } else if (record.type === 'attributes') {
      const element = record.target;
      const state = states.get(element);
      if (!state || !state.ready || !state.definition.observed.has(record.attributeName)) return;
      const value = record.attributeNamespace === null ? element.getAttribute(record.attributeName)
        : element.getAttributeNS(record.attributeNamespace, record.attributeName);
      attributeChanged(element, state.definition, record.attributeName, record.oldValue, value, record.attributeNamespace);
    }
  };
  const drain = () => {
    while (queue.length) {
      const record = queue.shift();
      guard(() => handle(record));
    }
  };

  let listening = false;
  const listen = () => {
    if (listening) return;
    listening = true;
    // open roots declared in markup never went through attachShadow
    walk(document, (element) => {
      const root = element.shadowRoot;
      if (root && !shadows.has(element)) {
        shadows.set(element, root);
        shadowRoots.push(root);
      }
    });
    mutations.reactions = (record) => { if (record.type !== 'characterData') queue.push(record); };
    mutations.react = drain;
    mutations.start();
    mutations.sync(() => { mutations.collect(); drain(); });
  };

  const attach = prototype.attachShadow || global.Element.prototype.attachShadow;
  if (attach) {
    Object.defineProperty(global.Element.prototype, 'attachShadow', {
      value: function attachShadow(options) {
        const root = attach.call(this, options);
        shadows.set(this, root);
        shadowRoots.push(root);
        return root;
      },
      writable: true, configurable: true,
    });
  }

  // a created element is upgraded before the caller sees it
  Object.defineProperty(document, 'createElement', {
    value: function createElement(name, options) {
      const element = create.call(document, name, options);
      const definition = byName.size && lookup(element);
      if (definition) upgradeElement(element, definition);
      return element;
    },
    writable: true, enumerable: true, configurable: true,
  });

  const reserved = new Set(['annotation-xml', 'color-profile', 'font-face', 'font-face-src', 'font-face-uri',
    'font-face-format', 'font-face-name', 'missing-glyph']);
  const valid = (name) => /^[a-z][^A-Z\t\n\f\r />\0]*-[^A-Z\t\n\f\r />\0]*$/.test(name) && !reserved.has(name);

  class CustomElementRegistry {
    define(name, constructor, options) {
      name = String(name);
      if (typeof constructor !== 'function' || !constructor.prototype) throw new TypeError('define needs a constructor');
      if (!valid(name)) fail('SyntaxError', `"${name}" is not a valid custom element name`);
      if (byName.has(name)) fail('NotSupportedError', `"${name}" is already defined`);
      if (byConstructor.has(constructor)) fail('NotSupportedError', 'This constructor is already in use');
      if (options && options.extends !== undefined) fail('NotSupportedError', 'Customized built-in elements are not supported');
      const members = constructor.prototype;
      const callback = (member) => {
        const found = members[member];
        if (found !== undefined && typeof found !== 'function') throw new TypeError(member + ' is not a function');
        return found;
      };
      const definition = {
        name, constructor, stack: [],
        connected: callback('connectedCallback'),
        disconnected: callback('disconnectedCallback'),
        attributeChanged: callback('attributeChangedCallback'),
        observed: new Set(),
      };
      if (definition.attributeChanged) definition.observed = new Set(Array.from(constructor.observedAttributes || [], String));
      listen();
      mutations.collect();
      drain();
      byName.set(name, definition);
      byConstructor.set(constructor, definition);
      // a native query per tree: pages define hundreds of names
      for (const tree of [document, ...shadowRoots]) {
        // a valid element name need not be a valid selector
        const found = /^[a-z][a-z0-9_-]*$/.test(name) ? Array.from(tree.querySelectorAll(name))
          : Array.from(tree.querySelectorAll('*')).filter((e) => e.localName === name);
        for (const element of found) {
          if (element.namespaceURI === HTML && element.isConnected) upgradeElement(element, definition);
        }
      }
      const pending = waiting.get(name);
      if (pending) {
        waiting.delete(name);
        pending.resolve(constructor);
      }
    }
    get(name) { const found = byName.get(String(name)); return found && found.constructor; }
    getName(constructor) { const found = byConstructor.get(constructor); return found ? found.name : null; }
    upgrade(root) {
      walk(root, (element) => {
        const definition = lookup(element);
        if (definition) upgradeElement(element, definition);
      });
    }
    whenDefined(name) {
      name = String(name);
      if (!valid(name)) return Promise.reject(new global.DOMException('Invalid name', 'SyntaxError'));
      if (byName.has(name)) return Promise.resolve(byName.get(name).constructor);
      if (!waiting.has(name)) {
        let resolve;
        const promise = new Promise((done) => { resolve = done; });
        waiting.set(name, { promise, resolve });
      }
      return waiting.get(name).promise;
    }
  }
  Object.defineProperty(global, 'CustomElementRegistry', { value: CustomElementRegistry, writable: true, configurable: true });
  Object.defineProperty(global, 'customElements', {
    value: new CustomElementRegistry(), enumerable: true, configurable: true,
  });
})
