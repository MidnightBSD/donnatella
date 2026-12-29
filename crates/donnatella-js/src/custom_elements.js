// `customElements`, for autonomous elements and customized built-ins. Reactions run before the DOM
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
  // the `is` value of elements made by script, which have no such attribute
  const isValues = new WeakMap();
  const USED = {};

  const fail = (name, message) => { throw new global.DOMException(message, name); };
  const guard = (callback) => {
    try { callback(); } catch (error) { global.reportError(error); }
  };

  // Element methods are properties of each element object, which would hide
  // the class's own. Move the ones the class overrides out of the way, leaving
  // them reachable through `super`.
  const unshadow = (element, constructor) => {
    for (let p = constructor.prototype; p && !builtIn.has(p); p = Object.getPrototypeOf(p)) {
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

  // a clone of a custom element is one too, before the caller sees it
  const upgradeClones = (element) => {
    const own = Object.getOwnPropertyDescriptor(element, 'cloneNode');
    if (!own || !own.configurable || typeof own.value !== 'function') return;
    const clone = own.value;
    Object.defineProperty(element, 'cloneNode', {
      ...own,
      value: function cloneNode(deep) {
        const copy = clone.call(this, deep);
        if (isValues.has(this)) isValues.set(copy, isValues.get(this));
        walk(copy, (found) => {
          const definition = lookup(found);
          if (definition) upgradeElement(found, definition);
        });
        return copy;
      },
    });
  };

  const builtIn = new Set([prototype]);
  // the constructor behind `super()` in a custom element class
  const construct = (constructor, interfacePrototype) => {
    const definition = constructor && byConstructor.get(constructor);
    if (!definition) throw new TypeError('Illegal constructor');
    const stack = definition.stack;
    // HTMLElement is for autonomous elements; a built-in's own interface for the rest
    const wanted = definition.localName === definition.name ? prototype
      : Object.getPrototypeOf(createNative(definition.localName));
    if (wanted !== interfacePrototype) throw new TypeError('This interface does not match the definition');
    let element;
    if (stack.length) {
      element = stack[stack.length - 1];
      if (element === USED) fail('InvalidStateError', 'This element was already constructed');
      stack[stack.length - 1] = USED;
    } else {
      element = createNative(definition.localName);
      if (definition.localName !== definition.name) isValues.set(element, definition.name);
      states.set(element, { definition, ready: true, connected: false });
      mutations.defined(element);
      unshadow(element, constructor);
      upgradeClones(element);
    }
    Object.setPrototypeOf(element, constructor.prototype);
    return element;
  };
  const replaceInterface = (name, Old, replacement) => {
    replacement.prototype = Old.prototype;
    for (const key of Object.getOwnPropertyNames(Old)) {
      if (!Object.prototype.hasOwnProperty.call(replacement, key)) {
        Object.defineProperty(replacement, key, Object.getOwnPropertyDescriptor(Old, key));
      }
    }
    Object.defineProperty(replacement, 'name', { value: name, configurable: true });
    Object.defineProperty(Old.prototype, 'constructor', { value: replacement, writable: true, configurable: true });
    Object.defineProperty(global, name, { value: replacement, writable: true, configurable: true });
  };
  function HTMLElement() { return construct(new.target, prototype); }
  const replaced = new Map([[Native, HTMLElement]]);
  replaceInterface('HTMLElement', Native, HTMLElement);
  for (const name of Object.getOwnPropertyNames(global)) {
    if (!/^HTML[A-Za-z]+Element$/.test(name) || name === 'HTMLElement') continue;
    const Old = global[name];
    if (typeof Old !== 'function' || !Old.prototype || builtIn.has(Old.prototype)) continue;
    builtIn.add(Old.prototype);
    const Interface = function () { return construct(new.target, Old.prototype); };
    replaceInterface(name, Old, Interface);
    replaced.set(Old, Interface);
  }
  // the constructors inherit as the ones they replace did
  for (const [Old, Interface] of replaced) {
    const parent = Object.getPrototypeOf(Old);
    Object.setPrototypeOf(Interface, replaced.get(parent) || parent);
  }

  const call = (element, callback, ...args) => {
    if (callback) guard(() => callback.apply(element, args));
  };
  const attributeChanged = (element, definition, name, old, value, namespace) =>
    call(element, definition.attributeChanged, name, old, value, namespace);
  const connect = (element, state) => {
    if (state.connected) return;
    state.connected = true;
    associate(element, state);
    call(element, state.definition.connected);
  };

  // ---- ElementInternals ----
  const formOf = (element) => {
    const id = element.getAttribute('form');
    if (id !== null && element.isConnected) {
      const named = element.ownerDocument.getElementById(id);
      return named && named.localName === 'form' ? named : null;
    }
    for (let at = element.parentElement; at; at = at.parentElement) {
      if (at.localName === 'form' && at.namespaceURI === HTML) return at;
    }
    return null;
  };
  const associate = (element, state) => {
    if (!state.definition.formAssociated) return;
    const form = element.isConnected ? formOf(element) : null;
    if (form === (state.form || null)) return;
    state.form = form;
    call(element, state.definition.formAssociatedCallback, form);
  };

  const internals = new WeakMap(); // ElementInternals -> its data
  const attached = new WeakSet();
  const data = (object) => {
    const found = internals.get(object);
    if (!found) throw new TypeError('Illegal invocation');
    return found;
  };
  const control = (object) => {
    const found = data(object);
    if (!found.definition.formAssociated) fail('NotSupportedError', 'The element is not form-associated');
    return found;
  };
  const FLAGS = ['valueMissing', 'typeMismatch', 'patternMismatch', 'tooLong', 'tooShort',
    'rangeUnderflow', 'rangeOverflow', 'stepMismatch', 'badInput', 'customError'];
  const willValidate = ({ element }) => {
    if (element.hasAttribute('disabled') || element.hasAttribute('readonly')) return false;
    for (let at = element.parentElement; at; at = at.parentElement) {
      if (at.localName === 'datalist' || (at.localName === 'fieldset' && at.hasAttribute('disabled'))) return false;
    }
    return true;
  };
  const check = (found) => {
    if (!willValidate(found) || !FLAGS.some((flag) => found.flags[flag])) return true;
    found.element.dispatchEvent(new global.Event('invalid', { cancelable: true }));
    return false;
  };

  // the element each set belongs to, so selectors can be told what is in it
  const stateOwners = new WeakMap();
  const publish = (set) => {
    const element = stateOwners.get(set);
    if (element) mutations.states(element, Array.from(set));
  };
  class CustomStateSet extends Set {
    add(value) { super.add(String(value)); publish(this); return this; }
    delete(value) { const had = super.delete(String(value)); if (had) publish(this); return had; }
    clear() { super.clear(); publish(this); }
    has(value) { return super.has(String(value)); }
  }
  Object.defineProperty(CustomStateSet.prototype, Symbol.toStringTag, { value: 'CustomStateSet', configurable: true });

  class ElementInternals {
    constructor() { throw new TypeError('Illegal constructor'); }
    get shadowRoot() { return shadows.get(data(this).element) || null; }
    get states() { return data(this).states; }
    get form() { return formOf(control(this).element); }
    get willValidate() { return willValidate(control(this)); }
    get validity() { return control(this).validity; }
    get validationMessage() {
      const found = control(this);
      return willValidate(found) ? found.message : '';
    }
    get labels() {
      const { element } = control(this);
      const labels = Array.from(element.getRootNode().querySelectorAll('label')).filter((label) => {
        const target = label.getAttribute('for');
        return target === null ? label.contains(element) : target !== '' && target === element.id;
      });
      labels.item = (index) => labels[index] || null;
      return labels;
    }
    setFormValue(value, state) {
      const found = control(this);
      if (arguments.length < 1) throw new TypeError('setFormValue requires a value');
      found.value = value;
      found.state = state === undefined ? value : state;
    }
    setValidity(flags, message, anchor) {
      const found = control(this);
      if (arguments.length < 1) throw new TypeError('setValidity requires flags');
      const wanted = {};
      for (const flag of FLAGS) wanted[flag] = !!(flags && flags[flag]);
      const invalid = FLAGS.some((flag) => wanted[flag]);
      if (invalid && message === undefined) throw new TypeError('An invalid control needs a message');
      if (anchor !== undefined) {
        let at = anchor;
        while (at && at !== found.element) at = at.parentNode || at.host;
        if (!at || anchor === found.element) fail('NotFoundError', 'The anchor is not inside the element');
      }
      found.flags = wanted;
      found.message = invalid ? String(message) : '';
    }
    checkValidity() { return check(control(this)); }
    reportValidity() { return check(control(this)); }
  }
  Object.defineProperty(ElementInternals.prototype, Symbol.toStringTag, { value: 'ElementInternals', configurable: true });

  // the ARIA defaults an element can give itself
  const ariaStrings = ['role', ...['Atomic', 'AutoComplete', 'BrailleLabel', 'BrailleRoleDescription', 'Busy',
    'Checked', 'ColCount', 'ColIndex', 'ColIndexText', 'ColSpan', 'Current', 'Description', 'Disabled', 'Expanded',
    'HasPopup', 'Hidden', 'Invalid', 'KeyShortcuts', 'Label', 'Level', 'Live', 'Modal', 'MultiLine',
    'MultiSelectable', 'Orientation', 'Placeholder', 'PosInSet', 'Pressed', 'ReadOnly', 'Relevant', 'Required',
    'RoleDescription', 'RowCount', 'RowIndex', 'RowIndexText', 'RowSpan', 'Selected', 'SetSize', 'Sort',
    'ValueMax', 'ValueMin', 'ValueNow', 'ValueText'].map((name) => `aria${name}`)];
  const ariaElement = ['ariaActiveDescendantElement'];
  const ariaElements = ['Controls', 'DescribedBy', 'Details', 'ErrorMessage', 'FlowTo', 'LabelledBy', 'Owns']
    .map((name) => `aria${name}Elements`);
  const element = (value) => {
    if (value instanceof global.Element) return value;
    throw new TypeError('Expected an Element');
  };
  for (const [names, convert] of [
    [ariaStrings, String],
    [ariaElement, element],
    [ariaElements, (value) => Object.freeze(Array.from(value, element))],
  ]) {
    for (const name of names) {
      Object.defineProperty(ElementInternals.prototype, name, {
        get() { const value = data(this).aria.get(name); return value === undefined ? null : value; },
        set(value) {
          const { aria } = data(this);
          if (value === null || value === undefined) aria.delete(name);
          else aria.set(name, convert(value));
        },
        enumerable: true, configurable: true,
      });
    }
  }
  for (const [name, value] of Object.entries({ ElementInternals, CustomStateSet })) {
    Object.defineProperty(global, name, { value, writable: true, configurable: true });
  }

  Object.defineProperty(prototype, 'attachInternals', {
    value: function attachInternals() {
      const state = states.get(this);
      if (!state || state.definition.localName !== state.definition.name) {
        fail('NotSupportedError', 'Only an autonomous custom element has internals');
      }
      if (state.definition.disabledFeatures.includes('internals')) fail('NotSupportedError', 'Internals are disabled');
      if (attached.has(this)) fail('NotSupportedError', 'Internals were already attached');
      attached.add(this);
      const object = Object.create(ElementInternals.prototype);
      const found = {
        element: this, definition: state.definition, states: new CustomStateSet(), aria: new Map(),
        value: null, state: null, flags: {}, message: '', validity: null,
      };
      const validity = Object.create(global.ValidityState ? global.ValidityState.prototype : Object.prototype);
      for (const flag of FLAGS) {
        Object.defineProperty(validity, flag, { get: () => !!found.flags[flag], enumerable: true });
      }
      Object.defineProperty(validity, 'valid', { get: () => !FLAGS.some((flag) => found.flags[flag]), enumerable: true });
      found.validity = validity;
      internals.set(object, found);
      stateOwners.set(found.states, this);
      return object;
    },
    writable: true, enumerable: true, configurable: true,
  });

  const upgradeElement = (element, definition) => {
    if (states.has(element)) return;
    const state = { definition, ready: false, connected: false };
    states.set(element, state);
    unshadow(element, definition.constructor);
    upgradeClones(element);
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
  const lookup = (element) => {
    if (element.namespaceURI !== HTML) return undefined;
    const autonomous = byName.get(element.localName);
    if (autonomous && autonomous.localName === element.localName) return autonomous;
    const is = isValues.get(element) || element.getAttribute('is');
    const customized = is && byName.get(is);
    return customized && customized.localName === element.localName && customized.name !== element.localName
      ? customized : undefined;
  };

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
    associate(element, state);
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
      const is = options && typeof options === 'object' ? options.is : undefined;
      if (is !== undefined) isValues.set(element, String(is));
      const definition = byName.size && lookup(element);
      if (definition) upgradeElement(element, definition);
      return element;
    },
    writable: true, enumerable: true, configurable: true,
  });

  // the elements HTML defines: only these can be extended
  const htmlElements = new Set(('a abbr acronym address area article aside audio b base basefont bdi bdo big '
    + 'blockquote body br button canvas caption center cite code col colgroup data datalist dd del details dfn '
    + 'dialog dir div dl dt em embed fieldset figcaption figure font footer form frame frameset h1 h2 h3 h4 h5 h6 '
    + 'head header hgroup hr html i iframe img input ins kbd keygen label legend li link listing main map mark '
    + 'marquee menu meta meter nav nobr noembed noframes noscript object ol optgroup option output p param picture '
    + 'plaintext pre progress q rb rp rt rtc ruby s samp script search section select slot small source span '
    + 'strike strong style sub summary sup table tbody td template textarea tfoot th thead time title tr track tt '
    + 'u ul var video wbr xmp').split(' '));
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
      let localName = name;
      if (options && options.extends !== undefined && options.extends !== null) {
        localName = String(options.extends);
        if (!htmlElements.has(localName)) {
          fail('NotSupportedError', `"${localName}" is not a built-in element`);
        }
      }
      const members = constructor.prototype;
      const callback = (member) => {
        const found = members[member];
        if (found !== undefined && typeof found !== 'function') throw new TypeError(member + ' is not a function');
        return found;
      };
      const definition = {
        name, localName, constructor, stack: [],
        connected: callback('connectedCallback'),
        disconnected: callback('disconnectedCallback'),
        attributeChanged: callback('attributeChangedCallback'),
        observed: new Set(),
        formAssociated: !!constructor.formAssociated,
        formAssociatedCallback: undefined,
        disabledFeatures: Array.from(constructor.disabledFeatures || [], String),
      };
      if (definition.formAssociated) definition.formAssociatedCallback = callback('formAssociatedCallback');
      if (definition.attributeChanged) definition.observed = new Set(Array.from(constructor.observedAttributes || [], String));
      listen();
      mutations.collect();
      drain();
      byName.set(name, definition);
      byConstructor.set(constructor, definition);
      // a native query per tree: pages define hundreds of names
      for (const tree of [document, ...shadowRoots]) {
        // a valid element name need not be a valid selector
        const found = /^[a-z][a-z0-9_-]*$/.test(localName) ? Array.from(tree.querySelectorAll(localName))
          : Array.from(tree.querySelectorAll('*')).filter((e) => e.localName === localName);
        for (const element of found) {
          if (lookup(element) === definition && element.isConnected) upgradeElement(element, definition);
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
