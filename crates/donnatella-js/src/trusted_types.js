(function (allowed) {
  'use strict';
  const values = new WeakMap(), names = new Set();
  // Capture intrinsics before page scripts can replace prototype methods.
  const get = WeakMap.prototype.get.bind(values);
  const set = WeakMap.prototype.set.bind(values);
  const hasName = Set.prototype.has.bind(names);
  const addName = Set.prototype.add.bind(names);
  const stringify = String;
  const apply = Reflect.apply;
  const freeze = Object.freeze;
  const validName = RegExp.prototype.test.bind(/^[A-Za-z0-9#=_/@.%+-]+$/);
  const secret = {};
  function makeType(name) {
    return class {
      constructor(key, value) {
        if (key !== secret) throw new TypeError('Illegal constructor');
        set(this, {name, value});
      }
      toString() {
        const entry = get(this);
        if (!entry || entry.name !== name) throw new TypeError('Illegal invocation');
        return entry.value;
      }
      toJSON() { return this.toString(); }
    };
  }
  const TrustedHTML = makeType('TrustedHTML');
  const TrustedScript = makeType('TrustedScript');
  const TrustedScriptURL = makeType('TrustedScriptURL');
  let defaultPolicy = null;
  const factory = {
    createPolicy(name, rules = {}) {
      name = stringify(name);
      if (!validName(name)) throw new TypeError('Invalid Trusted Types policy name');
      if (!allowed('policy', name, hasName(name))) throw new TypeError('Trusted Types policy denied');
      if (name === 'default' && defaultPolicy) throw new TypeError('Default policy already exists');
      const policy = {__proto__: null, name};
      function define(method, Type) {
        const callback = rules[method];
        if (typeof callback !== 'function') return;
        policy[method] = (input, ...args) => {
          const result = apply(callback, rules, [stringify(input), ...args]);
          return result == null ? null : new Type(secret, stringify(result));
        };
      }
      define('createHTML', TrustedHTML);
      define('createScript', TrustedScript);
      define('createScriptURL', TrustedScriptURL);
      freeze(policy);
      addName(name);
      if (name === 'default') defaultPolicy = policy;
      return policy;
    },
    get defaultPolicy() { return defaultPolicy; },
    isHTML(value) { return get(value)?.name === 'TrustedHTML'; },
    isScript(value) { return get(value)?.name === 'TrustedScript'; },
    isScriptURL(value) { return get(value)?.name === 'TrustedScriptURL'; },
    getAttributeType(tag, attribute, elementNS = 'http://www.w3.org/1999/xhtml', attributeNS = null) {
      if (attributeNS !== null && attributeNS !== '') return null;
      tag = String(tag).toLowerCase(); attribute = String(attribute).toLowerCase();
      if (attribute.startsWith('on')) return 'TrustedScript';
      if (elementNS === 'http://www.w3.org/1999/xhtml' && tag === 'iframe' && attribute === 'srcdoc') return 'TrustedHTML';
      if (elementNS === 'http://www.w3.org/1999/xhtml' && tag === 'script' && attribute === 'src') return 'TrustedScriptURL';
      return null;
    },
    getPropertyType(tag, property, elementNS = 'http://www.w3.org/1999/xhtml') {
      if (property === 'innerHTML' || property === 'outerHTML') return 'TrustedHTML';
      if (elementNS === 'http://www.w3.org/1999/xhtml' && String(tag).toLowerCase() === 'script' && ['text', 'textContent', 'innerText'].includes(property)) return 'TrustedScript';
      return this.getAttributeType(tag, property, elementNS);
    },
    getTypeMapping() {
      return {script: {src: 'TrustedScriptURL', text: 'TrustedScript', textContent: 'TrustedScript', innerText: 'TrustedScript'}, iframe: {srcdoc: 'TrustedHTML'}};
    },
    get emptyHTML() { return new TrustedHTML(secret, ''); },
    get emptyScript() { return new TrustedScript(secret, ''); },
  };
  Object.defineProperties(globalThis, {
    trustedTypes: {value: factory, configurable: true},
    TrustedHTML: {value: TrustedHTML, configurable: true},
    TrustedScript: {value: TrustedScript, configurable: true},
    TrustedScriptURL: {value: TrustedScriptURL, configurable: true},
  });
  return function (value, type, sink) {
    const entry = get(value);
    if (entry && entry.name === type) return entry.value;
    if (!allowed('required')) { allowed('observe'); return stringify(value); }
    const method = {TrustedHTML:'createHTML', TrustedScript:'createScript', TrustedScriptURL:'createScriptURL'}[type];
    if (defaultPolicy && defaultPolicy[method]) {
      const result = defaultPolicy[method](stringify(value), type, sink);
      if (result !== null) return get(result).value;
    }
    allowed('violation');
    throw new TypeError('Trusted Types required for ' + sink);
  };
})
