// setHTML and the positional and streaming HTML insertion methods, with the
// sanitizer they share.
((templateHost) => {
  'use strict';
  const global = globalThis;
  const HTML = 'http://www.w3.org/1999/xhtml';
  const SVG = 'http://www.w3.org/2000/svg';
  const document = global.document;
  const { Element, CharacterData, ShadowRoot, DOMException } = global;
  if (!Element || !ShadowRoot) return;

  const fail = (message) => { throw new DOMException(message, 'HierarchyRequestError'); };

  // ---- sanitizer ----
  const words = (text) => new Set(text.split(' '));
  // what runs script or embeds another document is never safe
  const unsafeElements = words('script frame iframe object embed');
  // the elements the default configuration keeps
  const defaultElements = words('html head title body address article aside footer header h1 h2 h3 h4 h5 h6 '
    + 'hgroup main nav section search blockquote dd div dl dt figcaption figure hr li menu ol p pre ul a abbr '
    + 'b bdi bdo br cite code data dfn em i kbd mark q rp rt ruby s samp small span strong sub sup time u var wbr '
    + 'caption col colgroup table tbody td tfoot th thead tr del ins template math svg');

  const name = (entry) => (typeof entry === 'string' ? entry : String(entry && entry.name));
  const names = (list) => (list === undefined ? null : new Set(Array.from(list, name)));

  const configuration = (options, safe) => {
    let given = options && options.sanitizer;
    if (given !== undefined && given !== 'default' && (given === null || typeof given !== 'object')) {
      throw new TypeError('Invalid sanitizer');
    }
    const standard = given === 'default' || (given === undefined && safe);
    given = typeof given === 'object' ? given : {};
    return {
      safe,
      elements: names(given.elements) || (standard ? defaultElements : null),
      removeElements: names(given.removeElements),
      unwrap: names(given.replaceWithChildrenElements),
      attributes: names(given.attributes),
      removeAttributes: names(given.removeAttributes),
      active: safe || standard || Object.keys(given).length > 0,
    };
  };

  const scriptUrl = (value) => value.replace(/[\u0000-\u0020]/g, '').toLowerCase().startsWith('javascript:');

  const sanitize = (parent, rules) => {
    for (const child of Array.from(parent.childNodes)) {
      if (child.nodeType !== 1) continue;
      const tag = child.localName;
      if ((rules.safe && (unsafeElements.has(tag) || (tag === 'use' && child.namespaceURI === SVG)))
          || (rules.removeElements && rules.removeElements.has(tag))) {
        child.remove();
        continue;
      }
      for (const attribute of Array.from(child.attributes)) {
        const key = attribute.name;
        if ((rules.safe && (/^on/i.test(key)
              || (/^(href|src|action|formaction|xlink:href)$/i.test(key) && scriptUrl(attribute.value))))
            || (rules.removeAttributes && rules.removeAttributes.has(key))
            || (rules.attributes && !rules.attributes.has(key))) {
          child.removeAttribute(key);
        }
      }
      if (tag === 'template' && child.content) sanitize(child.content, rules);
      else sanitize(child, rules);
      if (child.shadowRoot) sanitize(child.shadowRoot, rules);
      if ((rules.unwrap && rules.unwrap.has(tag)) || (rules.elements && !rules.elements.has(tag))) {
        // an element left out of the allowed list goes with what it contains
        if (rules.unwrap && rules.unwrap.has(tag)) child.replaceWith(...child.childNodes);
        else child.remove();
      }
    }
  };

  // ---- parsing ----
  let inert = null;
  // parsed in an inert document, so that nothing loads or runs before it is checked
  const parse = (context, html, rules) => {
    inert ??= document.implementation.createHTMLDocument('');
    let namespace = HTML;
    let tag = 'div';
    if (context) {
      namespace = context.namespaceURI || HTML;
      tag = context.localName.includes('-') ? 'div' : context.localName;
    }
    const holder = inert.createElementNS(namespace, tag);
    if (holder.setHTMLUnsafe) holder.setHTMLUnsafe(html);
    else holder.innerHTML = html;
    const parsed = tag === 'template' && namespace === HTML ? holder.content : holder;
    if (rules.active) sanitize(parsed, rules);
    return Array.from(parsed.childNodes);
  };

  const runScripts = (nodes) => {
    const scripts = [];
    for (const node of nodes) {
      if (node.nodeType !== 1) continue;
      if (node.localName === 'script') scripts.push(node);
      scripts.push(...node.querySelectorAll('script'));
    }
    // a parsed script never runs, so a copy takes its place
    for (const script of scripts) {
      const copy = script.ownerDocument.createElementNS(script.namespaceURI, 'script');
      for (const attribute of Array.from(script.attributes)) copy.setAttribute(attribute.name, attribute.value);
      copy.textContent = script.textContent;
      script.replaceWith(copy);
    }
  };

  const isScript = (node) => node && node.nodeType === 1 && node.localName === 'script'
    && (node.namespaceURI === HTML || node.namespaceURI === SVG);

  // Where a method inserts: the parent, the node inserted before, the element
  // that decides how to parse, and the node that is replaced. Null does nothing.
  const place = (receiver, position) => {
    if (position === 'set' || position === 'append' || position === 'prepend') {
      const host = receiver instanceof ShadowRoot ? receiver.host : receiver;
      if (position !== 'set' && receiver.localName === 'html' && receiver.namespaceURI === HTML) {
        fail('Cannot insert into an html element');
      }
      const parent = receiver.localName === 'template' && receiver.namespaceURI === HTML ? receiver.content : receiver;
      const before = position === 'prepend' ? parent.firstChild : null;
      return { parent, before, context: host, replaced: null };
    }
    const parent = receiver.parentNode;
    if (!parent) return null;
    let context = parent;
    if (parent.nodeType === 9) fail('Cannot insert beside the document element');
    if (parent.nodeType === 11) {
      context = parent instanceof ShadowRoot ? parent.host : templateHost(parent);
      if (!context) fail('Cannot parse for a document fragment');
    } else if (parent.localName === 'html' && parent.namespaceURI === HTML) {
      fail('Cannot insert beside a child of an html element');
    }
    const before = position === 'before' ? receiver : receiver.nextSibling;
    return { parent, before, context, replaced: position === 'replaceWith' ? receiver : null };
  };

  const insert = (where, nodes) => {
    for (const node of nodes) where.parent.insertBefore(node, where.before);
  };

  const run = (receiver, position, safe, html, options) => {
    html = String(html);
    const rules = configuration(options, safe);
    const where = place(receiver, position);
    if (!where || (safe && isScript(where.context))) return;
    const nodes = parse(where.context, html, rules);
    if (position === 'set') where.parent.replaceChildren();
    insert(where, nodes);
    if (where.replaced) where.replaced.remove();
    if (!safe && options && options.runScripts) runScripts(nodes);
  };

  const stream = (receiver, position, safe, options) => {
    const rules = configuration(options, safe);
    const where = place(receiver, position);
    const signal = options && options.signal;
    let text = '';
    let inserted = [];
    let started = false;
    const silent = () => !where || (safe && isScript(where.context));
    const start = () => {
      if (started) return;
      started = true;
      if (position === 'set') where.parent.replaceChildren();
      if (where.replaced) where.replaced.remove();
    };
    const checkPlace = () => {
      if (where.before && where.before !== where.replaced && where.before.parentNode !== where.parent) {
        fail('The insertion point has moved');
      }
    };
    return new global.WritableStream({
      start(controller) {
        if (!signal) return;
        if (signal.aborted) controller.error(signal.reason);
        else signal.addEventListener('abort', () => controller.error(signal.reason));
      },
      write(chunk) {
        const more = String(chunk);
        if (silent()) return;
        checkPlace();
        start();
        text += more;
        const nodes = parse(where.context, text, rules);
        for (const node of inserted) node.remove();
        insert(where, nodes);
        inserted = nodes;
      },
      close() {
        if (silent()) return;
        checkPlace();
        start();
        if (!safe && options && options.runScripts) runScripts(inserted);
      },
    });
  };

  const methods = (positions) => {
    const list = [];
    for (const [position, infix] of positions) {
      for (const safe of [true, false]) {
        const suffix = `HTML${safe ? '' : 'Unsafe'}`;
        const plain = position === 'set' ? `set${suffix}` : `${position}${suffix}`;
        list.push([plain, { [plain](html, options) {
          if (arguments.length < 1) throw new TypeError('Not enough arguments');
          run(this, position, safe, html, options);
        } }[plain]]);
        const streamed = `stream${infix}${suffix}`;
        list.push([streamed, { [streamed](options) { return stream(this, position, safe, options); } }[streamed]]);
      }
    }
    return list;
  };
  const install = (target, list) => {
    for (const [key, value] of list) {
      // the native setHTMLUnsafe stays for calls that need no sanitizer
      if (key === 'setHTMLUnsafe' && target[key]) {
        const native = target[key];
        const wrapped = { setHTMLUnsafe(html, options) {
          if (options && (options.sanitizer !== undefined || options.runScripts)) {
            run(this, 'set', false, html, options);
          } else {
            native.call(this, html);
          }
        } }.setHTMLUnsafe;
        Object.defineProperty(target, key, { value: wrapped, writable: true, enumerable: true, configurable: true });
      } else {
        Object.defineProperty(target, key, { value, writable: true, enumerable: true, configurable: true });
      }
    }
  };
  const inside = methods([['set', ''], ['append', 'Append'], ['prepend', 'Prepend']]);
  const beside = methods([['before', 'Before'], ['after', 'After'], ['replaceWith', 'ReplaceWith']]);
  install(Element.prototype, inside);
  install(ShadowRoot.prototype, inside);
  install(Element.prototype, beside);
  if (CharacterData) install(CharacterData.prototype, beside);
})
