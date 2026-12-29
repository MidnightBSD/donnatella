// URL and URLSearchParams. `parse(input, base)` and `set(href, property, value)`
// are the engine's URL parser; they return null for what it cannot read, or
// [protocol, username, password, hostname, port, pathname, search, hash, href, origin, host].
(function (parse, set) {
  'use strict';

  const encodeForm = (text) =>
    encodeURIComponent(String(text).toWellFormed())
      .replace(/[!'()~]/g, (c) => '%' + c.charCodeAt(0).toString(16).toUpperCase())
      .replace(/%20/g, '+');
  const decodeForm = (text) =>
    text.replace(/\+/g, ' ').replace(/(?:%[0-9a-fA-F]{2})+/g, (run) => {
      // bytes that are not UTF-8 become replacement characters
      const bytes = Uint8Array.from(run.slice(1).split('%'), (byte) => parseInt(byte, 16));
      return new TextDecoder('utf-8', { ignoreBOM: true }).decode(bytes);
    });
  const fromQuery = (query) =>
    query.split('&').filter(Boolean).map((part) => {
      const at = part.indexOf('=');
      return at < 0 ? [decodeForm(part), ''] : [decodeForm(part.slice(0, at)), decodeForm(part.slice(at + 1))];
    });

  let attach;

  class URLSearchParams {
    #list = [];
    #changed = null;

    static {
      // ties a list to the URL whose query it mirrors
      attach = (params, query, changed) => {
        params.#list = fromQuery(query.replace(/^\?/, ''));
        if (changed) params.#changed = changed;
      };
    }

    constructor(init = '') {
      if (typeof init === 'object' && init !== null) {
        // the iterator method is read once, as WebIDL has it
        const method = init[Symbol.iterator];
        const pairs = typeof method === 'function'
          ? { [Symbol.iterator]: () => method.call(init) } : Object.entries(init);
        for (const pair of pairs) {
          const [name, value, ...rest] = pair;
          if (value === undefined || rest.length) throw new TypeError('Expected name and value pairs');
          this.#list.push([String(name), String(value)]);
        }
      } else {
        this.#list = fromQuery(String(init).replace(/^\?/, ''));
      }
    }

    #update() { if (this.#changed) this.#changed(this.toString()); }
    get size() { return this.#list.length; }
    append(name, value) { this.#list.push([String(name), String(value)]); this.#update(); }
    delete(name, value) {
      this.#list = this.#list.filter(([n, v]) => n !== String(name) || (value !== undefined && v !== String(value)));
      this.#update();
    }
    get(name) { const hit = this.#list.find(([n]) => n === String(name)); return hit ? hit[1] : null; }
    getAll(name) { return this.#list.filter(([n]) => n === String(name)).map(([, v]) => v); }
    has(name, value) {
      return this.#list.some(([n, v]) => n === String(name) && (value === undefined || v === String(value)));
    }
    set(name, value) {
      const at = this.#list.findIndex(([n]) => n === String(name));
      if (at < 0) {
        this.#list.push([String(name), String(value)]);
      } else {
        this.#list[at] = [String(name), String(value)];
        this.#list = this.#list.filter(([n], i) => i === at || n !== String(name));
      }
      this.#update();
    }
    sort() { this.#list.sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)); this.#update(); }
    forEach(callback, thisArg) { for (const [n, v] of this.#list) callback.call(thisArg, v, n, this); }
    *entries() { for (const [n, v] of this.#list) yield [n, v]; }
    *keys() { for (const [n] of this.#list) yield n; }
    *values() { for (const [, v] of this.#list) yield v; }
    toString() { return this.#list.map(([n, v]) => encodeForm(n) + '=' + encodeForm(v)).join('&'); }
  }
  Object.defineProperty(URLSearchParams.prototype, Symbol.iterator, {
    value: URLSearchParams.prototype.entries, writable: true, configurable: true,
  });

  // set only while a link's `href` is parsed
  let encoding;

  const split = (input, base) => {
    const parts = parse(input, base, encoding);
    if (parts) return parts;
    throw new TypeError('Invalid URL: ' + input);
  };

  class URL {
    #parts;
    #params = new URLSearchParams();

    constructor(url, base) {
      this.#load(split(String(url).toWellFormed(), base === undefined ? undefined : String(base).toWellFormed()));
      attach(this.#params, this.#parts[6], (query) => {
        this.#parts = set(this.#parts[8], 'search', query);
      });
    }

    static canParse(url, base) { return URL.parse(url, base) !== null; }
    static parse(url, base) {
      try { return new URL(url, base); } catch { return null; }
    }

    #load(parts) {
      this.#parts = parts;
      attach(this.#params, parts[6]);
    }
    #change(property, value) { this.#load(set(this.#parts[8], property, String(value).toWellFormed())); }

    get href() { return this.#parts[8]; }
    set href(value) { this.#load(split(String(value).toWellFormed())); }
    get origin() { return this.#parts[9]; }
    get protocol() { return this.#parts[0]; }
    set protocol(value) { this.#change('protocol', value); }
    get username() { return this.#parts[1]; }
    set username(value) { this.#change('username', value); }
    get password() { return this.#parts[2]; }
    set password(value) { this.#change('password', value); }
    get hostname() { return this.#parts[3]; }
    set hostname(value) { this.#change('hostname', value); }
    get port() { return this.#parts[4]; }
    set port(value) { this.#change('port', value); }
    get host() { return this.#parts[10]; }
    set host(value) { this.#change('host', value); }
    get pathname() { return this.#parts[5]; }
    set pathname(value) { this.#change('pathname', value); }
    get search() { return this.#parts[6]; }
    set search(value) { this.#change('search', value); }
    get searchParams() { return this.#params; }
    get hash() { return this.#parts[7]; }
    set hash(value) { this.#change('hash', value); }
    toString() { return this.href; }
    toJSON() { return this.href; }
  }

  for (const [name, value] of [['URL', URL], ['URLSearchParams', URLSearchParams]]) {
    Object.defineProperty(globalThis, name, { value, writable: true, configurable: true });
  }

  // Element URL properties use the installed URL implementation even if
  // script replaces the public constructor or its property descriptors.
  const descriptors = Object.getOwnPropertyDescriptors(URL.prototype);
  const apply = Reflect.apply;
  const read = (url, property) => apply(descriptors[property].get, url, []);
  const parseLink = (href, base) => {
    try { return new URL(href, base); } catch {}
    try { return new URL(href); } catch {}
    return null;
  };

  return function hyperlink(href, base, property, charset, value) {
    encoding = charset;
    const url = parseLink(href, base);
    encoding = undefined;
    if (!url) return null;
    if (arguments.length === 4) return read(url, property);
    const before = read(url, 'href');
    apply(descriptors[property].set, url, [value]);
    const after = read(url, 'href');
    return after === before ? null : after;
  };
})
