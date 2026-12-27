// URL and URLSearchParams. `parse(input, base)` is the engine's URL parser; it
// returns null for what it cannot read, or
// [protocol, username, password, hostname, port, pathname, search, hash].
(function (parse) {
  'use strict';

  const encodeForm = (text) =>
    encodeURIComponent(String(text).toWellFormed())
      .replace(/[!'()~]/g, (c) => '%' + c.charCodeAt(0).toString(16).toUpperCase())
      .replace(/%20/g, '+');
  const decodeForm = (text) =>
    text.replace(/\+/g, ' ').replace(/(?:%[0-9a-fA-F]{2})+/g, (run) => {
      try { return decodeURIComponent(run); } catch { return run; }
    });
  const fromQuery = (query) =>
    query.split('&').filter(Boolean).map((part) => {
      const at = part.indexOf('=');
      return at < 0 ? [decodeForm(part), ''] : [decodeForm(part.slice(0, at)), decodeForm(part.slice(at + 1))];
    });

  // null for a value a setter ignores
  const hostName = (value) => {
    const name = String(value).split(/[\/?#\\]/)[0];
    return /^(\[[0-9a-fA-F:.]+\]|[^\x00-\x20\x7f#%\/:<>?@\[\\\]^|]+)$/.test(name) ? name.toLowerCase() : null;
  };
  const portNumber = (value) => {
    const text = String(value);
    if (text === '') return '';
    const digits = /^\d*/.exec(text)[0];
    return digits && Number(digits) <= 65535 ? String(Number(digits)) : null;
  };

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
        const pairs = typeof init[Symbol.iterator] === 'function' ? init : Object.entries(init);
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

  const split = (input, base) => {
    const parts = parse(input, base);
    if (parts) return parts;
    // other schemes (mailto:, blob:, about:, ...) keep an opaque path
    const opaque = /^\s*([a-zA-Z][a-zA-Z0-9+.-]*:)([^?#]*)(\?[^#]*)?(#.*)?$/.exec(input);
    if (opaque && !/^(https?|wss?|ftp|file|data):$/i.test(opaque[1])) {
      const [, protocol, path, search = '', hash = ''] = opaque;
      return [protocol.toLowerCase(), '', '', '', '', path, search, hash];
    }
    throw new TypeError('Invalid URL: ' + input);
  };

  class URL {
    #parts;
    #params = new URLSearchParams();

    constructor(url, base) {
      this.#load(split(String(url), base === undefined ? undefined : String(base)));
      attach(this.#params, this.#parts[6], (query) => {
        this.#parts[6] = query ? '?' + query : '';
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
    #rebuild(changes) {
      const p = this.#parts.slice();
      for (const [i, value] of changes) p[i] = value;
      const [protocol, username, password, hostname, port, pathname, search, hash] = p;
      let authority = '';
      if (hostname || protocol === 'file:') {
        const user = username ? username + (password ? ':' + password : '') + '@' : '';
        authority = '//' + user + hostname + (port ? ':' + port : '');
      }
      // a setter given something unusable leaves the URL as it was
      try { this.#load(split(protocol + authority + pathname + search + hash)); } catch {}
    }

    get href() {
      const [protocol, username, password, hostname, port, pathname, search, hash] = this.#parts;
      const user = username ? username + (password ? ':' + password : '') + '@' : '';
      const authority = hostname || protocol === 'file:' ? '//' + user + hostname + (port ? ':' + port : '') : '';
      return protocol + authority + pathname + search + hash;
    }
    set href(value) { this.#load(split(String(value))); }
    get origin() {
      return /^(https?|wss?|ftp):$/.test(this.protocol) ? this.protocol + '//' + this.host : 'null';
    }
    get protocol() { return this.#parts[0]; }
    // Setters take one component: nothing in the value may spill into another.
    set protocol(value) {
      const scheme = /^([a-zA-Z][a-zA-Z0-9+.-]*)(:|$)/.exec(String(value));
      const special = (p) => /^(https?|wss?|ftp|file):$/.test(p);
      if (scheme && special(scheme[1].toLowerCase() + ':') === special(this.protocol)) {
        this.#rebuild([[0, scheme[1].toLowerCase() + ':']]);
      }
    }
    get username() { return this.#parts[1]; }
    set username(value) { this.#rebuild([[1, encodeURIComponent(value)]]); }
    get password() { return this.#parts[2]; }
    set password(value) { this.#rebuild([[2, encodeURIComponent(value)]]); }
    get hostname() { return this.#parts[3]; }
    set hostname(value) {
      const name = hostName(value);
      if (name !== null) this.#rebuild([[3, name]]);
    }
    get port() { return this.#parts[4]; }
    set port(value) {
      const port = portNumber(value);
      if (port !== null) this.#rebuild([[4, port]]);
    }
    get host() { return this.port ? this.hostname + ':' + this.port : this.hostname; }
    set host(value) {
      const [given, port] = String(value).split(/[\/?#\\]/)[0].split(/:(?=[^\]]*$)/);
      const name = hostName(given);
      if (name === null) return;
      const number = port === undefined ? null : portNumber(port);
      this.#rebuild(number === null ? [[3, name]] : [[3, name], [4, number]]);
    }
    get pathname() { return this.#parts[5]; }
    set pathname(value) {
      const path = String(value).replace(/\?/g, '%3F').replace(/#/g, '%23');
      this.#rebuild([[5, path.startsWith('/') ? path : '/' + path]]);
    }
    get search() { return this.#parts[6] === '?' ? '' : this.#parts[6]; }
    set search(value) {
      const query = String(value).replace(/^\?/, '').replace(/#/g, '%23');
      this.#rebuild([[6, query ? '?' + query : '']]);
    }
    get searchParams() { return this.#params; }
    get hash() { return this.#parts[7] === '#' ? '' : this.#parts[7]; }
    set hash(value) {
      const fragment = String(value).replace(/^#/, '');
      this.#rebuild([[7, fragment ? '#' + fragment : '']]);
    }
    toString() { return this.href; }
    toJSON() { return this.href; }
  }

  for (const [name, value] of [['URL', URL], ['URLSearchParams', URLSearchParams]]) {
    Object.defineProperty(globalThis, name, { value, writable: true, configurable: true });
  }
})
