//! Behaviour that the DOM and HTML web-platform-tests rely on.
use donnatella_html::parse;
use donnatella_js::JsEngine;

/// Run `script` over `html`; it must end with every `check` passing.
fn holds(html: &str, script: &str) {
    let mut engine = JsEngine::new(parse(html)).unwrap();
    let script = format!(
        "const failed = []; const check = (name, ok) => {{ if (!ok) failed.push(name); }};\n\
         const throws = (name, run) => {{ try {{ run(); return ''; }} catch (e) {{ return e.name; }} }};\n\
         {script}\n;failed.join(', ') || 'ok'"
    );
    let result = engine.eval(&script).unwrap().to_string(&mut engine.ctx).unwrap().to_std_string_lossy();
    assert_eq!(result, "ok");
}

#[test]
fn collections_are_live() {
    holds(
        "<div id=host><p id=a>x</p><p class=c>y</p></div>",
        r#"
        const host = document.getElementById('host');
        const children = host.children, nodes = host.childNodes;
        const paragraphs = document.getElementsByTagName('P'), marked = host.getElementsByClassName('c');
        check('types', children instanceof HTMLCollection && nodes instanceof NodeList && paragraphs instanceof HTMLCollection);
        check('same', host.children === children && host.childNodes === nodes);
        check('before', children.length === 2 && paragraphs.length === 2 && marked.length === 1);
        const extra = host.appendChild(document.createElement('p'));
        extra.className = 'c';
        check('after', children.length === 3 && paragraphs[2] === extra && marked.length === 2 && nodes.length === 3);
        check('named', paragraphs.namedItem('a') === children[0] && paragraphs.a === children[0]);
        check('iterable', [...nodes].length === 3 && Array.from(children).length === 3);
        "#,
    );
}

#[test]
fn attributes_are_nodes() {
    holds(
        "<div id=host title=t></div><p></p>",
        r#"
        const host = document.getElementById('host'), other = document.querySelector('p');
        const map = host.attributes, id = host.getAttributeNode('id');
        check('types', map instanceof NamedNodeMap && id instanceof Attr && id instanceof Node);
        check('map', map.length === 2 && map[1].name === 'title' && map.id === id && map.getNamedItem('ID') === id);
        id.value = 'changed';
        check('write through', host.id === 'changed' && id.ownerElement === host && id.nodeValue === 'changed');
        const made = document.createAttribute('Data-X');
        made.value = 'v';
        check('set', host.setAttributeNode(made) === null && host.getAttribute('data-x') === 'v' && made.name === 'data-x');
        check('in use', throws('in use', () => other.setAttributeNode(made)) === 'InUseAttributeError');
        check('removed', host.removeAttributeNode(made) === made && made.ownerElement === null && made.value === 'v'
          && !host.hasAttribute('data-x'));
        host.setAttributeNS('urn:a', 'a:k', '1');
        check('namespaced', host.hasAttributeNS('urn:a', 'k') && map.getNamedItemNS('urn:a', 'k').prefix === 'a');
        host.removeAttributeNS('urn:a', 'k');
        check('namespaced removal', !host.hasAttributeNS('urn:a', 'k') && map.length === 2);
        "#,
    );
}
