use donnatella_js::JsEngine;

fn holds(html: &str, script: &str) {
    let mut doc = donnatella_html::parse(html);
    doc.url = Some("https://example.test/".into());
    let mut engine = JsEngine::new(doc).unwrap();
    let script = format!(
        "const failed = [];
         const check = (name, ok) => {{ if (!ok) failed.push(name); }};
         const log = [];
         const took = () => log.splice(0).join(' ');
         class Base extends HTMLElement {{
           static observedAttributes = ['n'];
           constructor() {{ super(); this.made = true; log.push('new:' + this.id); }}
           connectedCallback() {{ log.push('on:' + this.id); }}
           disconnectedCallback() {{ log.push('off:' + this.id); }}
           attributeChangedCallback(name, old, value) {{ log.push(name + ':' + old + '>' + value); }}
         }}
         {script}
         failed.join(', ') || 'ok'"
    );
    let result = engine.eval(&script).unwrap().to_string(&mut engine.ctx).unwrap().to_std_string_lossy();
    assert_eq!(result, "ok");
}

#[test]
fn define_upgrades_parsed_elements_in_tree_order() {
    holds(
        "<x-a id=1 n=5><x-a id=2></x-a></x-a><div id=host></div>",
        r#"
        const first = document.getElementById('1');
        check('before', !first.matches(':defined') && document.querySelector('div').matches(':defined'));
        customElements.define('x-a', Base);
        check('order', took() === 'new:1 n:null>5 on:1 new:2 on:2');
        check('instance', first instanceof Base && first instanceof HTMLElement && first.made
            && first === document.getElementById('1') && first.matches(':defined'));
        check('registry', customElements.get('x-a') === Base && customElements.getName(Base) === 'x-a'
            && customElements.get('x-b') === undefined);
        "#,
    );
}

#[test]
fn reactions_run_before_the_operation_returns() {
    holds(
        "<div id=host></div>",
        r#"
        customElements.define('x-a', Base);
        const host = document.getElementById('host');
        const made = document.createElement('x-a');
        check('create', made instanceof Base && took() === 'new:');
        made.id = 'm';
        made.setAttribute('n', '1');
        made.setAttribute('other', '1');
        check('detached attribute', took() === 'n:null>1');
        host.appendChild(made);
        check('append', took() === 'on:m');
        made.setAttribute('n', '2');
        check('change', took() === 'n:1>2');
        host.append(made);
        check('move', took() === 'off:m on:m');
        made.remove();
        check('remove', took() === 'off:m');
        host.innerHTML = '<p><x-a id=h n=3></x-a></p>';
        check('markup', took() === 'new:h n:null>3 on:h');
        host.textContent = '';
        check('cleared', took() === 'off:h');
        const direct = new Base();
        check('new', direct.localName === 'x-a' && direct instanceof Base);
        "#,
    );
}

#[test]
fn shadow_trees_and_element_method_overrides() {
    holds(
        "<div id=host></div>",
        r#"
        class Inner extends Base {}
        class Outer extends HTMLElement {
          constructor() { super(); this.attachShadow({ mode: 'closed' }).innerHTML = '<x-inner id=in></x-inner>'; }
          focus() { log.push('focus'); super.focus(); }
          get title() { return 'own'; }
        }
        customElements.define('x-inner', Inner);
        document.getElementById('host').innerHTML = '<x-outer title=attr></x-outer>';
        check('not yet', took() === '');
        customElements.define('x-outer', Outer);
        check('shadow', took() === 'new:in on:in');
        const outer = document.querySelector('x-outer');
        outer.focus();
        check('override', took() === 'focus' && outer.title === 'own');
        outer.remove();
        check('shadow removal', took() === 'off:in');
        "#,
    );
}

#[test]
fn invalid_definitions_and_failing_constructors() {
    holds(
        "<x-bad></x-bad><x-good id=g></x-good>",
        r#"
        const thrown = (run) => { try { run(); return ''; } catch (error) { return error.name; } };
        check('name', thrown(() => customElements.define('nodash', class extends HTMLElement {})) === 'SyntaxError');
        check('plain', thrown(() => new HTMLElement()) === 'TypeError');
        customElements.define('x-good', Base);
        check('twice', thrown(() => customElements.define('x-good', class extends HTMLElement {})) === 'NotSupportedError'
            && thrown(() => customElements.define('x-other', Base)) === 'NotSupportedError');
        took();
        customElements.define('x-bad', class extends HTMLElement { constructor() { super(); throw new Error('no'); } });
        check('bad', !document.querySelector('x-bad').matches(':defined'));
        let resolved;
        customElements.whenDefined('x-later').then(c => { resolved = c; });
        customElements.define('x-later', class extends HTMLElement {});
        "#,
    );
}

