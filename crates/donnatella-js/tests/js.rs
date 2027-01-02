//! Tests for donnatella-js: boa runtime + DOM bindings.

use std::rc::Rc;

use donnatella_js::JsEngine;

fn engine_with(html: &str) -> JsEngine {
    let doc = donnatella_html::parse(html);
    JsEngine::new(doc).unwrap()
}

#[test]
fn eval_basic_js() {
    let mut e = engine_with("<html><body></body></html>");
    let v = e.eval("1 + 2 * 3").unwrap();
    assert_eq!(v.as_number(), Some(7.0));
    let v = e.eval("(function(x){ return x * x; })(9)").unwrap();
    assert_eq!(v.as_number(), Some(81.0));
    let v = e.eval("let s = 'donnatella'; s.toUpperCase()").unwrap();
    assert_eq!(v.to_string(&mut e.ctx).unwrap().to_std_string_escaped(), "DONNATELLA");
}

#[test]
fn cssom_scroll_preserves_offset_geometry_and_dispatches_one_event_per_target() {
    let mut e = engine_with(
        "<!doctype html><style>body{margin:0} .port{width:100px;height:80px}
         #hidden{overflow:hidden} #clipped{overflow:clip} .target{height:20px}</style>
         <div class=port id=hidden><div style='height:200px'></div><div class=target id=target></div></div>
         <div class=port id=clipped><div style='height:200px'></div><div class=target></div></div>
         <div style='height:900px'></div>",
    );
    let values = e.eval(r#"
        const hidden = document.getElementById('hidden');
        const clipped = document.getElementById('clipped');
        const target = document.getElementById('target');
        let events = 0;
        hidden.addEventListener('scroll', () => events++);
        const before = target.offsetTop;
        hidden.scrollTo({top: 10});
        hidden.scrollBy(0, 20);
        clipped.scrollTop = 50;
        window.scrollTo(0, 40);
        JSON.stringify([hidden.scrollTop, hidden.scrollHeight, clipped.scrollTop,
           target.offsetTop === before, target.getBoundingClientRect().top, scrollY,
           document.scrollingElement.scrollTop])
    "#).unwrap();
    assert_eq!(values.as_string().unwrap().to_std_string_escaped(), "[30,220,0,true,130,40,40]");
    e.pump_timers().unwrap();
    assert_eq!(e.eval("events").unwrap().as_number(), Some(1.0));
}

#[test]
fn mouse_coordinates_use_target_padding_edge_and_root_scroll() {
    let mut engine = engine_with(
        "<!doctype html><style>body{height:2000px;margin:0}
         #container{position:absolute;left:50px;top:150px;padding:10px;border:5px solid}
         #target{width:80px;height:60px;padding:9px;border:3px solid}</style>
         <div id=container><div id=target></div></div>",
    );
    let values = engine.eval(r#"
        scrollTo(0, 100);
        const target = document.getElementById('target');
        const container = document.getElementById('container');
        const event = new PointerEvent('test', {bubbles: true, clientX: 85, clientY: 90});
        const seen = [[event.offsetX, event.offsetY, event.x, event.y]];
        for (const element of [target, container]) {
            element.addEventListener('test', event => {
                seen.push([event.target.id, event.currentTarget.id,
                    event.offsetX, event.offsetY, event.pageX, event.pageY]);
            });
        }
        target.dispatchEvent(event);
        seen.push([event.offsetX, event.offsetY]);
        scrollTo(0, 110);
        seen.push([event.offsetX, event.offsetY]);
        JSON.stringify(seen)
    "#).unwrap();
    assert_eq!(values.as_string().unwrap().to_std_string_escaped(),
        r#"[[85,190,85,90],["target","target",17,22,85,190],["target","container",17,22,85,190],[85,190],[85,200]]"#);
}

#[test]
fn element_from_point_resolves_live_image_map_regions() {
    let mut engine = engine_with(
        "<!doctype html><style>body{margin:0} img{display:block;border:2px solid;padding:4px}</style>
         <img id=image width=60 height=60 usemap='#map'
              src='data:image/gif;base64,R0lGODlhAQABAIAAAP///wAAACH5BAEAAAAALAAAAAABAAEAAAICRAEAOw=='>
         <map name=map><area id=first coords='0,0,15,15'>
           <area id=second coords='8,8,20,20' href='#link'></map>",
    );
    engine.eval(r#"
        const image = document.getElementById('image');
        const first = document.getElementById('first');
        const second = document.getElementById('second');
        const hit = (x, y) => document.elementFromPoint(x, y);
        if (hit(4, 4) !== image) throw Error('padding is outside the map');
        if (hit(15, 15) !== first) throw Error('the first region wins without href');
        if (hit(45, 45) !== image) throw Error('unmapped pixels hit the image');
        first.coords = '0,0,5,5';
        if (hit(15, 15) !== second) throw Error('coordinate changes take effect immediately');
        if (first.getBoundingClientRect().width !== 0) throw Error('the area generates no box');
    "#).unwrap();
}

#[test]
fn cssom_offsets_use_static_table_cells_and_preserve_positioned_ancestors() {
    let mut engine = engine_with(r#"
        <!doctype html><style>
          body { margin: 19px 23px; }
          table { border-spacing: 0; border: 4px solid; margin: 13px 31px; }
          td, th { border: 3px solid; padding: 5px 7px; vertical-align: top; }
          #relative { position: relative; padding: 1px 2px; }
          #absolute { position: absolute; top: 9px; left: 11px; }
          #fixed { position: fixed; top: 17px; left: 21px; }
        </style>
        <div id=ordinary>Outside the table</div>
        <table id=table><tr id=row>
          <th id=head><div id=header>Header</div></th>
          <td id=cell><div id=child>Cell <span id=inline>inline</span></div>
          <div id=relative><div id=inside>Positioned ancestor</div></div>
          <div id=absolute></div><div id=fixed></div><div hidden><div id=hidden></div></div></td>
        </tr></table>
        <svg id=foreign></svg>
    "#);
    engine.eval(r#"
        const byId = id => document.getElementById(id);
        const check = (ok, description) => { if (!ok) throw Error(description); };
        for (const [child, parent] of [["child", "cell"], ["header", "head"]]) {
            const node = byId(child);
            check(node.offsetParent === byId(parent), child + " offsetParent");
            check(node.offsetTop === 5 && node.offsetLeft === 7, child + " offsets");
        }
        for (const id of ["head", "cell", "row"]) {
            check(byId(id).offsetParent === byId("table"), id + " table offsetParent");
        }
        check(byId("inline").offsetParent === byId("cell") && byId("inline").getClientRects().length === 1,
              "inline text produces an associated box");
        check(byId("foreign").offsetParent === undefined, "SVG elements have no HTMLElement offsets");
        check(byId("table").offsetParent === document.body && byId("ordinary").offsetParent === document.body,
              "ordinary body fallback");
        check(byId("ordinary").offsetLeft === 23, "static body uses the document origin");
        check(byId("inside").offsetParent === byId("relative") && byId("inside").offsetLeft === 2,
              "positioned ancestor takes precedence");
        check(byId("relative").offsetParent === document.body && byId("absolute").offsetParent === document.body,
              "positioned elements do not use the table fallback");
        check(byId("fixed").offsetParent === null && byId("fixed").offsetTop === 17 &&
              byId("fixed").offsetLeft === 21, "fixed offsets use the viewport");
        check(byId("hidden").offsetParent === null && byId("hidden").offsetTop === 0 &&
              byId("hidden").offsetLeft === 0, "no associated box");
        byId("cell").style.position = "relative";
        check(byId("absolute").offsetParent === byId("cell"), "positioned table cell is still a containing block");
        document.body.style.position = "relative";
        check(byId("ordinary").offsetParent === document.body && byId("ordinary").offsetLeft === 0,
              "positioned body keeps its padding-edge offsets");
        check(getComputedStyle(byId("relative")).position === "relative" &&
              getComputedStyle(byId("absolute")).position === "absolute", "computed positions");
    "#).unwrap();
}

#[test]
fn cssom_offset_parent_uses_layout_containment_for_fixed_and_absolute_boxes() {
    let mut engine = engine_with(r#"
        <!doctype html><style>
          #field { contain: paint; margin: 15px; width: 120px; height: 100px; border: 4px solid; padding: 6px; }
          legend { padding: 0; width: 25px; height: 30px; }
          .abs, .fixed { display: block; position: absolute; top: 0; left: 0; width: 50%; height: 50%; }
          .fixed { position: fixed; }
          #layout { contain: layout; }
          #relative { position: relative; }
        </style>
        <fieldset id=field><legend><span id=legend-fixed class=fixed></span></legend>
          <span id=content-fixed class=fixed></span>
          <span id=content-absolute class=abs></span>
          <div id=relative><span id=relative-absolute class=abs></span><span id=relative-fixed class=fixed></span></div>
        </fieldset>
        <div id=layout><span id=layout-fixed class=fixed></span><span id=layout-absolute class=abs></span></div>
        <span id=viewport-fixed class=fixed></span>
    "#);
    engine.eval(r#"
        const byId = id => document.getElementById(id);
        const check = (ok, description) => { if (!ok) throw Error(description); };
        for (const id of ["legend-fixed", "content-fixed", "content-absolute"]) {
            check(byId(id).offsetParent === byId("field"), id + " uses the paint-contained fieldset");
        }
        check(byId("relative-absolute").offsetParent === byId("relative"),
              "positioned ancestors still contain absolute descendants");
        check(byId("relative-fixed").offsetParent === byId("field"),
              "a positioned ancestor does not replace the fixed containing block");
        check(byId("layout-fixed").offsetParent === byId("layout") &&
              byId("layout-absolute").offsetParent === byId("layout"),
              "layout containment contains fixed and absolute descendants");
        check(byId("viewport-fixed").offsetParent === null,
              "viewport-fixed elements keep a null offsetParent");
    "#).unwrap();
}

#[test]
fn cssom_offset_parent_uses_an_identity_filter_to_contain_positioned_descendants() {
    let mut engine = engine_with(r#"
        <!doctype html><style>
          html, #filtered { filter: invert(0%); }
          #filtered { margin: 20px; }
          #fixed, #viewport { position: fixed; left: 0; top: 0; }
          #absolute { position: absolute; left: 0; top: 0; }
        </style>
        <div id=filtered><span id=fixed></span><span id=absolute></span></div>
        <span id=viewport></span>
    "#);
    engine.eval(r#"
        const byId = id => document.getElementById(id);
        const filtered = byId("filtered");
        const ancestorTop = filtered.getBoundingClientRect().top;
        if (ancestorTop <= 0) throw Error("the filtered ancestor is below the viewport origin");
        for (const id of ["fixed", "absolute"]) {
            if (byId(id).offsetParent !== filtered || byId(id).getBoundingClientRect().top !== ancestorTop)
                throw Error(id + " uses the filtered box");
        }
        if (byId("viewport").offsetParent !== null || byId("viewport").getBoundingClientRect().top !== 0)
            throw Error("root filter leaves the viewport fixed containing block");
    "#).unwrap();
}

#[test]
fn email_idn_value_validation_and_form_data_agree() {
    let mut engine = engine_with(r#"
        <form id=example><input id=email name=email type=email value="test@exämle.com"></form>
    "#);
    engine.eval(r#"
        const form = document.getElementById("example"), field = document.getElementById("email");
        const check = (condition, description) => { if (!condition) throw Error(description); };
        check(field.defaultValue === "test@exämle.com" &&
              field.value === "test@xn--exmle-hra.com" && field.validity.valid,
              "parser value uses ASCII without changing the authored default");
        field.multiple = true;
        field.value = "  First@example.test, user@お.com ";
        check(field.value === "First@example.test,user@xn--t8j.com" && field.validity.valid,
              "multiple values preserve token order and ASCII characters");
        check(new FormData(form).get("email") === field.value, "submission uses canonical values");
        field.setAttribute("value", "new@お.com");
        check(field.value === "First@example.test,user@xn--t8j.com", "dirty value is retained");
        form.reset();
        check(field.value === "new@xn--t8j.com" && field.defaultValue === "new@お.com", "reset");
        field.value = "new@one\u200d.com";
        check(field.value === "new@one\u200d.com" && !field.validity.badInput && field.validity.typeMismatch,
              "invalid script value is retained and fails validation");
    "#).unwrap();
}

#[test]
fn document_get_element_by_id_and_text() {
    let mut e = engine_with("<html><body><p id='x'>hello</p></body></html>");
    let v = e
        .eval("var p = document.getElementById('x'); p.textContent")
        .unwrap();
    assert_eq!(
        v.to_string(&mut e.ctx).unwrap().to_std_string_escaped(),
        "hello"
    );
    let v = e.eval("p.tagName").unwrap();
    assert_eq!(
        v.to_string(&mut e.ctx).unwrap().to_std_string_escaped(),
        "P"
    );
}

#[test]
fn create_element_append_and_mutate() {
    let mut e = engine_with("<html><body><div id='c'></div></body></html>");
    e.eval(
        "var c = document.getElementById('c');\
         var s = document.createElement('span');\
         s.setAttribute('class', 'item');\
         s.textContent = 'made by js';\
         c.appendChild(s);",
    )
    .unwrap();
    assert!(e.take_dirty());
    let doc = e.host.doc.borrow();
    let c = doc.get_element_by_id("c").unwrap();
    let kids = doc.children(c);
    assert_eq!(kids.len(), 1);
    assert_eq!(doc.element_name(kids[0]), Some("span"));
    assert_eq!(doc.get_attribute(kids[0], "class"), Some("item"));
    assert_eq!(doc.text_content(kids[0]), "made by js");
}

#[test]
fn inner_html_set_and_get() {
    let mut e = engine_with("<html><body><div id='d'></div></body></html>");
    e.eval("document.getElementById('d').innerHTML = '<b>bold</b> text';")
        .unwrap();
    let v = e
        .eval("document.getElementById('d').innerHTML")
        .unwrap();
    let s = v.to_string(&mut e.ctx).unwrap().to_std_string_escaped();
    assert!(s.contains("<b>bold</b>"), "got: {}", s);
    // and the DOM actually has the <b>
    let doc = e.host.doc.borrow();
    let d = doc.get_element_by_id("d").unwrap();
    assert_eq!(doc.element_name(doc.children(d)[0]), Some("b"));
}

#[test]
fn template_content_is_an_inert_document_fragment() {
    let mut e = engine_with(
        "<html><body><template id='t'><p>parsed <b>markup</b></p><script>document.body.setAttribute('ran', 'yes');</script></template></body></html>",
    );
    e.run_document_scripts().unwrap();
    let passed = e
        .eval(
            r#"
            (function() {
              const t = document.getElementById('t');
              const c = t.content;
              if (c.nodeType !== 11 || c.nodeName !== '#document-fragment' || c.parentNode !== null) return false;
              if (t.childNodes.length !== 0 || c.firstElementChild.tagName !== 'P') return false;
              if (c.textContent !== "parsed markupdocument.body.setAttribute('ran', 'yes');") return false;
              if (!t.innerHTML.includes('<p>parsed <b>markup</b></p>')) return false;
              t.innerHTML = '<i>updated</i>';
              if (t.content.firstElementChild.tagName !== 'I' || t.content.textContent !== 'updated') return false;
              t.appendChild(document.createElement('u'));
              if (t.content.lastElementChild.tagName !== 'U') return false;
              const copy = t.cloneNode(true);
              if (copy.content.textContent !== 'updated') return false;
              copy.content.textContent = 'copy';
              if (t.content.textContent !== 'updated' || copy.content.textContent !== 'copy') return false;
              const host = document.createElement('div');
              host.appendChild(copy.content);
              return copy.content.childNodes.length === 0 && host.childNodes.length === 1;
            })()
            "#,
        )
        .unwrap();
    assert!(passed.to_boolean(), "template content and fragment DOM methods");
    let doc = e.host.doc.borrow();
    let body = doc.body().unwrap();
    assert_eq!(doc.get_attribute(body, "ran"), None, "template script must remain inert");
}

#[test]
fn template_inner_html_mutation_stays_out_of_the_document_tree() {
    let mut e = engine_with("<html><body><template id='t'></template><div id='outside'></div></body></html>");
    e.eval("document.getElementById('t').innerHTML = '<script>window.ran = true</script><span>stored</span>';")
        .unwrap();
    e.run_document_scripts().unwrap();
    let passed = e
        .eval(
            r#"document.getElementById('outside').textContent === '' &&
               document.querySelector('template').content.querySelector('span').textContent === 'stored' &&
               document.querySelector('script') === null"#,
        )
        .unwrap();
    assert!(passed.to_boolean(), "template content is detached and queryable via content");
}

#[test]
fn template_table_fragment_clones_and_inserts_without_losing_parser_structure() {
    let mut e = engine_with(
        "<html><body><main id='main'></main><template id='t'><table><tr><td>one</td><td>two</td></tr></table></template></body></html>",
    );
    let passed = e
        .eval(
            r#"(function() {
              const template = document.getElementById('t');
              const fragment = template.content.cloneNode(true);
              const table = fragment.querySelector('table');
              if (!table || !fragment.querySelector('tbody') || fragment.querySelectorAll('td').length !== 2) return false;
              document.getElementById('main').appendChild(fragment);
              return fragment.childNodes.length === 0 &&
                document.querySelectorAll('table').length === 1 &&
                document.getElementById('main').querySelectorAll('td').length === 2;
            })()"#,
        )
        .unwrap();
    assert!(passed.to_boolean(), "template fragment table cloning and insertion");

    let doc = e.host.doc.borrow();
    let main = doc.get_element_by_id("main").unwrap();
    let template = doc.get_element_by_id("t").unwrap();
    let content = doc.template_content(template).unwrap();
    let table = doc.children(main)[0];
    assert_eq!(doc.element_name(table), Some("table"));
    assert_eq!(doc.parent(table), Some(main));
    assert_eq!(doc.children(content).len(), 1, "template keeps its source table");
    assert_eq!(doc.text_content(doc.children(content)[0]), "onetwo");
}

#[test]
fn input_list_and_datalist_options_expose_associated_elements() {
    let mut e = engine_with(
        "<html><body><input id='city' list='cities'><input id='orphan' list='wrong'><datalist id='cities'><option value='London'>London</option><option>Paris</option></datalist><div id='wrong'></div></body></html>",
    );
    let value = e.eval(
        "const input = document.getElementById('city');\n\
         const list = document.getElementById('cities');\n\
         input.list === list && list.options.length === 2 &&\n\
         list.options[0].value === 'London' && list.options[1].value === 'Paris' &&\n\
         input.list === input.list && list.options[0] === list.options[0] &&\n\
         document.getElementById('orphan').list === null",
    ).unwrap();
    assert!(value.to_boolean(), "input.list and datalist.options IDL accessors");
}

#[test]
fn datalist_options_are_a_stable_live_collection_with_option_labels() {
    let mut e = engine_with(
        "<html><body><datalist id='numbers'><label><select id='num'><option label='zero' value='0'><option label='one' value='1'><option label='two'>2<option label='three' disabled>3<option></select></label></datalist><select id='ordinary'></select></body></html>",
    );
    let value = e.eval(r#"
        const datalist = document.getElementById('numbers');
        const options = datalist.options;
        const initial = options === datalist.options && options instanceof HTMLCollection &&
            options.length === 5 &&
            options[0] === options.item(0) && options.item(5) === null &&
            options[0].label === 'zero' && options[1].label === 'one' &&
            options[2].label === 'two' && options[3].label === 'three' &&
            options[4].label === '' && options[2].value === '2' && options[4].value === '';
        const added = document.createElement('option');
        added.id = 'added';
        datalist.appendChild(added);
        initial && options.length === 6 && options[5] === added &&
            options.namedItem('added') === added &&
            document.getElementById('num').willValidate === false &&
            document.getElementById('ordinary').willValidate === true;
    "#).unwrap();
    assert_eq!(value.as_boolean(), Some(true));
}

#[test]
fn input_list_finds_detached_tree_targets_and_obeys_first_duplicate_id() {
    let mut e = engine_with("<html><body></body></html>");
    let value = e.eval(r#"
        const root = document.createElement('div');
        const input = document.createElement('input');
        input.setAttribute('list', 'suggestions');
        const datalist = document.createElement('datalist');
        datalist.id = 'suggestions';
        root.appendChild(input);
        root.appendChild(datalist);
        const detachedMatch = input.list === datalist;

        const firstRoot = document.createElement('div');
        const firstInput = document.createElement('input');
        firstInput.setAttribute('list', 'duplicate');
        const nonDatalist = document.createElement('div');
        nonDatalist.id = 'duplicate';
        const laterDatalist = document.createElement('datalist');
        laterDatalist.id = 'duplicate';
        firstRoot.appendChild(firstInput);
        firstRoot.appendChild(nonDatalist);
        firstRoot.appendChild(laterDatalist);

        const secondRoot = document.createElement('div');
        const secondInput = document.createElement('input');
        secondInput.setAttribute('list', 'duplicate');
        const firstDatalist = document.createElement('datalist');
        firstDatalist.id = 'duplicate';
        const laterNonDatalist = document.createElement('div');
        laterNonDatalist.id = 'duplicate';
        secondRoot.appendChild(secondInput);
        secondRoot.appendChild(firstDatalist);
        secondRoot.appendChild(laterNonDatalist);
        detachedMatch && firstInput.list === null && secondInput.list === firstDatalist;
    "#).unwrap();
    assert_eq!(value.as_boolean(), Some(true));
}

#[test]
fn paragraph_and_headings_reflect_align() {
    let mut e = engine_with("<p align=center>Paragraph</p><h1>Heading</h1>");
    let result = e.eval(
        "const p = document.querySelector('p');
         const headings = ['h1', 'h2', 'h3', 'h4', 'h5', 'h6'];
         p instanceof HTMLParagraphElement && p.align === 'center' &&
         headings.every(name => {
             const heading = document.createElement(name);
             if (!(heading instanceof HTMLHeadingElement) || heading.align !== '') return false;
             heading.align = 'right';
             return heading.getAttribute('align') === 'right';
         })",
    ).unwrap();
    assert!(result.to_boolean());
}

#[test]
fn style_binding_writes_style_attribute() {
    let mut e = engine_with("<html><body><p id='p'></p></body></html>");
    e.eval("var p = document.getElementById('p'); p.style.setProperty('color', 'red');")
        .unwrap();
    let doc = e.host.doc.borrow();
    let p = doc.get_element_by_id("p").unwrap();
    assert_eq!(doc.get_attribute(p, "style"), Some("color: red"));
    drop(doc);
    let v = e
        .eval("document.getElementById('p').style.getPropertyValue('color')")
        .unwrap();
    assert_eq!(
        v.to_string(&mut e.ctx).unwrap().to_std_string_escaped(),
        "red"
    );
}

#[test]
fn scripting_hides_only_html_noscript_in_computed_style() {
    let mut e = engine_with(
        r#"<svg><noscript id="foreign"></noscript></svg>
        <noscript id="html" style="display:block !important">fallback</noscript>"#,
    );
    let result = e.eval(
        "getComputedStyle(document.getElementById('html')).display === 'none' &&
         getComputedStyle(document.getElementById('foreign')).display !== 'none'",
    ).unwrap();
    assert!(result.to_boolean());
}

#[test]
fn run_inline_document_script() {
    let mut e = engine_with(
        "<html><head><title>t</title></head><body><ul id='l'></ul>\
         <script>var l = document.getElementById('l');\
         for (var i = 0; i < 3; i++) { var li = document.createElement('li');\
         li.textContent = 'item ' + i; l.appendChild(li); }</script>\
         </body></html>",
    );
    e.run_document_scripts().unwrap();
    let doc = e.host.doc.borrow();
    let l = doc.get_element_by_id("l").unwrap();
    assert_eq!(doc.children(l).len(), 3);
    assert_eq!(doc.text_content(doc.children(l)[1]), "item 1");
}

#[test]
fn run_external_script_via_loader() {
    let doc = donnatella_html::parse(
        "<html><body><p id='x'>orig</p><script src='/js/app.js'></script></body></html>",
    );
    let mut e = JsEngine::with_loader(
        doc,
        Some(Rc::new(|url| {
            assert_eq!(url, "/js/app.js");
            Some(b"document.getElementById('x').textContent = 'from src';".to_vec())
        })),
    )
    .unwrap();
    e.run_document_scripts().unwrap();
    let doc = e.host.doc.borrow();
    let x = doc.get_element_by_id("x").unwrap();
    assert_eq!(doc.text_content(x), "from src");
}

#[test]
fn events_add_and_dispatch() {
    let mut e = engine_with("<html><body><button id='b'>go</button></body></html>");
    e.eval(
        "var clicked = 0;\
         document.getElementById('b').addEventListener('click', function(ev) { clicked++; });",
    )
    .unwrap();
    let doc = e.host.doc.borrow();
    let b = doc.get_element_by_id("b").unwrap();
    drop(doc);
    e.dispatch_event(b, "click").unwrap();
    e.dispatch_event(b, "click").unwrap();
    let v = e.eval("clicked").unwrap();
    assert_eq!(v.as_number(), Some(2.0));
}

#[test]
fn bubbling_keeps_original_ancestors_when_a_listener_moves_the_target() {
    let mut e = engine_with("<div id='a'><button id='b'>go</button></div><div id='c'></div>");
    e.eval(r#"
        var a = document.getElementById('a'), b = document.getElementById('b');
        var c = document.getElementById('c'), trace = [], saved;
        for (let type of ['click', 'custom']) {
            b.addEventListener(type, event => {
                trace.push(event.target === b && event.currentTarget === b ? 'target' : 'wrong');
                saved = event;
                c.appendChild(b);
            });
            a.addEventListener(type, event => trace.push(event.currentTarget === a ? 'original' : 'wrong'));
            c.addEventListener(type, () => trace.push('new'));
            document.addEventListener(type, event => trace.push(event.currentTarget === document ? 'doc' : 'wrong'));
        }
    "#).unwrap();
    let node = e.host.doc.borrow().get_element_by_id("b").unwrap();
    e.dispatch_ui_event(node, donnatella_js::UiEvent::cancelable("click")).unwrap();
    let result = e.eval(r#"
        trace.join(',') === 'target,original,doc' && saved.currentTarget === null && b.parentNode === c
    "#).unwrap();
    assert_eq!(result.as_boolean(), Some(true));
    let result = e.eval(r#"
        a.appendChild(b);
        trace.length = 0;
        b.dispatchEvent(new ToggleEvent('custom', {bubbles: true}));
        trace.join(',') === 'target,original,doc' && saved.currentTarget === null && b.parentNode === c
    "#).unwrap();
    assert_eq!(result.as_boolean(), Some(true));
}

#[test]
fn form_and_button_reflection_tracks_document_base_and_submitter_type() {
    let mut doc = donnatella_html::parse("<!doctype html><base href='/base/'><form id=f><fieldset id=group><legend id=legend>Name</legend><button id=b>Send</button></fieldset></form>");
    doc.set_url(Some("https://example.test/page/current.html".into()));
    let mut e = JsEngine::new(doc).unwrap();
    e.eval(r#"
        function check(ok, message) { if (!ok) throw new Error(message); }
        var f = document.getElementById('f'), b = document.getElementById('b');
        var group = document.getElementById('group'), legend = document.getElementById('legend');
        check(f instanceof HTMLFormElement && b instanceof HTMLButtonElement &&
              group instanceof HTMLFieldSetElement && legend instanceof HTMLLegendElement, 'form prototypes');
        check(b.form === f && group.form === f && legend.form === f && group.type === 'fieldset', 'form owners');
        check(f.action === document.URL && b.formAction === document.URL, 'missing actions');
        f.action = ''; b.formAction = '';
        check(f.action === document.URL && b.formAction === document.URL, 'empty actions');
        f.action = 'submit'; b.formAction = '../override';
        check(f.action === 'https://example.test/base/submit' && b.formAction === 'https://example.test/override', 'relative actions');
        check(f.method === 'get' && b.formMethod === '' && b.formEnctype === '', 'method and encoding defaults');
        f.method = 'POST'; b.formMethod = 'DIALOG'; f.encoding = 'multipart/form-data';
        check(f.method === 'post' && b.formMethod === 'dialog' && f.enctype === 'multipart/form-data', 'canonical reflection');
        b.formMethod = 'bad'; b.formEnctype = 'bad';
        check(b.formMethod === 'get' && b.formEnctype === 'application/x-www-form-urlencoded', 'invalid values');
        f.noValidate = true; b.formNoValidate = true; b.formTarget = 'results'; b.value = 'save';
        check(f.hasAttribute('novalidate') && b.hasAttribute('formnovalidate') &&
              b.getAttribute('formtarget') === 'results' && b.getAttribute('value') === 'save', 'submission attributes');
        check(b.type === 'submit', 'default submitter');
        b.setAttribute('command', 'show-modal');
        check(b.type === 'button', 'command button');
        b.type = 'RESET';
        check(b.type === 'reset' && b.getAttribute('type') === 'RESET', 'reset canonical type');
    "#).unwrap();
}

#[test]
fn label_control_and_form_follow_tree_order_and_live_association() {
    let mut e = engine_with("<!doctype html><form id=f><label id=implicit><input type=hidden><output id=o></output><input id=later></label></form><label id=explicit for=first></label><b id=first></b><input id=first form=f>");
    e.eval(r#"
        function check(ok, message) { if (!ok) throw new Error(message); }
        var implicit = document.getElementById('implicit'), explicit = document.getElementById('explicit');
        var f = document.getElementById('f'), output = document.getElementById('o');
        check(implicit instanceof HTMLLabelElement && implicit.control === output && implicit.form === f,
              'implicit association skips hidden input');
        check(explicit.control === null && explicit.form === null, 'first ID is not labelable');
        document.getElementById('first').remove();
        check(explicit.control === document.getElementById('first') && explicit.form === f, 'external control form owner');
        explicit.htmlFor = '';
        check(explicit.control === null && explicit.getAttribute('for') === '', 'empty association');
        output.remove();
        check(implicit.control === document.getElementById('later'), 'association updates after removal');
        var root = document.createElement('div');
        var label = document.createElement('label'), input = document.createElement('input');
        label.htmlFor = 'first'; input.id = 'first';
        root.appendChild(label); root.appendChild(input);
        check(label.control === input && label.form === null, 'detached tree association');
    "#).unwrap();
}

#[test]
fn form_validation_checks_required_controls_and_live_custom_errors() {
    let mut e = engine_with("<!doctype html><form id=f><fieldset disabled><legend><input id=legend required value=ok></legend><input id=disabled required></fieldset><input id=text required><textarea id=area required></textarea><select id=select required><option value=''>Choose</option><option id=chosen value=y>Yes</option></select><input id=radio type=radio name=group required><input id=peer type=radio name=group><input id=toggle type=checkbox required><output id=out></output></form><input id=external form=f required value=ok>");
    e.eval(r#"
        function check(ok, message) { if (!ok) throw new Error(message); }
        function node(id) { return document.getElementById(id); }
        var f = node('f'), text = node('text'), area = node('area'), select = node('select');
        var radio = node('radio'), peer = node('peer'), toggle = node('toggle'), out = node('out');
        var validity = text.validity, seen = [], bubbled = 0;
        check(node('legend').willValidate && !node('disabled').willValidate, 'fieldset legend exception');
        check(validity === text.validity && validity.valueMissing && !validity.valid && text.validationMessage, 'live validity state');
        check(peer.validity.valueMissing && radio.validity.valueMissing, 'required radio group');
        f.addEventListener('invalid', () => { bubbled++; });
        for (const control of [text, area, select, radio, peer, toggle]) {
            control.addEventListener('invalid', event => {
                seen.push(event.cancelable && !event.bubbles ? control.id : 'wrong-event');
                event.preventDefault();
            });
        }
        check(!f.checkValidity() && bubbled === 0 && seen.join() === 'text,area,select,radio,peer,toggle', 'invalid controls in tree order');
        text.value = 'ready'; area.value = 'text'; node('chosen').setAttribute('selected', '');
        peer.checked = true; toggle.checked = true;
        check(!validity.valueMissing && f.reportValidity(), 'valid form after updating controls');
        node('external').setCustomValidity('External data is unavailable');
        check(!f.checkValidity() && node('external').validationMessage === 'External data is unavailable', 'external custom error');
        node('external').setCustomValidity('');
        text.setCustomValidity('Try again');
        check(!text.checkValidity() && validity.customError && text.validationMessage === 'Try again', 'custom error message');
        text.readOnly = true;
        check(!text.willValidate && text.checkValidity() && text.validationMessage === '', 'readonly control is barred');
        text.readOnly = false; text.setCustomValidity('');
        out.setCustomValidity('Output error');
        check(!out.willValidate && out.validity.customError && out.validationMessage === '' && f.checkValidity(), 'barred output error');
    "#).unwrap();
}

#[test]
fn textarea_required_and_readonly_reflect_and_update_validation() {
    let mut e = engine_with("<!doctype html><form id=f><textarea id=area required></textarea></form>");
    assert!(e.eval(r#"
        const area = document.getElementById('area');
        if (!area.required || area.readOnly || !area.validity.valueMissing || !area.willValidate)
            throw Error('initial textarea constraint state');
        area.readOnly = true;
        if (!area.hasAttribute('readonly') || area.willValidate || !area.validity.valid)
            throw Error('readonly reflection and validation bar');
        area.readOnly = false;
        if (area.hasAttribute('readonly') || !area.willValidate || !area.validity.valueMissing)
            throw Error('readonly removal');
        area.required = false;
        !area.hasAttribute('required') && !area.validity.valueMissing && area.willValidate
    "#).unwrap().to_boolean());
}

#[test]
fn input_type_and_range_constraints_share_submit_and_selector_state() {
    let mut e = engine_with("<!doctype html><form id=f><input id=email type=email><input id=url type=url><input id=number type=number min=-1 max=3><input id=overnight type=time min=21:00 max=06:00 step=any><input id=date type=date required max=9999-12-31><input id=week type=week min=2000-W03></form>");
    let submitted = Rc::new(std::cell::Cell::new(0));
    let received = submitted.clone();
    e.set_form_submitter(true, Rc::new(move |_, _, _, _| received.set(received.get() + 1)));
    e.eval(r#"
        function byId(id) { return document.getElementById(id); }
        function check(ok, message) { if (!ok) throw new Error(message); }
        const f = byId('f'), email = byId('email'), url = byId('url');
        const number = byId('number'), overnight = byId('overnight'), date = byId('date'), week = byId('week');
        email.value = 'first@example.test, second@example.test';
        check(email.validity.typeMismatch && email.matches(':invalid'), 'single address constraint');
        email.multiple = true;
        check(!email.validity.typeMismatch, 'multiple addresses');
        url.value = '../relative'; check(url.validity.typeMismatch && url.validationMessage, 'absolute URL required');
        url.value = 'mailto:someone@example.test';
        check(url.validity.valid, 'registered and opaque absolute URL schemes');
        number.value = '3.25';
        check(number.validity.rangeOverflow && number.matches(':out-of-range'), 'numeric upper bound');
        number.value = '-1';
        check(number.validity.valid && number.matches(':in-range'), 'inclusive numeric bound');
        overnight.value = '12:00';
        check(overnight.validity.rangeOverflow && overnight.validity.rangeUnderflow, 'reversed time bounds');
        overnight.value = '22:30:00.125';
        check(overnight.validity.valid, 'reversed range permits late hours');
        date.value = '2025-02-29';
        check(date.validity.valueMissing && !date.validity.rangeOverflow, 'invalid leap day');
        date.value = '10000-01-01';
        check(date.validity.rangeOverflow && !date.validity.valueMissing, 'five digit year');
        date.value = '2024-02-29';
        week.value = '2000-W02';
        check(week.validity.rangeUnderflow && f.matches(':invalid'), 'ISO week lower bound');
        f.requestSubmit();
        week.value = '2000-W03';
        check(f.matches(':valid') && f.checkValidity(), 'form validity after corrections');
        f.requestSubmit();
    "#).unwrap();
    assert_eq!(submitted.get(), 1);
}

#[test]
fn request_submit_validates_and_uses_its_optional_submitter() {
    let mut e = engine_with("<!doctype html><form id=f><fieldset><input id=q required></fieldset><input id=send type=submit><button id=disabled disabled>Send</button></form><form id=other><button id=foreign>Other form</button></form><dialog id=d open><form id=fd method=dialog><button id=ok value=done>Close</button></form></dialog>");
    let submitted = Rc::new(std::cell::RefCell::new(Vec::new()));
    let received = submitted.clone();
    e.set_form_submitter(true, Rc::new(move |doc, form, submitter, _| {
        received.borrow_mut().push((doc.get_attribute(form, "id").unwrap().to_owned(),
            submitter.and_then(|button| doc.get_attribute(button.node, "id")).map(str::to_owned)));
    }));
    e.eval(r#"
        var f = document.getElementById('f'), q = document.getElementById('q');
        var send = document.getElementById('send'), disabled = document.getElementById('disabled');
        var invalid = 0, sent = [], cancel = true;
        function check(ok, message) { if (!ok) throw new Error(message); }
        function throwsName(action, name) {
            try { action(); } catch (error) { return error.name === name; }
            return false;
        }
        check(throwsName(() => f.requestSubmit(q), 'TypeError'), 'wrong element type');
        check(throwsName(() => f.requestSubmit(document.getElementById('foreign')), 'NotFoundError'), 'foreign form owner');
        q.addEventListener('invalid', () => { invalid++; if (invalid < 4) f.requestSubmit(); });
        f.addEventListener('submit', event => {
            sent.push(event.submitter);
            if (cancel) { f.requestSubmit(); send.click(); event.preventDefault(); }
        });
        f.requestSubmit();
        check(invalid === 1 && !sent.length && f.matches(':invalid') && q.matches(':invalid'), 'validation and reentrancy');
        send.formNoValidate = true;
        f.requestSubmit(send);
        check(sent.length === 1 && sent[0] === send && invalid === 1, 'per-button validation override');
        cancel = false;
        q.value = 'ok';
        check(q.matches(':valid') && f.matches(':valid'), 'live constraint selectors');
        f.requestSubmit(null);
        f.requestSubmit(disabled);
        check(sent.length === 3 && sent[1] === null && sent[2] === disabled, 'null and disabled submitters');
        document.getElementById('fd').requestSubmit(document.getElementById('ok'));
        var dialog = document.getElementById('d');
        check(!dialog.open && dialog.returnValue === 'done', 'dialog result');
    "#).unwrap();
    assert_eq!(*submitted.borrow(), [("f".to_owned(), None), ("f".to_owned(), Some("disabled".to_owned()))]);
}

#[test]
fn submit_event_preserves_its_brand_submitter_and_trust() {
    let mut e = engine_with("<!doctype html><form id=form><button id=go>Send</button></form><div id=host></div>");
    e.eval(r#"
        const form = document.getElementById('form'), button = document.getElementById('go');
        let event;
        form.addEventListener('submit', e => { event = e; e.preventDefault(); });
        function check(expected) {
            if (!(event instanceof SubmitEvent) || !(event instanceof Event) || event.submitter !== expected ||
                !event.isTrusted || !event.bubbles || !event.cancelable || event.composed || !event.defaultPrevented)
                throw new Error('incorrect platform SubmitEvent');
        }
        form.requestSubmit();
        check(null);
        button.click();
        check(button);
        document.createElement('div').dispatchEvent(event);
        if (event.isTrusted) throw new Error('redispatched event remained trusted');
        class Child extends SubmitEvent {}
        const synthetic = new Child('submit', { submitter: button, composed: true });
        if (!(synthetic instanceof Child) || !synthetic.composed || synthetic.submitter !== button || synthetic.isTrusted ||
            new SubmitEvent('submit').submitter !== null) throw new Error('incorrect constructed SubmitEvent');
        for (const value of ['button', document.createElementNS('http://www.w3.org/2000/svg', 'svg')]) {
            let threw = false;
            try { new SubmitEvent('submit', { submitter: value }); } catch (e) { threw = e instanceof TypeError; }
            if (!threw) throw new Error('accepted a non-HTMLElement submitter');
        }
        const host = document.getElementById('host');
        const shadow = host.attachShadow({ mode: 'open' });
        shadow.innerHTML = '<form id=inside><button id=send>Send</button></form>';
        const inside = shadow.getElementById('inside'), send = shadow.getElementById('send');
        let leaked = false;
        host.addEventListener('submit', () => { leaked = true; });
        inside.addEventListener('submit', e => { event = e; e.preventDefault(); });
        send.click();
        check(send);
        if (leaked) throw new Error('submit crossed its shadow boundary');
    "#).unwrap();
    let (form, button) = {
        let doc = e.host.doc.borrow();
        (doc.get_element_by_id("form").unwrap(), doc.get_element_by_id("go").unwrap())
    };
    assert!(e.dispatch_submit_event(form, Some(button)).unwrap());
    e.eval("check(button)").unwrap();
}

#[test]
fn form_submit_snapshots_values_and_bypasses_submit_event() {
    let mut e = engine_with("<!doctype html><form id=f action='/original'><input id=q name=q value=first required></form><dialog id=d open><form id=inside method=dialog></form></dialog>");
    let submitted = Rc::new(std::cell::RefCell::new(Vec::new()));
    let received = submitted.clone();
    e.set_form_submitter(true, Rc::new(move |doc, form, _, _| {
        let field = doc.get_element_by_id("q").unwrap();
        received.borrow_mut().push((doc.get_attribute(form, "action").unwrap().to_owned(),
            doc.get_attribute(field, "value").unwrap().to_owned()));
    }));
    e.eval(r#"
        var f = document.getElementById('f'), d = document.getElementById('d');
        var submitEvents = 0;
        document.addEventListener('submit', function(event) { submitEvents++; event.preventDefault(); });
        f.submit();
        f.action = '/changed';
        document.getElementById('q').value = 'second';
        f.remove();
        f.submit();
        document.getElementById('inside').submit();
        if (d.open || submitEvents !== 0) throw new Error('submit() should bypass submit listeners');
    "#).unwrap();
    assert_eq!(*submitted.borrow(), [("/original".to_owned(), "first".to_owned())]);
}

#[test]
fn form_collections_follow_ownership_and_expose_live_radio_lists() {
    let mut e = engine_with("<!doctype html><input id=outside form=main name=choice type=radio value=outer><form id=main name=primary><fieldset id=group><input id=first name=choice type=radio checked><input id=second name=choice type=radio value=second><input id=graphic type=image><output id=result></output></fieldset></form><form id=elsewhere><input id=independent name=choice type=radio checked></form>");
    e.eval(r#"
        function check(ok, message) { if (!ok) throw new Error(message); }
        var f = document.getElementById('main'), first = document.getElementById('first');
        var second = document.getElementById('second'), outside = document.getElementById('outside');
        var group = document.getElementById('group'), independent = document.getElementById('independent');
        var forms = document.forms, elements = f.elements, groupElements = group.elements;
        check(forms instanceof HTMLCollection && forms.primary === f && forms === document.forms, 'document forms');
        check(elements instanceof HTMLFormControlsCollection && elements instanceof HTMLCollection && f.elements === elements, 'collection identity');
        check([...elements].map(node => node.id).join() === 'outside,group,first,second,result' &&
              f.length === 5 && outside.form === f && elements.graphic === undefined, 'form ownership and tree order');
        check(groupElements instanceof HTMLCollection && !(groupElements instanceof HTMLFormControlsCollection) &&
              groupElements.graphic.id === 'graphic' && group.elements === groupElements, 'fieldset descendants');
        var list = elements.namedItem('choice');
        check(list instanceof RadioNodeList && list instanceof NodeList && list.length === 3 &&
              elements.choice[1] === first && list.value === 'on', 'radio list and default value');
        list.value = 'second';
        check(second.checked && !first.checked && independent.checked && list.value === 'second', 'radio grouping');
        list.value = 'unavailable';
        check(list.value === 'second', 'unknown radio value');
        first.checked = true;
        check(!second.checked && list.value === 'on', 'scripted checked setter keeps radio grouping');
        outside.setAttribute('form', 'elsewhere');
        check(list.length === 2 && list[0] === first && f.length === 4, 'ownership mutation');
        second.remove();
        check(list.length === 1 && elements.choice === first && list[0] === first, 'retained named group');
        f.remove();
        check(forms.length === 1 && elements.length === 3 && first.form === f, 'detached form');
    "#).unwrap();
}

#[test]
fn control_labels_are_live_indexed_node_lists() {
    let mut e = engine_with("<!doctype html><label id=outer for=target>Before</label><label id=inner><input id=target></label><input id=other>");
    e.eval(r#"
        function check(ok, message) { if (!ok) throw new Error(message); }
        var input = document.getElementById('target'), other = document.getElementById('other');
        var outer = document.getElementById('outer'), inner = document.getElementById('inner');
        var labels = input.labels, otherLabels = other.labels;
        check(labels instanceof NodeList && !(labels instanceof HTMLCollection) && input.labels === labels, 'stable NodeList');
        check(labels.length === 2 && labels[0] === outer && labels.item(1) === inner &&
              labels.item(2) === null && labels[2] === undefined, 'indexed list');
        check(!('outer' in labels) && labels.namedItem === undefined && Object.keys(labels).join() === '0,1', 'no named properties');
        check([...labels].map(node => node.id).join() === 'outer,inner' && [...labels.keys()].join() === '0,1', 'iterators');
        var visited = [];
        labels.forEach((node, index, source) => visited.push(node === source[index]));
        check(visited.every(Boolean) && visited.length === 2 && [...labels.entries()][0][1] === outer, 'iteration callbacks');
        var rejected = false;
        try { HTMLCollection.prototype.item.call(labels, 0); } catch (error) { rejected = error instanceof TypeError; }
        check(rejected, 'collection brand');
        outer.htmlFor = 'other';
        check(labels.length === 1 && labels[0] === inner && otherLabels[0] === outer, 'target mutation');
        other.type = 'hidden';
        check(other.labels === null && otherLabels.length === 0, 'hidden input not labelable');
        other.type = 'text';
        check(other.labels === otherLabels && otherLabels[0] === outer, 'retained list resumes');
        outer.remove();
        check(otherLabels.length === 0 && Object.keys(otherLabels).length === 0, 'removal');
        document.body.appendChild(outer);
        check(otherLabels[0] === outer, 'reinsertion');
        other.id = 'changed';
        check(otherLabels.length === 0, 'control ID change');
    "#).unwrap();
}

#[test]
fn media_source_and_track_interfaces_reflect_content_attributes() {
    let mut e = engine_with("<!doctype html><base href='https://example.test/assets/'><audio id='a' controls preload='NONE'><source id='s' src='song.ogg'></audio><video id='v' poster='cover.png' width='320' playsinline><track id='t' kind='CAPTIONS' src='captions.vtt' srclang='en' label='English' default></video>");
    e.eval(r#"
        var a = document.getElementById('a'), v = document.getElementById('v');
        var s = document.getElementById('s'), t = document.getElementById('t');
        function check(ok, name) { if (!ok) throw new Error(name); }
        check(a instanceof HTMLAudioElement && v instanceof HTMLVideoElement &&
              a instanceof HTMLMediaElement && v instanceof HTMLMediaElement && v instanceof HTMLElement,
              'media prototypes');
        check(Object.getPrototypeOf(HTMLVideoElement) === HTMLMediaElement &&
              s instanceof HTMLSourceElement && t instanceof HTMLTrackElement, 'constructor inheritance');
        check(a.src === '' && s.src === 'https://example.test/assets/song.ogg', 'source fallback and URL');
        check(v.poster === 'https://example.test/assets/cover.png' && v.width === 320 && v.playsInline,
              'video reflection');
        check(t.kind === 'captions' && t.src === 'https://example.test/assets/captions.vtt' &&
              t.srclang === 'en' && t.label === 'English' && t.default, 'track reflection');
        check(a.controls && a.preload === 'none' && v.preload === 'metadata', 'media defaults');
        a.preload = '';
        check(a.preload === 'auto' && a.getAttribute('preload') === '', 'empty preload');
        a.preload = 'invalid';
        check(a.preload === 'metadata', 'invalid preload');
        check(v.crossOrigin === null, 'missing CORS mode');
        v.crossOrigin = 'USE-CREDENTIALS';
        check(v.crossOrigin === 'use-credentials' && v.getAttribute('crossorigin') === 'USE-CREDENTIALS', 'credentialled CORS');
        v.crossOrigin = 'unknown';
        check(v.crossOrigin === 'anonymous', 'invalid CORS mode');
        v.crossOrigin = undefined;
        check(v.crossOrigin === null && !v.hasAttribute('crossorigin'), 'clear CORS mode');
        v.defaultMuted = true; v.loop = true; v.autoplay = true; v.loading = 'LAZY';
        check(v.hasAttribute('muted') && v.hasAttribute('loop') && v.hasAttribute('autoplay') && v.loading === 'lazy',
              'shared media settings');
        var list = v.controlsList;
        list.add('nodownload');
        check(list === v.controlsList && v.getAttribute('controlslist') === 'nodownload', 'live controls list');
        a.src = '../media.ogg'; v.poster = 'updated.png'; v.height = 180;
        check(a.src === 'https://example.test/media.ogg' && a.getAttribute('src') === '../media.ogg' &&
              v.poster === 'https://example.test/assets/updated.png' && v.getAttribute('height') === '180', 'URL and dimension setters');
        t.removeAttribute('kind');
        check(t.kind === 'subtitles', 'missing track kind');
        t.kind = 'bogus'; t.default = false;
        check(t.kind === 'metadata' && !t.hasAttribute('default'), 'invalid kind and default removal');
        s.media = '(width <= 500px)'; s.type = 'audio/ogg'; s.srcset = 'small.png 1x'; s.sizes = '50vw';
        check(s.getAttribute('media') === s.media && s.type === 'audio/ogg' &&
              s.srcset === 'small.png 1x' && s.sizes === '50vw', 'source attributes');
        var getter = Object.getOwnPropertyDescriptor(HTMLMediaElement.prototype, 'src').get;
        var branded = false;
        try { getter.call(s); } catch (error) { branded = error instanceof TypeError; }
        check(branded, 'media accessor receiver');
    "#).unwrap();
}

#[test]
fn responsive_image_properties_reflect_the_current_request_and_load_once() {
    let mut e = engine_with("<style>img { width: 100px; height: auto }</style><picture><source id=source width=120 height=120><img id=art></picture>");
    e.eval(
        "var image = document.getElementById('art');
         document.getElementById('source').srcset = 'wide.png 2x';
         image.sizes = '200px';
         var reservedHeight = image.offsetHeight;
         var fields = '';
         var documentLoads = 0;
         document.addEventListener('load', () => documentLoads++);
         image.onload = function() { fields += this.currentSrc + ' ' + this.naturalWidth + ' ' + this.offsetHeight; };",
    ).unwrap();
    let node = e.host.doc.borrow().get_element_by_id("art").unwrap();
    for _ in 0..2 {
        e.update_image_requests([(node, donnatella_js::ImageRequest {
            options: Default::default(),
            url: "https://example.test/wide.png".into(),
            natural_size: Some((200, 100)),
            bitmap: None,
            origin_clean: false,
        })]).unwrap();
    }
    let value = e.eval("fields + ' ' + documentLoads + ' ' + image.sizes + ' ' + reservedHeight").unwrap();
    assert_eq!(value.to_string(&mut e.ctx).unwrap().to_std_string_escaped(),
               "https://example.test/wide.png 200 50 0 200px 100");
    let doc = e.host.doc.borrow();
    let source = doc.get_element_by_id("source").unwrap();
    assert_eq!(doc.get_attribute(source, "srcset"), Some("wide.png 2x"));
}

#[test]
fn image_submit_coordinates_follow_allowed_clicks_and_formdata() {
    let mut engine = engine_with(
        "<!doctype html><form><input type=image src=map.png name=map \
         style='border: 3px solid; padding: 5px'></form>",
    );
    let node = engine.host.doc.borrow().get_elements_by_tag_name("input")[0];
    engine.update_image_requests([(node, donnatella_js::ImageRequest {
        options: Default::default(),
        url: "https://example.test/map.png".into(),
        natural_size: Some((100, 100)),
        bitmap: None,
        origin_clean: true,
    })]).unwrap();
    engine.eval(r#"
        const button = document.querySelector("input");
        const form = button.form;
        const coordinates = () => {
            const data = new FormData(form, button);
            return data.get("map.x") + "," + data.get("map.y");
        };
        const expect = (actual, expected) => {
            if (actual !== expected) throw Error("expected " + expected + " but got " + actual);
        };
        const click = (x, y) => {
            const rect = button.getBoundingClientRect();
            button.dispatchEvent(new MouseEvent("click", {
                clientX: rect.left + 8 + x,
                clientY: rect.top + 8 + y,
                cancelable: true
            }));
        };
        let duringSubmit = "";
        form.addEventListener("submit", event => {
            duringSubmit = coordinates();
            event.preventDefault();
        });
        expect(coordinates(), "0,0");
        click(23, 46);
        expect(duringSubmit, "23,46");
        button.addEventListener("click", event => event.preventDefault(), {once: true});
        click(7, 8);
        expect(coordinates(), "23,46");
        click(-4, -2);
        expect(duringSubmit, "-4,-2");
        form.requestSubmit(button);
        expect(duringSubmit, "-4,-2");
        button.click();
        expect(duringSubmit, "-4,-2");
        button.disabled = true;
        click(15, 16);
        button.disabled = false;
        expect(coordinates(), "-4,-2");
    "#).unwrap();
}

#[test]
fn image_button_dimensions_and_broken_alt_follow_request_completion() {
    let mut e = engine_with(
        "<!doctype html><input id=button type=image src=map.png width=60 alt=Map>\
         <img id=missing src=missing.png width=60 height=80 alt='Alternate text'>",
    );
    e.eval(r#"
        const button = document.getElementById('button');
        const missing = document.getElementById('missing');
        const heights = [missing.offsetHeight];
        button.onload = event => heights.push(event.isTrusted && button.height);
        missing.onerror = () => heights.push(missing.offsetHeight);
    "#).unwrap();
    let (button, missing) = {
        let doc = e.host.doc.borrow();
        (doc.get_element_by_id("button").unwrap(), doc.get_element_by_id("missing").unwrap())
    };
    e.update_image_requests([
        (button, donnatella_js::ImageRequest {
            options: Default::default(),
            url: "https://example.test/map.png".into(),
            natural_size: Some((120, 40)),
            bitmap: None,
            origin_clean: false,
        }),
        (missing, donnatella_js::ImageRequest {
            options: Default::default(),
            url: "https://example.test/missing.png".into(),
            natural_size: None,
            bitmap: None,
            origin_clean: false,
        }),
    ]).unwrap();
    assert_eq!(e.eval("heights[0]").unwrap().as_number(), Some(80.0));
    assert_eq!(e.eval("heights[1]").unwrap().as_number(), Some(20.0));
    let fallback_height = e.eval("heights[2]").unwrap().as_number().unwrap();
    assert!(fallback_height > 0.0 && fallback_height < 80.0, "{fallback_height}");
    assert_eq!(e.eval(r#"
        button.style.display = 'none';
        button.width === 60 && button.height === 40
    "#).unwrap().as_boolean(), Some(true));
}

#[test]
fn set_timeout_pump() {
    let mut e = engine_with("<html><body></body></html>");
    e.eval("var n = 0; setTimeout(function() { n = 42; }, 0);")
        .unwrap();
    let v = e.eval("n").unwrap();
    assert_eq!(v.as_number(), Some(0.0)); // not yet
    e.pump_timers().unwrap();
    let v = e.eval("n").unwrap();
    assert_eq!(v.as_number(), Some(42.0));
}

#[test]
fn document_write_and_title() {
    let mut e = engine_with("<html><head></head><body></body></html>");
    e.eval("document.write('<p>written</p>'); document.title = 'My Title';")
        .unwrap();
    let doc = e.host.doc.borrow();
    let body = doc.body().unwrap();
    assert_eq!(doc.element_name(doc.children(body)[0]), Some("p"));
    let title = doc.get_elements_by_tag_name("title")[0];
    assert_eq!(doc.text_content(title), "My Title");
}

#[test]
fn document_write_converts_all_arguments_before_parsing() {
    let mut e = engine_with("<!doctype html><body></body>");
    assert_eq!(e.eval(r#"
        const order = [];
        const arg = (n, text) => ({toString() {
            order.push(n);
            return text;
        }});
        document.write(arg(1, '<'), arg(2, 'p>'), '\uD83D', '\uDE00', '</p>');
        document.writeln(arg(3, '<b>'), null, undefined, '</b>');
        document.write();
        document.writeln();
        const thrown = {};
        try {
            document.write('<i>stray</i>', {toString() { throw thrown; }});
            order.push('missing exception');
        } catch (error) {
            if (error !== thrown) order.push('wrong exception');
        }
        order.join(',') === '1,2,3' &&
            document.body.innerHTML === '<p>😀</p><b>nullundefined</b>\n\n'
    "#).unwrap().as_boolean(), Some(true));
}

#[test]
fn document_open_reuses_the_document_and_streams_marked_up_input() {
    let mut engine = engine_with("<!doctype html><button id=old onclick='lost++'>old</button>");
    let result = engine.eval(r#"
        const savedDocument = document, savedWindow = window;
        const old = document.getElementById('old'), detached = document.createElement('button');
        let lost = 0, retained = 0, events = [];
        old.addEventListener('click', () => lost++);
        detached.addEventListener('click', () => retained++);
        document.addEventListener('discarded', () => lost++);
        window.addEventListener('discarded', () => lost++);
        window.onload = () => lost++;
        document.expando = 'retained';

        const sameDocument = document.open() === savedDocument && document.expando === 'retained' && window === savedWindow;
        const empty = document.childNodes.length === 0 && document.readyState === 'loading';
        old.click();
        detached.click();
        document.dispatchEvent(new Event('discarded'));
        window.dispatchEvent(new Event('discarded'));

        document.write('<!doctype ht');
        document.write('ml><body><section id=written>A &am');
        document.write('p; <scr');
        document.write('ipt>document.open(); document.write("B");</scr' + 'ipt></section>');
        const value = document.getElementById('written').textContent;
        document.addEventListener('readystatechange', () => events.push(document.readyState));
        document.addEventListener('DOMContentLoaded', () => events.push('content'));
        window.addEventListener('load', () => events.push('load'));
        document.close();
        document.close();
        sameDocument && empty && !old.isConnected && old.ownerDocument === document && lost === 0 && retained === 1 &&
            value.endsWith('B') && value.startsWith('A & ') && document.readyState === 'interactive' &&
            document.compatMode === 'CSS1Compat'
    "#).unwrap();
    assert_eq!(result.as_boolean(), Some(true));
    engine.pump_timers().unwrap();
    assert_eq!(
        engine
            .eval("events.join(',')")
            .unwrap()
            .as_string()
            .unwrap()
            .to_std_string_escaped(),
        "interactive,content,complete,load"
    );
    engine
        .dispatch_event(donnatella_dom::DOCUMENT_NODE, "load")
        .unwrap();
    assert_eq!(engine.eval("events.length").unwrap().as_number(), Some(4.0));
}

#[test]
fn document_open_supports_detached_documents_and_empty_implicit_writes() {
    let mut engine = engine_with("<!doctype html><p>main</p>");
    let result = engine.eval(r#"
        const target = document.implementation.createHTMLDocument('before');
        const open = document.open;
        const oldBody = target.body;
        const opened = open.call(target) === target && target.childNodes.length === 0;
        target.write('<!DOCTYPE html>');
        const beforeClose = target.childNodes.length === 1 && target.body === null;
        target.close();
        const afterClose = target.childNodes.length === 2 && target.body !== oldBody;
        target.write();
        const reopened = target.childNodes.length === 0 && target.compatMode === 'CSS1Compat';
        target.write('<p>new</p><script>throw Error("detached script")</scr' + 'ipt>');
        target.close();
        opened && beforeClose && afterClose && reopened && target.body.firstChild.textContent === 'new' &&
            target.compatMode === 'BackCompat' && document.body.textContent === 'main'
    "#).unwrap();
    assert_eq!(result.as_boolean(), Some(true));
    assert!(engine
        .host
        .take_console()
        .iter()
        .all(|(_, message)| !message.contains("detached script")));
}

#[test]
fn document_open_reports_one_mutation_with_old_children_in_order() {
    let mut engine = engine_with("<!-- first --><!doctype html><body><p>child</p>");
    engine.eval(r#"
        const previous = [...document.childNodes];
        const records = [];
        const observer = new MutationObserver(changes => records.push(...changes));
        observer.observe(document, {childList: true, subtree: true});
        document.open();
        document.open();
    "#).unwrap();
    engine.pump_timers().unwrap();
    let result = engine.eval(r#"
        const [record] = records;
        previous.length === 3 && records.length === 1 && record.target === document &&
            record.type === 'childList' && record.addedNodes.length === 0 &&
            record.previousSibling === null && record.nextSibling === null &&
            record.removedNodes.length === previous.length &&
            previous.every((node, index) => record.removedNodes[index] === node && !node.isConnected)
    "#).unwrap();
    assert_eq!(result.as_boolean(), Some(true));
}

#[test]
fn document_close_waits_for_external_input_and_preserves_its_insertion_point() {
    let mut doc = donnatella_html::parse("<!doctype html><body><p>original</p>");
    doc.set_url(Some("https://example.test/page".into()));
    let mut engine = JsEngine::with_loader(
        doc,
        Some(Rc::new(|url| {
            (url == "https://example.test/late.js").then(|| {
                b"trace.push('external'); document.write('<b>from external</b>');".to_vec()
            })
        })),
    )
    .unwrap();
    let before = engine
        .eval(
            r#"
        let trace = [];
        document.write('<p>main<script src=late.js></scr' + 'ipt> tail</p>');
        document.close();
        document.write('<p>after close</p>');
        trace.push(document.readyState);
        document.addEventListener('DOMContentLoaded', () => trace.push('content'));
        window.addEventListener('load', () => trace.push('load'));
        trace.join(',')
    "#,
        )
        .unwrap();
    assert_eq!(
        before.as_string().unwrap().to_std_string_escaped(),
        "loading"
    );
    engine.pump_timers().unwrap();
    let after = engine.eval(r#"
        trace.join(',') === 'loading,external,content,load' && document.readyState === 'complete' &&
            [...document.querySelectorAll('p')].map(p => p.textContent).join('|') === 'mainfrom external tail|after close'
    "#).unwrap();
    assert_eq!(after.as_boolean(), Some(true));
}

#[test]
fn document_close_during_inserted_script_can_reopen_the_stream() {
    let mut engine = engine_with("<!doctype html><body>old");
    let result = engine.eval(r#"
        document.open();
        document.write('<script>document.close(); document.open(); document.write("<p>new</p>");</scr' + 'ipt>discarded');
        document.close();
        document.body.textContent === 'new'
    "#).unwrap();
    assert_eq!(result.as_boolean(), Some(true));
    engine.pump_timers().unwrap();
    assert_eq!(
        engine
            .eval("document.readyState")
            .unwrap()
            .as_string()
            .unwrap()
            .to_std_string_escaped(),
        "complete"
    );
}

#[test]
fn document_write_from_parser_observer_replaces_the_interrupted_input_stream() {
    let (parser, doc) = donnatella_html::ScriptedParser::new(
        r#"
        <!doctype html><body><script>
        let skippedScriptRan = false;
        const observer = new MutationObserver(records => {
            if (records.some(record => [...record.addedNodes].some(node => node.id === 'skip'))) {
                observer.disconnect();
                document.write('<p id=replacement>replacement</p>');
                document.close();
            }
        });
        observer.observe(document.body, {childList: true});
        </script><script id=skip>skippedScriptRan = true;</script><i id=suffix>old input</i>
    "#,
        donnatella_html::ParserMode::Html5,
    );
    let mut engine = JsEngine::new(doc).unwrap();
    engine.run_html_parser(parser).unwrap();
    engine.pump_timers().unwrap();
    let result = engine
        .eval(
            r#"
        !skippedScriptRan && document.getElementById('suffix') === null &&
            document.body.textContent === 'replacement' && document.readyState === 'complete'
    "#,
        )
        .unwrap();
    assert_eq!(result.as_boolean(), Some(true));
}

#[test]
fn query_selector_all() {
    let mut e = engine_with(
        "<html><body><div class='a'><span class='b'>1</span></div><span class='b'>2</span></body></html>",
    );
    let v = e.eval("document.querySelectorAll('.b').length").unwrap();
    assert_eq!(v.as_number(), Some(2.0));
    let v = e.eval("document.getElementsByClassName('b').length").unwrap();
    assert_eq!(v.as_number(), Some(2.0));
    let v = e.eval("document.querySelector('span.b').textContent").unwrap();
    assert_eq!(v.as_string().map(|s| s.to_std_string_escaped()).as_deref(), Some("1"));
}

#[test]
fn location_navigation_is_captured() {
    let mut e = engine_with("<html><body></body></html>");
    e.eval("location.href = 'https://example.com/next';").unwrap();
    assert_eq!(e.take_navigation().as_deref(), Some("https://example.com/next"));
}

#[test]
fn js_error_propagates() {
    let mut e = engine_with("<html><body></body></html>");
    assert!(e.eval("this is not js").is_err());
    assert!(e.eval("document.getElementById('missing').textContent").is_err());
}

#[test]
fn dom_shared_with_engine() {
    // mutations via JS are visible through the Document API and vice versa
    let mut e = engine_with("<html><body><div id='a'></div></body></html>");
    e.eval("document.getElementById('a').setAttribute('data-x', '1');")
        .unwrap();
    let doc = e.host.doc.borrow();
    let a = doc.get_element_by_id("a").unwrap();
    assert_eq!(doc.get_attribute(a, "data-x"), Some("1"));
}

#[test]
fn element_title_accessor() {
    let mut e = engine_with("<html><body><img id='i' src='x.png' alt='pic' title='hint'></body></html>");
    let v = e.eval("document.getElementById('i').title").unwrap();
    assert_eq!(v.as_string().map(|s| s.to_std_string_escaped()).as_deref(), Some("hint"));
    let v = e.eval("document.getElementById('i').alt || document.getElementById('i').getAttribute('alt')").unwrap();
    assert_eq!(v.as_string().map(|s| s.to_std_string_escaped()).as_deref(), Some("pic"));
    e.eval("document.getElementById('i').title = 'new tip';").unwrap();
    let doc = e.host.doc.borrow();
    let el = doc.get_element_by_id("i").unwrap();
    assert_eq!(doc.get_attribute(el, "title"), Some("new tip"));
}

#[test]
fn document_cookie_and_web_storage() {
    let mut doc = donnatella_html::parse("<html><body></body></html>");
    doc.url = Some("https://example.com/page".to_string());
    let store = std::sync::Arc::new(donnatella_storage::Store::in_memory().unwrap());
    let mut e = JsEngine::with_storage(doc, None, Some(store.clone())).unwrap();

    // document.cookie set/get
    e.eval("document.cookie = 'SID=abc; path=/'").unwrap();
    e.eval("document.cookie = 'pref=dark; path=/'").unwrap();
    let c = e.eval("document.cookie").unwrap();
    let c = c.to_string(&mut e.ctx).unwrap().to_std_string_escaped();
    assert!(c.contains("SID=abc") && c.contains("pref=dark"), "cookie: {}", c);
    // wire jar sees them too
    let hdr = store.cookie_header("https://example.com/other").unwrap();
    assert!(hdr.contains("SID=abc") && hdr.contains("pref=dark"), "hdr: {}", hdr);

    // localStorage
    e.eval("localStorage.setItem('theme', 'dark')").unwrap();
    e.eval("localStorage.setItem('n', '42')").unwrap();
    let v = e.eval("localStorage.getItem('theme')").unwrap();
    assert_eq!(v.to_string(&mut e.ctx).unwrap().to_std_string_escaped(), "dark");
    let len = e.eval("localStorage.length").unwrap();
    assert_eq!(len.as_number(), Some(2.0));
    let k = e.eval("localStorage.key(0)").unwrap();
    assert_eq!(k.to_string(&mut e.ctx).unwrap().to_std_string_escaped(), "n");
    e.eval("localStorage.removeItem('n')").unwrap();
    assert_eq!(e.eval("localStorage.length").unwrap().as_number(), Some(1.0));
    assert!(e.eval("localStorage.getItem('missing')").unwrap().is_null());

    // persisted in sqlite-backed store
    assert_eq!(store.local_get("https://example.com", "theme"), Some("dark".to_string()));

    // sessionStorage is separate
    e.eval("sessionStorage.setItem('tmp', '1')").unwrap();
    assert_eq!(
        e.eval("sessionStorage.getItem('tmp')").unwrap().to_string(&mut e.ctx).unwrap().to_std_string_escaped(),
        "1"
    );
    assert!(e.eval("localStorage.getItem('tmp')").unwrap().is_null());
    assert_eq!(store.session_get("https://example.com", "tmp"), Some("1".to_string()));
    e.eval("sessionStorage.clear()").unwrap();
    assert_eq!(store.session_len("https://example.com"), 0);
}

#[test]
fn console_messages_captured_with_levels_and_errors() {
    let mut e = engine_with("<html><body></body></html>");
    e.eval("console.log('hello', 42)").unwrap();
    e.eval("console.warn('careful')").unwrap();
    e.eval("console.error('boom')").unwrap();
    let msgs = e.host.take_console();
    assert_eq!(
        msgs,
        vec![
            ("log".to_string(), "hello 42".to_string()),
            ("warn".to_string(), "careful".to_string()),
            ("error".to_string(), "boom".to_string()),
        ]
    );
    // uncaught exceptions land in the console sink too
    let r = e.eval("throw new Error('nope')");
    assert!(r.is_err());
    let msgs = e.host.take_console();
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0].0, "error");
    assert!(msgs[0].1.contains("nope"), "got: {}", msgs[0].1);
    // drained: nothing left
    assert!(e.host.take_console().is_empty());
}

#[test]
fn script_error_does_not_stop_later_scripts() {
    // browser behavior: an uncaught error in one <script> is reported to
    // the console but later scripts still run (regression: google.com's
    // gstatic bundle throws; the page's own scripts must still execute)
    let mut e = engine_with(
        "<html><body><p id='a'>a</p><p id='b'>b</p>\
         <script>throw new Error('boom');</script>\
         <script>document.getElementById('b').textContent = 'ran';</script>\
         </body></html>",
    );
    e.run_document_scripts().unwrap();
    let doc = e.host.doc.borrow();
    let b = doc.get_element_by_id("b").unwrap();
    assert_eq!(doc.text_content(b), "ran");
    drop(doc);
    let msgs = e.host.take_console();
    assert!(msgs.iter().any(|(l, m)| l == "error" && m.contains("boom")), "msgs: {:?}", msgs);
}

#[test]
fn table_element_interfaces_reflect_attributes_and_keep_live_collections() {
    let mut e = engine_with("<table><tbody><tr><td></td></tr></tbody></table>");
    let result = e.eval(r#"
        const tags = [
          ['table', HTMLTableElement], ['caption', HTMLTableCaptionElement],
          ['col', HTMLTableColElement], ['colgroup', HTMLTableColElement],
          ['thead', HTMLTableSectionElement], ['tbody', HTMLTableSectionElement],
          ['tfoot', HTMLTableSectionElement], ['tr', HTMLTableRowElement],
          ['td', HTMLTableCellElement], ['th', HTMLTableCellElement]
        ];
        const brands = tags.every(([tag, type]) => {
          const el = document.createElement(tag);
          return el instanceof type && Object.getPrototypeOf(el) === type.prototype &&
            Object.prototype.toString.call(el) === '[object ' + type.name + ']';
        });
        const table = document.querySelector('table'), row = table.rows[0], cell = row.cells[0];
        const rows = table.rows, cells = row.cells;
        table.cellPadding = null; table.cellSpacing = '4'; table.bgColor = null;
        cell.ch = '.'; cell.chOff = '2'; cell.vAlign = 'middle'; cell.noWrap = true;
        cell.scope = 'ROWGROUP'; cell.headers = 'a b';
        const attrs = table.getAttribute('cellpadding') === '' && table.cellSpacing === '4' &&
          table.bgColor === '' && cell.getAttribute('char') === '.' &&
          cell.getAttribute('charoff') === '2' && cell.getAttribute('valign') === 'middle' &&
          cell.hasAttribute('nowrap') && cell.scope === 'rowgroup' && cell.headers === 'a b';
        cell.scope = 'bogus'; cell.noWrap = false;
        const mutation = cell.scope === '' && !cell.hasAttribute('nowrap') &&
          rows === table.rows && cells === row.cells && row.insertCell().cellIndex === 1;
        let wrong = false;
        try { Object.getOwnPropertyDescriptor(HTMLTableCellElement.prototype, 'colSpan').get.call(table); }
        catch (e) { wrong = e instanceof TypeError; }
        brands && attrs && mutation && wrong;
    "#).unwrap();
    assert!(result.to_boolean());
}

#[test]
fn table_api_methods_and_collections_use_prototype_receivers() {
    let mut engine = engine_with("<table><tbody><tr><td></td></tr></tbody></table>");
    assert!(engine.eval(r#"
        const table = document.querySelector('table');
        const tableProto = HTMLTableElement.prototype;
        const sectionProto = HTMLTableSectionElement.prototype;
        const rowProto = HTMLTableRowElement.prototype;
        const cellProto = HTMLTableCellElement.prototype;
        const { get: getRows } = Object.getOwnPropertyDescriptor(tableProto, 'rows');
        const { get: getBodies } = Object.getOwnPropertyDescriptor(tableProto, 'tBodies');
        const { get: getCells } = Object.getOwnPropertyDescriptor(rowProto, 'cells');
        const { get: getRowIndex } = Object.getOwnPropertyDescriptor(rowProto, 'rowIndex');
        const { get: getCellIndex } = Object.getOwnPropertyDescriptor(cellProto, 'cellIndex');
        const rows = getRows.call(table), bodies = getBodies.call(table), section = bodies[0];
        const first = rows[0], cells = getCells.call(first);
        if (rows === bodies || rows !== table.rows || bodies !== table.tBodies || cells !== first.cells ||
            Object.hasOwn(table, 'rows') || Object.hasOwn(table, 'insertRow') ||
            tableProto.insertRow.length !== 0 || rowProto.deleteCell.length !== 1) throw Error('IDL members');
        const other = document.createElement('table');
        const borrowed = table.insertRow;
        if (borrowed.call(other).parentNode !== other.tBodies[0] || other.rows.length !== 1 || rows.length !== 1)
            throw Error('borrowed method did not use its receiver');
        const added = sectionProto.insertRow.call(section);
        const cell = rowProto.insertCell.call(added);
        if (getRowIndex.call(added) !== 1 || getCellIndex.call(cell) !== 0 || rows[1] !== added)
            throw Error('inherited methods did not update the live collections');
        try { rowProto.insertCell.call(section); throw Error('wrong receiver accepted'); }
        catch (e) { if (!(e instanceof TypeError)) throw e; }
        try { first.deleteCell(100); throw Error('missing index failure'); }
        catch (e) { if (!(e instanceof DOMException) || e.name !== 'IndexSizeError' || e.code !== 1) throw e; }
        const destination = document.implementation.createHTMLDocument('destination');
        const result = borrowed.call(table, { valueOf() { destination.adoptNode(table); return -1; } });
        table.ownerDocument === destination && result.ownerDocument === destination &&
            rows === table.rows && bodies === table.tBodies && rows[2] === result && cells === first.cells
    "#).unwrap().to_boolean());
}

#[test]
fn table_spans_follow_limited_unsigned_reflection() {
    let mut e = engine_with("");
    let result = e.eval(r#"
      (() => {
      const cell = document.createElement('td'), col = document.createElement('col');
      if (cell.colSpan !== 1 || cell.rowSpan !== 1 || col.span !== 1) return false;
      cell.colSpan = 0; cell.rowSpan = 0; col.span = 1001;
      if (cell.colSpan !== 1 || cell.rowSpan !== 0 || col.span !== 1000) return false;
      cell.colSpan = 1001; cell.rowSpan = 65535;
      if (cell.colSpan !== 1000 || cell.rowSpan !== 65534) return false;
      cell.setAttribute('colspan', '  +25garbage');
      cell.setAttribute('rowspan', '99999999999999999999999999999');
      col.setAttribute('span', '-2');
      return cell.colSpan === 25 && cell.rowSpan === 65534 && col.span === 1;
      })();
    "#).unwrap();
    assert!(result.to_boolean());
}

// Run against the pinned WPT files supplied separately, without importing WPT
// into the repository. The geometry and large-table tests need a layout harness.
#[test]
#[ignore = "set DONNATELLA_WPT_TABLE_DIR to the pinned processing-model-1 directory"]
fn pinned_wpt_table_span_idl_assertions() {
    let root = std::path::PathBuf::from(std::env::var_os("DONNATELLA_WPT_TABLE_DIR").unwrap());
    for (file, expected) in [("col-span-limits.html", 3), ("span-limits.html", 2)] {
        let source = std::fs::read_to_string(root.join(file)).unwrap();
        let script = source.rsplit_once("<script>").unwrap().1.split("</script>").next().unwrap();
        let mut engine = engine_with(&source);
        let shim = r#"
          var wptCount = 0;
          function assert_equals(actual, expected) {
            if (actual !== expected) throw new Error('expected ' + expected + ', got ' + actual);
          }
          function test(callback, name) {
            if (name.startsWith('colspan must') || name.startsWith('column span must') ||
                name.startsWith('rowspan must')) { callback(); wptCount++; }
          }
        "#;
        let value = engine.eval(&format!("{shim}\n{script}\nwptCount;")).unwrap();
        assert_eq!(value.as_number(), Some(expected as f64), "{file}");
    }
}

#[test]
#[ignore = "set DONNATELLA_WPT_TABLE_ELEMENT_DIR to the pinned the-table-element directory"]
fn pinned_wpt_table_child_operations() {
    let root = std::path::PathBuf::from(std::env::var_os("DONNATELLA_WPT_TABLE_ELEMENT_DIR").unwrap());
    for (file, expected_min) in [("caption-methods.html", 17), ("createTBody.html", 15), ("tHead.html", 3), ("tFoot.html", 2)] {
        let source = std::fs::read_to_string(root.join(file)).unwrap();
        let script = source.rsplit_once("<script>").unwrap().1.split("</script>").next().unwrap();
        let mut engine = engine_with(&source);
        let shim = r#"
          var failures = [], passed = 0;
          function assert_equals(a, b) { if (a !== b) throw Error('not equal: ' + a + ' / ' + b); }
          function assert_not_equals(a, b) { if (a === b) throw Error('unexpected equality'); }
          function assert_true(a) { if (!a) throw Error('not true'); }
          function assert_array_equals(a, b) {
            if (a.length !== b.length) throw Error('wrong array length');
            for (let i = 0; i < b.length; i++) assert_equals(a[i], b[i]);
          }
          function assert_throws_js(type, f) {
            try { f(); } catch (e) { if (e instanceof type) return; throw e; }
            throw Error('missing exception');
          }
          function assert_throws_dom(name, f) {
            try { f(); } catch (e) { if (e.name === name) return; throw e; }
            throw Error('missing DOM exception');
          }
          function test(f, name) {
            try { f(); passed++; } catch (e) { failures.push(name + ': ' + e); }
          }
          function promise_test() {}
        "#;
        let value = engine.eval(&format!("{shim}\n{script}\npassed + ' passed; ' + failures.join('; ');")).unwrap();
        let report = value.as_string().unwrap().to_std_string_escaped();
        println!("{file}: {report}");
        let count: usize = report.split(' ').next().unwrap().parse().unwrap();
        assert!(count >= expected_min, "WPT passing count regressed: {file}: {report}");
    }
}

#[test]
#[ignore = "set DONNATELLA_WPT_CREATE_ELEMENT_NS to the pinned Document-createElementNS.js"]
fn pinned_wpt_namespace_creation_cases() {
    let source = std::fs::read_to_string(std::env::var_os("DONNATELLA_WPT_CREATE_ELEMENT_NS").unwrap()).unwrap();
    let script = format!(r#"{source}
      var failed = [], passed = 0;
      for (const [ns, name, expected] of createElementNS_tests) {{
        try {{
          const el = document.createElementNS(ns, name);
          if (expected) throw Error('expected ' + expected);
          const qname = String(name), pos = qname.indexOf(':');
          const prefix = pos < 0 ? null : qname.slice(0, pos);
          const local = pos < 0 ? qname : qname.slice(pos + 1);
          if (el.prefix !== prefix || el.localName !== local || el.namespaceURI !== (ns || null) ||
              el.tagName !== qname || el.nodeName !== qname || el.ownerDocument !== document)
            throw Error('wrong element properties');
          passed++;
        }} catch (e) {{
          const expectedName = expected === 'INVALID_CHARACTER_ERR' ? 'InvalidCharacterError' :
            expected === 'NAMESPACE_ERR' ? 'NamespaceError' : null;
          if (expectedName && e.name === expectedName) passed++;
          else failed.push(String(name) + ': ' + e.name + ' expected ' + expected);
        }}
      }}
      passed + '/' + createElementNS_tests.length + ' ' + failed.join('; ');
    "#);
    for doc in [
        donnatella_html::parse(""),
        donnatella_xml::parse("<root/>").unwrap(),
        donnatella_xml::parse("<html xmlns='http://www.w3.org/1999/xhtml'/>").unwrap(),
    ] {
        let mut engine = donnatella_js::JsEngine::new(doc).unwrap();
        let value = engine.eval(&script).unwrap();
        let report = value.as_string().unwrap().to_std_string_escaped();
        println!("{report}");
        assert_eq!(report, "182/182 ");
    }
}

#[test]
#[ignore = "set DONNATELLA_WPT_TABLE_COLLECTION_DIR to pinned table collection fixtures"]
fn pinned_wpt_table_collections() {
    let root = std::path::PathBuf::from(std::env::var_os("DONNATELLA_WPT_TABLE_COLLECTION_DIR").unwrap());
    for (file, expected) in [("table-rows.html", 5), ("table-rows-live-move.html", 1), ("cells.html", 1)] {
        let source = std::fs::read_to_string(root.join(file)).unwrap();
        let script = source.rsplit_once("<script>").unwrap().1.split("</script>").next().unwrap();
        let mut engine = engine_with(&source);
        let shim = r#"
          var passed = 0;
          function assert_equals(a, b) { if (a !== b) throw Error('not equal: ' + a + ' / ' + b); }
          function assert_true(a) { if (!a) throw Error('not true'); }
          function assert_false(a) { if (a) throw Error('not false'); }
          function assert_array_equals(a, b) {
            assert_equals(a.length, b.length);
            for (let i = 0; i < b.length; i++) assert_equals(a[i], b[i]);
          }
          function test(f) { f(); passed++; }
        "#;
        let value = engine.eval(&format!("{shim}\n{script}\npassed;")).unwrap();
        assert_eq!(value.as_number(), Some(expected as f64), "{file}");
    }
}

#[test]
#[ignore = "set DONNATELLA_WPT_COLLECTION_INDICES to the pinned HTMLCollection fixture"]
fn pinned_wpt_collection_indices_on_table_rows() {
    let source = std::fs::read_to_string(std::env::var_os("DONNATELLA_WPT_COLLECTION_INDICES").unwrap()).unwrap();
    let (markup, script) = source.rsplit_once("<script>").unwrap();
    let markup = markup.replace("<!-- Ids that look like negative indices", "<table id='wpt-table'><tbody><!-- Ids that look like negative indices")
        .replace("<foo ", "<tr ").replace("</foo>", "</tr>") + "</tbody></table>";
    let script = script.split("</script>").next().unwrap().replace("document.getElementsByTagName(\"foo\")", "document.getElementById('wpt-table').rows");
    let shim = r#"
      var passed = 0;
      function assert_equals(a,b) { if (a !== b) throw Error('not equal: '+a+' / '+b); }
      function assert_true(a) { if (!a) throw Error('not true'); }
      function assert_false(a) { if (a) throw Error('not false'); }
      function assert_throws_js(ty, f) { try { f(); } catch(e) { if (e instanceof ty) return; throw e; } throw Error('missing exception'); }
      function test(f) { let cleanup = []; try { f.call({add_cleanup: cb => cleanup.push(cb)}); passed++; } finally { cleanup.forEach(f => f()); } }
    "#;
    let mut engine = engine_with(&markup);
    let value = engine.eval(&format!("{shim}\n{script}\npassed;")).unwrap();
    assert_eq!(value.as_number(), Some(7.0));
}

#[test]
#[ignore = "set DONNATELLA_WPT_COLLECTION_NAMES to the pinned HTMLCollection fixture"]
fn pinned_wpt_collection_names_on_table_rows() {
    let source = std::fs::read_to_string(std::env::var_os("DONNATELLA_WPT_COLLECTION_NAMES").unwrap()).unwrap();
    let (markup, script) = source.rsplit_once("<script>").unwrap();
    let markup = markup.replace("<!-- with no attribute -->", "<table id='wpt-table'><tbody><!-- with no attribute -->")
        .replace("<span", "<tr").replace("</span>", "</tr>") + "</tbody></table>";
    let script = script.split("</script>").next().unwrap()
        .replace("document.getElementsByTagName(\"span\")", "document.getElementById('wpt-table').rows")
        .replace("document.createElement('span')", "document.createElement('tr')")
        .replace("document.createElement(\"span\")", "document.createElement('tr')")
        .replace("document.body.appendChild(span)", "document.getElementById('wpt-table').tBodies[0].appendChild(span)");
    let shim = r#"
      var passed = 0;
      function assert_equals(a,b) { if (a !== b) throw Error('not equal: '+a+' / '+b); }
      function assert_true(a) { if (!a) throw Error('not true'); }
      function assert_false(a) { if (a) throw Error('not false'); }
      function assert_array_equals(a,b) { assert_equals(a.length,b.length); for(let i=0;i<b.length;i++) assert_equals(a[i],b[i]); }
      function assert_throws_js(ty, f) { try { f(); } catch(e) { if (e instanceof ty) return; throw e; } throw Error('missing exception'); }
      function test(f, name) {
        if (name.includes('non-HTML namespace') || name.includes('expando object')) return;
        let cleanup=[]; try { f.call({add_cleanup: cb => cleanup.push(cb)}); passed++; } finally { cleanup.forEach(f => f()); }
      }
    "#;
    let mut engine = engine_with(&markup);
    let value = engine.eval(&format!("{shim}\n{script}\npassed;")).unwrap();
    assert_eq!(value.as_number(), Some(4.0));
}

#[test]
fn table_caption_sections_and_bodies_follow_tree_mutations() {
    let mut e = engine_with("");
    let result = e.eval(r#"
      (() => {
        const table = document.createElement('table'), rows = table.rows, bodies = table.tBodies;
        const foot = table.createTFoot();
        const body = table.createTBody();
        const head = table.createTHead();
        const caption = table.createCaption();
        if (table.children[0] !== caption || table.children[1] !== head ||
            table.children[2] !== foot || table.children[3] !== body) return false;
        if (table.createCaption() !== caption || table.createTHead() !== head ||
            table.createTFoot() !== foot || bodies[0] !== body) return false;
        const added = table.createTBody();
        if (bodies.length !== 2 || bodies[1] !== added) return false;
        const r = added.insertRow();
        if (rows.length !== 1 || rows[0] !== r) return false;
        const replacement = document.createElement('caption');
        table.caption = replacement;
        if (caption.parentNode !== null || table.caption !== replacement ||
            table.firstChild !== replacement) return false;
        table.caption = replacement;
        const other = document.createElement('table'), newHead = other.createTHead();
        table.tHead = newHead;
        if (head.parentNode !== null || other.tHead !== null || table.tHead !== newHead) return false;
        let wrong = false, hierarchy = false;
        try { table.tHead = document.createElement('div'); } catch (e) { wrong = e.name === 'TypeError'; }
        try { table.tHead = body; } catch (e) { hierarchy = e.name === 'HierarchyRequestError'; }
        const outer = document.createElement('caption'); outer.appendChild(table);
        let cycle = false;
        try { table.caption = outer; } catch (e) { cycle = e.name === 'HierarchyRequestError'; }
        table.tHead = null; table.deleteTFoot(); table.deleteCaption();
        return wrong && hierarchy && cycle && table.tHead === null && table.tFoot === null &&
          table.caption === null && rows === table.rows && bodies === table.tBodies && rows[0] === r;
      })();
    "#).unwrap();
    assert!(result.to_boolean());
}

#[test]
fn xhtml_table_operations_use_html_namespace_and_ignore_foreign_children() {
    let mut doc = donnatella_xml::parse("<html xmlns='http://www.w3.org/1999/xhtml'><body><table id='t'/></body></html>").unwrap();
    let table = doc.get_element_by_id("t").unwrap();
    let foreign = doc.create_element("caption", donnatella_dom::Namespace::Other("urn:foreign".into()));
    doc.set_attribute(foreign, "id", "foreign");
    doc.append_child(table, foreign);
    let mut e = donnatella_js::JsEngine::new(doc).unwrap();
    let result = e.eval(r#"
      (() => {
        const t = document.getElementById('t'), foreign = document.getElementById('foreign');
        if (t.caption !== null) return false;
        t.deleteCaption();
        const caption = t.createCaption(), body = t.createTBody();
        let wrong = false;
        try { t.caption = foreign; } catch (e) { wrong = e.name === 'TypeError'; }
        return wrong && caption instanceof HTMLTableCaptionElement && t.firstChild === caption &&
          foreign.parentNode === t && body instanceof HTMLTableSectionElement && t.tBodies[0] === body;
      })();
    "#).unwrap();
    assert!(result.to_boolean());
}

#[test]
fn namespace_creation_validates_names_and_preserves_qualified_names() {
    let mut e = engine_with("");
    let result = e.eval(r#"
      (() => {
        const html = 'http://www.w3.org/1999/xhtml';
        const svg = 'http://www.w3.org/2000/svg';
        const x = document.createElementNS(html, 'h:table');
        const s = document.createElementNS(svg, 's:linearGradient');
        const plain = document.createElementNS(null, 'MixedCase');
        if (!(x instanceof HTMLTableElement) || x.localName !== 'table' || x.prefix !== 'h' ||
            x.namespaceURI !== html || x.tagName !== 'H:TABLE' || x.createTBody().prefix !== null ||
            s.localName !== 'linearGradient' || s.prefix !== 's' || s.namespaceURI !== svg ||
            s.tagName !== 's:linearGradient' || plain.namespaceURI !== null ||
            plain.prefix !== null || plain.localName !== 'MixedCase' || plain.tagName !== 'MixedCase') return false;
        for (const [ns, name, error] of [
          ['', 'a:b', 'NamespaceError'],
          ['urn:x', 'a:1', 'InvalidCharacterError'], ['urn:x', '1name', 'InvalidCharacterError'],
          ['urn:x', 'bad name', 'InvalidCharacterError'], ['urn:x', 'xml:x', 'NamespaceError'],
          ['urn:x', 'xmlns', 'NamespaceError'], ['http://www.w3.org/2000/xmlns/', 'x', 'NamespaceError']
        ]) {
          try { document.createElementNS(ns, name); return false; }
          catch (e) { if (e.name !== error) return false; }
        }
        const permissive = document.createElementNS('urn:x', 'a:b:c');
        if (permissive.prefix !== 'a' || permissive.localName !== 'b:c') return false;
        return true;
      })();
    "#).unwrap();
    assert!(result.to_boolean());
}

#[test]
fn xhtml_parsed_prefix_is_preserved_in_dom_and_serialization() {
    let doc = donnatella_xml::parse("<html xmlns='http://www.w3.org/1999/xhtml' xmlns:x='urn:x'><body><x:Widget id='w'><x:Child/></x:Widget></body></html>").unwrap();
    let mut e = donnatella_js::JsEngine::new(doc).unwrap();
    let result = e.eval(r#"
      const w = document.getElementById('w');
      w.prefix === 'x' && w.localName === 'Widget' && w.namespaceURI === 'urn:x' &&
        w.tagName === 'x:Widget' && w.nodeName === 'x:Widget' &&
        w.outerHTML === '<x:Widget id="w"><x:Child></x:Child></x:Widget>';
    "#).unwrap();
    assert!(result.to_boolean());
}

#[test]
fn table_collections_are_branded_and_expose_live_own_properties() {
    let mut e = engine_with("<table><tbody id='group'><tr id='first' name='other'><td id='cell'></td></tr><tr id='second'></tr></tbody></table>");
    let value = e.eval(r#"
      (() => {
        const t = document.querySelector('table'), group = document.getElementById('group');
        const c = t.rows, cells = c[0].cells, bodies = t.tBodies;
        if (!(c instanceof HTMLCollection) || Object.getPrototypeOf(c) !== HTMLCollection.prototype ||
            Object.prototype.toString.call(c) !== '[object HTMLCollection]' ||
            !['first','other','second'].every(n => c.namedItem(n)) ||
            c !== t.rows || cells !== c[0].cells || bodies !== t.tBodies) return false;
        if (Object.getOwnPropertyNames(c).join(',') !== '0,1,first,other,second' ||
            Object.keys(c).join(',') !== '0,1' || Array.from(c).length !== 2) return false;
        const numeric = Object.getOwnPropertyDescriptor(c, '0');
        const named = Object.getOwnPropertyDescriptor(c, 'first');
        if (numeric.value !== c[0] || !numeric.enumerable || numeric.writable || !numeric.configurable ||
            named.value !== c[0] || named.enumerable || named.writable || !named.configurable) return false;
        const first = c[0];
        Object.prototype[0] = 99;
        const inheritedIndex = c[0] === first && Object.getOwnPropertyDescriptor(c, '0').value === first;
        delete Object.prototype[0];
        if (!inheritedIndex) return false;
        if (Reflect.preventExtensions(c) || !Object.isExtensible(c)) return false;
        c[0] = 7; c.first = 7;
        if (c[0] === 7 || c.first === 7 || delete c.first) return false;
        let strict = 0;
        for (const f of [() => { 'use strict'; c[0] = 7; }, () => { 'use strict'; c.first = 7; },
                         () => Object.defineProperty(c, 'first', {value: 7})]) {
          try { f(); } catch (e) { if (e.name === 'TypeError') strict++; }
        }
        c.future = 42;
        const added = group.insertRow(); added.id = 'future';
        if (c.future !== 42 || c.namedItem('future') !== added) return false;
        delete c.future;
        if (c.future !== added || Object.keys(c).join(',') !== '0,1,2') return false;
        group.deleteRow(0);
        return strict === 3 && c.length === 2 && c[0].id === 'second' &&
          !Object.prototype.hasOwnProperty.call(c, 'first') && cells.length === 1 && bodies.length === 1;
      })();
    "#).unwrap();
    assert!(value.to_boolean());
}

#[test]
fn html_collection_uses_foreign_ids_but_not_foreign_names() {
    let mut doc = donnatella_html::parse("<div id='root'></div>");
    let root = doc.get_element_by_id("root").unwrap();
    let node = doc.create_element("item", donnatella_dom::Namespace::Other("urn:foreign".into()));
    doc.set_attribute(node, "id", "foreign-id");
    doc.set_attribute(node, "name", "foreign-name");
    doc.set_attribute(node, "class", "member");
    doc.append_child(root, node);
    let mut engine = donnatella_js::JsEngine::new(doc).unwrap();
    let value = engine.eval(r#"
      const c = document.getElementsByClassName('member');
      c.length === 1 && c.namedItem('foreign-id') === c[0] &&
        c.namedItem('foreign-name') === null && c['foreign-name'] === undefined &&
        Object.getOwnPropertyNames(c).join(',') === '0,foreign-id';
    "#).unwrap();
    assert!(value.to_boolean());
}

#[test]
#[ignore = "set DONNATELLA_WPT_IMPORT_NODE to the pinned Document-importNode.html"]
fn pinned_wpt_import_node_supported_cases() {
    let source = std::fs::read_to_string(std::env::var_os("DONNATELLA_WPT_IMPORT_NODE").unwrap()).unwrap();
    let script = source.rsplit_once("<script>").unwrap().1.split("</script>").next().unwrap();
    let shim = r#"
      var passed = 0;
      function assert_equals(a,b) { if (a !== b) throw Error('not equal'); }
      function test(f, name) {
        if (name.startsWith('Import an Attr') || name.startsWith('Import a DocumentType')) return;
        f(); passed++;
      }
    "#;
    let mut engine = engine_with("");
    let value = engine.eval(&format!("{shim}\n{script}\npassed;")).unwrap();
    assert_eq!(value.as_number(), Some(4.0));
}

#[test]
fn import_node_copies_tables_fragments_and_template_content_between_documents() {
    let mut e = engine_with("<main id='destination'></main>");
    let result = e.eval(r#"
      (() => {
        const foreign = document.implementation.createHTMLDocument('other');
        const table = foreign.createElement('table');
        const head = table.createTHead(), row = head.insertRow(), cell = row.insertCell();
        cell.textContent = 'source'; cell.setAttribute('data-x', 'value');
        const other = foreign.createElementNS('urn:test', 'p:Widget');
        other.setAttribute('id', 'widget'); cell.appendChild(other);
        foreign.body.appendChild(table);
        let clicks = 0; cell.addEventListener('click', () => clicks++);
        const shallow = document.importNode(table), deep = document.importNode(table, true);
        if (shallow === table || shallow.ownerDocument !== document || shallow.rows.length !== 0 ||
            deep.ownerDocument !== document || deep.rows.length !== 1 ||
            deep.rows[0].ownerDocument !== document || deep.rows[0].cells[0].textContent !== 'source' ||
            deep.rows[0].cells[0].getAttribute('data-x') !== 'value') return false;
        const importedForeign = deep.rows[0].cells[0].firstElementChild;
        if (importedForeign.prefix !== 'p' || importedForeign.localName !== 'Widget' ||
            importedForeign.namespaceURI !== 'urn:test' || importedForeign.ownerDocument !== document) return false;
        deep.rows[0].cells[0].click();
        deep.rows[0].cells[0].textContent = 'copy';
        document.getElementById('destination').appendChild(deep);
        if (clicks !== 0 || sourceRowsBroken()) return false;
        function sourceRowsBroken() { return table.rows[0].cells[0].textContent !== 'source' ||
          table.parentNode !== foreign.body || cell.ownerDocument !== foreign; }
        const template = foreign.createElement('template');
        template.innerHTML = '<table><tr><td>inside</td></tr></table>';
        const clonedTemplate = document.importNode(template, true);
        const emptyTemplate = document.importNode(template, false);
        if (clonedTemplate.content === template.content || clonedTemplate.content.ownerDocument === document ||
            clonedTemplate.content.querySelector('td').textContent !== 'inside' ||
            clonedTemplate.content.querySelector('td').ownerDocument !== clonedTemplate.content.ownerDocument ||
            emptyTemplate.content.firstChild !== null) return false;
        const fragment = foreign.createDocumentFragment();
        fragment.appendChild(foreign.createTextNode('a'));
        fragment.appendChild(foreign.createComment('note'));
        const imported = document.importNode(fragment, true);
        if (imported.nodeType !== 11 || imported.ownerDocument !== document || imported.childNodes.length !== 2 ||
            imported.firstChild.textContent !== 'a' || imported.childNodes[1].nodeType !== 8 ||
            fragment.childNodes.length !== 2) return false;
        const optionsDeep = document.importNode(table, {});
        const optionsShallow = document.importNode(table, {selfOnly:true});
        const sameDoc = foreign.importNode(table, true);
        let docError = false, argError = false;
        try { document.importNode(foreign); } catch (e) { docError = e.name === 'NotSupportedError'; }
        try { document.importNode({}); } catch (e) { argError = e.name === 'TypeError'; }
        return optionsDeep.rows.length === 1 && optionsShallow.rows.length === 0 &&
          sameDoc.ownerDocument === foreign && sameDoc !== table && sameDoc.rows.length === 1 && docError && argError;
      })();
    "#).unwrap();
    assert!(result.to_boolean());
}

#[test]
fn foreign_document_nodes_cannot_alias_local_nodes_by_arena_index() {
    let mut e = engine_with("<div id='container'><table id='local'><tbody><tr id='local-row'><td>local</td></tr></tbody></table></div>");
    let result = e.eval(r#"
      (() => {
        const foreign = document.implementation.createHTMLDocument('other');
        const source = foreign.createElement('table');
        const body = source.createTBody(), row = body.insertRow(), cell = row.insertCell();
        cell.textContent = 'foreign';
        cell.style.color = 'red';
        const local = document.getElementById('local'), container = document.getElementById('container');
        const localRows = local.rows, sourceRows = source.rows;
        const foreignCaption = source.createCaption();
        let errors = [];
        for (const f of [() => container.insertBefore(local, row), () => container.removeChild(row),
                         () => document.appendChild(source), () => row.appendChild(source)]) {
          try { f(); } catch (e) { errors.push(e.name); }
        }
        if (errors.join(',') !== 'NotFoundError,NotFoundError,HierarchyRequestError,HierarchyRequestError' ||
            !foreignCaption.parentNode || sourceRows[0] !== row || row.ownerDocument !== foreign ||
            local.contains(row) || !(local.compareDocumentPosition(row) & 1)) return false;
        const style = cell.style, write = cell.setAttribute, cells = row.cells;
        let events = [];
        row.addEventListener('probe', () => {
          events.push('move');
          foreign.adoptNode(row);
        }, {once: true});
        row.addEventListener('probe', () => events.push('second'));
        cell.marker = 42;
        if (local.tBodies[0].insertBefore(row, localRows[0]) !== row ||
            sourceRows.length !== 0 || localRows[0] !== row || cells[0] !== cell ||
            cell.ownerDocument !== document || style.color !== 'red' || cell.marker !== 42) return false;
        write.call(cell, 'id', 'moved-cell');
        row.dispatchEvent(new Event('probe'));
        if (events.join(',') !== 'move,second' || row.parentNode !== null ||
            cell.ownerDocument !== foreign || localRows.length !== 1 ||
            cell.id !== 'moved-cell' || style.color !== 'red' ||
            getComputedStyle(cell).length !== 0) return false;
        body.appendChild(row);
        local.caption = foreignCaption;
        return local.caption === foreignCaption && source.caption === null &&
          foreignCaption.ownerDocument === document && sourceRows[0] === row &&
          cells[0] === cell && cell.textContent === 'foreign';
      })();
    "#).unwrap();
    assert!(result.to_boolean());
}

#[test]
fn adoption_preserves_template_shadow_and_fragment_identity() {
    let mut e = engine_with("<main></main>");
    let result = e.eval(r#"
      const xml = new DOMParser().parseFromString('<p:root xmlns:p="urn:test"/>', 'text/xml');
      const root = xml.documentElement;
      const host = document.createElement('div');
      const shadow = host.attachShadow({mode: 'open'});
      const template = document.createElement('template');
      template.innerHTML = '<input value="initial">';
      const content = template.content, input = content.firstElementChild;
      input.value = 'edited';
      shadow.appendChild(template);
      let rejected;
      try { xml.adoptNode(shadow); } catch (e) { rejected = e.name; }
      const frag = document.createDocumentFragment();
      frag.appendChild(host);
      if (root.appendChild(frag) !== frag) throw Error('fragment identity');
      const moved = rejected === 'HierarchyRequestError' && !frag.firstChild &&
        frag.ownerDocument === document && root.firstChild === host && host.shadowRoot === shadow &&
        shadow.ownerDocument === xml && template.content === content &&
        input.ownerDocument === content.ownerDocument && input.ownerDocument !== xml && input.value === 'edited';
      const explicit = xml.createDocumentFragment();
      if (document.adoptNode(explicit) !== explicit || explicit.ownerDocument !== document)
        throw Error('explicit fragment adoption');
      document.querySelector('main').appendChild(root);
      const title = document.createElement('title');
      title.innerHTML = {toString() { xml.adoptNode(title); return 'changed'; }};
      if (title.ownerDocument !== xml || title.textContent !== 'changed') throw Error('reentrant setter');
      moved && !xml.documentElement && root.prefix === 'p' && root.namespaceURI === 'urn:test' &&
        input.ownerDocument === content.ownerDocument && input.ownerDocument !== document && content.firstElementChild === input;
    "#).unwrap();
    assert!(result.to_boolean());
}

#[test]
fn shared_node_identity_preserves_wrappers_events_styles_and_live_collections() {
    let mut e = engine_with("<table><tbody id='body'><tr id='row'><td>one</td></tr></tbody></table>");
    let result = e.eval(r#"
      (() => {
        const table = document.querySelector('table'), body = document.getElementById('body');
        const row = document.getElementById('row'), rows = table.rows, cells = row.cells;
        const style = row.style; let count = 0;
        row.addEventListener('click', e => { if (e.currentTarget === row) count++; });
        row.marker = 'retained'; style.color = 'red';
        body.removeChild(row);
        if (rows.length !== 0 || row.parentNode !== null) return false;
        body.appendChild(row);
        const again = document.querySelector('#row');
        again.click();
        return again === row && rows === table.rows && rows[0] === row && cells === row.cells &&
          row.marker === 'retained' && style.color === 'red' && again.style.color === 'red' &&
          count === 1 && row.ownerDocument === document;
      })();
    "#).unwrap();
    assert!(result.to_boolean());
}

#[test]
fn table_rows_and_cells_are_live_in_table_order() {
    let mut e = engine_with(
        "<table id='outer'><tfoot><tr id='foot'><td>footer</td></tr></tfoot>
         <tbody id='body'><tr id='body-row'><th id='column'>heading</th><td><table><tr><td>nested</td></tr></table></td></tr></tbody>
         <thead><tr id='head'><th>header</th></tr></thead></table>",
    );
    let checks = e
        .eval(
            r#"
            const table = document.getElementById("outer");
            const group = document.getElementById("body");
            const bodyRow = document.getElementById("body-row");
            const cells = bodyRow.cells;
            const rows = table.rows;

            const initial = Array.from(rows).map(row => row.id).join(",");
            const same = rows === table.rows && rows.item(1) === bodyRow &&
                         rows.namedItem("body-row") === bodyRow && rows["body-row"] === bodyRow &&
                         table.tBodies[0] === group && "body-row" in rows && 1 in rows;
            const indices = rows[0].rowIndex === 0 && bodyRow.rowIndex === 1 &&
                            rows[2].rowIndex === 2 && bodyRow.sectionRowIndex === 0 &&
                            cells[0].cellIndex === 0 && cells[1].cellIndex === 1 &&
                            cells[0] === document.getElementById("column");

            const direct = table.appendChild(document.createElement("tr"));
            direct.id = "direct";
            const newOrder = Array.from(rows).map(row => row.id).join(",");
            const liveIndices = direct.rowIndex === 2 && direct.sectionRowIndex === 2 &&
                                rows[3].rowIndex === 3;
            group.appendChild(direct);
            const moved = rows[2] === direct && group.rows.item(1) === direct &&
                          direct.sectionRowIndex === 1;
            const empty = rows.item(4) === null && rows[4] === undefined &&
                          rows.namedItem("") === null;
            initial === "head,body-row,foot" && newOrder === "head,body-row,direct,foot" &&
              same && indices && liveIndices && moved && empty;
            "#,
        )
        .unwrap();
    assert_eq!(checks.as_boolean(), Some(true));
}

#[test]
fn table_row_and_cell_mutations_follow_index_and_parent_rules() {
    let mut e = engine_with("<div id='container'></div>");
    let checks = e
        .eval(
            r#"
            const table = document.createElement("table");
            const rows = table.rows;
            const bodies = table.tBodies;
            document.getElementById("container").appendChild(table);
            const head = table.appendChild(document.createElement("thead"));
            const foot = table.appendChild(document.createElement("tfoot"));
            table.deleteRow(-1);

            const first = table.insertRow();
            const body = bodies[0];
            const bodyCreated = table.children.length === 3 && body.tagName === "TBODY" &&
                                first.parentElement === body && rows.length === 1;
            const heading = head.insertRow();
            const footer = foot.insertRow();
            const last = table.insertRow(-1);
            const before = table.insertRow(1);
            const correctParents = last.parentElement === foot && before.parentElement === body &&
                                   rows[0] === heading && rows[1] === before &&
                                   rows[2] === first && rows[3] === footer && rows[4] === last;

            const cells = first.cells;
            first.deleteCell(-1);
            const cell = first.insertCell();
            const earlier = first.insertCell(0);
            const cellOrder = cells.item(0) === earlier && earlier.cellIndex === 0 &&
                              cell.cellIndex === 1 && cell.tagName === "TD";
            first.deleteCell(-1);
            table.deleteRow(1);
            foot.deleteRow(-1);
            const removals = cells.length === 1 && cell.cellIndex === -1 &&
                             rows.length === 3 && before.rowIndex === -1 &&
                             before.sectionRowIndex === -1 && last.rowIndex === -1;

            let failures = [];
            for (const f of [() => table.insertRow(-2), () => table.insertRow(4),
                             () => head.deleteRow(1), () => first.deleteCell(1)]) {
              try { f(); } catch (error) { failures.push(error.name); }
            }
            const errors = failures.length === 4 &&
                           failures.every(name => name === "IndexSizeError") &&
                           rows.length === 3;
            const detached = document.createElement("tbody");
            const detachedRow = detached.insertRow();
            bodyCreated && correctParents && cellOrder && removals && errors &&
              detachedRow.sectionRowIndex === 0 && detachedRow.rowIndex === -1;
            "#,
        )
        .unwrap();
    assert_eq!(checks.as_boolean(), Some(true));
    assert!(e.take_dirty());
}

#[test]
fn details_reflect_open_and_only_first_summary_activates() {
    let doc = donnatella_html::parse(
        "<details id=a name=accordion open><summary id=s>One</summary><summary id=extra>Extra</summary></details>
         <details id=b name=accordion open><summary id=t>Two</summary></details>",
    );
    let mut engine = donnatella_js::JsEngine::new(doc).unwrap();
    let result = engine.eval("
        var a = document.getElementById('a'), b = document.getElementById('b');
        var initial = a.open && !b.open;
        document.getElementById('extra').click();
        var ignored = a.open;
        document.getElementById('t').click();
        var switched = !a.open && b.open;
        a.open = true;
        var reflected = a.hasAttribute('open') && !b.hasAttribute('open');
        document.getElementById('s').click();
        initial && ignored && switched && reflected && !a.open;
    ").unwrap();
    assert_eq!(result.as_boolean(), Some(true));
}

#[test]
fn canvas_draws_clips_and_resets_its_bitmap_and_context() {
    let doc = donnatella_html::parse("<canvas id=c width=6 height=4></canvas>");
    let mut engine = donnatella_js::JsEngine::new(doc).unwrap();
    let result = engine.eval("
        var c = document.querySelector('canvas');
        var g = c.getContext('2d');
        var identity = c === document.getElementById('c') && g === c.getContext('2d') &&
                       g.canvas === c && c.getContext('webgl') === null;
        g.fillStyle = '#ff0000';
        g.fillRect(0, 0, 6, 4);
        c.width = 6;
        var reset = g.fillStyle === '#000000' && g.getImageData(0, 0, 1, 1).data[3] === 0;
        g.fillStyle = '#00f';
        g.save();
        g.translate(2, 1);
        g.beginPath();
        g.rect(0, 0, 2, 2);
        g.clip();
        g.fillRect(-1, -1, 6, 4);
        g.clearRect(0, 0, 1, 1);
        g.restore();
        g.strokeStyle = '#f00';
        g.lineWidth = 2;
        g.beginPath();
        g.moveTo(5, 0);
        g.lineTo(5, 4);
        g.stroke();
        var pixels = g.getImageData(-1, 1, 5, 2);
        identity && reset && pixels.width === 5 && pixels.data instanceof Uint8ClampedArray &&
          pixels.data[3] === 0 && pixels.data[15] === 0 && pixels.data[18] === 255;
    ").unwrap();
    assert_eq!(result.as_boolean(), Some(true));
    let canvases = engine.canvas_bitmaps();
    assert_eq!((canvases[0].1.width, canvases[0].1.height), (6, 4));
    assert_eq!(&canvases[0].1.rgba[20..24], &[255, 0, 0, 255]);
}

#[test]
fn dialog_bindings_reflect_state_and_deliver_queued_close() {
    let mut engine = engine_with("<dialog id=dialog><button>Accept</button></dialog>");
    let value = engine.eval(r#"
        var d = document.getElementById("dialog");
        var events = [];
        var proto = HTMLDialogElement.prototype;
        if (!(d instanceof HTMLDialogElement) || d.show !== proto.show || d.hasOwnProperty("open")) {
            throw new Error("Dialog interface is not on the prototype");
        }
        try {
            proto.show.call(document.createElement("div"));
            throw new Error("Accepted a non-dialog receiver");
        } catch (error) {
            if (!(error instanceof TypeError)) throw error;
        }
        d.addEventListener("close", event => events.push(event.target.returnValue));
        proto.show.call(d);
        var mismatch = "";
        try { d.showModal(); } catch (error) { mismatch = error.name; }
        var firstOpen = d.open;
        d.close("modeless");
        d.showModal();
        var modal = d.matches(":modal");
        d.returnValue = "accepted";
        d.close();
        [firstOpen, mismatch, modal, d.open, d.returnValue, events.length].join("|")
    "#).unwrap();
    assert_eq!(value.to_string(&mut engine.ctx).unwrap().to_std_string_escaped(),
        "true|InvalidStateError|true|false|accepted|0");
    engine.pump_timers().unwrap();
    let value = engine.eval("events.join('|')").unwrap();
    // Both queued events read the current returnValue at dispatch.
    assert_eq!(value.to_string(&mut engine.ctx).unwrap().to_std_string_escaped(),
        "accepted|accepted");
}

#[test]
fn dialog_request_close_honors_cancellation_and_guards_reentry() {
    let mut engine = engine_with("<dialog id=dialog><button>Accept</button></dialog>");
    let value = engine.eval(r#"
        var d = document.getElementById("dialog");
        var events = [];
        d.showModal();
        var defaultMode = d.closedBy;
        d.closedBy = "NoNe";
        d.oncancel = function (event) {
            events.push([this === d, event.bubbles, event.cancelable, event.isTrusted].join(":"));
            d.requestClose("recursive");
            if (events.length === 1) event.preventDefault();
        };
        d.onclose = event => events.push(event.type + ":" + event.bubbles + ":" + d.returnValue);
        d.requestClose("discarded");
        var stillOpen = d.open && d.returnValue === "";
        d.requestClose("accepted");
        d.requestClose("too late");

        var inactive = document.implementation.createHTMLDocument("");
        var detached = inactive.createElement("dialog");
        inactive.body.appendChild(detached);
        detached.open = true;
        detached.requestClose();
        stillOpen && defaultMode === "closerequest" && d.closedBy === "none" && !d.open &&
          d.returnValue === "accepted" && detached.open && events.length === 2 &&
          events[0] === "true:false:true:true" && events[1] === events[0]
    "#).unwrap();
    assert_eq!(value.as_boolean(), Some(true));
    engine.pump_timers().unwrap();
    assert_eq!(engine.eval(r#"events.length === 3 && events[2] === "close:false:accepted""#)
        .unwrap().as_boolean(), Some(true));
}

#[test]
fn animation_frames_share_a_timestamp_and_defer_nested_requests() {
    let mut engine = engine_with("<p>Animation</p>");
    engine.eval(r#"
        var log = [];
        var later;
        requestAnimationFrame(t => {
            log.push(t);
            cancelAnimationFrame(later);
            requestAnimationFrame(next => log.push(next));
        });
        later = requestAnimationFrame(t => log.push(-1000));
        requestAnimationFrame(t => log.push(t));
    "#).unwrap();
    engine.pump_animation_frame().unwrap();
    assert_eq!(engine.eval("log.length === 2 && log[0] === log[1] && log[0] >= 0").unwrap().as_boolean(), Some(true));
    engine.pump_animation_frame().unwrap();
    assert_eq!(engine.eval("log.length === 3 && log[2] >= log[1]").unwrap().as_boolean(), Some(true));
}

#[test]
fn canvas_text_measures_paints_and_preserves_drawing_state() {
    let mut engine = engine_with("<main dir=rtl><canvas width=160 height=100></canvas></main>");
    let result = engine.eval(r#"
        var c = document.querySelector('canvas');
        var g = c.getContext('2d');
        var defaults = g.font === '10px sans-serif' && g.direction === 'inherit' &&
                       g.textAlign === 'start' && g.textBaseline === 'alphabetic';
        var small = g.measureText('Hello').width;
        g.font = 'italic 700 24px/1.2 sans-serif';
        g.font = '24quux broken';
        var serialized = g.font === 'italic 700 24px sans-serif';
        var large = g.measureText('Hello');
        var inherited = large.actualBoundingBoxLeft > large.actualBoundingBoxRight;
        g.save();
        g.direction = 'ltr';
        g.textAlign = 'center';
        g.textBaseline = 'top';
        var center = g.measureText('Hello');
        var measured = Number.isFinite(center.fontBoundingBoxAscent) &&
            center.actualBoundingBoxLeft > 0 && center.actualBoundingBoxRight > 0 &&
            center.actualBoundingBoxAscent < large.actualBoundingBoxAscent &&
            g.measureText('hello\tworld').width === g.measureText('hello world').width;
        g.restore();
        var restored = g.direction === 'inherit' && g.textAlign === 'start' &&
                       g.textBaseline === 'alphabetic';

        g.beginPath();
        g.rect(110, 10, 4, 4);
        g.save();
        g.translate(15, 0);
        g.textAlign = 'left';
        g.fillStyle = '#f00';
        g.fillText('Hello', 0, 30, 20);
        g.strokeStyle = '#00f';
        g.strokeText('Hello', 0, 70);
        g.restore();
        g.fillStyle = '#0f0';
        g.fill();
        function alpha(x, y, w, h) {
            return g.getImageData(x, y, w, h).data.some((v, i) => i % 4 === 3 && v > 0);
        }
        var painted = alpha(12, 0, 25, 40) && !alpha(40, 0, 60, 40) && alpha(12, 40, 90, 40) &&
                      g.getImageData(110, 10, 1, 1).data[1] === 255;
        c.width = 160;
        defaults && small > 0 && large.width > small && serialized && inherited && measured && restored &&
            painted && g.font === '10px sans-serif' && !alpha(0, 0, 160, 100);
    "#).unwrap();
    assert_eq!(result.as_boolean(), Some(true));
}

#[test]
fn progress_and_meter_expose_numeric_state_and_labels() {
    let mut engine = engine_with(
        "<label id=outside for=p>Download</label><label id=inside>
         <progress id=p max=10>fallback</progress></label>
         <meter id=m min=-10 max=+10 low=-2 high=2 optimum=0 value=+5>fallback</meter>",
    );
    let result = engine.eval(r#"
        const p = document.getElementById('p');
        const m = document.getElementById('m');
        const initial = p.max === 10 && p.value === 0 && p.position === -1 &&
            p.matches(':indeterminate') && Array.from(p.labels, label => label.id).join() === 'outside,inside';
        p.value = 20;
        p.max = -1;
        const clamped = p.value === 10 && p.position === 1 && !p.matches(':indeterminate') &&
            p.getAttribute('max') === '10' && p.getAttribute('value') === '20';
        p.removeAttribute('value');
        const reset = p.position === -1 && p.matches(':indeterminate');
        p.setAttribute('value', 'invalid');
        const invalid = p.value === 0 && p.position === 0 && !p.matches(':indeterminate');
        const meter = m.min === -10 && m.max === 10 && m.low === -2 && m.high === 2 &&
            m.optimum === 0 && m.value === 5;
        m.high = -7;
        m.optimum = -30;
        m.value = 30;
        let rejected = false;
        try { m.min = Infinity; } catch (error) { rejected = error.name === 'TypeError'; }
        initial && clamped && reset && invalid && meter && rejected &&
            m.high === -2 && m.optimum === -10 && m.value === 10 && m.getAttribute('value') === '30';
    "#).unwrap();
    assert_eq!(result.as_boolean(), Some(true));
}

#[test]
fn canvas_gradients_keep_identity_and_follow_the_drawing_transform() {
    let mut engine = engine_with("<canvas width=24 height=24></canvas><canvas width=24 height=24></canvas>");
    let result = engine.eval(r#"
        const [a, b] = document.querySelectorAll('canvas');
        const x = a.getContext('2d');
        const y = b.getContext('2d');
        const gradient = x.createLinearGradient(0, 0, 12, 0);
        const pixel = (ctx, x, y) => Array.from(ctx.getImageData(x, y, 1, 1).data);
        gradient.addColorStop(1, '#00f');
        gradient.addColorStop(0, '#f00');
        y.fillStyle = gradient;
        y.save();
        y.fillStyle = '#000';
        y.restore();
        gradient.addColorStop(0.5, '#0f0');
        y.translate(6, 0);
        y.globalAlpha = 0.5;
        y.fillRect(0, 0, 12, 12);
        const red = pixel(y, 6, 4);
        const green = pixel(y, 12, 4);
        const blue = pixel(y, 17, 4);
        const linear = red[0] > 220 && green[1] > 220 && blue[2] > 220 &&
            red[3] === 128 && green[3] === 128 && pixel(y, 5, 4)[3] === 0;

        const radial = x.createRadialGradient(12, 12, 0, 12, 12, 8);
        radial.addColorStop(0, '#fff');
        radial.addColorStop(1, '#000');
        x.fillStyle = radial;
        x.fillRect(0, 0, 24, 24);
        const circle = pixel(x, 12, 12)[0] > 220 && pixel(x, 0, 0)[0] === 0;
        x.clearRect(0, 0, 24, 24);
        const conic = x.createConicGradient(0, 12, 12);
        conic.addColorStop(0, '#f00');
        conic.addColorStop(0.5, '#f00');
        conic.addColorStop(0.5, '#00f');
        conic.addColorStop(1, '#00f');
        x.beginPath();
        x.rect(3, 3, 18, 18);
        x.strokeStyle = conic;
        x.lineWidth = 2;
        x.stroke();
        const angle = pixel(x, 10, 20)[0] === 255 && pixel(x, 10, 3)[2] === 255 &&
            pixel(x, 10, 12)[3] === 0;
        gradient instanceof CanvasGradient && y.fillStyle === gradient && linear && circle && angle;
    "#).unwrap();
    assert_eq!(result.as_boolean(), Some(true));
}

#[test]
fn details_toggle_events_are_queued_coalesced_and_non_bubbling() {
    let mut e = engine_with("<details id='a'><summary id='s'>A</summary></details><details id='b'></details>");
    e.eval("var a=document.getElementById('a'), b=document.getElementById('b'), events=[]; document.addEventListener('toggle', function(){events.push('document')}); a.addEventListener('toggle', function(e){events.push(e.oldState+'>'+e.newState+':'+e.bubbles)}); b.ontoggle=function(e){events.push('b:'+e.oldState+'>'+e.newState)}; a.open=true; a.open=false; b.setAttribute('open',''); a.open=true;").unwrap();
    assert_eq!(e.eval("events.length").unwrap().as_number(), Some(0.0));
    e.pump_timers_until_quiet(10).unwrap();
    let result = e.eval("events.join(',')").unwrap().to_string(&mut e.ctx).unwrap().to_std_string_escaped();
    assert_eq!(result, "b:closed>open,closed>open:false");
}

#[test]
fn details_toggle_group_and_click_emit_separate_queued_events() {
    let mut e = engine_with("<details id='a' name='g' open><summary>A</summary></details><details id='b' name='g'><summary id='s'>B</summary></details>");
    e.pump_timers_until_quiet(10).unwrap();
    e.eval("var events=[], a=document.getElementById('a'), b=document.getElementById('b'); a.ontoggle=function(e){events.push('a:'+e.oldState+'>'+e.newState)}; b.ontoggle=function(e){events.push('b:'+e.oldState+'>'+e.newState)}; document.getElementById('s').click();").unwrap();
    e.pump_timers_until_quiet(10).unwrap();
    let result = e.eval("events.join(',')").unwrap().to_string(&mut e.ctx).unwrap().to_std_string_escaped();
    assert_eq!(result, "b:closed>open,a:open>closed");
}

#[test]
fn canceled_summary_click_does_not_toggle() {
    let mut e = engine_with("<details id='d'><summary id='s'>Summary</summary></details>");
    e.eval("var d=document.getElementById('d'), s=document.getElementById('s'), count=0; d.ontoggle=()=>count++; s.addEventListener('click',e=>e.preventDefault()); s.click();").unwrap();
    e.pump_timers_until_quiet(10).unwrap();
    assert_eq!(e.eval("d.open").unwrap().as_boolean(), Some(false));
    assert_eq!(e.eval("count").unwrap().as_number(), Some(0.0));
}

#[test]
fn toggle_listener_can_schedule_a_later_toggle_task() {
    let mut e = engine_with("<details id='d'><summary>S</summary></details>");
    e.eval("var d=document.getElementById('d'), count=0; d.ontoggle=function(){count++; if(count===1)d.open=false}; d.open=true; d.open=true;").unwrap();
    assert_eq!(e.pump_timers().unwrap(), 1);
    assert_eq!(e.eval("count").unwrap().as_number(), Some(1.0));
    assert_eq!(e.pump_timers().unwrap(), 1);
    assert_eq!(e.eval("count").unwrap().as_number(), Some(2.0));
    assert_eq!(e.pump_timers().unwrap(), 0);
}

#[test]
fn parser_initial_open_queues_toggle_for_html_and_xhtml() {
    let html = donnatella_html::parse("<details id='d' open><summary>x</summary></details>");
    let xhtml = donnatella_xml::parse("<html xmlns='http://www.w3.org/1999/xhtml'><body><details id='d' open='open'><summary>x</summary></details></body></html>").unwrap();
    for doc in [html, xhtml] {
        let mut engine = JsEngine::new(doc).unwrap();
        engine.eval("var d=document.getElementById('d'), seen=''; d.ontoggle=e=>seen=e.oldState+'>'+e.newState;").unwrap();
        assert_eq!(engine.pump_timers().unwrap(), 1);
        let seen = engine.eval("seen").unwrap().to_string(&mut engine.ctx).unwrap().to_std_string_escaped();
        assert_eq!(seen, "closed>open");
    }
}

#[test]
fn style_properties_read_and_write_the_style_attribute() {
    let mut e = engine_with("<html><body><p id='p' style='color: red; background: url(\"a;b.png\")'></p></body></html>");
    e.eval(
        "var s = document.getElementById('p').style;
         s.width = '10px'; s.marginLeft = '2px'; s['margin-top'] = '3px'; s.width = '20px';
         s.color = ''; s.height = '1px; display: none';
         document.title = s.width + ' ' + s.marginTop + ' ' + s.height + '|';",
    )
    .unwrap();
    let doc = e.host.doc.borrow();
    let p = doc.get_element_by_id("p").unwrap();
    assert_eq!(
        doc.get_attribute(p, "style"),
        Some("background: url(\"a;b.png\"); margin-left: 2px; margin-top: 3px; width: 20px")
    );
}

#[test]
fn elements_keep_identity_and_list_their_attributes() {
    let mut e = engine_with("<html><body><p id='p' data-a='1'></p></body></html>");
    let v = e
        .eval(
            "document.getElementById('p').mark = 'kept';
             var p = document.querySelector('p');
             p.mark + ' ' + (p === document.getElementById('p')) + ' ' +
             Array.prototype.map.call(p.attributes, function (a) { return a.name + '=' + a.value }).join(',') +
             ' ' + 'abcd'.substr(1, 2)",
        )
        .unwrap();
    assert_eq!(v.to_string(&mut e.ctx).unwrap().to_std_string_escaped(), "kept true id=p,data-a=1 bc");
}

#[test]
fn scripts_measure_the_laid_out_page() {
    let mut e = engine_with(
        "<html><head><style>body { margin: 0 } #a { width: 100px; height: 50px; padding: 10px; border: 5px solid; margin: 7px }</style></head><body><div id='a'></div><div id='b'></div></body></html>",
    );
    e.set_viewport(600.0, Some(400.0));
    let mut read = |script: &str| {
        let v = e.eval(script).unwrap();
        v.to_string(&mut e.ctx).unwrap().to_std_string_escaped()
    };
    read("var a = document.getElementById('a'), b = document.getElementById('b')");
    assert_eq!(read("[a.offsetWidth, a.offsetHeight, a.clientWidth, a.clientLeft, a.clientTop, a.offsetLeft, b.offsetWidth]"), "130,80,120,5,5,7,600");
    assert_eq!(read("var s = getComputedStyle(a); [s.width, s.getPropertyValue('padding-left'), s.display]"), "100px,10px,block");
    assert_eq!(read("[window.innerWidth, innerHeight, document.documentElement.clientWidth]"), "600,400,600");
    assert_eq!(read("a.style.width = '200px'; a.getBoundingClientRect().width"), "230");
    assert_eq!(read("a.style.display = 'none'; [a.offsetWidth, a.clientLeft, a.clientTop, a.getClientRects().length]"), "0,0,0,0");
}

#[test]
fn remote_pages_cannot_load_local_files() {
    for (page, allowed) in [("https://example.org/", false), ("file:///srv/page.html", true)] {
        let mut doc = donnatella_html::parse(
            "<head><link rel='stylesheet' href='file:///etc/sheet.css'></head><body><div id='d'></div><script src='file:///etc/script.js'></script></body>",
        );
        doc.url = Some(page.to_string());
        let loader = |url: &str| {
            Some(if url.ends_with(".css") { b"div { width: 7px }".to_vec() } else { b"var ran = true".to_vec() })
        };
        let mut e = JsEngine::with_loader(doc, Some(Rc::new(loader))).unwrap();
        e.run_document_scripts().unwrap();
        let v = e
            .eval("(typeof ran) + ' ' + (document.getElementById('d').offsetWidth === 7)")
            .unwrap();
        let expected = if allowed { "boolean true" } else { "undefined false" };
        assert_eq!(v.to_string(&mut e.ctx).unwrap().to_std_string_escaped(), expected, "{page}");
    }
}

#[test]
fn remote_pages_cannot_navigate_to_local_files() {
    for (page, target, allowed) in [
        ("https://example.org/", "file:///etc/passwd", false),
        ("https://example.org/", " FILE:///etc/passwd", false),
        ("https://example.org/", "https://example.org/next", true),
        ("file:///srv/page.html", "file:///srv/next.html", true),
    ] {
        let mut doc = donnatella_html::parse("<body></body>");
        doc.url = Some(page.to_string());
        let mut e = JsEngine::new(doc).unwrap();
        for script in [format!("location.href = '{target}'"), format!("location.assign('{target}')")] {
            e.eval(&script).unwrap();
            assert_eq!(e.take_navigation().is_some(), allowed, "{page} -> {target}");
        }
    }
}

#[test]
fn toggle_event_constructor_and_trusted_details_metadata() {
    let mut e = engine_with("<details id=d open><summary>S</summary></details><div id=source></div>");
    e.eval("var d=document.getElementById('d'), source=document.getElementById('source'), saved; d.addEventListener('toggle', e=>saved=e, {once:true});").unwrap();
    e.pump_timers_until_quiet(10).unwrap();
    let ok = e.eval("saved instanceof ToggleEvent && saved instanceof Event && saved.isTrusted === true && saved.oldState === 'closed' && saved.newState === 'open' && saved.source === null && saved.target === d && saved.currentTarget === null && saved.eventPhase === 0 && !saved.bubbles && !saved.cancelable && !saved.composed && !saved.defaultPrevented").unwrap();
    assert_eq!(ok.as_boolean(), Some(true));
    let ok = e.eval("var synthetic = new ToggleEvent('custom', {oldState:'before',newState:'after',source:source,bubbles:true,cancelable:true,composed:true}); synthetic instanceof ToggleEvent && synthetic instanceof Event && !synthetic.isTrusted && synthetic.source===source && synthetic.oldState==='before' && synthetic.newState==='after' && synthetic.bubbles && synthetic.cancelable && synthetic.composed").unwrap();
    assert_eq!(ok.as_boolean(), Some(true));
    assert_eq!(e.eval("new ToggleEvent('x').oldState === '' && new ToggleEvent('x').source === null").unwrap().as_boolean(), Some(true));
    assert_eq!(e.eval("Object.getPrototypeOf(ToggleEvent.prototype) === Event.prototype && typeof Object.getOwnPropertyDescriptor(ToggleEvent.prototype,'source').get === 'function' && Object.prototype.toString.call(synthetic) === '[object ToggleEvent]'").unwrap().as_boolean(), Some(true));
    assert_eq!(e.eval("try {Object.defineProperty(saved,'isTrusted',{value:false}); false} catch(e) {true}").unwrap().as_boolean(), Some(true));
    assert_eq!(e.eval("saved.preventDefault(); !saved.defaultPrevented && Object.getOwnPropertyDescriptor(saved,'isTrusted').configurable === false").unwrap().as_boolean(), Some(true));
}

#[test]
fn toggle_once_listener_runs_only_on_first_task_and_can_rearm() {
    let mut e = engine_with("<details id=d></details>");
    e.eval("var d=document.getElementById('d'), calls=0; function f(){calls++}; d.addEventListener('toggle',f,{once:true}); d.open=true").unwrap();
    e.pump_timers_until_quiet(10).unwrap();
    e.eval("d.open=false").unwrap();
    e.pump_timers_until_quiet(10).unwrap();
    assert_eq!(e.eval("calls").unwrap().as_number(), Some(1.0));
    e.eval("d.addEventListener('toggle',f,{once:true}); d.open=true").unwrap();
    e.pump_timers_until_quiet(10).unwrap();
    assert_eq!(e.eval("calls").unwrap().as_number(), Some(2.0));
}

#[test]
fn script_created_toggle_event_dispatch_is_untrusted_and_cancelable() {
    let mut e = engine_with("<details id=d></details>");
    let result = e.eval("var d=document.getElementById('d'), targetOK=false, trust=true; d.addEventListener('toggle', function(e){targetOK=e.target===d && e.currentTarget===d && e.eventPhase===2; trust=e.isTrusted; e.preventDefault()}); var ev=new ToggleEvent('toggle',{cancelable:true,oldState:'a',newState:'b'}); var dispatched=d.dispatchEvent(ev); targetOK && trust===false && dispatched===false && ev.defaultPrevented && ev.currentTarget===null && ev.eventPhase===0").unwrap();
    assert_eq!(result.as_boolean(), Some(true));
}

#[test]
fn redispatching_a_trusted_toggle_event_clears_its_trust() {
    let mut e = engine_with("<details id=d open></details>");
    e.eval("var d=document.getElementById('d'), saved, trusts=[]; d.addEventListener('toggle',e=>{saved=e;trusts.push(e.isTrusted)},{once:true});").unwrap();
    e.pump_timers_until_quiet(10).unwrap();
    let ok = e.eval("d.addEventListener('toggle',e=>trusts.push(e.isTrusted),{once:true}); d.dispatchEvent(saved); trusts.join(',')==='true,false' && saved.isTrusted===false").unwrap();
    assert_eq!(ok.as_boolean(), Some(true));
}

#[test]
fn toggle_event_source_must_be_an_element_or_null() {
    let mut e = engine_with("<div id='x'></div>");
    let ok = e.eval("var x=document.getElementById('x'); var e=new ToggleEvent('toggle',{source:x}); var rejects; try {new ToggleEvent('toggle',{source:{}}); rejects=false} catch(error){rejects=error instanceof TypeError}; e.source===x && new ToggleEvent('toggle',{source:null}).source===null && rejects").unwrap();
    assert_eq!(ok.as_boolean(), Some(true));
}

#[test]
fn redispatch_during_listener_cannot_change_trust_or_phase() {
    let mut e = engine_with("<details id=d open></details>");
    e.eval("var d=document.getElementById('d'), ok=false; d.addEventListener('toggle',e=>{try { d.dispatchEvent(e) } catch(err) {ok=e.isTrusted && e.eventPhase===2 && e.currentTarget===d}});").unwrap();
    e.pump_timers_until_quiet(10).unwrap();
    assert_eq!(e.eval("ok").unwrap().as_boolean(), Some(true));
}

// WPT toggleEvent.html: detached, display:none and coalesced state changes.
#[test]
fn wpt_details_toggle_hidden_detached_and_coalesced() {
    let mut e = engine_with("<details id=hidden style='display:none'></details><details id=coalesced></details>");
    e.eval("var seen=[], hidden=document.getElementById('hidden'), c=document.getElementById('coalesced'), detached=document.createElement('details'); for (let item of [hidden,c,detached]) item.ontoggle=ev=>seen.push([ev.target===item,ev.oldState,ev.newState,ev.isTrusted,Object.getPrototypeOf(ev)===ToggleEvent.prototype].join(':')); hidden.open=true; c.open=true; c.open=false; detached.open=true;").unwrap();
    e.pump_timers_until_quiet(10).unwrap();
    let seen = e.eval("seen.join(',')").unwrap().to_string(&mut e.ctx).unwrap().to_std_string_escaped();
    assert_eq!(seen, "true:closed:open:true:true,true:closed:closed:true:true,true:closed:open:true:true");
}

// WPT details-toggle-source.html: .open and summary.click() have null source.
#[test]
fn wpt_details_toggle_source_is_null_for_property_and_summary_click() {
    let mut e = engine_with("<details id=d><summary id=s>S</summary></details>");
    e.eval("var d=document.getElementById('d'), s=document.getElementById('s'), sources=[]; d.addEventListener('toggle',e=>sources.push(e.source===null && e.isTrusted)); d.open=true;").unwrap();
    e.pump_timers_until_quiet(10).unwrap();
    e.eval("s.click()").unwrap();
    e.pump_timers_until_quiet(10).unwrap();
    assert_eq!(e.eval("sources.join(',')==='true,true'").unwrap().as_boolean(), Some(true));
}

#[test]
fn directionality_and_dir_reflection_follow_dom_mutations() {
    let mut e = engine_with("<div id='root' dir='auto'><span id='text'>English</span></div><input id='input'>");
    let value = e.eval(r#"(() => {
        const root = document.getElementById('root');
        const text = document.getElementById('text');
        const input = document.getElementById('input');
        if (!root.matches(':dir(ltr)') || root.dir !== 'auto') return false;
        text.textContent = 'אב';
        if (!root.matches(':dir(rtl)')) return false;
        input.dir = 'AUTO'; input.value = 'אב';
        if (input.dir !== 'auto' || !input.matches(':dir(rtl)')) return false;
        input.dir = 'invalid';
        if (input.dir !== '' || !input.matches(':dir(ltr)')) return false;
        for (const type of ['hidden', 'text', 'search', 'tel', 'url', 'email', 'password', 'submit', 'reset', 'button']) {
            const field = document.createElement('input');
            field.type = type; field.dir = 'auto'; field.value = 'אב';
            if (!field.matches(':dir(rtl)')) return false;
        }
        for (const type of ['date', 'month', 'week', 'time', 'datetime-local', 'number', 'range', 'color', 'checkbox', 'radio', 'image']) {
            const field = document.createElement('input');
            field.type = type; field.dir = 'auto'; field.value = 'אב';
            if (!field.matches(':dir(ltr)')) return false;
        }
        return true;
    })()"#).unwrap();
    assert_eq!(value.as_boolean(), Some(true));
}


#[test]
fn sandboxed_local_embedded_runtime_restricts_its_script_loader() {
    let mut doc = donnatella_html::parse(
        "<base href='file:///private/'><script src=private.js></script>",
    );
    doc.set_url(Some("file:///fixtures/sandbox.html".into()));
    let mut engine = donnatella_js::JsEngine::for_embedded_document(
        doc, Some(Rc::new(|url| panic!("opaque sandbox attempted to load {url}"))), true,
    ).unwrap();

    engine.run_document_scripts().unwrap();
    assert!(engine.eval(
        "origin === 'null' && window === parent && window === top &&
         document.cookie === '' && localStorage.getItem('value') === null",
    ).unwrap().to_boolean());
}

#[test]
fn module_script_imports_and_import_meta() {
    let mut doc = donnatella_html::parse(
        "<html><body><script type='module' src='/main.js'></script></body></html>",
    );
    doc.url = Some("https://example.test/page.html".into());
    let mut e = JsEngine::with_loader(
        doc,
        Some(Rc::new(|url| match url {
            "https://example.test/main.js" => Some(
                b"import { val } from './dep.js'; globalThis.result = val + '|' + import.meta.url;".to_vec(),
            ),
            "https://example.test/dep.js" => Some(b"export const val = 42;".to_vec()),
            other => panic!("unexpected module fetch {other}"),
        })),
    )
    .unwrap();
    e.run_document_scripts().unwrap();
    let v = e.eval("globalThis.result").unwrap();
    assert_eq!(
        v.to_string(&mut e.ctx).unwrap().to_std_string_escaped(),
        "42|https://example.test/main.js"
    );
}

#[test]
fn inline_module_script_resolves_against_document_url() {
    let mut doc = donnatella_html::parse(
        "<html><body><script type='module'>import { val } from './dep.js'; globalThis.result = val;</script></body></html>",
    );
    doc.url = Some("https://example.test/sub/page.html".into());
    let mut e = JsEngine::with_loader(
        doc,
        Some(Rc::new(|url| match url {
            "https://example.test/sub/dep.js" => Some(b"export const val = 'inline-ok';".to_vec()),
            other => panic!("unexpected module fetch {other}"),
        })),
    )
    .unwrap();
    e.run_document_scripts().unwrap();
    let v = e.eval("globalThis.result").unwrap();
    assert_eq!(
        v.to_string(&mut e.ctx).unwrap().to_std_string_escaped(),
        "inline-ok"
    );
}

#[test]
fn module_load_failure_is_reported_not_fatal() {
    let mut doc = donnatella_html::parse(
        "<html><body><script type='module' src='/missing.js'></script><script>globalThis.after = 1;</script></body></html>",
    );
    doc.url = Some("https://example.test/page.html".into());
    let mut e = JsEngine::with_loader(doc, Some(Rc::new(|_url| None))).unwrap();
    // the failing module must not stop the following classic script
    e.run_document_scripts().unwrap();
    let v = e.eval("globalThis.after").unwrap();
    assert_eq!(v.to_string(&mut e.ctx).unwrap().to_std_string_escaped(), "1");
}

#[test]
fn match_media_evaluates_against_the_viewport() {
    let mut e = engine_with("<html><body></body></html>");
    e.set_viewport(800.0, Some(600.0));
    let mut read = |script: &str| {
        let v = e.eval(script).unwrap();
        v.to_string(&mut e.ctx).unwrap().to_std_string_escaped()
    };
    assert_eq!(read("matchMedia('(min-width: 500px)').matches"), "true");
    assert_eq!(read("matchMedia('(max-width: 500px)').matches"), "false");
    assert_eq!(read("matchMedia('(min-width: 500px)').media"), "(min-width: 500px)");
    assert_eq!(read("typeof matchMedia('all').addEventListener"), "function");
}

#[test]
fn match_media_change_fires_on_viewport_resize() {
    let mut e = engine_with("<html><body></body></html>");
    e.set_viewport(800.0, Some(600.0));
    e.eval(
        "var mql = matchMedia('(min-width: 500px)'); var changes = [];\
         mql.addEventListener('change', function (ev) { changes.push(ev.matches); });",
    )
    .unwrap();
    // no change yet: nothing fires while the query still matches
    e.pump_timers().unwrap();
    assert_eq!(e.eval("changes.length").unwrap().to_string(&mut e.ctx).unwrap().to_std_string_escaped(), "0");
    e.set_viewport(400.0, Some(600.0));
    e.pump_timers().unwrap();
    let v = e.eval("changes.join(',') + '|' + mql.matches").unwrap();
    assert_eq!(v.to_string(&mut e.ctx).unwrap().to_std_string_escaped(), "false|false");
    // legacy addListener + onchange handler also fire
    e.eval("mql.addListener(function (ev) { changes.push('legacy:' + ev.matches); });\
            mql.onchange = function (ev) { changes.push('handler:' + ev.matches); };")
        .unwrap();
    e.set_viewport(800.0, Some(600.0));
    e.pump_timers().unwrap();
    let v = e.eval("changes.join(',')").unwrap();
    // the original listener fires again too, then legacy and onchange
    assert_eq!(
        v.to_string(&mut e.ctx).unwrap().to_std_string_escaped(),
        "false,true,legacy:true,handler:true"
    );
}

#[test]
fn intersection_observer_reports_viewport_intersection() {
    let mut e = engine_with(
        "<html><head><style>body { margin: 0 } #near { width: 100px; height: 100px }\
         #far { margin-top: 5000px; width: 100px; height: 100px }</style></head>\
         <body><div id='near'></div><div id='far'></div></body></html>",
    );
    e.set_viewport(800.0, Some(600.0));
    e.eval(
        "var calls = [];\
         var io = new IntersectionObserver(function (entries) {\
           for (var i = 0; i < entries.length; i++) {\
             calls.push(entries[i].target.id + ':' + entries[i].isIntersecting + ':' + entries[i].intersectionRatio);\
           }\
         });\
         io.observe(document.getElementById('near'));\
         io.observe(document.getElementById('far'));",
    )
    .unwrap();
    e.pump_intersection_observers().unwrap();
    let v = e.eval("calls.join('|')").unwrap();
    let got = v.to_string(&mut e.ctx).unwrap().to_std_string_escaped();
    assert!(got.contains("near:true:1"), "near should fully intersect: {got}");
    assert!(got.contains("far:false:0"), "far should not intersect: {got}");
    // state unchanged: a second pump delivers nothing new
    e.pump_intersection_observers().unwrap();
    let v = e.eval("calls.length").unwrap();
    assert_eq!(v.to_string(&mut e.ctx).unwrap().to_std_string_escaped(), "2");
}

#[test]
fn intersection_observer_sees_an_empty_element() {
    let mut e = engine_with(
        "<html><head><style>body { margin: 0 } #far { margin-top: 5000px }</style></head>\
         <body><div id='near'></div><div id='far'></div></body></html>",
    );
    e.set_viewport(800.0, Some(600.0));
    e.eval(
        "var calls = [];\
         var io = new IntersectionObserver(function (entries) {\
           entries.forEach(function (entry) { calls.push(entry.target.id + ':' + entry.isIntersecting); });\
         });\
         io.observe(document.getElementById('near'));\
         io.observe(document.getElementById('far'));",
    )
    .unwrap();
    e.pump_intersection_observers().unwrap();
    let v = e.eval("calls.join('|')").unwrap();
    assert_eq!(v.to_string(&mut e.ctx).unwrap().to_std_string_escaped(), "near:true|far:false");
}

#[test]
fn intersection_observer_root_margin_extends_the_root() {
    let mut e = engine_with(
        "<html><head><style>body { margin: 0 } #below { margin-top: 700px; width: 50px; height: 50px }</style></head>\
         <body><div id='below'></div></body></html>",
    );
    e.set_viewport(800.0, Some(600.0));
    e.eval(
        "var calls = [];\
         var io = new IntersectionObserver(function (entries) {\
           calls.push(entries[0].isIntersecting);\
         }, { rootMargin: '200px 0px 200px 0px' });\
         io.observe(document.getElementById('below'));",
    )
    .unwrap();
    e.pump_intersection_observers().unwrap();
    // 700px top is outside the 600px viewport but inside the 200px bottom margin
    let v = e.eval("calls.join(',')").unwrap();
    assert_eq!(v.to_string(&mut e.ctx).unwrap().to_std_string_escaped(), "true");
}

#[test]
fn element_instanceof_walks_the_dom_prototype_chain() {
    let mut e = engine_with(
        "<html><body><div id='d'></div><table id='t'></table><p id='txt'>hi</p></body></html>",
    );
    let mut read = |script: &str| {
        let v = e.eval(script).unwrap();
        v.to_string(&mut e.ctx).unwrap().to_std_string_escaped()
    };
    assert_eq!(read("document.getElementById('d') instanceof HTMLElement"), "true");
    assert_eq!(read("document.getElementById('d') instanceof Element"), "true");
    assert_eq!(read("document.getElementById('d') instanceof Node"), "true");
    assert_eq!(read("document.getElementById('t') instanceof HTMLTableElement"), "true");
    assert_eq!(read("document.getElementById('t') instanceof HTMLElement"), "true");
    assert_eq!(read("document.getElementById('d') instanceof HTMLTableElement"), "false");
    assert_eq!(read("Node.ELEMENT_NODE"), "1");
    assert_eq!(read("Node.DOCUMENT_NODE"), "9");
    assert_eq!(read("typeof HTMLElement"), "function");
    assert_eq!(read("document.getElementById('txt').firstChild instanceof Node"), "true");
    assert_eq!(read("document.getElementById('txt').firstChild instanceof HTMLElement"), "false");
}

#[test]
fn query_selector_all_returns_a_node_list() {
    let mut e = engine_with(
        "<html><body><div id='a'></div><div id='b'></div><p id='c'></p></body></html>",
    );
    let mut read = |script: &str| {
        let v = e.eval(script).unwrap();
        v.to_string(&mut e.ctx).unwrap().to_std_string_escaped()
    };
    assert_eq!(read("typeof NodeList"), "function");
    assert_eq!(read("typeof NodeList.prototype"), "object");
    assert_eq!(read("document.querySelectorAll('div') instanceof NodeList"), "true");
    assert_eq!(read("document.body.childNodes instanceof NodeList"), "true");
    // Array methods keep working (the prototype chains from Array.prototype)
    assert_eq!(read("document.querySelectorAll('div').length"), "2");
    assert_eq!(read("document.querySelectorAll('div').item(1).id"), "b");
    assert_eq!(read("document.querySelectorAll('div').item(9)"), "null");
    assert_eq!(
        read("var n = 0; document.querySelectorAll('div').forEach(function () { n++ }); n"),
        "2"
    );
    assert_eq!(read("Array.isArray(document.querySelectorAll('div'))"), "true");
}

#[test]
fn dom_matrix_parses_transforms_and_supports_instanceof() {
    let mut e = engine_with("<html><body></body></html>");
    let mut read = |script: &str| {
        let v = e.eval(script).unwrap();
        v.to_string(&mut e.ctx).unwrap().to_std_string_escaped()
    };
    assert_eq!(read("typeof DOMMatrix.prototype"), "object");
    assert_eq!(read("var m = new DOMMatrix('matrix(1, 0, 0, 1, 10, 20)'); m instanceof DOMMatrix"), "true");
    assert_eq!(read("m.e"), "10");
    assert_eq!(read("m.f"), "20");
    // m41/m42 are the 2D translation components (column 4, rows 1/2)
    assert_eq!(read("m.m41"), "10");
    assert_eq!(read("m.m42"), "20");
    assert_eq!(read("m.m11"), "1");
    assert_eq!(read("new DOMMatrix('none').isIdentity"), "true");
    assert_eq!(read("new DOMMatrix('translate(5px, 7px)').m41"), "5");
    assert_eq!(read("m.translate(1, 1) instanceof DOMMatrix"), "true");
}

#[test]
fn resize_observer_reports_initial_size_then_changes() {
    let mut e = engine_with(
        "<html><head><style>body { margin: 0 } #box { width: 100px; height: 50px }</style></head>\
         <body><div id='box'></div></body></html>",
    );
    e.eval(
        "var calls = [];\
         var ro = new ResizeObserver(function (entries) {\
           calls.push(entries[0].target.id + ':' + entries[0].contentRect.width + 'x' + entries[0].contentRect.height);\
         });\
         ro.observe(document.getElementById('box'));",
    )
    .unwrap();
    assert_eq!(e.eval("ro instanceof ResizeObserver").unwrap().to_boolean(), true);
    e.pump_resize_observers().unwrap();
    let v = e.eval("calls.join('|')").unwrap();
    assert_eq!(v.to_string(&mut e.ctx).unwrap().to_std_string_escaped(), "box:100x50");
    // No size change: a second pump delivers nothing new
    e.pump_resize_observers().unwrap();
    let v = e.eval("calls.length").unwrap();
    assert_eq!(v.to_string(&mut e.ctx).unwrap().to_std_string_escaped(), "1");
}

#[test]
fn custom_events_dispatch_to_listeners_with_targets() {
    let mut e = engine_with("<html><body><div id='d'></div></body></html>");
    let mut read = |script: &str| {
        let v = e.eval(script).unwrap();
        v.to_string(&mut e.ctx).unwrap().to_std_string_escaped()
    };
    assert_eq!(read("var ev = new Event('resize', { cancelable: true }); ev instanceof Event"), "true");
    assert_eq!(
        read("var ce = new CustomEvent('zoom', { detail: { z: 2 } }); ce instanceof CustomEvent"),
        "true"
    );
    assert_eq!(read("ce instanceof Event"), "true");
    assert_eq!(read("ce.detail.z"), "2");
    assert_eq!(
        read("var got = null; window.addEventListener('resize', function (e) { got = e.type }); window.dispatchEvent(ev); got"),
        "resize"
    );
    assert_eq!(read("ev.target === window"), "true");
    assert_eq!(
        read("var got2 = null; document.addEventListener('zoom', function (e) { got2 = e.detail.z }); document.dispatchEvent(ce); got2"),
        "2"
    );
    assert_eq!(read("ce.target === document"), "true");
    assert_eq!(
        read("var got3 = null; document.getElementById('d').addEventListener('zoom', function (e) { got3 = e.target.id }); document.getElementById('d').dispatchEvent(ce); got3"),
        "d"
    );
    // dispatchEvent returns false when a cancelable event is prevented
    assert_eq!(
        read("var e2 = new Event('resize', { cancelable: true }); window.addEventListener('resize', function (e) { e.preventDefault() }); window.dispatchEvent(e2)"),
        "false"
    );
}

#[test]
fn active_element_tracks_focus_and_blur() {
    let mut e = engine_with("<html><body><div id='d' tabindex='0'></div></body></html>");
    let mut read = |script: &str| {
        let v = e.eval(script).unwrap();
        v.to_string(&mut e.ctx).unwrap().to_std_string_escaped()
    };
    // With nothing focused, browsers report <body>
    assert_eq!(read("document.activeElement.tagName"), "BODY");
    assert_eq!(read("document.hasFocus()"), "true");
    assert_eq!(
        read("document.getElementById('d').focus(); document.activeElement.id"),
        "d"
    );
    assert_eq!(
        read("document.getElementById('d').blur(); document.activeElement.tagName"),
        "BODY"
    );
}

#[test]
fn load_runs_window_onload_or_the_body_attribute() {
    for (html, expected) in [
        ("<script>var ran = ''; window.onload = function (e) { ran += e.type + (this === window) }</script>", "loadtrue"),
        ("<script>var ran = ''; function onload() { ran += 'declared' }</script>", "declared"),
        ("<script>var ran = ''</script><body onload=\"ran += 'body'\">", "body"),
        ("<script>var ran = ''; window.onload = () => ran += 'script'</script><body onload=\"ran += 'body'\">", "script"),
    ] {
        let mut engine = donnatella_js::JsEngine::new(donnatella_html::parse(html)).unwrap();
        engine.run_document_scripts().unwrap();
        engine.dispatch_event(donnatella_dom::DOCUMENT_NODE, "load").unwrap();
        let ran = engine.eval("ran").unwrap();
        assert_eq!(ran.as_string().unwrap().to_std_string_escaped(), expected, "{html}");
    }
}

#[test]
fn form_reset_dispatches_a_trusted_event_even_on_a_detached_form() {
    let mut e = engine_with("<!doctype html><main></main>");
    e.eval(r#"
        const form = document.createElement("form");
        const field = document.createElement("input");
        form.appendChild(field);
        field.defaultValue = "original";
        field.value = "edited";
        let reset;
        form.onreset = event => {
            reset = event;
            event.preventDefault();
        };
        form.reset();
        if (!(reset instanceof Event && reset.isTrusted && reset.bubbles &&
            reset.cancelable && reset.defaultPrevented && !reset.composed && reset.target === form))
            throw Error("wrong reset event");
        if (field.value !== "edited") throw Error("canceled reset changed the field");

        form.onreset = event => { reset = event; };
        if (!form.dispatchEvent(new Event("reset"))) throw Error("unexpected cancellation");
        if (reset.isTrusted || field.value !== "edited") throw Error("synthetic reset changed the field");
        form.reset();
        if (field.value !== "original") throw Error("reset did not restore the field");
    "#).unwrap();
}

#[test]
fn data_transfer_file_list_updates_assigned_inputs_until_reset() {
    let mut engine = engine_with("<form id='form'><input id='input' type='file' required></form>");
    let result = engine.eval(r#"
        const input = document.getElementById('input');
        const form = document.getElementById('form');
        const transfer = new DataTransfer();
        const files = transfer.files;
        input.files = files;
        if (form.checkValidity() || input.files !== files) throw Error('initial empty list');

        const file = new File(['payload'], 'test.txt', {type: 'text/plain'});
        const item = transfer.items.add(file);
        if (!form.checkValidity() || files.item(0) !== file ||
            input.files !== files || item.getAsFile() !== file)
            throw Error('live selection after adding a file');

        form.reset();
        transfer.items.remove(0);
        transfer.items.add(file);
        !form.checkValidity() && input.files.length === 0 && files.length === 1 &&
            item.kind === '' && item.getAsFile() === null
    "#).unwrap();
    assert!(result.to_boolean());
}

#[test]
fn data_transfer_get_as_string_queues_the_current_value() {
    let mut engine = engine_with("");
    let result = engine.eval(r#"
        const transfer = new DataTransfer();
        const item = transfer.items.add('original', 'text/plain');
        let received;
        item.getAsString(value => { received = value; });
        transfer.setData('text/plain', 'replacement');
        received === undefined
    "#).unwrap();
    assert!(result.to_boolean());
    engine.pump_timers_until_quiet(10).unwrap();
    assert!(engine.eval("received === 'original'").unwrap().to_boolean());
}

#[test]
fn input_pattern_validation_updates_with_the_attribute_and_value() {
    let mut engine = engine_with(r#"
        <form id="form">
          <input id="text" value="ff">
          <input id="email" type="email" multiple value="two@local.test, three@local.test">
          <input id="number" type="number" value="3" pattern="four">
        </form>
    "#);
    let result = engine.eval(r#"
        const form = document.getElementById('form');
        const text = document.getElementById('text');
        const email = document.getElementById('email');
        const state = text.validity;
        let invalid = 0;
        text.addEventListener('invalid', () => { invalid++; });

        if (Object.hasOwn(text, "pattern") || Object.hasOwn(text, "validity") || state !== text.validity)
            throw Error("HTMLInputElement prototype and stable validity state");
        if (text.pattern !== '' || !form.checkValidity()) throw Error('missing pattern');
        text.pattern = '[\\p{ASCII_Hex_Digit}--[Ff]]+';
        if (!state.patternMismatch || !text.matches(':invalid') || form.checkValidity() ||
            invalid !== 1 || !text.validationMessage) throw Error('Unicode sets and validation');

        text.value = 'a2';
        if (state.patternMismatch || !text.matches(':valid') || !form.checkValidity())
            throw Error('updated value');
        text.pattern = 'a)(b';
        if (state.patternMismatch) throw Error('standalone invalid pattern');
        text.pattern = '';
        if (!state.patternMismatch) throw Error('empty pattern with nonempty value');
        text.value = '';
        if (state.patternMismatch) throw Error('empty optional value');
        text.removeAttribute('pattern');

        email.pattern = '[a-z]+@local\\.test';
        if (email.validity.patternMismatch) throw Error('matching multiple addresses');
        email.value = 'two@local.test,three@other.test';
        email.validity.patternMismatch && !email.validity.typeMismatch && !form.checkValidity()
    "#).unwrap();
    assert!(result.to_boolean());
}

#[test]
fn dialog_beforetoggle_is_synchronous_and_toggle_is_coalesced() {
    let mut engine = engine_with("<dialog id='dialog'></dialog>");
    let result = engine.eval(r#"
        const dialog = document.getElementById('dialog');
        const events = [];
        dialog.onbeforetoggle = event => {
            if (!(event instanceof ToggleEvent) || !event.isTrusted ||
                event.bubbles || event.target !== dialog || event.source !== null)
                throw Error('beforetoggle event properties');
            events.push([event.oldState, event.newState, event.cancelable, dialog.open].join(':'));
            if (events.length === 1 || event.newState === 'closed') event.preventDefault();
        };
        dialog.ontoggle = event => {
            events.push([event.type, event.oldState, event.newState, dialog.open].join(':'));
        };
        dialog.onclose = () => events.push('close:' + dialog.returnValue);
        dialog.showModal();
        if (dialog.open || events.length !== 1) throw Error('canceled open');
        dialog.showModal();
        if (!dialog.open || !dialog.matches(':modal')) throw Error('opened modal');
        dialog.close('accepted');
        !dialog.open && events.join(',') ===
            'closed:open:true:false,closed:open:true:false,open:closed:false:true'
    "#).unwrap();
    assert!(result.to_boolean());
    engine.pump_timers_until_quiet(10).unwrap();
    assert!(engine.eval(
        "events.slice(3).join(',') === 'toggle:closed:closed:false,close:accepted'",
    ).unwrap().to_boolean());
}

#[test]
fn dialog_show_rechecks_state_and_connection_after_beforetoggle() {
    let mut engine = engine_with("<dialog id='reentrant'></dialog><dialog id='removed'></dialog>");
    let result = engine.eval(r#"
        const reentrant = document.getElementById('reentrant');
        reentrant.addEventListener('beforetoggle', () => reentrant.show(), {once: true});
        reentrant.showModal();
        if (!reentrant.open || reentrant.matches(':modal'))
            throw Error('inner call changed the open state');
        const removed = document.getElementById('removed');
        removed.onbeforetoggle = () => removed.remove();
        removed.showModal();
        !removed.open && !removed.matches(':modal') && removed.parentNode === null
    "#).unwrap();
    assert!(result.to_boolean());
}

#[test]
fn opening_dialogs_dismisses_popovers_above_their_ancestor() {
    let mut engine = engine_with(r#"
        <div id=parent popover=auto>
            <button id=prior>Prior focus</button>
            <div id=child popover=auto>Child popover</div>
        </div>
        <div id=manual popover=manual>Manual popover</div>
        <dialog id=dialog><button id=inside autofocus>Dialog focus</button></dialog>
    "#);
    engine.eval(r#"
        const parent = document.getElementById('parent');
        const child = document.getElementById('child');
        const manual = document.getElementById('manual');
        const dialog = document.getElementById('dialog');
        const prior = document.getElementById('prior');
        const inside = document.getElementById('inside');
        const open = p => p.matches(':popover-open');
        const events = [];
        for (const node of [parent, child, manual, dialog])
            node.addEventListener('beforetoggle', event => events.push(node.id + ':' + event.newState));
        for (const method of ['show', 'showModal']) {
            for (const nested of [false, true]) {
                (nested ? parent : document.body).append(dialog);
                parent.showPopover();
                child.showPopover();
                manual.showPopover();
                prior.focus();
                events.length = 0;
                dialog[method]();
                if (!dialog.open || dialog.matches(':modal') !== (method === 'showModal') ||
                    open(parent) !== nested || open(child) || !open(manual) ||
                    document.activeElement !== inside)
                    throw Error(method + ': wrong dialog, popover, or focus state');
                if (events.join(',') !== 'dialog:open,child:closed' + (nested ? '' : ',parent:closed'))
                    throw Error(method + ': wrong event order ' + events);
                dialog.close();
                if (nested && document.activeElement !== prior)
                    throw Error(method + ': focus was not restored to the ancestor popover');
            }
        }

        dialog.popover = 'manual';
        dialog.addEventListener('beforetoggle', () => dialog.showPopover(), {once: true});
        dialog.showModal();
        if (dialog.open || dialog.matches(':modal') || !open(dialog))
            throw Error('reentrant showPopover did not supersede showModal');
    "#).unwrap();
}

#[test]
fn computed_logical_size_and_margin_follow_the_physical_box() {
    let mut engine = engine_with(r#"
        <style>#box { direction: rtl; inline-size: 70px; block-size: 30px; margin-inline: 8px 2px;
                      max-inline-size: 8em; min-block-size: 15px }</style>
        <div id="box"></div>
    "#);
    let result = engine.eval(r#"
        const box = getComputedStyle(document.getElementById('box'));
        box.inlineSize === '70px' && box.getPropertyValue('block-size') === '30px' &&
            box.marginInlineStart === '8px' && box.marginRight === '8px' && box.marginInline === '8px 2px' &&
            box.maxInlineSize === '128px' && box.minBlockSize === box.minHeight && box.minHeight === '15px'
    "#).unwrap();
    assert!(result.to_boolean());
}

#[test]
fn numeric_step_mismatch_uses_markup_base_and_live_value() {
    let mut engine = engine_with(r#"
        <form id="form"><input id="number" type="number" value="1" step="2" required></form>
        <input id="week" type="week" step="2">
        <input id="time" type="time">
        <input id="range" type="range" min="0" max="1" step=".1">
    "#);
    let result = engine.eval(r#"
        const form = document.getElementById('form');
        const number = document.getElementById('number');
        const week = document.getElementById('week');
        const time = document.getElementById('time');
        const range = document.getElementById('range');
        let invalid = 0;
        number.addEventListener('invalid', () => ++invalid);
        number.value = '2';
        if (!number.validity.stepMismatch || !number.matches(':invalid') ||
            form.checkValidity() || invalid !== 1 || number.defaultValue !== '1')
            throw Error('markup base or validation');
        number.defaultValue = '0';
        if (number.value !== '2' || !form.checkValidity()) throw Error('live default change');
        number.min = '1';
        if (!number.validity.stepMismatch) throw Error('min takes precedence');
        number.step = 'AnY';
        if (number.validity.stepMismatch) throw Error('any');
        form.reset();
        if (number.value !== '0') throw Error('reset');

        week.value = '1970-W03';
        if (week.validity.stepMismatch) throw Error('week epoch');
        week.value = '1970-W04';
        if (!week.validity.stepMismatch) throw Error('alternate weeks');
        time.value = '00:00:59';
        if (!time.validity.stepMismatch) throw Error('default minute step');
        time.step = '59.0s';
        if (time.validity.stepMismatch) throw Error('parse attribute number prefix');

        range.value = '.35';
        if (range.value !== '0.4' || range.validity.stepMismatch) throw Error('round tie toward positive infinity');
        range.step = 'any';
        if (range.value !== '0.4') throw Error('snapped value persists');
        range.value = '2';
        if (range.value !== '1') throw Error('range clamps');
        range.value = 'invalid';
        range.value === '0.5' && !range.validity.stepMismatch
    "#).unwrap();
    assert!(result.to_boolean());
}

#[test]
fn numeric_stepping_keeps_form_defaults_and_does_not_dispatch_edit_events() {
    let mut engine = engine_with(r#"
        <form id="form"><input id="number" type="number" value=".1" step=".2" max=".8"></form>
        <input id="date" type="date" value="2024-02-29">
        <input id="text">
    "#);
    let result = engine.eval(r#"
        const form = document.getElementById('form');
        const number = document.getElementById('number');
        const date = document.getElementById('date');
        const text = document.getElementById('text');
        let edits = 0;
        number.oninput = number.onchange = () => ++edits;
        number.valueAsNumber = 0.2;
        number.stepUp();
        if (number.value !== '0.3') throw Error('realign upward');
        number.stepUp(10);
        if (number.valueAsNumber !== 0.7) throw Error('clamp to an aligned maximum');
        number.stepDown(2);
        if (number.value !== '0.3' || number.defaultValue !== '.1' || edits !== 0)
            throw Error('step count, default value, or edit events');
        form.reset();
        if (number.value !== '.1') throw Error('reset');
        number.valueAsNumber = NaN;
        if (number.value !== '' || !Number.isNaN(number.valueAsNumber))
            throw Error('clear with NaN');

        function expectException(name, run) {
            try { run(); } catch (e) { if (e.name === name) return; throw e; }
            throw Error('Expected ' + name);
        }
        number.step = 'any';
        expectException('InvalidStateError', () => number.stepUp());
        expectException('InvalidStateError', () => { text.valueAsNumber = 1; });
        expectException('TypeError', () => { number.valueAsNumber = Infinity; });
        expectException('TypeError', () => HTMLInputElement.prototype.stepUp.call(form));
        date.stepUp();
        if (date.value !== '2024-03-01' || date.valueAsNumber !== Date.UTC(2024, 2, 1))
            throw Error('UTC date conversion across leap day');
        Number.isNaN(text.valueAsNumber)
    "#).unwrap();
    assert!(result.to_boolean());
}

#[test]
fn input_date_value_uses_utc_and_the_date_internal_slot() {
    let mut engine = engine_with(r#"
        <form id="form">
            <input id="week" type="week" value="2024-W01">
            <input id="month" type="month">
            <input id="time" type="time">
        </form>
    "#);
    let result = engine.eval(r#"
        const form = document.getElementById('form');
        const week = document.getElementById('week');
        const month = document.getElementById('month');
        const time = document.getElementById('time');
        const NativeDate = Date;
        const original = new NativeDate('2021-01-02T23:59:10.120Z');
        original.getTime = () => { throw Error('getTime override was called'); };
        Date = () => { throw Error('global Date override was called'); };
        week.valueAsDate = month.valueAsDate = time.valueAsDate = original;
        if (week.value !== '2020-W53' || week.valueAsDate.toISOString() !== '2020-12-28T00:00:00.000Z')
            throw Error('ISO week and UTC Monday');
        if (month.value !== '2021-01' || month.valueAsDate.toISOString() !== '2021-01-01T00:00:00.000Z')
            throw Error('UTC month and month start');
        if (time.value !== '23:59:10.12' || time.valueAsDate.toISOString() !== '1970-01-01T23:59:10.120Z')
            throw Error('UTC time and epoch date');
        month.valueAsDate = new NativeDate(NaN);
        if (month.value !== '' || month.valueAsDate !== null) throw Error('invalid Date clears value');
        form.reset();
        Date = NativeDate;
        week.value === '2024-W01' && time.value === ''
    "#).unwrap();
    assert!(result.to_boolean());
}

#[test]
fn show_picker_checks_origin_rendering_and_consumes_native_activation() {
    use std::time::{Duration, Instant};

    let mut engine = engine_with(r#"
        <input id=d type=date><input id=f type=file>
        <input id=r type=date readonly><input id=x type=range readonly>
        <select id=s style="display:none"><option>one</option></select>
    "#);
    engine.eval(r#"
        const [d, f, r, x, s] = ['d', 'f', 'r', 'x', 's'].map(id => document.getElementById(id));
        function expect(name, run) {
            try { run(); } catch (e) { if (e.name === name) return; throw e; }
            throw Error('Expected ' + name);
        }
        expect('NotAllowedError', () => d.showPicker());
        expect('InvalidStateError', () => r.showPicker());
        expect('TypeError', () => d.showPicker.call(s));
        d.addEventListener('click', () => expect('NotAllowedError', () => d.showPicker()));
        d.dispatchEvent(new Event('click'));
    "#).unwrap();
    assert_eq!(engine.take_picker_request(), None);

    engine.notify_user_activation(Instant::now() - Duration::from_secs(6));
    engine.eval("expect('NotAllowedError', () => d.showPicker())").unwrap();
    engine.notify_user_activation(Instant::now());
    engine.eval(r#"
        expect('NotSupportedError', () => s.showPicker());
        if (!navigator.userActivation.isActive) throw Error('hidden select consumed activation');
        d.showPicker();
        if (navigator.userActivation.isActive || !navigator.userActivation.hasBeenActive)
            throw Error('incorrect activation state');
        expect('NotAllowedError', () => d.showPicker());
    "#).unwrap();
    assert_eq!(engine.take_picker_request(), engine.host.doc.borrow().get_element_by_id("d"));

    engine.set_picker_same_origin(false);
    engine.notify_user_activation(Instant::now());
    engine.eval(r#"
        expect('SecurityError', () => d.showPicker());
        expect('SecurityError', () => s.showPicker());
        f.showPicker();
    "#).unwrap();
    assert_eq!(engine.take_picker_request(), engine.host.doc.borrow().get_element_by_id("f"));
    engine.set_picker_same_origin(true);
    engine.notify_user_activation(Instant::now());
    engine.eval("x.showPicker(); expect('NotAllowedError', () => d.showPicker())").unwrap();
    assert_eq!(engine.take_picker_request(), None);
}

#[test]
fn color_input_sanitizes_live_values_and_restores_the_markup_color_on_reset() {
    let mut engine = engine_with("<form id=f><input id=c type=color value=crimson></form>");
    let result = engine.eval(r#"
        const f = document.getElementById('f');
        const c = document.getElementById('c');
        if (c.value !== '#dc143c') throw Error('initial named color');
        c.value = ' #ABC ';
        c.defaultValue = '#010203';
        if (c.value !== '#aabbcc' || c.defaultValue !== '#010203') throw Error('dirty value');
        c.value = '#f☺ab';
        if (c.value !== '#000000') throw Error('invalid color fallback');
        c.alpha = true;
        c.value = '#ffffff08';
        if (c.value !== 'color(srgb 1 1 1 / 0.031373)') throw Error('alpha serialization');
        c.alpha = false;
        if (c.value !== '#ffffff') throw Error('opaque serialization');
        f.reset();
        c.value === '#010203' && c.defaultValue === '#010203'
    "#).unwrap();
    assert!(result.to_boolean());
}

#[test]
fn color_input_converts_profiles_and_resanitizes_dirty_values_on_attribute_changes() {
    let mut engine = engine_with("<input id=c type=color value='#ffffff08'>");
    let result = engine.eval(r#"
        const c = document.getElementById('c');
        c.alpha = true;
        if (c.value !== 'color(srgb 1 1 1 / 0.031373)') throw Error('markup alpha');
        c.colorSpace = 'display-p3';
        c.value = 'color(display-p3 3 none .2 / .6)';
        if (c.value !== 'color(display-p3 3 0 0.2 / 0.6)') throw Error('out-of-gamut P3');
        c.removeAttribute('alpha');
        c.alpha = true;
        if (c.value !== 'color(display-p3 3 0 0.2)') throw Error('dirty alpha restored');
        c.setAttribute('colorspace', 'limited-srgb');
        c.alpha = false;
        c.value = 'color(display-p3 .5 0 0)';
        if (c.value !== '#8c0000') throw Error('P3 to sRGB conversion');
        c.value = 'hsl(150deg 100 53.5)';
        c.value === '#12ff88' && c.defaultValue === '#ffffff08'
    "#).unwrap();
    assert!(result.to_boolean());
}

#[test]
fn select_and_option_values_track_live_selection_and_reset_to_current_markup() {
    let mut engine = engine_with(r#"
        <form id=f><select id=s name=choice>
            <option id=a value=a selected>First</option>
            <option id=b value=b>Second</option>
        </select></form>
    "#);
    let result = engine.eval(r#"
        const [f, s, a, b] = ['f', 's', 'a', 'b'].map(id => document.getElementById(id));
        const selected = s.selectedOptions;
        if (s.selectedIndex !== 0 || selected[0] !== a) throw Error('markup default');
        s.value = 'b';
        if (!b.selected || b.defaultSelected || !a.defaultSelected || a.selected ||
            selected[0] !== b || !b.matches(':checked')) throw Error('live option selectedness');
        s.selectedIndex = -1;
        if (s.value !== '' || selected.length || s.selectedIndex !== -1) throw Error('empty selection');
        const newOption = new Option('Third', 'c', true);
        if (!newOption.defaultSelected || newOption.selected) throw Error('Option constructor');
        s.appendChild(newOption);
        if (s.options[2] !== newOption || newOption.index !== 2 || s.value !== 'a')
            throw Error('option insertion');
        a.defaultSelected = false;
        f.reset();
        if (s.value !== 'c' || selected[0] !== newOption) throw Error('current markup reset');
        s.multiple = true;
        b.selected = true;
        if (selected.length !== 2 || s.value !== 'b') throw Error('multiple selection');
        s.multiple = false;
        if (selected.length !== 1 || selected[0] !== b || newOption.selected)
            throw Error('single selection restored');
        a.selected = true;
        if (s.options.selectedIndex !== 0 || b.selected) throw Error('select an earlier option');
        s.innerHTML = '<option value=first>First</option><option value=last>Last</option>';
        if (s.value !== 'first') throw Error('fragment starts with first option selected');
        s.options.selectedIndex = -1;
        s.options[0].remove();
        s.selectedIndex === 0 && s.value === 'last'
    "#).unwrap();
    assert!(result.to_boolean());
}

#[test]
fn select_collection_mutations_preserve_option_order_and_element_identity() {
    let mut engine = engine_with(r#"
        <select id=s><optgroup id=g><option id=a>A</option><option id=b>B</option></optgroup></select>
    "#);
    let result = engine.eval(r#"
        const [s, g, a, b] = ['s', 'g', 'a', 'b'].map(id => document.getElementById(id));
        const options = s.options;
        if (!(s instanceof HTMLSelectElement) || !(options instanceof HTMLOptionsCollection) ||
            !document.body.contains(s) || s.type !== 'select-one' || s.namedItem('b') !== b)
            throw Error('select wrapper');
        b.selected = true;
        s.add(b, a);
        if (s[0] !== b || s.selectedIndex !== 0 || b.parentNode !== g) throw Error('reorder selected option');
        s.selectedIndex = -1;
        s.add(a, b);
        if (s.selectedIndex !== -1) throw Error('reorder without a selection');
        s.length = 4;
        if (options.length !== 4 || options[2].parentNode !== s || s.value !== 'A') throw Error('length growth');
        const c = new Option('C', 'c');
        options[1] = c;
        if (s.item(1) !== c || c.parentNode !== g || b.parentNode !== null) throw Error('replace in optgroup');
        const d = new Option('D', 'd');
        s[5] = d;
        if (s[5] !== d || s.length !== 6 || s[4].value !== '') throw Error('indexed growth');
        s[1] = null;
        if (c.parentNode !== null || s[0] !== a) throw Error('indexed deletion');
        options.length = 1;
        if (s.length !== 1 || s.firstElementChild !== g) throw Error('length truncation');
        try {
            s.add(c, d);
            throw Error('accepted a detached reference');
        } catch (error) {
            if (!(error instanceof DOMException) || error.name !== 'NotFoundError') throw error;
        }
        s.remove(0);
        if (s.length !== 0 || s.parentNode !== document.body || g.parentNode !== s) throw Error('remove option');
        s.remove();
        s.parentNode === null && document.getElementById('s') === null
    "#).unwrap();
    assert!(result.to_boolean());
}

#[test]
fn select_option_collection_adopts_options_and_groups_from_other_documents() {
    let mut engine = engine_with("<select id=s><option id=old>Old</option></select>");
    let result = engine.eval(r#"
      (() => {
        const select = document.getElementById('s');
        const options = select.options;
        const foreign = document.implementation.createHTMLDocument('foreign');
        const option = foreign.createElement('option');
        option.id = 'moving-option';
        option.value = 'adopted';
        option.textContent = 'Adopted';
        option.selected = true;
        foreign.body.appendChild(option);
        const previousOwner = option.ownerDocument;
        options.add(option, 0);
        if (select.options !== options || select.length !== 2 || options[0] !== option ||
            option.ownerDocument !== document || option.parentNode !== select || option.value !== 'adopted' ||
            previousOwner.getElementById('moving-option') !== null) return false;

        const rejected = foreign.createElement('option');
        foreign.body.appendChild(rejected);
        try { options.add(rejected, rejected); return false; }
        catch (error) { if (error.name !== 'NotFoundError') return false; }
        try { options.add(rejected, document.createElement('div')); return false; }
        catch (error) { if (error.name !== 'NotFoundError') return false; }
        if (rejected.ownerDocument !== foreign || rejected.parentNode !== foreign.body) return false;

        const group = foreign.createElement('optgroup');
        group.label = 'Adopted group';
        const nested = foreign.createElement('option');
        nested.value = 'nested';
        nested.textContent = 'Nested';
        group.appendChild(nested);
        options.add(group, null);
        if (group.ownerDocument !== document || nested.ownerDocument !== document ||
            group.parentNode !== select || options.length !== 3 || options[0] !== option ||
            options[2] !== nested) return false;

        const replacement = foreign.createElement('option');
        replacement.value = 'replacement';
        options[1] = replacement;
        if (options[1] !== replacement || replacement.ownerDocument !== document ||
            replacement.parentNode !== select || options.length !== 3) return false;

        const oversized = foreign.createElement('option');
        foreign.body.appendChild(oversized);
        const beforeOversizedWrite = options.length;
        options[100001] = oversized;
        if (options.length !== beforeOversizedWrite || oversized.ownerDocument !== foreign ||
            oversized.parentNode !== foreign.body) return false;
        return true;
      })();
    "#).unwrap();
    assert!(result.to_boolean());
}

#[test]
fn selectedcontent_updates_on_selection_and_queues_option_removals() {
    let mut engine = engine_with(r#"
        <form id=f><select id=s><button><selectedcontent id=sc></selectedcontent></button>
            <option value=one><span>One</span><svg><script></script></svg><iframe></iframe></option>
            <option value=two><b>Two</b></option>
        </select></form>
    "#);
    engine.eval(r#"
        const [f, s, sc] = ['f', 's', 'sc'].map(id => document.getElementById(id));
        if (!(sc instanceof HTMLSelectedContentElement) || sc.textContent !== 'One' ||
            sc.querySelector('span') === s.options[0].querySelector('span') ||
            sc.querySelector('script, iframe')) throw Error('parsed and filtered snapshot');
        s.value = 'two';
        if (sc.innerHTML !== '<b>Two</b>') throw Error('value update');
        s.options[1].firstChild.textContent = 'Changed';
        if (sc.textContent !== 'Two') throw Error('option edits must leave snapshot intact');
        s.selectedIndex = s.selectedIndex;
        if (sc.textContent !== 'Changed') throw Error('same-index update');
        f.reset();
        if (sc.textContent !== 'One') throw Error('reset update');
        s.remove(0);
        if (s.value !== 'two' || sc.textContent !== 'One') throw Error('removal timing');
        let afterRemoval = '';
        queueMicrotask(() => { afterRemoval = sc.textContent; });
    "#).unwrap();
    engine.pump_jobs().unwrap();
    let result = engine.eval(r#"
        if (afterRemoval !== 'Changed') throw Error('removal microtask');
        s.multiple = true;
        const clone = sc.firstChild;
        if (clone.localName !== 'option' || !clone.selected || s.options.length !== 1)
            throw Error('multiple snapshot');
        s.options[0].selected = false;
        if (clone !== sc.firstChild || clone.selected) throw Error('multiple selection updates in place');
        s.appendChild(new Option('Three'));
        if (sc.children.length !== 1) throw Error('multiple insertion timing');
    "#);
    result.unwrap();
    engine.pump_jobs().unwrap();
    assert!(engine.eval("sc.children.length === 2 && sc.children[1].textContent === 'Three'")
        .unwrap().to_boolean());
}

#[test]
fn move_before_preserves_form_state_and_queues_selectedcontent_updates() {
    let mut engine = engine_with(r#"
        <!doctype html>
        <div id=root><form id=f><select id=s><button><selectedcontent id=sc></selectedcontent></button>
            <option>One</option>
        </select><input id=field value=original></form></div>
        <form id=g><select id=t><button id=target></button><option>Two</option><option>Three</option></select></form>
    "#);
    engine.eval(r#"
        const [root, f, s, sc, field, g, t, target] =
            ['root', 'f', 's', 'sc', 'field', 'g', 't', 'target'].map(id => document.getElementById(id));
        const snapshot = sc.firstChild;
        field.value = 'edited';
        field.focus();
        g.moveBefore(field, t);
        if (field.value !== 'edited' || document.activeElement !== field || field.form !== g ||
            g.firstElementChild !== field) throw Error('live input state');
        document.body.moveBefore(root, null);
        if (sc.firstChild !== snapshot) throw Error('moving a select ancestor leaves its snapshot alone');
        const movedOption = t.options[0];
        s.moveBefore(movedOption, null);
        if (s.value !== 'Two' || t.value !== 'Three' || sc.firstChild !== snapshot)
            throw Error('option changes before the microtask');
        let afterMove = '';
        queueMicrotask(() => { afterMove = sc.textContent; });
    "#).unwrap();
    engine.pump_jobs().unwrap();
    engine.eval(r#"
        if (afterMove !== 'Two') throw Error('option snapshot update');
        target.moveBefore(sc, null);
        if (sc.textContent !== 'Two') throw Error('target change must be queued');
        const comment = document.createComment('move to document');
        f.appendChild(comment);
        document.moveBefore(comment, document.documentElement);
        if (comment.parentNode !== document || !comment.isConnected || !document.doctype.isConnected)
            throw Error('document accepts comments without disconnecting them');
        try {
            g.moveBefore(document.createElement('p'), null);
            throw Error('accepted disconnected node');
        } catch (error) {
            if (!(error instanceof DOMException) || error.name !== 'HierarchyRequestError') throw error;
        }
        try {
            g.moveBefore(root, sc);
            throw Error('accepted a reference outside the parent');
        } catch (error) {
            if (!(error instanceof DOMException) || error.name !== 'NotFoundError') throw error;
        }
    "#).unwrap();
    engine.pump_jobs().unwrap();
    assert!(engine.eval(r#"
        if (sc.textContent !== 'Three' || sc.parentNode !== target) throw Error('moved target update');
        t.multiple = true;
        const copied = sc.firstChild;
        t.moveBefore(s.options[0], t.options[0]);
        if (t.options.length !== 2 || sc.firstChild !== copied || sc.children.length !== 1)
            throw Error('multiple snapshot changes during the microtask');
        true
    "#).unwrap().to_boolean());
    engine.pump_jobs().unwrap();
    assert!(engine.eval("sc.children.length === 2 && sc.textContent === 'OneThree'")
        .unwrap().to_boolean());
}

#[test]
fn parser_form_owners_and_named_properties_follow_tree_changes() {
    let mut engine = engine_with(r#"
        <table id=table><form id=parsed><tr><td id=cell>
            <input id=i name=field value=initial><img id=picture name=photo>
            <input name=group type=radio value=a><input name=group type=radio value=b>
        </td></tr></table></form>
        <form id=other><input id=explicit form=parsed name=outside></form>
    "#);
    let result = engine.eval(r#"
        const [table, parsed, other, cell, i, picture, explicit] =
            ['table', 'parsed', 'other', 'cell', 'i', 'picture', 'explicit'].map(id => document.getElementById(id));
        if (!other || parsed.contains(i) || i.form !== parsed || parsed.field !== i ||
            parsed[0] !== i || parsed.elements.length !== 4 || parsed.photo !== picture ||
            parsed.elements.namedItem('photo') !== null || explicit.form !== parsed)
            throw Error('parser and explicit associations');
        const group = parsed.group;
        if (!(group instanceof RadioNodeList) || group !== parsed.group || group.length !== 2)
            throw Error('live named radio list');
        group.value = 'b';
        if (group.value !== 'b') throw Error('named radio value');
        i.name = 'renamed';
        if (parsed.field !== i || parsed.renamed !== i) throw Error('past names');
        other.moveBefore(table, null);
        if (i.form !== parsed || parsed.photo !== picture || other.photo !== undefined)
            throw Error('moving a table preserves its associations');
        other.moveBefore(cell, null);
        if (i.form !== other || parsed.field !== undefined || parsed.photo !== undefined ||
            other.photo !== picture || other.renamed !== i || group.length !== 0)
            throw Error('moving half the association resets its owner');
        i.setAttribute('form', 'parsed');
        if (i.form !== parsed || other.renamed !== undefined) throw Error('explicit form owner');
        i.removeAttribute('form');
        const named = document.createElement('input');
        named.name = 'submit';
        other.appendChild(named);
        const fragment = document.createElement('div');
        other.appendChild(fragment);
        fragment.innerHTML = '<form id=nested><input id=fragment-input></form>';
        if (fragment.querySelector('form') || fragment.firstChild.form !== other)
            throw Error('fragment inherits its context form');
        i.form === other && parsed.outside === explicit && explicit.form === parsed &&
            other.submit === named && typeof HTMLFormElement.prototype.submit === 'function'
    "#).unwrap();
    assert!(result.to_boolean());
}

#[test]
fn declarative_shadow_root_preserves_tree_boundaries_and_slot_assignments() {
    let mut engine = engine_with(r#"
        <div id=host>
            <template shadowrootmode=open shadowrootclonable shadowrootserializable>
                <span id=inside>Shadow</span><slot name=label></slot>
            </template>
            <b id=light slot=label>Light</b>
        </div>
        <div id=closed><template shadowrootmode=closed><b>Private</b></template></div>
    "#);
    let result = engine.eval(r#"
        const host = document.getElementById('host');
        const light = document.getElementById('light');
        const root = host.shadowRoot;
        const inside = root.getElementById('inside');
        const slot = root.querySelector('slot');
        if (!(root instanceof ShadowRoot) || !(root instanceof DocumentFragment) ||
            root.host !== host || root.mode !== 'open' || !root.serializable ||
            host.querySelector('template') || document.getElementById('inside') ||
            !inside.isConnected || inside.getRootNode() !== root ||
            inside.getRootNode({composed: true}) !== document)
            throw Error('declarative shadow tree boundary');
        if (light.assignedSlot !== slot || slot.assignedNodes()[0] !== light)
            throw Error('assigned light child');
        const clone = host.cloneNode(false);
        if (clone.shadowRoot === root || !clone.shadowRoot.getElementById('inside') ||
            clone.shadowRoot.querySelector('slot').assignedNodes().length)
            throw Error('clonable root on a shallow host clone');
        if (host.innerHTML.includes('Shadow') || host.getHTML().includes('Shadow') ||
            !host.getHTML({serializableShadowRoots: true}).includes('shadowrootmode="open"') ||
            !host.getHTML({shadowRoots: new Set([root])}).includes('Shadow'))
            throw Error('explicit shadow serialization');
        if (document.getElementById('closed').shadowRoot !== null)
            throw Error('closed root exposure');
        const wrapper = document.createElement('p');
        wrapper.innerHTML = '<div><template shadowrootmode=open><p>Child</p></template></div>';
        if (wrapper.firstChild.shadowRoot || !wrapper.querySelector('template'))
            throw Error('innerHTML must leave the template intact');
        wrapper.setHTMLUnsafe(wrapper.innerHTML);
        if (wrapper.firstChild.shadowRoot.querySelector('p').textContent !== 'Child')
            throw Error('opted-in fragment');
        const moved = root.getElementById('inside');
        document.body.moveBefore(moved, null);
        if (moved.getRootNode() !== document || root.getElementById('inside'))
            throw Error('same-document move across a shadow boundary');
        host.attachShadow({mode: 'open'}) === root && !root.firstChild && light.assignedSlot === null
    "#).unwrap();
    assert!(result.to_boolean());
}

#[test]
fn shadow_events_follow_slots_and_hide_closed_root_entries() {
    let mut engine = engine_with("<div id=host><button id=light></button></div>");
    let ok = engine.eval(r#"
        const host = document.getElementById('host');
        const light = document.getElementById('light');
        const root = host.attachShadow({mode: 'closed'});
        root.innerHTML = '<slot></slot><button id="internal"></button>';
        const slot = root.querySelector('slot');
        const internal = root.getElementById('internal');
        const visits = [];
        const label = node => node === root ? 'root' : node === window ? 'window' : node.id || node.nodeName;
        for (const node of [host, root, slot, light, internal, window]) {
            for (const capture of [true, false]) {
                node.addEventListener('probe', event => {
                    visits.push([label(event.currentTarget), label(event.target), event.eventPhase,
                        event.composedPath().slice(0, 3).map(label).join('/')].join(':'));
                }, capture);
            }
        }
        const inRoot = new Event('probe', {composed: true});
        internal.dispatchEvent(inRoot);
        const fromInternal = visits.splice(0).join(',');
        const fromLight = new CustomEvent('probe', {bubbles: true});
        light.dispatchEvent(fromLight);
        const slotted = visits.splice(0).join(',');
        const privateEvent = new Event('probe', {bubbles: true});
        internal.dispatchEvent(privateEvent);
        fromInternal === 'window:host:1:host/BODY/HTML,host:host:2:host/BODY/HTML,root:internal:1:internal/root/host,internal:internal:2:internal/root/host,internal:internal:2:internal/root/host,host:host:2:host/BODY/HTML' &&
        slotted === 'window:light:1:light/host/BODY,host:light:1:light/host/BODY,root:light:1:light/SLOT/root,SLOT:light:1:light/SLOT/root,light:light:2:light/host/BODY,light:light:2:light/host/BODY,SLOT:light:3:light/SLOT/root,root:light:3:light/SLOT/root,host:light:3:light/host/BODY,window:light:3:light/host/BODY' &&
        visits.join(',') === 'root:internal:1:internal/root,internal:internal:2:internal/root,internal:internal:2:internal/root,root:internal:3:internal/root' &&
        inRoot.target === host && inRoot.currentTarget === null && inRoot.eventPhase === 0 &&
        inRoot.composedPath().length === 0 && privateEvent.target === null
    "#).unwrap();
    assert!(ok.to_boolean());
}

#[test]
fn shadow_event_path_survives_mutation_and_rejects_recursive_dispatch() {
    let mut engine = engine_with("<div id=host></div>");
    let ok = engine.eval(r#"
        const host = document.getElementById('host');
        const root = host.attachShadow({mode:'open'});
        root.innerHTML = '<button id="inner"></button>';
        const inner = root.getElementById('inner');
        const seen = [];
        function skipped() { seen.push('removed'); }
        root.addEventListener('click', skipped, true);
        root.removeEventListener('click', skipped, {capture:true});
        root.addEventListener('click', {
            handleEvent(e) {
                try { inner.dispatchEvent(e); } catch (error) { seen.push(error.name); }
                document.body.appendChild(inner);
                seen.push(e.composedPath().includes(root));
            }
        }, {capture:true, once:true});
        host.addEventListener('click', e => seen.push(e.target === host && e.composedPath()[0] === inner));
        inner.click();
        inner.click();
        seen.join(',') === 'InvalidStateError,true,true'
    "#).unwrap();
    assert!(ok.to_boolean());
}

#[test]
fn shadow_related_targets_are_retargeted_and_truncate_dispatch() {
    let mut engine = engine_with("<div id=first></div><div id=second></div>");
    let ok = engine.eval(r#"
        const first = document.getElementById('first');
        const second = document.getElementById('second');
        const a = first.attachShadow({mode: 'closed'});
        const b = second.attachShadow({mode: 'closed'});
        a.innerHTML = '<button id="firstTarget"></button>';
        b.innerHTML = '<button id="secondTarget"></button>';
        const one = a.getElementById('firstTarget');
        const two = b.getElementById('secondTarget');
        const seen = [];
        document.addEventListener('over', event => {
            seen.push(event.target === first && event.relatedTarget === second && window.event === event);
        });
        class Transition extends MouseEvent {}
        const over = new Transition('over', {
            bubbles: true, composed: true, relatedTarget: two, shiftKey: true, button: 2
        });
        const initialized = over instanceof Transition && over instanceof MouseEvent &&
            over instanceof UIEvent && over instanceof Event && over.relatedTarget === two &&
            over.button === 2 && over.getModifierState('Shift') && !over.isTrusted &&
            Object.getPrototypeOf(MouseEvent) === UIEvent;
        one.dispatchEvent(over);
        const retargeted = over.target === first && over.relatedTarget === second && window.event === undefined;
        two.addEventListener('over', event => seen.push(event.relatedTarget === second && window.event === undefined));
        two.dispatchEvent(over);

        const wheel = new WheelEvent('wheel', {deltaX: 1.5, deltaMode: WheelEvent.DOM_DELTA_LINE});
        const focus = new FocusEvent('focusin', {relatedTarget: one});
        const invalid = (() => {
            try { new FocusEvent('focus', {relatedTarget: {}}); } catch (error) { return error instanceof TypeError; }
            return false;
        })();
        initialized && retargeted && seen.join(',') === 'true,true' &&
            over.target === null && over.relatedTarget === null &&
            wheel instanceof MouseEvent && wheel.deltaX === 1.5 && wheel.deltaMode === 1 &&
            focus instanceof UIEvent && focus.relatedTarget === one && invalid
    "#).unwrap();
    assert!(ok.to_boolean());
}

#[test]
fn slotchange_coalesces_and_runs_at_the_microtask_checkpoint() {
    let mut engine = engine_with("<div id=host></div>");
    engine.eval(r#"
        const host = document.getElementById('host');
        const root = host.attachShadow({mode:'closed'});
        root.innerHTML = '<slot name="a"></slot><slot name="b"></slot>';
        const [a, b] = root.querySelectorAll('slot');
        const seen = [];
        root.onslotchange = event => {
            if (!(event instanceof Event && event.isTrusted && event.bubbles &&
                  !event.composed && !event.cancelable && event.currentTarget === root)) {
                seen.push('invalid');
            }
            seen.push(event.target.name + event.target.assignedNodes().length);
        };
        host.addEventListener('slotchange', () => seen.push('escaped'));
        const child = document.createElement('span');
        child.slot = 'a';
        host.appendChild(child);
        const text = document.createElement('b');
        text.slot = 'a';
        host.appendChild(text);
        queueMicrotask(() => { seen.push('microtask'); child.slot = 'b'; });
        if (seen.length) throw Error('slotchange ran synchronously');
    "#).unwrap();
    engine.pump_jobs().unwrap();
    assert!(engine.eval("seen.join(',') === 'a2,microtask,a1,b1'").unwrap().to_boolean());

    engine.eval(r#"
        seen.length = 0;
        a.appendChild(document.createTextNode('hidden fallback'));
        b.addEventListener('slotchange', event => {
            if (event.currentTarget === b && event.composedPath().length === 1) seen.push('detached');
        });
        child.remove();
        b.remove();
    "#).unwrap();
    engine.pump_jobs().unwrap();
    assert!(engine.eval("seen.join(',') === 'detached'").unwrap().to_boolean());
}

#[test]
fn manual_slotchange_tracks_assignment_and_fallback_separately() {
    let mut engine = engine_with("<div id=host><i id=one></i><i id=two></i></div>");
    engine.eval(r#"
        const host = document.getElementById('host');
        const one = document.getElementById('one'), two = document.getElementById('two');
        const root = host.attachShadow({mode:'open', slotAssignment:'manual'});
        root.innerHTML = '<slot id="first"></slot><slot id="second"></slot>';
        const [first, second] = root.querySelectorAll('slot');
        const seen = [];
        first.onslotchange = event => seen.push(event.target.id + first.assignedNodes().map(node => node.id));
        second.onslotchange = event => seen.push(event.target.id + second.assignedNodes().map(node => node.id));
        first.assign(one, two);
        second.assign(two);
    "#).unwrap();
    engine.pump_jobs().unwrap();
    assert!(engine.eval("seen.join(',') === 'firstone,secondtwo'").unwrap().to_boolean());
    engine.eval(r#"
        seen.length = 0;
        first.assign(one);
        second.assign();
        second.textContent = 'visible fallback';
        second.firstChild.nodeValue = 'edited fallback';
    "#).unwrap();
    engine.pump_jobs().unwrap();
    assert!(engine.eval("seen.join(',') === 'second'").unwrap().to_boolean());
}

#[test]
fn toggle_events_share_composed_dispatch_and_retarget_the_source() {
    let mut engine = engine_with("<div id=host></div>");
    let ok = engine.eval(r#"
        const host = document.getElementById('host');
        const root = host.attachShadow({mode:'closed'});
        root.innerHTML = '<button id="source"></button><details><summary>S</summary></details>';
        const source = root.getElementById('source');
        const details = root.querySelector('details');
        const seen = [];
        root.addEventListener('beforetoggle', event => {
            seen.push(event.target === details && event.source === source && event.composedPath()[0] === details);
        }, true);
        host.addEventListener('beforetoggle', event => {
            seen.push(event.target === host && event.source === host && event.eventPhase === Event.AT_TARGET &&
                event.composedPath()[0] === host);
            event.stopImmediatePropagation();
            event.preventDefault();
        });
        host.addEventListener('beforetoggle', () => seen.push(false));
        const event = new ToggleEvent('beforetoggle', {composed:true, cancelable:true, source});
        const allowed = details.dispatchEvent(event);
        !allowed && seen.join(',') === 'true,true' && event.target === host && event.source === host &&
            event.currentTarget === null && event.eventPhase === Event.NONE && event.defaultPrevented
    "#).unwrap();
    assert!(ok.to_boolean());
}

#[test]
fn connected_shadow_dialog_dispatches_native_toggle_and_close_events() {
    let mut engine = engine_with("<div id=host></div>");
    engine.eval(r#"
        const host = document.getElementById('host');
        const root = host.attachShadow({mode:'closed'});
        root.innerHTML = '<dialog ontoggle="log.push(\'inline\')"><button autofocus>OK</button></dialog>';
        const dialog = root.querySelector('dialog');
        const log = [];
        root.addEventListener('beforetoggle', event => {
            log.push(event.target === dialog && event.isTrusted && !event.composed ?
                event.oldState + '-' + event.newState : 'invalid');
        }, true);
        host.addEventListener('beforetoggle', () => log.push('escaped'), true);
        dialog.ontoggle = event => log.push('toggle-' + event.newState);
        dialog.addEventListener('close', () => log.push(dialog.returnValue));
        dialog.showModal();
    "#).unwrap();
    assert!(engine.host.doc.borrow().active_modal_dialog().is_some());
    engine.pump_timers_until_quiet(10).unwrap();
    engine.eval("dialog.requestClose('ok')").unwrap();
    engine.pump_timers_until_quiet(10).unwrap();
    assert!(engine.host.doc.borrow().active_modal_dialog().is_none());
    assert!(engine.eval("log.join(',') === 'closed-open,toggle-open,open-closed,toggle-closed,ok'")
        .unwrap().to_boolean());
}

#[test]
fn dialog_focus_reaches_nested_delegates_and_restores_the_opener() {
    let mut engine = engine_with(r#"
        <button id=opener>Open</button>
        <dialog id=dialog><div id=outer></div><button>Fallback</button></dialog>
        <button id=outside>Outside</button>
    "#);
    let ok = engine.eval(r#"
        const opener = document.getElementById('opener');
        const outside = document.getElementById('outside');
        const dialog = document.getElementById('dialog');
        const outer = document.getElementById('outer');
        const first = outer.attachShadow({mode:'open', delegatesFocus:true});
        first.innerHTML = '<div id="inner"></div>';
        const inner = first.getElementById('inner');
        const second = inner.attachShadow({mode:'closed', delegatesFocus:true});
        second.innerHTML = '<style>.hidden { visibility:hidden }</style>' +
            '<button autofocus class="hidden">Hidden</button>' +
            '<button autofocus disabled>Disabled</button>' +
            '<button id="delegate" tabindex="-1" autofocus>Confirm</button>';
        const delegate = second.getElementById('delegate');
        let incoming;
        document.addEventListener('focusin', event => {
            if (event.target === outer) incoming = event;
        });
        opener.focus();
        dialog.showModal();
        const focused = document.activeElement === outer && first.activeElement === inner &&
            second.activeElement === delegate && incoming instanceof FocusEvent &&
            incoming.isTrusted && incoming.composed && incoming.relatedTarget === opener;
        dialog.close();
        const restored = document.activeElement === opener && first.activeElement === null;
        dialog.show();
        outside.focus();
        dialog.close();
        focused && restored && document.activeElement === outside
    "#).unwrap();
    assert!(ok.to_boolean());
}

#[test]
fn native_focus_changes_expose_related_targets_at_shadow_boundaries() {
    let mut engine = engine_with("<button id=outside>Outside</button><div id=host></div>");
    engine.eval(r#"
        const outside = document.getElementById('outside');
        const host = document.getElementById('host');
        const root = host.attachShadow({mode:'open'});
        root.innerHTML = '<input id="one"><input id="two">';
        const one = root.getElementById('one'), two = root.getElementById('two');
        const seen = [];
        root.addEventListener('focusin', event => {
            seen.push(event.relatedTarget === outside ? 'entry' : event.relatedTarget.id);
        });
        host.addEventListener('focusin', event => seen.push(event.target === host ? 'host' : 'leak'));
    "#).unwrap();
    let (outside, one, two) = {
        let doc = engine.host.doc.borrow();
        let root = doc.shadow_root(doc.get_element_by_id("host").unwrap()).unwrap().node;
        (
            doc.get_element_by_id("outside").unwrap(),
            doc.get_element_by_id_in_tree(root, "one").unwrap(),
            doc.get_element_by_id_in_tree(root, "two").unwrap(),
        )
    };
    for node in [outside, one, two] {
        engine.set_native_focus(Some(node)).unwrap();
    }
    assert!(engine.eval("seen.join(',') === 'entry,host,one' && document.activeElement === host && root.activeElement === two")
        .unwrap().to_boolean());
}

#[test]
fn closing_a_dialog_without_a_previous_focus_waits_for_rendering_fixup() {
    let mut engine = engine_with("<dialog><input autofocus></dialog>");
    assert!(engine.eval(r#"
        const dialog = document.querySelector('dialog');
        const input = dialog.querySelector('input');
        dialog.showModal();
        dialog.close();
        document.activeElement === input
    "#).unwrap().to_boolean());
    engine.pump_animation_frame().unwrap();
    assert!(engine.eval("document.activeElement === document.body").unwrap().to_boolean());
}

#[test]
fn access_keys_pick_and_toggle_options_and_mark_them_dirty() {
    let mut engine = engine_with(r#"
        <select id=single><option>A</option><option id=b accesskey="word B" selected>B</option></select>
        <select id=multiple multiple><option id=c accesskey=c selected>C</option><option id=d accesskey=d>D</option>
        <optgroup disabled><option accesskey=e>E</option></optgroup></select>
    "#);
    engine.eval(r#"
        const byId = id => document.getElementById(id);
        const events = [];
        for (const kind of ["input", "change"]) {
            document.addEventListener(kind, e => events.push(kind + ":" + e.target.id + ":" + e.isTrusted));
        }
        if (byId("b").accessKeyLabel !== "Alt+Shift+B") throw Error("Wrong access key label");
    "#).unwrap();
    let now = std::time::Instant::now();
    assert!(engine.activate_access_key('b', now));
    assert!(engine.activate_access_key('d', now));
    assert!(engine.activate_access_key('c', now));
    assert!(!engine.activate_access_key('e', now));
    engine.eval(r#"
        byId("b").removeAttribute("selected");
        byId("c").removeAttribute("selected");
        byId("c").setAttribute("selected", "");
        byId("d").setAttribute("selected", "");
        byId("d").removeAttribute("selected");
        if (byId("single").value !== "B" || byId("multiple").value !== "D" ||
            events.join(",") !== "input:multiple:true,change:multiple:true,input:multiple:true,change:multiple:true") {
            throw Error("Incorrect option selection or event sequence");
        }
    "#).unwrap();
}

#[test]
fn access_keys_use_trusted_activation_for_labels_forms_and_links() {
    let mut engine = engine_with(r##"
        <form id=form><label accesskey=n for=name>Name</label><input id=name value=old>
        <input type=checkbox id=checked accesskey=c><input type=submit id=send accesskey=s></form>
        <a id=link accesskey=g href="#next">Go</a>
        <div inert><input type=checkbox id=inert accesskey=i></div>
        <div hidden><input type=checkbox id=hidden accesskey=h></div>
    "##);
    let link = Rc::new(std::cell::Cell::new(None));
    let result = link.clone();
    engine.set_link_activation_handler(Rc::new(move |_, node, active, _| result.set(Some((node, active)))));
    engine.eval(r#"
        var activation = [];
        for (const id of ["name", "checked", "send", "link"]) {
            document.getElementById(id).addEventListener("click", e => activation.push(id + ":" + e.isTrusted));
        }
        document.getElementById("form").addEventListener("submit", e => {
            activation.push(e.submitter.id + ":submit");
            e.preventDefault();
        });
    "#).unwrap();
    let now = std::time::Instant::now();
    for key in ['n', 'c', 's', 'g'] {
        assert!(engine.activate_access_key(key, now));
    }
    for key in ['i', 'h'] {
        assert!(!engine.activate_access_key(key, now));
    }
    engine.eval(r#"
        if (document.activeElement.id !== "name" || !document.getElementById("checked").checked ||
            activation.join(",") !== "name:true,checked:true,send:true,send:submit,link:true") {
            throw Error("Incorrect command activation");
        }
    "#).unwrap();
    assert_eq!(link.get(), engine.host.doc.borrow().get_element_by_id("link").map(|node| (node, true)));
}

#[test]
fn document_images_links_and_scripts_track_html_descendants() {
    let mut engine = engine_with(r##"
        <img id=picture><a id=anchor></a><map><area id=area href=""></map>
        <svg><a href="#"></a><script></script></svg>
        <script id=data type="application/json"></script>
    "##);
    engine.eval(r##"
        const assert = (condition, message) => { if (!condition) throw Error(message); };
        const {images, links, scripts} = document;
        for (const name of ["images", "links", "scripts"]) {
            assert(document[name] instanceof HTMLCollection, name);
        }
        assert(images === document.images && links === document.links && scripts === document.scripts,
               "same collections");
        assert(images.length === 1 && images.namedItem("picture") === images[0], "images");
        assert(links.length === 1 && links[0].id === "area", "links with an empty href");
        assert(scripts.length === 1 && scripts[0].id === "data", "HTML scripts only");
        const anchor = document.getElementById("anchor");
        anchor.setAttributeNS("urn:example", "x:href", "#");
        assert(links.length === 1, "namespaced href is excluded");
        anchor.href = "#";
        assert(links.length === 2 && links[0] === anchor, "live link membership and order");
        anchor.removeAttribute("href");
        images[0].remove();
        scripts[0].remove();
        assert(links.length === 1 && images.length === 0 && scripts.length === 0, "live removal");
    "##).unwrap();
}

#[test]
fn document_anchors_and_embeds_are_live_html_collections() {
    let mut engine = engine_with(r#"
        <a id=empty name=""></a><a id=pending></a>
        <svg><a name=foreign></a></svg>
        <template><a name=template></a><embed></template>
        <object></object><embed name=viewer>
        <div id=shadow></div>
    "#);
    engine.eval(r#"
        const check = (condition, message) => { if (!condition) throw Error(message); };
        const byId = id => document.getElementById(id);
        const anchors = document.anchors, embeds = document.plugins;
        check(anchors instanceof HTMLCollection && embeds instanceof HTMLCollection, "interfaces");
        check(anchors === document.anchors && embeds === document.embeds && embeds === document.plugins,
              "same objects");
        const shadow = byId("shadow").attachShadow({mode: "open"});
        shadow.innerHTML = "<a name=shadow></a><embed>";
        const foreign = document.createElementNS("urn:example", "embed");
        document.body.appendChild(foreign);
        check(anchors.length === 1 && anchors[0] === byId("empty") && anchors.namedItem("") === null,
              "empty names are members, with only HTML document descendants included");
        check(embeds.length === 1 && embeds.namedItem("viewer") === embeds[0], "embed members");

        const pending = byId("pending");
        pending.setAttributeNS("urn:example", "x:name", "foreign");
        check(anchors.length === 1, "qualified name does not count");
        pending.setAttribute("name", "updated");
        document.body.insertBefore(pending, byId("empty"));
        check(anchors.length === 2 && anchors[0] === pending && anchors.namedItem("updated") === pending,
              "attribute and tree order update");
        check(anchors.namedItem("foreign") === null && Reflect.ownKeys(anchors).includes("updated") &&
              !Reflect.ownKeys(anchors).includes("foreign"), "named properties use unqualified attributes");
        pending.removeAttribute("name");
        check(anchors.length === 1 && anchors.namedItem("updated") === null, "attribute removal");

        const detached = document.implementation.createHTMLDocument();
        const detachedEmbeds = detached.plugins;
        const viewer = embeds[0];
        detached.body.appendChild(detached.adoptNode(viewer));
        check(embeds.length === 0 && detachedEmbeds === detached.embeds && detachedEmbeds !== embeds
              && detachedEmbeds.length === 1 && detachedEmbeds[0] === viewer, "adoption between documents");
        viewer.remove();
        check(detachedEmbeds.length === 0, "removal updates the aliased collection");
    "#).unwrap();
}

#[test]
fn legend_access_keys_delegate_focus_and_activation_in_fieldset_tree_order() {
    let mut engine = engine_with(r#"
        <fieldset><div><input id=before></div><legend accesskey=a><input id=later></legend></fieldset>
        <fieldset id=group><legend id=legend accesskey=b tabindex=0>
          <label>Label <input id=inside></label>
        </legend><input id=after></fieldset>
        <fieldset><legend accesskey=c>Checkbox</legend><input type=checkbox id=check></fieldset>
        <fieldset><legend accesskey=d>Disabled</legend><input disabled><input id=blocked></fieldset>
        <fieldset><legend accesskey=e>Hidden</legend><input type=hidden><textarea id=visible></textarea></fieldset>
    "#);
    engine.eval(r#"
        const log = [];
        document.addEventListener("focus", event => log.push("focus " + event.target.id), true);
        document.addEventListener("click", event =>
            log.push("click " + event.target.id + " " + event.isTrusted));
    "#).unwrap();
    let now = std::time::Instant::now();
    for key in ['a', 'b', 'c', 'e'] {
        assert!(engine.activate_access_key(key, now));
    }
    assert!(!engine.activate_access_key('d', now));
    engine.eval(r#"
        const inside = document.getElementById("inside");
        if (log.join(",") !== "focus before,focus inside,click check true,focus visible" ||
            !document.getElementById("check").checked) {
            throw Error(log.join(","));
        }
        inside.remove();
    "#).unwrap();
    assert!(engine.activate_access_key('b', now));
    assert!(engine.eval("document.activeElement.id === 'after'").unwrap().to_boolean());
}

#[test]
fn legend_access_keys_without_a_delegate_keep_the_legend_as_the_target() {
    let mut engine = engine_with(r#"
        <legend accesskey=a><input id=outside></legend>
        <legend id=standalone accesskey=z tabindex=0>Standalone</legend>
        <fieldset><div><legend accesskey=b>Wrapped</legend></div><input id=wrapped></fieldset>
        <fieldset><legend accesskey=c>Empty</legend><legend tabindex=0 accesskey=f>Other</legend>
          <label for=outside accesskey=g>Outside</label>
        </fieldset>
        <fieldset><legend accesskey=d>Empty fieldset</legend></fieldset><input id=trailing>
        <input id=baseline>
    "#);
    engine.eval(r#"
        document.getElementById("baseline").focus();
        const clicks = [];
        document.addEventListener("click", event => clicks.push(event.target.tagName));
    "#).unwrap();
    let now = std::time::Instant::now();
    for key in ['a', 'b', 'c', 'd'] {
        assert!(engine.activate_access_key(key, now));
        assert!(engine.eval("document.activeElement.id === 'baseline'").unwrap().to_boolean());
    }
    assert!(engine.activate_access_key('z', now));
    assert!(engine.eval("document.activeElement.id === 'standalone' &&
        clicks.join(',') === 'LEGEND,LEGEND,LEGEND,LEGEND,LEGEND'").unwrap().to_boolean());
}

#[test]
fn document_applets_is_an_empty_html_collection_per_document() {
    let mut engine = engine_with("<applet id=old></applet><object type=application/x-java-applet></object>");
    engine.eval(r#"
        const applets = document.applets;
        if (!(applets instanceof HTMLCollection) || applets !== document.applets ||
            applets.length !== 0 || applets.item(0) !== null || applets.namedItem("old") !== null) {
            throw Error("Incorrect applets collection");
        }
        const detached = document.implementation.createHTMLDocument();
        const xml = document.implementation.createDocument(null, "root");
        if (!(detached.applets instanceof HTMLCollection) || !(xml.applets instanceof HTMLCollection) ||
            detached.applets === applets || detached.applets !== detached.applets ||
            xml.applets === detached.applets || xml.applets.length !== 0) {
            throw Error("Document-specific applets collections");
        }
        const {get} = Object.getOwnPropertyDescriptor(Document.prototype, "applets");
        let wrongReceiver;
        try { get.call(document.documentElement); } catch (error) { wrongReceiver = error; }
        if (!(wrongReceiver instanceof TypeError)) throw Error("Expected TypeError");
    "#).unwrap();
}

#[test]
fn dom_parser_creates_inert_html_with_its_own_document_tree() {
    let mut engine = engine_with("<base href='/outer/'><main id=live></main>");
    engine.host.doc.borrow_mut().url = Some("https://example.test/page/index.html".into());
    let ok = engine.eval(r#"
        const parser = new DOMParser();
        const parsed = parser.parseFromString(`<!doctype html><base href="inner/">
            <div id="host"><template shadowrootmode="open"><span>inside</span></template></div>
            <noscript><p id="fallback">fallback</p></noscript>
            <script>window.parsedScriptRan = true;</script>`, 'text/html', {includeShadowRoots:true});
        const host = parsed.getElementById('host');
        const badType = (() => {
            try { parser.parseFromString('<p/>', 'TEXT/HTML'); }
            catch (error) { return error instanceof TypeError; }
            return false;
        })();
        const own = parsed.documentElement.ownerDocument === parsed && parsed.getRootNode() === parsed;
        parsed instanceof Document && parsed instanceof Node && parsed !== document &&
            own && parsed.contentType === 'text/html' && parsed.characterSet === 'UTF-8' &&
            parsed.location === null && parsed.defaultView === null && !parsed.hasFocus() &&
            parsed.URL === document.URL && parsed.baseURI === 'https://example.test/page/inner/' &&
            host.shadowRoot === null && host.firstElementChild.content.firstElementChild.textContent === 'inside' &&
            parsed.querySelector('noscript #fallback').textContent === 'fallback' &&
            document.getElementById('host') === null &&
            parsed.querySelector('script') !== null && window.parsedScriptRan === undefined && badType
    "#).unwrap();
    assert!(ok.to_boolean());
    let written = engine.eval(r#"
        parsed.write('<p id="written">replacement</p><script>window.parsedScriptRan = true;</scr' + 'ipt>');
        parsed.close();
        parsed.getElementById('written').textContent === 'replacement' && !host.isConnected &&
            document.getElementById('written') === null && window.parsedScriptRan === undefined
    "#).unwrap();
    assert!(written.to_boolean());
}

#[test]
fn dom_parser_exposes_xml_doctypes_cdata_and_namespace_errors() {
    let mut engine = engine_with("<p>page</p>");
    let ok = engine.eval(r#"
        const parser = new DOMParser();
        const doc = parser.parseFromString('<?xml version="1.0" encoding="latin2"?>' +
            '<!DOCTYPE root SYSTEM "local.dtd"><root xmlns:x="urn:x"><x:item><![CDATA[<&]]></x:item></root>',
            'application/xml');
        const items = doc.getElementsByTagNameNS('urn:x', 'item');
        const first = items[0];
        doc.documentElement.appendChild(doc.createElementNS('urn:x', 'x:item'));
        const data = first.firstChild;
        const bad = parser.parseFromString('<root xmlns:x="urn:x" xmlns:y="urn:x" x:a="1" y:a="2"/>',
            'image/svg+xml');
        doc instanceof Document && !(doc instanceof XMLDocument) && doc.location === null &&
            doc.contentType === 'application/xml' && doc.characterSet === 'UTF-8' &&
            doc.doctype.name === 'root' && doc.doctype.systemId === 'local.dtd' &&
            items.length === 2 && first.tagName === 'x:item' &&
            first.ownerDocument === doc && data.nodeType === Node.CDATA_SECTION_NODE &&
            data.nodeName === '#cdata-section' && data.textContent === '<&' &&
            doc.createCDATASection('extra').nodeType === 4 &&
            bad.contentType === 'image/svg+xml' && bad.childNodes.length === 1 &&
            bad.documentElement.localName === 'parsererror' &&
            bad.documentElement.namespaceURI === 'http://www.mozilla.org/newlayout/xml/parsererror.xml'
    "#).unwrap();
    assert!(ok.to_boolean());
}

#[test]
fn parse_from_string_keeps_pending_details_events_in_the_documents_realm() {
    let mut engine = engine_with("<details id=outer></details>");
    engine.eval(r#"
        let observed = null;
        new DOMParser().parseFromString('<details open>', 'text/html')
            .querySelector('details').ontoggle = event => observed = event;
        if (observed !== null) throw Error('The parse must return before dispatch');
    "#).unwrap();
    engine.pump_timers_until_quiet(10).unwrap();
    assert!(engine.eval(r#"
        observed instanceof ToggleEvent && observed.isTrusted && observed.target.open &&
        observed.target.ownerDocument !== document && !document.getElementById('outer').open
    "#).unwrap().to_boolean());
}

#[test]
fn xml_serializer_restores_in_scope_namespaces_and_escapes_xml() {
    let mut e = engine_with("");
    let result = e.eval(r##"
      const parser = new DOMParser();
      const serializer = new XMLSerializer();
      const source = parser.parseFromString(
        '<outer xmlns="urn:outer" xmlns:p="urn:record"><p:item xml:lang="en"><![CDATA[a<&]]></p:item></outer>',
        'application/xml');
      const item = source.documentElement.firstElementChild;
      item.setAttributeNS('http://www.w3.org/2000/xmlns/', 'xmlns:ns1', 'urn:reserved');
      item.setAttributeNS('urn:record', 'p:title', 'quoted " < & > \t\n\r');
      item.setAttributeNS('urn:extra', 'flag', 'yes');
      const produced = serializer.serializeToString(item);
      const parsed = parser.parseFromString(produced, 'application/xml').documentElement;
      produced.includes('xmlns:ns2="urn:extra"') && parsed.namespaceURI === 'urn:record' &&
        parsed.prefix === 'p' && parsed.getAttributeNS('urn:record', 'title') === 'quoted " < & > \t\n\r' &&
        parsed.getAttributeNS('urn:extra', 'flag') === 'yes' &&
        parsed.getAttributeNS('http://www.w3.org/XML/1998/namespace', 'lang') === 'en' &&
        parsed.firstChild.nodeType === Node.CDATA_SECTION_NODE && parsed.textContent === 'a<&';
    "##).unwrap();
    assert!(result.to_boolean());
}

#[test]
fn xml_serializer_supports_html_fragments_and_programmatic_xml_documents() {
    let mut e = engine_with("");
    let result = e.eval(r##"
      const serializer = new XMLSerializer(), XHTML = 'http://www.w3.org/1999/xhtml';
      const type = document.implementation.createDocumentType('div', '', 'urn:test');
      const xml = document.implementation.createDocument(XHTML, 'div', type);
      const pi = xml.createProcessingInstruction('process', 'argument');
      xml.insertBefore(pi, xml.documentElement);
      const template = document.createElement('template');
      template.innerHTML = '<br><script>1 < 2 && 3 > 2</script>';
      xml.documentElement.appendChild(template);
      const fragment = document.createDocumentFragment();
      fragment.appendChild(xml.documentElement);
      const serial = serializer.serializeToString(fragment);
      let rejected = 0;
      for (const invalid of [() => XMLSerializer(), () => serializer.serializeToString({}),
          () => serializer.serializeToString.call({}, fragment)]) {
        try { invalid(); } catch (e) { if (e instanceof TypeError) rejected++; }
      }
      rejected === 3 && xml instanceof XMLDocument && xml.contentType === 'application/xhtml+xml' &&
        type.ownerDocument === xml && type.parentNode === xml &&
        serializer.serializeToString(xml) === '<!DOCTYPE div SYSTEM "urn:test"><?process argument?>' &&
        serial === '<div xmlns="' + XHTML + '"><template><br /><script>1 &lt; 2 &amp;&amp; 3 &gt; 2</script></template></div>';
    "##).unwrap();
    assert!(result.to_boolean());
}

#[test]
fn computed_display_reports_ruby_box_type_transformations() {
    let mut e = engine_with(r#"
      <div style="display: grid"><ruby id=griditem>X<rt>x</rt></ruby></div>
      <ruby id=ordered style="display: ruby block">X<rt>x</rt></ruby>
      <ruby id=outer>X<rt><span><div id=annotation>y</div></span></rt>
        <span id=inner style="display:block ruby">Y</span></ruby>
      <ruby id=floated style="float:left">X<rt>x</rt></ruby>
    "#);
    let result = e.eval(r#"
      const ids = ['griditem','ordered','outer','inner','annotation','floated'];
      ids.map(id => getComputedStyle(document.getElementById(id)).display).join(',') ===
        'block ruby,block ruby,ruby,ruby,inline-block,block ruby';
    "#).unwrap();
    assert!(result.to_boolean());
}

#[test]
fn rendered_ruby_legend_keeps_its_outer_border_box_in_cssom() {
    let mut e = engine_with(
        "<!doctype html><style>
         fieldset { border: 0; padding: 0; margin: 0; }
         legend { display: ruby; box-sizing: border-box; width: 200px; border: 1px solid; padding: 4px; }
         .base { display: ruby-base; } .annotation { display: ruby-text; }
         </style><fieldset><legend id=legend><span class=base>base</span><span id=annotation class=annotation>note</span></legend></fieldset>",
    );
    e.eval(r#"
        const legend = document.getElementById('legend');
        const annotation = document.getElementById('annotation');
        const box = legend.getBoundingClientRect();
        const text = annotation.getBoundingClientRect();
        if (box.width !== 200 || legend.offsetWidth !== 200 || getComputedStyle(legend).display !== 'ruby')
            throw new Error('the legend was measured from its anonymous ruby column');
        if (!(text.height > 0 && text.top > box.top && text.bottom < box.bottom))
            throw new Error('the annotation should retain its own laid-out geometry');
    "#).unwrap();
}

#[test]
fn ruby_align_cssom_rejects_invalid_values_and_resolves_inheritance() {
    let mut e = engine_with(r#"<ruby id=r style="ruby-align: CENTER; ruby-align: left"><rb id=b>A</rb><rt>B</rt></ruby>"#);
    let result = e.eval(r#"
      const r = document.getElementById('r'), b = document.getElementById('b');
      if (r.style.rubyAlign !== 'center' || getComputedStyle(b).rubyAlign !== 'center') throw Error('cascade');
      r.style.rubyAlign = 'left';
      if (r.style.rubyAlign !== 'center') throw Error('invalid assignment');
      r.style.rubyAlign = 'START';
      if (getComputedStyle(b).rubyAlign !== 'start') throw Error('inheritance');
      b.style.rubyAlign = 'initial';
      if (getComputedStyle(b).rubyAlign !== 'space-around') throw Error('initial');
      b.style.rubyAlign = 'var(--align)';
      r.style.setProperty('--align', 'space-between');
      getComputedStyle(b).rubyAlign === 'space-between';
    "#).unwrap();
    assert!(result.to_boolean());
}

#[test]
fn ruby_overhang_cssom_canonicalizes_legacy_none_and_inherits() {
    let mut e = engine_with(r#"<ruby id=r style="ruby-overhang:none"><rb id=b>A</rb><rt id=t>B</rt></ruby>"#);
    let result = e.eval(r#"
      const r = document.getElementById('r'), t = document.getElementById('t');
      if (r.style.rubyOverhang !== 'spaces' || getComputedStyle(t).rubyOverhang !== 'spaces') throw Error('legacy alias/inheritance');
      r.style.rubyOverhang = 'invalid';
      if (r.style.rubyOverhang !== 'spaces') throw Error('invalid value');
      r.style.rubyOverhang = 'auto';
      if (getComputedStyle(t).rubyOverhang !== 'auto') throw Error('computed inheritance');
      t.style.setProperty('ruby-overhang', 'none');
      t.style.getPropertyValue('ruby-overhang') === 'spaces';
    "#).unwrap();
    assert!(result.to_boolean());
}

#[test]
fn text_tracks_follow_markup_order_and_preserve_identity_across_mutation() {
    let mut e = engine_with("<video id=v><track id=a kind=captions srclang=en label=English></video><audio id=w></audio>");
    let result = e.eval(r#"
          (() => {
            const node = document.getElementById('a'), v = document.getElementById('v');
            const w = document.getElementById('w'), track = node.track, list = v.textTracks;
            const added = v.addTextTrack('metadata', 'custom');
            const another = document.createElement('track');
            v.insertBefore(another, node);
            const before = list === v.textTracks && list instanceof TextTrackList &&
              track instanceof TextTrack && list[0] === another.track && list[1] === track &&
              list[2] === added && list.getTrackById('a') === track &&
              Object.keys(list).join(',') === '0,1,2' && [...list][1] === track;
            track.mode = 'showing';
            node.id = 'new';
            node.label = 'updated';
            w.appendChild(node);
            const after = w.textTracks[0] === track && list[1] === added &&
              track.label === 'updated' && track.mode === 'showing' &&
              w.textTracks.getTrackById('new') === track &&
              Object.getOwnPropertyDescriptor(w.textTracks, '0').writable === false;
            v.removeTextTrack(added);
            return before && after && list.length === 1 && !(1 in list) && list[1] === undefined;
          })()
    "#).unwrap();
    assert!(result.to_boolean());
}

#[test]
fn programmatic_text_track_cues_are_live_sorted_and_reparentable() {
    let mut e = engine_with("<video id=v></video>");
    let result = e.eval(r#"
      (() => {
        const v = document.getElementById('v');
        const a = v.addTextTrack('captions'), b = v.addTextTrack('metadata');
        const later = new VTTCue(5, 8, 'late');
        const short = new VTTCue(1, 2, 'short');
        const long = new VTTCue(1, 4, 'long');
        const list = a.cues;
        if (!(later instanceof TextTrackCue) || !(list instanceof TextTrackCueList) ||
            a.cues !== list || a.mode !== 'hidden' || list.length !== 0) return false;
        later.id = 'late';
        a.addCue(later); a.addCue(short); a.addCue(long); a.addCue(short);
        if (list.length !== 3 || list[0] !== long || list[1] !== short ||
            list.getCueById('late') !== later || [...list][2] !== later || later.track !== a ||
            a.activeCues.length !== 0) return false;
        later.startTime = 0;
        later.endTime = Infinity;
        if (list[0] !== later || later.endTime !== Infinity || list.getCueById('') !== null) return false;
        b.addCue(later);
        if (later.track !== b || list.length !== 2 || b.cues[0] !== later) return false;
        a.mode = 'disabled';
        if (a.cues !== null || a.activeCues !== null || list.length !== 2) return false;
        a.mode = 'hidden';
        b.removeCue(later);
        return later.track === null && a.cues === list && b.cues.length === 0;
      })()
    "#).unwrap();
    assert!(result.to_boolean());
}

#[test]
fn text_track_reflection_and_loading_use_the_document_query_encoding() {
    for (encoding, query) in [
        ("windows-1252", "%E5"),
        ("windows-1251", "%26%23229%3B"),
        ("UTF-8", "%C3%A5"),
    ] {
        let mut doc = donnatella_html::parse("<base href=/captions/>");
        doc.set_url(Some("https://example.test/nested/document.html".into()));
        doc.character_encoding = encoding;
        let mut engine = JsEngine::new(doc).unwrap();
        let url = engine.eval(r#"
            const video = document.createElement('video');
            const track = document.createElement('track');
            video.appendChild(track);
            track.id = 'caption';
            track.src = 'å.vtt?q=å#å';
            document.body.appendChild(video);
            track.src;
        "#).unwrap();
        let expected = format!("https://example.test/captions/%C3%A5.vtt?q={query}#%C3%A5");
        assert_eq!(url.to_string(&mut engine.ctx).unwrap().to_std_string_escaped(), expected);
        let doc = engine.host.doc.borrow();
        let node = doc.get_element_by_id("caption").unwrap();
        assert_eq!(doc.get_attribute(node, "src"), Some("å.vtt?q=å#å"));
        let source = donnatella_render::webvtt::resolve_source(&doc, node, false).unwrap();
        assert_eq!(source.url.to_string(), expected);
    }
}

#[test]
fn text_track_loads_webvtt_into_its_existing_cue_list() {
    let mut engine = engine_with("<video><track id=t></video><track id=detached>");
    assert!(engine.eval(r#"
        const element = document.getElementById('t');
        const track = element.track;
        const detached = document.getElementById('detached');
        const source = text => 'data:text/vtt,' + encodeURIComponent(text);
        const cue = source('WEBVTT\n\nfirst\n00:00.125 --> 00:01.250\n<b>Example</b>');
        element.src = cue;
        detached.src = cue;
        detached.track.mode = 'hidden';
        const events = [];
        element.onload = event => events.push([event.type, event.isTrusted, event.bubbles, element.readyState]);
        element.onerror = event => events.push([event.type, element.readyState]);
        element.readyState === HTMLTrackElement.NONE && track.cues === null;
    "#).unwrap().to_boolean());
    engine.pump_timers().unwrap();
    assert!(engine.eval(r#"
        track.mode = 'hidden';
        const list = track.cues;
        const added = new VTTCue(2, 3, 'script');
        track.addCue(added);
        element.readyState === element.NONE && detached.readyState === element.NONE;
    "#).unwrap().to_boolean());
    engine.pump_timers().unwrap();
    assert!(engine.eval("element.readyState === 1 && events.length === 0").unwrap().to_boolean());

    engine.pump_timers().unwrap();
    assert!(engine.eval(r#"
        const parsed = list.getCueById('first');
        JSON.stringify(events) === '[["load",true,false,2]]' &&
          element.readyState === element.LOADED && list === track.cues && list.length === 2 &&
          parsed instanceof VTTCue && list[0] === parsed && parsed.track === track &&
          parsed.startTime === .125 && parsed.endTime === 1.25 && parsed.text === '<b>Example</b>';
    "#).unwrap().to_boolean());

    assert!(engine.eval(r#"
        element.src = 'data:text/plain,WEBVTT';
        list.length === 0 && parsed.track === null && added.track === null;
    "#).unwrap().to_boolean());
    engine.pump_timers_until_quiet(10).unwrap();
    assert!(engine.eval(r#"
        element.readyState === element.ERROR && JSON.stringify(events[1]) === '["error",3]' &&
          list.length === 0;
    "#).unwrap().to_boolean());
}

#[test]
fn text_track_reports_abort_before_loading_the_replacement() {
    let mut engine = engine_with("<video crossorigin><track id=t default></video>");
    engine.eval(r#"
        const element = document.getElementById('t');
        const source = id => 'data:text/vtt,' +
          encodeURIComponent('WEBVTT\n\n' + id + '\n00:01.000 --> 00:02.000\nCue');
        const events = [];
        const track = element.track;
        element.addEventListener('error', () => {
            events.push('error/' + element.readyState);
            track.addCue(new VTTCue(3, 4, 'script-created during the error callback'));
        });
        element.addEventListener('load', () => events.push('load/' + element.readyState));
        element.src = source('old');
    "#).unwrap();
    engine.pump_timers().unwrap();
    assert!(engine.eval(r#"
        element.src = source('intermediate');
        element.src = source('new');
        track.mode === 'showing' && element.readyState === element.LOADING && events.length === 0;
    "#).unwrap().to_boolean());
    engine.pump_timers_until_quiet(10).unwrap();
    assert!(engine.eval(r#"
        events.join() === 'error/3,load/2' &&
          track.cues.length === 2 && track.cues[0].id === 'new' &&
          track.cues[1].text === 'script-created during the error callback';
    "#).unwrap().to_boolean());

    engine.eval("element.parentNode.removeChild(element);").unwrap();
    engine.pump_timers_until_quiet(10).unwrap();
    assert!(engine.eval("element.readyState === element.LOADED && track.cues[0].id === 'new'")
        .unwrap().to_boolean());
}

#[test]
fn track_list_events_follow_membership_and_coalesce_modes() {
    let mut engine = engine_with("<video id=a></video><audio id=b></audio>");
    assert!(engine.eval(r#"
        const a = document.getElementById('a'), b = document.getElementById('b');
        const first = a.textTracks, second = b.textTracks, log = [];
        const markup = document.createElement('track');
        const added = a.addTextTrack('metadata');
        function record(event) {
          const owner = event.target === first ? 'a' : 'b';
          if (this !== event.target || event.currentTarget !== this ||
              !event.isTrusted || event.bubbles || event.cancelable ||
              event.eventPhase !== Event.AT_TARGET ||
              event.composedPath()[0] !== this) throw new Error('invalid event');
          const id = event instanceof TrackEvent
              ? (event.track === added ? 'script' : event.track === markup.track ? 'markup' : 'unknown')
              : (event instanceof Event ? 'event' : 'unknown');
          log.push([owner, event.type, id].join('/'));
        }
        for (const list of [first, second]) {
          list.addEventListener('addtrack', record);
          list.onremovetrack = record;
          list.onchange = record;
        }
        added.mode = 'showing';
        added.mode = 'hidden';
        a.appendChild(markup);
        b.appendChild(markup);
        a.removeTextTrack(added);
        document.implementation.createHTMLDocument().adoptNode(markup);
        log.length === 0 && first.length === 0 && second.length === 0;
    "#).unwrap().to_boolean());
    engine.pump_timers_until_quiet(10).unwrap();
    assert!(engine.eval(r#"
        log.join(',') ===
            'a/addtrack/script,a/change/event,a/addtrack/markup,a/removetrack/markup,b/addtrack/markup,a/removetrack/script,b/removetrack/markup'
    "#).unwrap().to_boolean());
    assert!(engine.host.take_console().is_empty());
}

#[test]
fn webvtt_cue_html_creates_fresh_inert_fragments_with_timestamp_nodes() {
    let mut engine = engine_with("<p>page</p>");
    assert!(engine.eval(r#"
        const cue = new VTTCue(0, 3,
          '<v.note  Ada &amp; Bob ><ruby>A<rt>B</ruby></v><0:00:02.125>' +
          '<lang fr><b>oui</b></lang><img src=x onerror=alert(1)>&#x2713;');
        const first = cue.getCueAsHTML();
        const second = cue.getCueAsHTML();
        const [voice, timestamp, french, text] = first.childNodes;
        voice.textContent = 'changed';
        first instanceof DocumentFragment && first !== second &&
          voice.ownerDocument === document && voice.localName === 'span' &&
          voice.className === 'note' && voice.title === 'Ada & Bob' &&
          second.firstChild.firstChild.lastChild.localName === 'rt' &&
          timestamp instanceof ProcessingInstruction && timestamp.target === 'timestamp' &&
          timestamp.data === '00:00:02.125' && french.lang === 'fr' &&
          french.firstChild.localName === 'b' && text instanceof Text &&
          text.data === '✓' && first.querySelector('img') === null &&
          first.childNodes.length === 4;
    "#).unwrap().to_boolean());
}

#[test]
fn webvtt_reads_cue_settings_and_preserves_shared_region_identity() {
    let mut engine = engine_with("<video><track id=t></video>");
    engine.eval(r#"
        const element = document.getElementById('t');
        const track = element.track;
        element.src = 'data:text/vtt,' + encodeURIComponent(
          'WEBVTT\n\nREGION\nid:notes width:45.5% lines:4 regionanchor:20%,80% scroll:up\n\n' +
          '00:00.000 --> 00:01.000 region:notes position:25%,line-left align:end\nA\n\n' +
          '00:01.000 --> 00:02.000 region:notes\nB\n\n' +
          '00:02.000 --> 00:03.000 region:notes line:-0,center size:90% vertical:rl\nC\n'
        );
        track.mode = 'hidden';
    "#).unwrap();
    engine.pump_timers_until_quiet(10).unwrap();
    assert!(engine.eval(r#"
        const [a, b, c] = track.cues;
        const region = a.region;
        region.id = 'updated';
        const original = a.position;
        let rejected = false;
        try { a.position = 101; } catch (error) { rejected = error.name === 'IndexSizeError'; }
        region instanceof VTTRegion && region === b.region && b.region.id === 'updated' &&
          region.width === 45.5 && region.lines === 4 && region.regionAnchorX === 20 &&
          region.regionAnchorY === 80 && region.scroll === 'up' &&
          rejected && a.position === original && a.position === 25 &&
          a.positionAlign === 'line-left' && a.align === 'end' &&
          c.region === null && c.vertical === 'rl' && c.lineAlign === 'center' &&
          c.snapToLines && Object.is(c.line, 0) && c.size === 90;
    "#).unwrap().to_boolean());
}

#[test]
fn media_clock_updates_live_cues_dispatches_ordered_events_and_requests_pause() {
    let mut engine = engine_with("<video id=v><track id=t></video>");
    let video = engine.host.doc.borrow().get_element_by_id("v").unwrap();
    engine.eval(r#"
        const element = document.getElementById('t'), track = element.track;
        const log = [];
        track.mode = 'hidden';
        const active = track.activeCues;
        for (const [id, start, end] of [['a', 0.1, 0.2], ['b', 0.3, 0.4], ['c', 0.5, 1]]) {
            const cue = new VTTCue(start, end, id);
            cue.id = id;
            cue.pauseOnExit = id === 'b';
            cue.onenter = event => log.push(event.isTrusted && event.target === cue ? 'enter ' + id : 'bad');
            cue.addEventListener('exit', () => log.push('exit ' + id), {once: true});
            track.addCue(cue);
        }
        track.oncuechange = () => log.push('track ' + [...active].map(c => c.id).join(''));
        element.oncuechange = () => log.push('element ' + [...active].map(c => c.id).join(''));
    "#).unwrap();

    assert!(!engine.update_media_cues(video, Some(0.0), true, false).unwrap());
    assert!(!engine.update_media_cues(video, Some(0.15), true, false).unwrap());
    engine.pump_timers().unwrap();
    assert!(engine.eval("active === track.activeCues && active[0].id === 'a'").unwrap().to_boolean());

    // One sample spans the complete second cue.
    assert!(engine.update_media_cues(video, Some(0.6), true, false).unwrap());
    engine.pump_timers().unwrap();
    assert!(engine.eval(r#"
        active.length === 1 && active[0].id === 'c' &&
          log.join(',') === 'enter a,track a,element a,exit a,enter b,exit b,enter c,track c,element c'
    "#).unwrap().to_boolean());

    assert!(!engine.update_media_cues(video, Some(0.6), false, false).unwrap());
    engine.pump_timers().unwrap();
    assert!(engine.eval("active[0].id === 'c' && log.length === 9").unwrap().to_boolean());
    assert!(!engine.update_media_cues(video, Some(1.0), false, true).unwrap());
    engine.pump_timers().unwrap();
    assert!(engine.eval("active.length === 0 && log.slice(-3).join(',') === 'exit c,track ,element '")
        .unwrap().to_boolean());
}

#[test]
fn media_caption_frame_reflects_showing_tracks_and_live_edits_while_paused() {
    let mut engine = engine_with("<video id=v><track id=t default></video>");
    let video = engine.host.doc.borrow().get_element_by_id("v").unwrap();
    engine.eval(r#"
        const video = document.getElementById('v'), markup = document.getElementById('t');
        markup.src = 'data:text/vtt,' + encodeURIComponent('WEBVTT\n\n00:00.000 --> 00:02.000\nFile');
        const added = video.addTextTrack('captions');
        const region = new VTTRegion();
        const sameValues = new VTTRegion();
        for (const [text, owner] of [['First script cue', region], ['Second script cue', region],
                                    ['Separate region', sameValues]]) {
            const cue = new VTTCue(0, 2, text);
            cue.region = owner;
            added.addCue(cue);
        }
        added.mode = 'showing';
        const hidden = video.addTextTrack('subtitles');
        hidden.addCue(new VTTCue(0, 2, 'Hidden'));
        const metadata = video.addTextTrack('metadata');
        metadata.mode = 'showing';
        metadata.addCue(new VTTCue(0, 2, 'Metadata'));
    "#).unwrap();
    engine.pump_timers_until_quiet(10).unwrap();
    engine.update_media_cues(video, Some(0.5), false, false).unwrap();
    let frame = engine.media_caption_frame(video).unwrap();
    let texts: Vec<_> = frame.cues.iter().map(|cue| cue.text.as_str()).collect();
    assert_eq!(texts, ["File", "First script cue", "Second script cue", "Separate region"]);
    assert_eq!(frame.regions.len(), 2);
    let region_key = frame.regions[0].display_key;
    let cue_key = frame.cues[1].display_key;
    assert_ne!(region_key, frame.regions[1].display_key);
    assert_ne!(cue_key, frame.cues[2].display_key);
    assert_eq!(frame.cues.iter().map(|cue| cue.region).collect::<Vec<_>>(), [None, Some(0), Some(0), Some(1)]);

    engine.eval(r#"
        markup.track.mode = 'hidden';
        region.width = 27;
        const cue = added.cues[0];
        cue.text = 'Updated';
        cue.position = 75;
        added.removeCue(added.cues[2]);
    "#).unwrap();
    engine.pump_timers_until_quiet(10).unwrap();
    let frame = engine.media_caption_frame(video).unwrap();
    assert_eq!(frame.cues.len(), 2);
    assert_eq!(frame.cues[0].text, "Updated");
    assert_eq!(frame.cues[0].settings.position, Some(75.0));
    assert_eq!(frame.regions.len(), 1);
    assert_eq!(frame.regions[0].settings.width, 27.0);
    assert_eq!(frame.regions[0].display_key, region_key);
    assert_eq!(frame.cues[0].display_key, cue_key);
}

#[test]
fn media_caption_frame_includes_default_tracks_with_page_scripting_disabled() {
    let mut document = donnatella_html::parse(
        "<video id=v><track default src='data:text/vtt,WEBVTT%0A%0A00:00.000%20--%3E%2000:01.000%0ACaption'></video>",
    );
    document.scripting_enabled = false;
    let video = document.get_element_by_id("v").unwrap();
    let mut engine = JsEngine::new(document).unwrap();
    engine.pump_timers_until_quiet(10).unwrap();
    engine.update_media_cues(video, Some(0.5), true, false).unwrap();
    let frame = engine.media_caption_frame(video).unwrap();
    assert_eq!(frame.cues.len(), 1);
    assert_eq!(frame.cues[0].text, "Caption");
}

#[test]
fn media_seek_updates_active_cues_and_reports_only_the_destination() {
    let mut engine = engine_with("<video id=v></video>");
    let video = engine.host.doc.borrow().get_element_by_id("v").unwrap();
    engine.enable_native_media();
    engine.eval(r#"
        const video = document.getElementById("v"), track = video.addTextTrack("subtitles");
        const events = [];
        track.mode = "hidden";
        for (const [id, start, end] of [["old", 0, 1], ["skipped", 1, 2], ["new", 2, 4]]) {
            const cue = new VTTCue(start, end, id);
            cue.id = id;
            cue.pauseOnExit = true;
            cue.onenter = () => events.push("enter " + id);
            cue.onexit = () => events.push("exit " + id);
            track.addCue(cue);
        }
        video.onseeked = () => events.push("seeked " + track.activeCues[0].id);
    "#).unwrap();
    let mut position = donnatella_js::MediaPosition {
        seconds: 0.5, duration: Some(8.0), seekable: Some((0.0, 8.0)), ready_state: 4, playing: true,
        ..Default::default()
    };
    engine.update_media_cues(video, Some(position.seconds), true, false).unwrap();
    engine.update_media_position(video, Some(position)).unwrap();
    engine.pump_timers().unwrap();
    assert!(engine.eval(r#"
        video.currentTime = 2.5;
        video.seeking && video.currentTime === 2.5 && video.seekable instanceof TimeRanges &&
        video.seekable.start(0) === 0 && video.seekable.end(0) === 8
    "#).unwrap().to_boolean());
    let [donnatella_js::MediaCommand::Seek { seek, .. }] = engine.take_media_commands()[..] else {
        panic!("expected a native seek");
    };
    assert!(!engine.seek_media_cues(video, seek.seconds, true, false).unwrap());
    position.seconds = seek.seconds;
    position.completed_seek = Some(seek.id);
    engine.update_media_position(video, Some(position)).unwrap();
    engine.pump_timers().unwrap();
    assert!(engine.eval(r#"
        !video.seeking && video.currentTime === 2.5 &&
        events.sort().join() === "enter new,enter old,exit old,seeked new"
    "#).unwrap().to_boolean());
}

#[test]
fn concurrent_media_timelines_keep_independent_active_cues() {
    let mut engine = engine_with("<video id=a></video><video id=b></video>");
    let a = engine.host.doc.borrow().get_element_by_id("a").unwrap();
    let b = engine.host.doc.borrow().get_element_by_id("b").unwrap();
    engine.eval(r#"
        const videoA = document.getElementById("a"), videoB = document.getElementById("b");
        const trackA = videoA.addTextTrack("captions"), trackB = videoB.addTextTrack("captions");
        trackA.mode = trackB.mode = "showing";
        const cueA = new VTTCue(0, 1, "A"), cueB = new VTTCue(1, 2, "B");
        trackA.addCue(cueA);
        trackB.addCue(cueB);
    "#).unwrap();
    engine.update_media_cues(a, Some(0.5), false, false).unwrap();
    engine.update_media_cues(b, Some(1.5), true, false).unwrap();
    engine.eval("cueA.text = 'Paused A'; cueB.endTime = 3;").unwrap();
    engine.pump_timers().unwrap();
    assert_eq!(engine.media_caption_frame(a).unwrap().cues[0].text, "Paused A");
    assert_eq!(engine.media_caption_frame(b).unwrap().cues[0].text, "B");
    engine.clear_media_cues(a);
    assert!(engine.media_caption_frame(a).unwrap().cues.is_empty());
    assert_eq!(engine.media_caption_frame(b).unwrap().cues[0].text, "B");
    engine.update_media_cues(a, None, false, false).unwrap();
    assert!(engine.media_caption_frame(b).unwrap().cues.is_empty());
}

#[test]
fn form_data_constructor_dispatches_a_shared_event_then_copies_entries() {
    let mut e = engine_with(
        "<!doctype html><form id=f><input name=field value=original><input name=upload type=file><input name=empty type=file><button id=send name=send value=ok></button></form>",
    );
    e.eval(r#"
        const form = document.getElementById('f');
        const button = document.getElementById('send');
        const file = new File(['sample'], 'note.txt', {type:'text/plain'});
        const transfer = new DataTransfer();
        transfer.items.add(file);
        form.querySelector('[name=upload]').files = transfer.files;

        let seen, dispatched, bubbles = 0, recursiveError;
        const orphan = document.createElement('section');
        orphan.appendChild(form);
        form.addEventListener('formdata', e => {
            try { new FormData(form); } catch (err) { recursiveError = err; }
            e.formData.set('field', 'updated');
            e.formData.append('field', 'duplicate');
        });
        orphan.onformdata = e => {
            if (!(e instanceof FormDataEvent && e instanceof Event && e.bubbles &&
                  !e.cancelable && e.isTrusted && e.target === form)) return;
            seen = e.formData;
            dispatched = e;
            bubbles++;
        };
        const data = new FormData(form, button);
        if (bubbles !== 1 || data === seen || recursiveError?.name !== 'InvalidStateError')
            throw new Error('formdata event and recursive construction');
        if (data.get('upload') !== file || data.get('empty').name !== '' ||
            data.get('empty').type !== 'application/octet-stream' || data.get('send') !== 'ok')
            throw new Error('file identity and submitter entries');
        if (data.getAll('field').join() !== 'updated,duplicate') throw new Error('listener mutation');
        seen.delete('field');
        if (data.get('field') !== 'updated') throw new Error('the constructor must copy the entry list');

        const iterator = data.keys();
        if (iterator.next().value !== 'field') throw new Error('form data insertion order');
        data.delete('field');
        data.append('new', 'value');
        if ([...iterator].join() !== 'empty,send,new') throw new Error('iterator must remain live');
        data.append('unpaired', '\uDC01');
        if (data.get('unpaired') !== '\uFFFD') throw new Error('USVString conversion');

        orphan.dispatchEvent(dispatched);
        if (dispatched.isTrusted) throw new Error('a redispatched event is untrusted');
        const event = new FormDataEvent('example', {formData:data, cancelable:true});
        if (event.formData !== data || event.isTrusted || !event.cancelable)
            throw new Error('FormDataEvent constructor');
    "#).unwrap();
}

#[test]
fn submission_keeps_its_encoding_when_formdata_changes_accept_charset() {
    let mut engine = engine_with(
        "<!doctype html><form id=f accept-charset=windows-1252><input type=hidden name=_charset_></form>",
    );
    let submitted = Rc::new(std::cell::RefCell::new(Vec::new()));
    let received = submitted.clone();
    engine.set_form_submitter(true, Rc::new(move |_, _, _, data| {
        received.borrow_mut().push((
            data.encoding.name(),
            data.entries[0].pair_value().to_owned(),
            data.entries[1].pair_value().to_owned(),
        ));
    }));
    engine.eval(r#"
        const form = document.getElementById('f');
        if (new FormData(form).get('_charset_') !== 'UTF-8') throw new Error('FormData default encoding');
        form.addEventListener('formdata', e => {
            form.acceptCharset = 'UTF-8';
            e.formData.append('added', 'café');
        });
        form.requestSubmit();
        form.requestSubmit();
    "#).unwrap();
    assert_eq!(*submitted.borrow(), [
        ("windows-1252", "windows-1252".to_owned(), "café".to_owned()),
        ("UTF-8", "UTF-8".to_owned(), "café".to_owned()),
    ]);
}

#[test]
fn dialog_submission_uses_method_and_attachment_after_formdata() {
    let mut e = engine_with(
        "<!doctype html>
         <dialog id=stay open><form id=toGet method=dialog action=/target><input name=q value=original></form></dialog>
         <dialog id=done open><form id=toDialog><button id=send value=accepted>Submit</button></form></dialog>
         <dialog id=detached open><form id=remove method=dialog></form></dialog>",
    );
    let submitted = Rc::new(std::cell::RefCell::new(Vec::new()));
    let received = submitted.clone();
    e.set_form_submitter(true, Rc::new(move |doc, form, _, entries| {
        let value = entries.entries[0].pair_value().to_owned();
        received.borrow_mut().push((doc.get_attribute(form, "method").unwrap().to_owned(), value));
    }));
    e.eval(r#"
        const toGet = document.getElementById('toGet');
        const toDialog = document.getElementById('toDialog');
        const removable = document.getElementById('remove');
        const send = document.getElementById('send');
        let seen = [];
        toGet.addEventListener('submit', () => seen.push('submit-get'));
        toGet.addEventListener('formdata', event => {
            seen.push('data-get');
            event.formData.set('q', 'updated');
            toGet.method = 'get';
        });
        toDialog.addEventListener('submit', () => seen.push('submit-dialog'));
        toDialog.addEventListener('formdata', () => {
            seen.push('data-dialog');
            send.formMethod = 'dialog';
        });
        removable.addEventListener('formdata', () => {
            seen.push('data-remove');
            removable.remove();
        });

        toGet.requestSubmit();
        toDialog.requestSubmit(send);
        removable.submit();
        const done = document.getElementById('done');
        if (!document.getElementById('stay').open || done.open || done.returnValue !== 'accepted'
            || !document.getElementById('detached').open)
            throw new Error('submission used stale dialog method or form connection');
        if (seen.join() !== 'submit-get,data-get,submit-dialog,data-dialog,data-remove')
            throw new Error('incorrect event order: ' + seen);
    "#).unwrap();
    assert_eq!(*submitted.borrow(), [("get".to_owned(), "updated".to_owned())]);
}

#[test]
fn form_data_mutations_feed_the_submission_handler() {
    let mut e = engine_with(
        "<!doctype html><form id=f><input name=field value=original><button id=send name=send value=ok></button></form><dialog id=d open><form id=close method=dialog></form></dialog>",
    );
    let submitted = Rc::new(std::cell::RefCell::new(Vec::new()));
    let received = submitted.clone();
    e.set_form_submitter(
        true,
        Rc::new(move |doc, form, _, entries| {
            let values: Vec<_> = entries.entries
                .iter()
                .map(|entry| (entry.name.clone(), entry.pair_value().to_owned()))
                .collect();
            received.borrow_mut().push((
                doc.get_attribute(form, "action").unwrap_or("").to_owned(),
                values,
            ));
        }),
    );
    e.eval(
        r#"
        const form = document.getElementById('f');
        const button = document.getElementById('send');
        let canceled = true, order = [], bubbled = 0;
        document.onformdata = () => bubbled++;
        window.onformdata = () => bubbled++;
        form.addEventListener('submit', e => {
            order.push('submit');
            if (canceled) e.preventDefault();
        });
        form.addEventListener('formdata', e => {
            order.push('formdata');
            form.submit();
            form.action = '/updated';
            e.formData.set('field', 'updated');
            e.formData.append('added', new Blob(['payload']), 'note.txt');
        });
        form.requestSubmit(button);
        canceled = false;
        form.requestSubmit(button);
        form.submit();
        const dialog = document.getElementById('d');
        const closeForm = document.getElementById('close');
        closeForm.addEventListener('formdata', event => {
            if (!dialog.open || !event.isTrusted) throw new Error('expected formdata before closing');
            order.push('dialog-formdata');
        });
        closeForm.submit();
        if (dialog.open) throw new Error('dialog did not close');
        if (order.join() !== 'submit,submit,formdata,formdata,dialog-formdata' || bubbled !== 6)
            throw new Error('event ordering, cancellation, or recursion');
        form.addEventListener('formdata', () => form.remove(), {once:true});
        form.submit();
    "#,
    )
    .unwrap();
    assert_eq!(
        *submitted.borrow(),
        [
            (
                "/updated".to_owned(),
                vec![
                    ("field".to_owned(), "updated".to_owned()),
                    ("send".to_owned(), "ok".to_owned()),
                    ("added".to_owned(), "note.txt".to_owned())
                ]
            ),
            (
                "/updated".to_owned(),
                vec![
                    ("field".to_owned(), "updated".to_owned()),
                    ("added".to_owned(), "note.txt".to_owned())
                ]
            ),
        ]
    );
}

#[test]
fn dirname_reflection_and_successful_control_entries() {
    let mut e = engine_with(r#"<!doctype html><form id=f dir=rtl>
        <input id=text name=text value=hello dir=auto dirname=text.dir>
        <input id=invalid name=invalid type=unknown value="123" dir=auto dirname=invalid.dir>
        <textarea id=area name=area dir=auto dirname=area.dir>initial</textarea>
        <input type=hidden name=_charset_ dirname=charset.dir>
        <input id=submit type=submit name=submit value=go dirname=submit.dir>
        <input type=number name=number value=2 dirname=number.dir>
        <input name=disabled disabled dirname=disabled.dir><input dirname=unnamed.dir>
        </form>"#);
    assert!(e.eval(r#"
        const f = document.getElementById('f');
        const text = document.getElementById('text');
        const area = document.getElementById('area');
        const submit = document.getElementById('submit');
        text.dirName === 'text.dir' && area.dirName === 'area.dir' &&
        ((area.dirName = 'edited.dir'), area.getAttribute('dirname') === 'edited.dir') &&
        ((text.setAttribute('dirname', 'new.dir')), text.dirName === 'new.dir');
    "#).unwrap().to_boolean());
    assert!(e.eval(r#"
        text.value = 'שלום'; area.value = 'שלום';
        const data = new FormData(f, submit);
        data.get('new.dir') === 'rtl' && data.get('edited.dir') === 'rtl' &&
        data.get('invalid.dir') === 'ltr' && data.get('charset.dir') === 'rtl' &&
        data.get('submit.dir') === 'rtl' && !data.has('number.dir') &&
        !data.has('disabled.dir') && !data.has('unnamed.dir') &&
        !new FormData(f).has('submit.dir');
    "#).unwrap().to_boolean());
}

#[test]
fn dirname_matches_pinned_wpt_input_type_matrix() {
    let mut e = engine_with("<!doctype html><form id=f><textarea name=area dirname=area.dir></textarea></form>");
    assert!(e.eval(r#"
        const form = document.getElementById('f');
        const applies = ['hidden', 'text', 'search', 'tel', 'url', 'email', 'password', 'submit'];
        const excluded = ['date', 'month', 'week', 'time', 'datetime-local', 'number', 'range',
                          'color', 'checkbox', 'radio', 'file', 'image', 'reset', 'button'];
        let submitter;
        for (const type of [...applies, ...excluded]) {
            const input = document.createElement('input');
            input.type = type; input.name = type; input.dirName = type + '.dir';
            if (type === 'checkbox' || type === 'radio') input.checked = true;
            form.appendChild(input);
            if (type === 'submit') submitter = input;
        }
        const data = new FormData(form, submitter);
        applies.every(type => data.get(type + '.dir') === 'ltr') &&
        excluded.every(type => !data.has(type + '.dir')) && data.get('area.dir') === 'ltr';
    "#).unwrap().to_boolean());
}

#[test]
fn popover_invokers_dispatch_cancelable_transitions_and_share_the_dialog_top_layer() {
    let mut engine = engine_with(concat!(
        "<button id=trigger popovertarget=popup>Show</button>",
        "<button id=command commandfor=popup command=hide-popover>Hide</button>",
        "<input id=opener type=button value=Open popovertargetaction=show>",
        "<div id=popup popover><input id=inside autofocus></div><dialog id=modal></dialog>",
    ));
    assert!(engine.eval(r#"
        const byId = id => document.getElementById(id);
        const trigger = byId('trigger'), command = byId('command');
        const popup = byId('popup'), inside = byId('inside'), modal = byId('modal');
        const changes = [];
        const queued = [];
        popup.ontoggle = event => queued.push([event.oldState, event.newState, event.source.id].join(':'));
        popup.addEventListener('beforetoggle', event => {
            changes.push([event.oldState, event.newState, event.cancelable, event.source.id].join(':'));
            if (changes.length === 1) event.preventDefault();
        });
        trigger.focus();
        trigger.click();
        if (popup.matches(':popover-open')) throw Error('canceled open');
        trigger.click();
        if (!popup.matches(':popover-open') || document.activeElement !== inside) throw Error('open with autofocus');
        command.click();
        if (popup.matches(':popover-open') || document.activeElement !== trigger) throw Error('close and restore');
        changes.join(',') === 'closed:open:true:trigger,closed:open:true:trigger,open:closed:false:command'
    "#).unwrap().to_boolean());
    engine.pump_timers_until_quiet(10).unwrap();
    assert!(engine.eval("queued.join(',') === 'closed:closed:command'").unwrap().to_boolean());
    assert!(engine.eval(r#"
        modal.showModal();
        popup.popover = 'manual';
        const opener = byId('opener');
        opener.popoverTargetElement = popup;
        opener.click();
        opener.popoverTargetElement === popup && popup.matches(':popover-open') && modal.open
    "#).unwrap().to_boolean());
    {
        let doc = engine.host.doc.borrow();
        assert_eq!(doc.top_layer(), &[doc.get_element_by_id("modal").unwrap(), doc.get_element_by_id("popup").unwrap()]);
    }
    assert!(engine.eval("!popup.togglePopover({force: false, source: trigger}) && modal.open").unwrap().to_boolean());
}

#[test]
fn popover_dismissal_preserves_nested_ancestors_and_manual_popups() {
    let mut engine = engine_with(concat!(
        "<div id=parent popover><span id=inside></span><div id=child popover></div></div>",
        "<div id=other popover></div><div id=manual popover=manual></div>",
    ));
    engine.eval(r#"
        const get = id => document.getElementById(id);
        const parentPopup = get('parent'), childPopup = get('child'), other = get('other'), manual = get('manual');
        const open = element => element.matches(':popover-open');
        parentPopup.showPopover();
        childPopup.showPopover();
        manual.showPopover();
        if (![parentPopup, childPopup, manual].every(open)) throw Error('nested and manual popovers');
    "#).unwrap();
    let inside = engine.host.doc.borrow().get_element_by_id("inside").unwrap();
    engine.dismiss_popovers_at(Some(inside)).unwrap();
    assert!(engine.eval("open(parentPopup) && !open(childPopup) && open(manual)").unwrap().to_boolean());
    engine.eval("other.showPopover()").unwrap();
    assert!(engine.eval("!open(parentPopup) && open(other) && open(manual)").unwrap().to_boolean());
    assert!(engine.request_popover_close().unwrap());
    assert!(!engine.request_popover_close().unwrap());
    assert!(engine.eval("!open(other) && open(manual)").unwrap().to_boolean());
    engine.eval("manual.remove()").unwrap();
    assert!(engine.host.doc.borrow().top_layer().is_empty());
}

#[test]
fn interactive_validation_reports_only_uncanceled_invalid_controls() {
    let mut engine = engine_with("<!doctype html><form id=f><input id=a required><input id=b required></form>");
    let (a, b) = {
        let doc = engine.host.doc.borrow();
        (doc.get_element_by_id("a").unwrap(), doc.get_element_by_id("b").unwrap())
    };
    engine.eval("var f=document.getElementById('f'), a=document.getElementById('a'), b=document.getElementById('b');
        var seen=[]; a.addEventListener('invalid', e => { seen.push('a'); e.preventDefault(); });
        b.addEventListener('invalid', () => seen.push('b'));").unwrap();
    assert_eq!(engine.eval("f.checkValidity()").unwrap().as_boolean(), Some(false));
    assert_eq!(engine.take_validation_feedback(), None);
    assert_eq!(engine.eval("f.reportValidity()").unwrap().as_boolean(), Some(false));
    assert_eq!(engine.take_validation_feedback(), Some(b));
    assert_eq!(engine.eval("document.activeElement === b").unwrap().as_boolean(), Some(true));
    assert_eq!(engine.eval("a.reportValidity()").unwrap().as_boolean(), Some(false));
    assert_eq!(engine.take_validation_feedback(), None, "canceled invalid event suppresses feedback");
    assert_eq!(engine.eval("seen.join() === 'a,b,a,b,a'").unwrap().as_boolean(), Some(true));
    assert_eq!(engine.host.doc.borrow().validation_message(a), "Please fill out this field.");
    let form = engine.host.doc.borrow().get_element_by_id("f").unwrap();
    assert!(engine.dispatch_submit_event(form, None).unwrap());
    assert_eq!(engine.take_validation_feedback(), Some(b));
    engine.eval("f.setAttribute('novalidate', '')").unwrap();
    assert!(!engine.dispatch_submit_event(form, None).unwrap());
    assert_eq!(engine.take_validation_feedback(), None);

    let mut fixed = engine_with("<!doctype html><input id=i required>");
    fixed.eval("var i=document.getElementById('i'); i.addEventListener('invalid', () => { i.value = 'fixed'; });").unwrap();
    assert_eq!(fixed.eval("i.reportValidity()").unwrap().as_boolean(), Some(false));
    assert_eq!(fixed.take_validation_feedback(), None, "a repaired control must not receive stale feedback");
}

#[test]
fn validation_snapshot_stamp_tracks_timer_mutations() {
    let mut engine = engine_with("<!doctype html><input id=i required>");
    engine.eval("var i=document.getElementById('i'); i.reportValidity(); setTimeout(() => { i.value='fixed'; }, 0)").unwrap();
    assert!(engine.take_validation_feedback().is_some());
    let stamp = engine.host.validation_stamp();
    assert!(stamp.is_current());
    engine.pump_timers_until_quiet(5).unwrap();
    assert!(!stamp.is_current(), "timer mutation invalidates an already queued snapshot");
    assert!(engine.eval("i.checkValidity()").unwrap().to_boolean());

    let mut engine = engine_with("<!doctype html><input id=i required>");
    engine.eval("var i=document.getElementById('i'); i.reportValidity(); i.value='fixed'").unwrap();
    assert_eq!(engine.take_validation_feedback(), None, "same-task repair cancels queued feedback");
}

#[test]
fn details_content_computed_style_is_live_and_read_only() {
    let doc = donnatella_html::parse(r#"
        <style>
          details { width: 200px; background-color: blue; color: #005500 }
          details::details-content {
            width: 50%; height: 35px; background-color: red; --side: 3px
          }
          details[open]::details-content { background-color: green }
          details[open]::details-content::before {
            content: "extra"; display: block; width: 25%; height: 5px; color: inherit
          }
          .show::details-content { content-visibility: visible }
        </style>
        <details><summary>Toggle</summary><p>Body</p></details>
    "#);
    let mut engine = donnatella_js::JsEngine::new(doc).unwrap();
    engine.eval(r#"
        const details = document.querySelector("details");
        const style = getComputedStyle(details, "::details-content");
        function equal(actual, expected) {
          if (actual !== expected) throw Error("Expected " + expected + ", got " + actual);
        }
        equal(style.contentVisibility, "hidden");
        equal(style.width, "100px");
        equal(style.height, "35px");
        equal(style.backgroundColor, "rgb(255, 0, 0)");
        equal(style.getPropertyValue("--side"), "3px");
        details.open = true;
        equal(style.contentVisibility, "visible");
        equal(style.backgroundColor, "rgb(0, 128, 0)");
        const before = getComputedStyle(details, "::details-content::before");
        equal(before.width, "25px");
        equal(before.color, "rgb(0, 85, 0)");
        equal(before.content, '"extra"');
        let error;
        try { style.setProperty("color", "red"); } catch (e) { error = e.name; }
        equal(error, "NoModificationAllowedError");
        equal(details.style.color, "");
        equal(getComputedStyle(details, "::details-content ").length, 0);
        equal(getComputedStyle(details, "::unknown").width, "");
        equal(getComputedStyle(document.querySelector("summary"), "::details-content").length, 0);
        details.open = false;
        details.className = "show";
        equal(style.contentVisibility, "visible");
    "#).unwrap();
}

#[test]
fn computed_style_views_follow_flat_tree_and_frame_visibility() {
    let mut engine = engine_with(
        "<section><iframe></iframe></section><div id=host><p>Light content</p></div>",
    );
    let result = engine.eval(r#"
        const frame = document.querySelector("iframe");
        const child = frame.contentDocument.documentElement;
        const childStyle = frame.contentWindow.getComputedStyle(child);
        if (childStyle.length === 0 || childStyle.color === "") throw Error("Visible frame has no styles");
        frame.parentElement.style.display = "none";
        if (childStyle.length !== 0 || childStyle.color !== "") throw Error("Hidden frame styles");
        frame.parentElement.style.display = "block";
        if (childStyle.length === 0 || childStyle.color === "") throw Error("Frame styles stayed empty");

        const host = document.getElementById("host");
        const paragraph = host.querySelector("p");
        const paragraphStyle = getComputedStyle(paragraph);
        const shadow = host.attachShadow({mode: "open"});
        if (paragraphStyle.length !== 0) throw Error("Unassigned content has styles");
        shadow.innerHTML = "<slot></slot>";
        if (paragraphStyle.display !== "block") throw Error("Assigned content has no styles");
        paragraph.setAttribute("slot", "missing");
        if (paragraphStyle.length !== 0) throw Error("Unassigned content regained styles");
    "#);
    if let Err(error) = result {
        let display = error.into_opaque(&mut engine.ctx).unwrap().to_string(&mut engine.ctx).unwrap();
        panic!("{}", display.to_std_string_escaped());
    }
}

#[test]
fn check_visibility_uses_layout_boxes_and_flat_tree_ancestors() {
    let mut engine = engine_with(r#"
        <div id=host style="opacity:0%; visibility:hidden">
            <div id=assigned style="visibility:visible"></div>
            <div id=unslotted slot=missing></div>
        </div>
        <div id=contents style="display:contents"><div id=empty></div></div>
        <select multiple><option id=option>One</option><option id=hidden hidden>Two</option></select>
    "#);
    engine.eval(r#"
        const byId = id => document.getElementById(id);
        const host = byId("host"), assigned = byId("assigned");
        host.attachShadow({mode:"open"}).innerHTML = "<slot></slot>";
        const check = Element.prototype.checkVisibility;
        if (!check.call(assigned, {visibilityProperty:true}) ||
            check.call(assigned, {checkOpacity:true}) ||
            check.call(assigned, {opacityProperty:true}) ||
            check.call(host, {checkVisibilityCSS:true}) ||
            check.call(byId("unslotted")) ||
            check.call(byId("contents")) || !check.call(byId("empty"), null) ||
            !check.call(byId("option")) || check.call(byId("hidden")) ||
            check.call(document.createElement("div"))) {
            throw Error("Incorrect box or ancestor visibility");
        }
        if (check.call(assigned, {
            get contentVisibilityAuto() { host.style.contentVisibility = "hidden"; return false; }
        }) || !check.call(host)) throw Error("Incorrect hidden contents");
        for (const invoke of [() => check.call(null), () => check.call(assigned, true)]) {
            try { invoke(); } catch (error) {
                if (error instanceof TypeError) continue;
                throw error;
            }
            throw Error("Expected TypeError");
        }
    "#).unwrap();
}

#[test]
fn custom_select_dropdown_show_picker_uses_both_appearances_and_observable_open_state() {
    let mut e = engine_with(r#"
        <style>
           select { appearance:base-select }
           #rich::picker(select) { appearance:base-select; width:140px; background:blue }
           #native::picker(ignored) { appearance:base-select }
        </style>
        <select id=rich><option id=one>One</option><option id=two selected>Two</option></select>
        <select id=native><option>Fallback</option></select>
    "#);
    e.set_viewport(500.0, Some(400.0));
    e.eval("var rich = document.getElementById('rich'), nativeSelect = document.getElementById('native'), two = rich.options[1]").unwrap();
    assert!(e.eval("!rich.matches(':open') && two.getClientRects().length === 0 &&
        getComputedStyle(rich,'::picker(select)').appearance === 'base-select'").unwrap().to_boolean());

    e.notify_user_activation(std::time::Instant::now());
    e.eval("rich.showPicker()").unwrap();
    assert!(e.take_picker_request().is_none());
    assert!(e.eval("rich.matches(':open') && document.activeElement === two &&
        two.getBoundingClientRect().width > 0 &&
        getComputedStyle(rich,'::picker(select)').width === '140px'").unwrap().to_boolean());

    e.eval("rich.size = 4; if (rich.matches(':open')) throw Error('listbox still open'); rich.removeAttribute('size')").unwrap();
    assert!(e.eval("!rich.matches(':open') && two.getClientRects().length === 0").unwrap().to_boolean());

    e.notify_user_activation(std::time::Instant::now());
    e.eval("nativeSelect.showPicker()").unwrap();
    assert_eq!(e.take_picker_request(), e.host.doc.borrow().get_element_by_id("native"));
}

#[test]
fn custom_select_dropdown_focus_observer_tracks_script_moves_and_picker_close() {
    let mut e = engine_with(r#"
        <style>select, select::picker(select) { appearance: base-select }</style>
        <form id=target></form>
        <select id=first><option>First</option></select>
        <select id=second><button>Trigger</button><option id=choice>Second</option></select>
    "#);
    let focus = donnatella_js::NativeFocus::default();
    e.publish_focus_to(focus.clone());
    let (first, second, choice) = {
        let doc = e.host.doc.borrow();
        (doc.get_element_by_id("first"), doc.get_element_by_id("second"), doc.get_element_by_id("choice"))
    };
    e.eval("first.focus()").unwrap();
    assert_eq!(focus.get(), first);
    e.eval("target.appendChild(second); second.focus()").unwrap();
    assert_eq!(focus.get(), second);

    assert!(e.show_custom_select_picker(second.unwrap()).unwrap());
    assert_eq!(focus.get(), choice);
    assert!(e.hide_custom_select_picker(true).unwrap());
    assert_eq!(focus.get(), second);
    e.eval("second.blur()").unwrap();
    assert_eq!(focus.get(), None);
}

#[test]
fn custom_select_dropdown_dismisses_with_automatic_popovers_and_dialogs() {
    let mut e = engine_with(r#"
        <style>select, select::picker(select) { appearance: base-select }</style>
        <select id=outside><option>Outside</option></select>
        <div id=ancestor popover=auto><select id=inside><option>Inside</option></select></div>
        <div id=manual popover=manual>Manual</div>
        <dialog id=dialog><select id=nested><option>Dialog</option></select></dialog>
    "#);
    let outside = e.host.doc.borrow().get_element_by_id("outside").unwrap();
    assert!(e.show_custom_select_picker(outside).unwrap());
    e.eval("manual.showPopover(); if (!outside.matches(':open')) throw Error('manual popup dismissed picker')").unwrap();
    e.eval("ancestor.showPopover(); if (outside.matches(':open')) throw Error('automatic popup left picker open')").unwrap();

    let inside = e.host.doc.borrow().get_element_by_id("inside").unwrap();
    assert!(e.show_custom_select_picker(inside).unwrap());
    e.eval("ancestor.hidePopover(); if (inside.matches(':open')) throw Error('hidden ancestor left picker open')").unwrap();

    for show in ["show", "showModal"] {
        assert!(e.show_custom_select_picker(outside).unwrap());
        e.eval(&format!("dialog.{show}(); if (outside.matches(':open')) throw Error('dialog left picker open')")).unwrap();
        let nested = e.host.doc.borrow().get_element_by_id("nested").unwrap();
        assert!(e.show_custom_select_picker(nested).unwrap());
        e.eval("dialog.close(); if (nested.matches(':open')) throw Error('closed dialog left picker open')").unwrap();
    }
}

#[test]
fn image_map_area_can_focus_through_a_rendered_image_without_a_css_box() {
    let mut e = engine_with(r##"
        <img id=image usemap="#regions" width=40 height=30>
        <map name=regions><area id=region href="#destination" shape=rect coords="0,0,40,30"></map>
        <div id=host></div>
    "##);
    e.eval(r#"
        const image = document.getElementById("image");
        const region = document.getElementById("region");
        if (getComputedStyle(region).display !== "none") throw Error("area has a CSS box");
        region.focus();
        if (document.activeElement !== region) throw Error("mapped area did not receive focus");
        region.blur();
        image.style.display = "none";
        region.focus();
        if (document.activeElement === region) throw Error("hidden image let its region focus");
        image.style.display = "";
        const shadow = document.getElementById("host").attachShadow({mode: "open"});
        shadow.moveBefore(image, null);
        region.focus();
        if (document.activeElement === region) throw Error("image in another tree let its region focus");
    "#).unwrap();
}

#[test]
fn image_map_legacy_block_content_excludes_ordinary_areas_from_focus() {
    use donnatella_html::{ParserMode, parse_with_mode};

    let markup = r##"
        <head><title>Map focus</title><style>body { margin: 0 }</style></head><body>
          <img id="image" width="40" height="30" alt="" usemap="#regions"
               src="data:image/gif;base64,R0lGODlhAQABAIAAAP///wAAACH5BAEAAAAALAAAAAABAAEAAAICRAEAOw=="/>
          <map name="regions" id="regions">
            <area id="unlinked" nohref="nohref" tabindex="0" alt="Empty" shape="rect" coords="20,0,40,30"/>
            <area id="region" href="#destination" alt="Target" shape="default"/>
            <p id="block"><a id="shaped" href="#destination" shape="default">Navigate</a></p>
          </map>
        </body>
    "##;
    let html = format!("<!doctype html><html>{markup}</html>");
    let xhtml = format!(r#"<html xmlns="http://www.w3.org/1999/xhtml">{markup}</html>"#);
    for (legacy, doc) in [
        (true, parse_with_mode(&html, ParserMode::Html4)),
        (true, donnatella_xml::parse(&xhtml).unwrap()),
        (false, donnatella_html::parse(&html)),
    ] {
        let mut engine = JsEngine::new(doc).unwrap();
        engine.eval(&format!(r#"
            const legacy = {legacy};
            const region = document.getElementById('region');
            const unlinked = document.getElementById('unlinked');
            const shaped = document.getElementById('shaped');
            const block = document.getElementById('block');
            const map = document.getElementById('regions');
            function check(target, expected) {{
                target.focus();
                if ((document.activeElement === target) !== expected) throw Error(`incorrect focus for ${{target.id}}`);
                target.blur();
            }}
            if (document.elementFromPoint(5, 5) !== (legacy ? shaped : region)) throw Error('incorrect mixed-map hit');
            check(region, !legacy);
            check(unlinked, !legacy);
            check(shaped, true);
            block.remove();
            if (document.elementFromPoint(5, 5) !== region) throw Error('area omitted from area-only map');
            check(region, true);
            check(unlinked, true);
            unlinked.removeAttribute('tabindex');
            check(unlinked, false);
            map.appendChild(block);
            check(region, !legacy);
        "#)).unwrap();
    }
}

#[test]
fn image_map_legacy_uri_references_require_the_current_document() {
    use donnatella_html::{ParserMode, parse_with_mode};

    let image = r#"<img id="image" width="40" height="30" alt=""
        src="data:image/gif;base64,R0lGODlhAQABAIAAAP///wAAACH5BAEAAAAALAAAAAABAAEAAAICRAEAOw=="/>"#;
    let region = r##"<area id="region" href="#destination" alt="Target" shape="default"/>"##;
    let html = format!("<!doctype html><head><base id='base' href='./'></head><body>{image}<map name='regions'>{region}</map></body>");
    let xhtml = format!(r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><base id="base" href="./"/></head>
        <body>{image}<map id="regions">{region}</map></body></html>"#);
    for (legacy, mut doc) in [
        (true, parse_with_mode(&html, ParserMode::Html4)),
        (true, donnatella_xml::parse(&xhtml).unwrap()),
        (false, donnatella_html::parse(&html)),
    ] {
        doc.set_url(Some("https://example.com/local/case?mode=1#old".into()));
        let mut e = JsEngine::new(doc).unwrap();
        e.eval(&format!(r##"
            const legacy = {legacy};
            const image = document.getElementById('image');
            const region = document.getElementById('region');
            const base = document.getElementById('base');
            function check(reference, expected) {{
                image.useMap = reference;
                const rect = image.getBoundingClientRect();
                const hit = document.elementFromPoint(rect.left + 5, rect.top + 5);
                if (hit !== (expected ? region : image)) throw Error(`incorrect hit for ${{reference}}`);
                region.focus();
                if ((document.activeElement === region) !== expected) throw Error(`incorrect focus for ${{reference}}`);
                region.blur();
            }}
            check('#regions', true);
            for (const ref of ['case?mode=1#regions', 'sub/../case?mode=1#regions',
                '/local/case?mode=1#regions', '//example.com/local/case?mode=1#regions',
                'https://EXAMPLE.com:443/local/case?mode=1#%72egions']) check(ref, legacy);
            for (const ref of ['case?mode=2#regions', 'other?mode=1#regions', 'case?mode=1#',
                'case?mode=1#Regions', 'regions', '#%72egions',
                'https://example.net/local/case?mode=1#regions']) check(ref, false);
            base.href = '/other/';
            check('case?mode=1#regions', false);
            check('../local/case?mode=1#regions', legacy);
            base.href = 'https://example.net/local/';
            check('/local/case?mode=1#regions', false);
            check('https://example.com/local/case?mode=1#regions', legacy);
            check('#regions', true);
            base.remove();
            check('?mode=1#regions', legacy);
        "##)).unwrap();
    }
}

#[test]
fn hidden_embed_cssom_preserves_zero_dimensions_and_author_overrides() {
    let mut e = engine_with(r#"
        <embed id=empty hidden>
        <embed id=found hidden=until-found style="height:7px">
    "#);
    e.eval(r#"
        const empty = getComputedStyle(document.getElementById("empty"));
        const found = getComputedStyle(document.getElementById("found"));
        if (empty.display !== "inline" || empty.width !== "0px" || empty.height !== "0px" ||
            found.display !== "inline" || found.width !== "0px" || found.height !== "7px" ||
            found.contentVisibility !== "visible")
            throw Error("incorrect style for a hidden embed without a resource");
    "#).unwrap();
}

#[test]
fn disabling_a_fieldset_repairs_focus_and_honors_the_first_legend() {
    let mut e = engine_with(r#"
        <fieldset id=outer>
          <legend id=caption><input id=exempt></legend>
          <legend id=other>Other caption</legend>
          <fieldset><legend><input id=nested></legend></fieldset>
        </fieldset>
    "#);
    e.eval(r#"
        const focused = [];
        document.addEventListener("blur", event => focused.push(event.target.id), true);
        nested.focus();
        if (document.activeElement !== nested) throw Error("nested control was not focused");
        outer.disabled = true;
    "#).unwrap();
    e.pump_animation_frame().unwrap();
    e.eval(r#"
        if (document.activeElement !== document.body || focused.join(",") !== "nested")
            throw Error("disabling the outer fieldset did not clear descendant focus once");
        exempt.focus();
    "#).unwrap();
    e.pump_animation_frame().unwrap();
    e.eval(r#"
        if (document.activeElement !== exempt) throw Error("first legend lost focus");
        outer.moveBefore(other, caption);
    "#).unwrap();
    e.pump_animation_frame().unwrap();
    e.eval(r#"
        if (document.activeElement !== document.body || focused.join(",") !== "nested,exempt")
            throw Error("changing the first legend did not update descendant focus");
    "#).unwrap();
}

#[test]
fn disabling_a_fieldset_repairs_focus_inside_a_customizable_listbox() {
    let mut e = engine_with(r#"
        <style>select { appearance: base-select }</style>
        <fieldset id=outer><select id=list size=3><option>One</option><option>Two</option></select></fieldset>
    "#);
    e.eval(r#"
        list.focus();
        if (document.activeElement !== list.options[0]) throw Error("listbox option was not focused");
        outer.disabled = true;
    "#).unwrap();
    e.pump_animation_frame().unwrap();
    e.eval(r#"
        if (document.activeElement !== document.body) throw Error("disabled listbox retained focus");
    "#).unwrap();
}

#[test]
fn browser_pagehide_uses_the_window_and_legacy_document_target() {
    let mut engine = JsEngine::new(donnatella_html::parse("<p>Embedded document")).unwrap();
    engine.eval(r#"
        const Transition = PageTransitionEvent;
        let notifications = 0;
        let properties = false;
        window.onpagehide = function(event) {
            notifications++;
            properties = event instanceof Transition && event.isTrusted && !event.persisted &&
                event.target === document && event.currentTarget === window && this === window &&
                event.bubbles && event.cancelable;
            event.preventDefault();
        };
        window.PageTransitionEvent = function() { throw new Error("script replacement"); };
    "#).unwrap();
    engine.dispatch_pagehide().unwrap();
    assert!(engine.eval("notifications === 1 && properties && new Transition('pageshow', { persisted: true }).persisted")
        .unwrap().to_boolean());
}