#[test]
fn mutation_observers_can_watch_the_document() {
    holds(
        "<div id=host></div>",
        r#"
        const observer = new MutationObserver(() => {});
        observer.observe(document, { childList: true, subtree: true });
        document.getElementById('host').appendChild(document.createElement('p'));
        const records = observer.takeRecords();
        check('seen', records.length === 1 && records[0].target.id === 'host' && !('connected' in records[0]));
        "#,
    );
}

#[test]
fn elements_in_declared_shadow_roots_upgrade() {
    holds(
        "<div id=host></div>",
        r#"
        document.getElementById('host').setHTMLUnsafe('<div><template shadowrootmode=open><x-a id=s></x-a></template></div>');
        customElements.define('x-a', Base);
        check('declared', took() === 'new:s on:s');
        "#,
    );
}

/// A callback must not run between an insertion's checks and the insertion,
/// where it could remove the node being inserted before.
#[test]
fn callbacks_do_not_run_inside_a_cross_document_insertion() {
    holds(
        "<div id=host></div>",
        r#"
        const other = document.implementation.createHTMLDocument('other');
        const reference = other.body.appendChild(other.createElement('p'));
        customElements.define('x-mover', class extends HTMLElement {
          disconnectedCallback() { log.push('off'); reference.remove(); }
        });
        const moved = document.getElementById('host').appendChild(document.createElement('x-mover'));
        other.body.insertBefore(moved, reference);
        check('inserted', moved.parentNode === other.body);
        "#,
    );
}

#[test]
fn style_class_and_dataset_changes_react() {
    holds(
        "<div id=host></div>",
        r#"
        customElements.define('x-s', class extends HTMLElement {
          static get observedAttributes() { return ['style', 'class', 'data-my-key']; }
          attributeChangedCallback(name) { log.push(name); }
        });
        const element = document.getElementById('host').appendChild(document.createElement('x-s'));
        element.style.color = 'red';
        element.style.setProperty('width', '1px');
        check('style', took() === 'style style');
        element.classList.add('a');
        check('class', took() === 'class' && element.className === 'a');
        element.dataset.myKey = 5;
        check('dataset set', took() === 'data-my-key' && element.getAttribute('data-my-key') === '5');
        check('dataset live', element.dataset === element.dataset && 'myKey' in element.dataset
          && Object.keys(element.dataset).join() === 'myKey');
        delete element.dataset.myKey;
        check('dataset delete', !element.hasAttribute('data-my-key') && element.dataset.myKey === undefined);
        "#,
    );
}

#[test]
fn built_ins_can_be_customized_and_elements_have_internals() {
    let mut js = donnatella_js::JsEngine::new(donnatella_html::parse(
        "<form id=f><button is=x-button id=b></button></form>",
    ))
    .unwrap();
    js.eval(r#"
        class Fancy extends HTMLButtonElement {
            hello() { return 'hello'; }
        }
        customElements.define('x-button', Fancy, { extends: 'button' });
        const parsed = document.getElementById('b');
        if (!(parsed instanceof Fancy) || parsed.hello() !== 'hello') throw Error('upgrade from markup');
        for (const made of [new Fancy(), document.createElement('button', { is: 'x-button' })]) {
            if (made.localName !== 'button' || made.cloneNode().constructor !== Fancy) throw Error('script made');
        }
        class Field extends HTMLElement {
            static formAssociated = true;
            constructor() { super(); this.internals = this.attachInternals(); }
        }
        customElements.define('x-field', Field);
        const field = document.createElement('x-field');
        document.getElementById('f').append(field);
        const internals = field.internals;
        if (internals.form.id !== 'f') throw Error('form');
        internals.ariaLabel = 'name';
        internals.setValidity({ valueMissing: true }, 'needed');
        if (internals.ariaLabel !== 'name' || internals.checkValidity() || internals.validationMessage !== 'needed' ||
            !internals.validity.valueMissing) throw Error('internals');
    "#).unwrap();
}
