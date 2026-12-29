use std::rc::Rc;

use donnatella_js::JsEngine;
use donnatella_render::StylesheetResource;

#[test]
fn detached_documents_deliver_inline_stylesheet_results_without_fetches() {
    let mut doc = donnatella_html::parse("<!doctype html><p>Active</p>");
    doc.set_url(Some("https://example.test/page.html".into()));
    let mut engine = JsEngine::new(doc).unwrap();
    let fetches = Rc::new(std::cell::Cell::new(0));
    let count = fetches.clone();
    engine.set_stylesheet_resource_loader(Rc::new(move |url| {
        assert_eq!(url, "https://example.test/real.css");
        count.set(count.get() + 1);
        Some(StylesheetResource::from_bytes(b"p { color: green }".to_vec(), true))
    }));
    engine.eval(r#"
        const events = [];
        const detached = document.implementation.createHTMLDocument();
        const nested = detached.implementation.createHTMLDocument();
        function style(doc, label, url) {
            const element = doc.createElement('style');
            element.textContent = `@import url(${url});`;
            element.onload = () => events.push(label + ':load');
            element.onerror = () => events.push(label + ':error');
            return element;
        }
        const relative = style(detached, 'relative', '/missing.css');
        const absolute = style(nested, 'absolute', 'https://example.test/real.css');
        const template = detached.createElement('template');
        template.content.append(style(detached, 'template', 'https://example.test/real.css'));
        detached.head.append(relative, template);
        nested.head.append(absolute);
        if (events.length || detached.baseURI !== 'about:blank' || nested.defaultView !== null)
            throw Error('detached document state');
    "#).unwrap();
    engine.pump_stylesheet_tasks().unwrap();
    assert_eq!(fetches.get(), 0);
    engine.eval(r#"
        if (events.join() !== 'relative:load,absolute:error') throw Error(events.join());
        document.head.append(document.adoptNode(absolute));
    "#).unwrap();
    engine.pump_stylesheet_tasks().unwrap();
    engine.pump_stylesheet_tasks().unwrap();
    assert_eq!(fetches.get(), 1);
    engine.eval(r#"
        if (events.join() !== 'relative:load,absolute:error,absolute:load') throw Error(events.join());
    "#).unwrap();
}

#[test]
fn initial_frame_stylesheets_dispatch_per_document() {
    let mut doc = donnatella_html::parse("<iframe id=first></iframe><iframe id=second></iframe>");
    doc.set_url(Some("https://example.test/directory/index.html".into()));
    let mut engine = JsEngine::new(doc).unwrap();
    engine.set_stylesheet_resource_loader(Rc::new(|url| {
        assert_eq!(url, "https://example.test/directory/good.css");
        Some(StylesheetResource::from_bytes(b"p {color: green}".to_vec(), true))
    }));
    engine.eval(r#"
        globalThis.results = [];
        const first = document.getElementById('first').contentDocument;
        const second = document.getElementById('second').contentDocument;
        for (const [doc, path] of [[first, 'file:///nope.css'], [second, 'good.css']]) {
            const link = doc.createElement('link');
            link.rel = 'stylesheet';
            link.href = path;
            link.addEventListener('load', event => results.push([event.type, event.target.ownerDocument === doc]));
            link.addEventListener('error', event => results.push([event.type, event.target.ownerDocument === doc]));
            doc.head.append(link);
        }
        if (results.length) throw Error('stylesheet events fired synchronously');
    "#).unwrap();
    engine.pump_stylesheet_tasks().unwrap();
    engine.pump_stylesheet_tasks().unwrap();
    engine.eval(r#"
        if (JSON.stringify(results) !== '[["error",true],["load",true]]' ||
            second.styleSheets[0].cssRules[0].cssText !== 'p { color: green; }')
            throw Error(JSON.stringify(results));
    "#).unwrap();
}

#[test]
fn associated_stylesheets_follow_owner_lifetime_and_preserve_list_identity() {
    let doc = donnatella_html::parse(
        "<style id=first title=normal>p { color: red; }</style><style id=second></style>
         <style type=text/plain id=ignored>p { color: green; }</style><p id=text>content</p>",
    );
    let mut engine = JsEngine::new(doc).unwrap();
    engine.eval(r#"
        const sheets = document.styleSheets;
        const first = document.getElementById('first');
        const sheet = first.sheet;
        const rule = sheet.cssRules[0];
        if (!(sheets instanceof StyleSheetList) || sheets !== document.styleSheets ||
            sheets.length !== 2 || sheets.item(0) !== sheet || sheets[0] !== sheet ||
            sheets[2] !== undefined || sheets.item(2) !== null || !(1 in sheets) ||
            Reflect.ownKeys(sheets).join(',') !== '0,1')
            throw Error('live sheet list');
        if (!(sheet instanceof CSSStyleSheet) || !(sheet instanceof StyleSheet) ||
            sheet.ownerNode !== first || sheet.href !== null || sheet.title !== 'normal' ||
            sheet.type !== 'text/css' || sheet.rules !== sheet.cssRules ||
            !(sheet.cssRules instanceof CSSRuleList) || !(rule instanceof CSSStyleRule) ||
            rule.cssText !== 'p { color: red; }' || rule.parentStyleSheet !== sheet ||
            document.getElementById('ignored').sheet !== null)
            throw Error('associated inline sheet or rule identity');
        const second = sheets[1];
        first.title = 'revised';
        if (sheet.title !== 'revised') throw Error('live title');
        sheet.disabled = true;
        if (!first.disabled || !sheet.disabled || sheets[0] !== sheet ||
            getComputedStyle(document.getElementById('text')).color === 'rgb(255, 0, 0)')
            throw Error('CSSOM disabling');
        first.disabled = false;
        if (sheet.disabled || getComputedStyle(document.getElementById('text')).color !== 'rgb(255, 0, 0)')
            throw Error('reactivated stylesheet');
        first.remove();
        document.head.appendChild(first);
        if (sheet.ownerNode !== null || first.sheet === sheet || sheets[0] !== second ||
            sheets[1] !== first.sheet || sheet.cssRules[0] !== rule)
            throw Error('reassociated style');
        const old = first.sheet;
        first.textContent = '';
        if (old.ownerNode !== null || first.sheet === old || first.sheet.cssRules.length !== 0)
            throw Error('replaced stylesheet text');
    "#).unwrap();
}

#[test]
fn cached_stylesheet_bytes_decode_for_each_xhtml_link_owner() {
    let mut doc = donnatella_xml::parse(r#"
        <html xmlns="http://www.w3.org/1999/xhtml">
          <head>
            <link id="document-encoding" rel="stylesheet" href="/same.css"/>
            <link id="link-encoding" rel="stylesheet" href="/same.css" charset="windows-1250"/>
          </head>
          <body><p id="И">Cyrillic</p><p id="Č">Latin</p></body>
        </html>
    "#).unwrap();
    doc.set_url(Some("https://example.test/page".into()));
    doc.character_encoding = "windows-1251";
    let mut engine = JsEngine::new(doc).unwrap();
    let requests = Rc::new(std::cell::Cell::new(0));
    let request_count = requests.clone();
    engine.set_stylesheet_resource_loader(Rc::new(move |url| {
        assert_eq!(url, "https://example.test/same.css");
        request_count.set(request_count.get() + 1);
        Some(StylesheetResource::from_bytes(b"#\xc8 { color: red }".to_vec(), true))
    }));
    engine.pump_stylesheet_tasks().unwrap();
    engine.eval(r#"
        for (const [owner, id] of [['document-encoding', 'И'], ['link-encoding', 'Č']]) {
            const rule = document.getElementById(owner).sheet.cssRules[0];
            if (rule.selectorText !== '#' + id ||
                getComputedStyle(document.getElementById(id)).color !== 'rgb(255, 0, 0)')
                throw Error('stylesheet was decoded with the wrong encoding for ' + owner);
        }
    "#).unwrap();
    assert_eq!(requests.get(), 1);
}

#[test]
fn linked_stylesheet_rules_require_verified_origin() {
    let mut doc = donnatella_html::parse(
        "<link id=local rel=stylesheet href=/local.css>
         <link id=remote rel=stylesheet href=https://other.test/remote.css>
         <link id=missing rel=stylesheet href=/missing.css>
         <script>window.beforeLoadEvents = document.getElementById('local').sheet;</script>",
    );
    doc.set_url(Some("https://example.test/document".into()));
    let mut engine = JsEngine::new(doc).unwrap();
    engine.set_stylesheet_resource_loader(Rc::new(|url| {
        let (origin_clean, text) = match url {
            "https://example.test/local.css" => (true, "p { color: blue; }"),
            "https://other.test/remote.css" => (false, "p { color: green; }"),
            _ => return None,
        };
        Some(StylesheetResource::from_bytes(text.as_bytes().to_vec(), origin_clean))
    }));
    engine.run_document_scripts().unwrap();
    engine
        .eval(
            r#"
        const local = document.getElementById('local');
        const remote = document.getElementById('remote');
        const missing = document.getElementById('missing');
        if (local.sheet !== window.beforeLoadEvents || !local.sheet ||
            local.sheet.href !== 'https://example.test/local.css' ||
            local.sheet.cssRules.item(0).cssText !== 'p { color: blue; }' ||
            local.sheet.ownerNode !== local || document.styleSheets.length !== 2 ||
            document.styleSheets.item(1) !== remote.sheet || missing.sheet !== null)
            throw Error('loaded stylesheet association');
        for (const property of ['cssRules', 'rules']) {
            try { remote.sheet[property]; throw Error('remote rules exposed'); }
            catch (error) { if (error.name !== 'SecurityError') throw error; }
        }
        for (const action of [() => remote.sheet.insertRule('p {}'),
                              () => remote.sheet.deleteRule(0),
                              () => remote.sheet.addRule('p', 'color:red'),
                              () => remote.sheet.removeRule(0)]) {
            try { action(); throw Error('remote mutation allowed'); }
            catch (error) { if (error.name !== 'SecurityError') throw error; }
        }
        const sheet = local.sheet;
        local.disabled = true;
        if (local.sheet !== sheet || !sheet.disabled || document.styleSheets.item(0) !== sheet)
            throw Error('disabled linked sheet disappeared');
        local.href = '/missing.css';
        if (sheet.ownerNode !== null || local.sheet !== null || document.styleSheets.length !== 1)
            throw Error('linked source changed');
    "#,
        )
        .unwrap();
}

#[test]
fn cssom_rule_edits_preserve_identity_and_change_rendering() {
    let doc = donnatella_html::parse(
        "<style id=s>p { color: red; } div { color: blue; }</style><p id=p>text</p>",
    );
    let mut engine = JsEngine::new(doc).unwrap();
    engine.eval(r#"
        const owner = document.getElementById('s'), sheet = owner.sheet, list = sheet.cssRules;
        const first = list[0], second = list[1], original = owner.textContent;
        if (sheet.insertRule('p { color: green; }', 1) !== 1 || list !== sheet.cssRules ||
            list.length !== 3 || list[0] !== first || list[2] !== second ||
            owner.textContent !== original || getComputedStyle(document.getElementById('p')).color !== 'rgb(0, 128, 0)')
            throw Error('insert must preserve identity and update cascade');
        const removed = list[1];
        sheet.deleteRule(1);
        if (removed.parentStyleSheet !== null || list[0] !== first || list[1] !== second ||
            getComputedStyle(document.getElementById('p')).color !== 'rgb(255, 0, 0)')
            throw Error('delete must update cascade and detach rule');
        for (const fn of [() => sheet.insertRule('x {}', 5), () => sheet.deleteRule(5)]) {
            try { fn(); throw Error('missing index error'); } catch (e) { if (e.name !== 'IndexSizeError') throw e; }
        }
        try { sheet.insertRule('not a rule'); throw Error('missing syntax error'); }
        catch(e) { if (e.name !== 'SyntaxError') throw e; }
        for (const css of ['p {} q {}', 'p {} trailing']) {
            try { sheet.insertRule(css); throw Error('invalid rule accepted'); }
            catch (e) { if (e.name !== 'SyntaxError') throw e; }
        }
        try { sheet.insertRule('@import url(x);', 1); throw Error('invalid import order'); }
        catch (e) { if (e.name !== 'HierarchyRequestError') throw e; }
        owner.textContent = 'p { color: blue; }';
        if (getComputedStyle(document.getElementById('p')).color !== 'rgb(0, 0, 255)')
            throw Error('owner replacement must clear CSSOM override');
    "#).unwrap();
}

#[test]
fn associated_media_list_updates_cascade_and_follows_attribute_changes() {
    let mut engine = JsEngine::new(donnatella_html::parse(
        "<style>p { color: blue; }</style><style id=owner media='print'>p { color: red; }</style>
         <p id=text>content</p>",
    ))
    .unwrap();
    engine.eval(r#"
        const owner = document.getElementById('owner');
        const sheet = owner.sheet;
        const media = sheet.media;
        const color = () => getComputedStyle(document.getElementById('text')).color;
        if (!(media instanceof MediaList) || media !== sheet.media ||
            media.mediaText !== 'print' || media.length !== 1 || media[0] !== 'print' ||
            media.item(1) !== null || color() !== 'rgb(0, 0, 255)')
            throw Error('initial media and cascade');

        media.appendMedium(' SCREEN and (min-WIDTH:5px) ');
        media.appendMedium('print');
        if (media.toString() !== 'print, screen and (min-width: 5px)' ||
            media.item(1) !== 'screen and (min-width: 5px)' || !(1 in media) ||
            Reflect.ownKeys(media).join(',') !== '0,1' ||
            owner.media !== 'print' || color() !== 'rgb(255, 0, 0)')
            throw Error('append normalized media and update cascade');

        media.deleteMedium('PRINT');
        media.appendMedium('invalid$');
        media.appendMedium('screen, print');
        if (media.mediaText !== 'screen and (min-width: 5px), not all')
            throw Error('delete, invalid query or list argument');
        try { media.deleteMedium('print'); throw Error('missing NotFoundError'); }
        catch (error) { if (error.name !== 'NotFoundError') throw error; }

        owner.setAttribute('media', ' PRINT ');
        if (sheet.media !== media || media[0] !== 'print' || media[1] !== undefined ||
            color() !== 'rgb(0, 0, 255)')
            throw Error('owner media replaces CSSOM queries');
        owner.removeAttribute('media');
        if (media.length !== 0 || color() !== 'rgb(255, 0, 0)')
            throw Error('removed owner media');

        sheet.media = 'print';
        if (media.mediaText !== 'print' || owner.hasAttribute('media') || color() !== 'rgb(0, 0, 255)')
            throw Error('forwarded StyleSheet.media assignment');
        media.mediaText = null;
        if (media.toString() !== '' || color() !== 'rgb(255, 0, 0)')
            throw Error('null string value');
        media.mediaText = 'print';
        owner.remove();
        document.head.appendChild(owner);
        if (owner.sheet === sheet || owner.sheet.media.mediaText !== '' || media.mediaText !== 'print')
            throw Error('sheet media override survived reassociation');
    "#).unwrap();
}

#[test]
fn media_rule_queries_update_paint_without_replacing_rules() {
    let doc = donnatella_html::parse(
        "<style id=owner>p { color: blue; } @media print { p { color: red; } }</style>
         <p id=sample>sample</p>",
    );
    let mut engine = JsEngine::new(doc).unwrap();
    engine.eval(r#"
        const owner = document.getElementById('owner'), sheet = owner.sheet, original = owner.textContent;
        const rules = sheet.cssRules, rule = rules[1], media = rule.media;
        const color = () => getComputedStyle(document.getElementById('sample')).color;
        if (!(rule instanceof CSSMediaRule) || !(media instanceof MediaList) ||
            media.mediaText !== 'print' || rule.conditionText !== 'print' || color() !== 'rgb(0, 0, 255)')
            throw Error('initial media rule');
        rule.media = 'screen';
        if (rules[1] !== rule || rule.media !== media || media[0] !== 'screen' ||
            rule.conditionText !== 'screen' || !rule.cssText.startsWith('@media screen {') ||
            owner.textContent !== original || color() !== 'rgb(255, 0, 0)')
            throw Error('media update or paint');
        rule.media.appendMedium('invalid$');
        if (media.mediaText !== 'screen, not all' || media.length !== 2)
            throw Error('media invalid query recovery');
        sheet.deleteRule(1);
        media.mediaText = 'all';
        if (rule.parentStyleSheet !== null || rule.media[0] !== 'all' || color() !== 'rgb(0, 0, 255)')
            throw Error('edits to an orphaned media rule');
    "#).unwrap();
}

#[test]
fn user_stylesheet_selection_updates_live_cssom_and_geometry() {
    let mut doc = donnatella_html::parse(
        "<style id=preferred title=Preferred>p { color: red }</style>
         <link id=alternate rel='alternate stylesheet' title=Alternate href=/alternate.css>
         <style id=inline title=Alternate>p { color: blue }</style>
         <link rel='alternate stylesheet' title=Missing href=/missing.css>
         <p id=text>text</p>",
    );
    doc.set_url(Some("https://example.test/document".into()));
    let mut engine = JsEngine::new(doc).unwrap();
    engine.set_stylesheet_resource_loader(Rc::new(|url| {
        (url == "https://example.test/alternate.css").then(|| {
            StylesheetResource::from_bytes(b"p { color: green }".to_vec(), true)
        })
    }));
    engine.pump_stylesheet_tasks().unwrap();
    assert_eq!(engine.stylesheet_set_titles(), ["Preferred", "Alternate"]);
    assert!(!engine.select_stylesheet_set(Some("Missing".into())));
    engine.eval(r#"
        const preferred = document.getElementById('preferred');
        const alternate = document.getElementById('alternate');
        const inline = document.getElementById('inline');
        const sheet = alternate.sheet;
        const text = document.getElementById('text');
        if (preferred.disabled || !alternate.sheet.disabled || !inline.disabled ||
            getComputedStyle(text).color !== 'rgb(255, 0, 0)')
            throw Error('preferred set');
    "#).unwrap();
    assert!(engine.select_stylesheet_set(Some("Alternate".into())));
    engine.eval(r#"
        if (!preferred.disabled || alternate.disabled || sheet.disabled || inline.disabled ||
            alternate.sheet !== sheet || getComputedStyle(text).color !== 'rgb(0, 0, 255)')
            throw Error('alternate set');
        inline.disabled = true;
        if (getComputedStyle(text).color !== 'rgb(0, 128, 0)')
            throw Error('author-disabled sheet still applies');
    "#).unwrap();
    assert!(engine.select_stylesheet_set(None));
    engine.eval(r#"
        if (preferred.disabled || !sheet.disabled || !inline.disabled ||
            getComputedStyle(text).color !== 'rgb(255, 0, 0)')
            throw Error('restored preferred set');
    "#).unwrap();
}

#[test]
fn xml_stylesheet_instructions_use_prolog_order_and_follow_mutations() {
    let mut doc = donnatella_xml::parse(r#"
        <?xml-stylesheet href="a.css?key=1&amp;mode=2" media="screen" title="Default"?>
        <?xml-stylesheet href="b.css" title="Other" alternate="yes"?>
        <html xmlns="http://www.w3.org/1999/xhtml">
          <head><style>p { font-weight: bold }</style></head>
          <body><p id="text">Text</p><?xml-stylesheet href="ignored.css"?></body>
        </html>
        <?xml-stylesheet href="also-ignored.css"?>
    "#).unwrap();
    doc.set_url(Some("https://example.test/document".into()));
    let mut engine = JsEngine::new(doc).unwrap();
    engine.set_stylesheet_resource_loader(Rc::new(|url| {
        let css = match url {
            "https://example.test/a.css?key=1&mode=2" => b"p { color: red }".as_slice(),
            "https://example.test/b.css" => b"p { color: green }",
            "https://example.test/c.css" => b"p { color: blue }",
            _ => panic!("unexpected stylesheet URL: {url}"),
        };
        Some(StylesheetResource::from_bytes(css.to_vec(), true))
    }));
    engine.pump_stylesheet_tasks().unwrap();
    engine.eval(r#"
        const source = document.firstChild;
        const alternate = source.nextSibling;
        const text = document.getElementById('text');
        const tail = document.lastChild;
        const nested = document.body.lastChild;
        const color = () => getComputedStyle(text).color;
        if (source.getAttribute('href') !== 'a.css?key=1&mode=2' ||
            !source.sheet || source.sheet !== document.styleSheets[0] ||
            source.sheet.ownerNode !== source || source.sheet.title !== 'Default' ||
            source.sheet.media.mediaText !== 'screen' ||
            document.styleSheets.length !== 3 || alternate.sheet.disabled !== true ||
            tail.sheet !== null || nested.sheet !== null || color() !== 'rgb(255, 0, 0)')
            throw Error('prolog order and initial metadata');
        const original = source.sheet;
        original.disabled = true;
        if (!original.disabled || color() === 'rgb(255, 0, 0)')
            throw Error('disable processing instruction sheet');
        original.disabled = false;
        original.media.mediaText = 'print';
        if (color() === 'rgb(255, 0, 0)' || source.getAttribute('media') !== 'screen')
            throw Error('CSSOM media override');
        source.data = 'href="c.css" href="ignored.css"';
        if (source.sheet !== null || original.ownerNode !== null)
            throw Error('malformed replacement should disassociate old sheet');
        source.setAttribute('href', 'c.css');
    "#).unwrap();
    engine.pump_stylesheet_tasks().unwrap();
    engine.eval(r#"
        const replacement = source.sheet;
        if (!replacement || replacement === original || replacement.ownerNode !== source ||
            color() !== 'rgb(0, 0, 255)')
            throw Error('attribute mutation did not associate replacement');
        document.appendChild(source);
        if (source.sheet !== null || replacement.ownerNode !== null)
            throw Error('moving past the root must disassociate the stylesheet');
        document.insertBefore(source, document.documentElement);
    "#).unwrap();
    engine.pump_stylesheet_tasks().unwrap();
    engine.eval(r#"
        if (source.sheet === replacement || source.sheet !== document.styleSheets[1] ||
            color() !== 'rgb(0, 0, 255)')
            throw Error('returning to the prolog must create a new stylesheet');
    "#).unwrap();
}

#[test]
fn table_property_cssom_preserves_valid_important_declarations() {
    let document = donnatella_html::parse(
        "<table id=example style='table-layout:auto !important; table-layout:fixed;
                                 border-spacing:3px; border-spacing:10%'></table>",
    );
    let mut engine = JsEngine::new(document).unwrap();
    engine.eval(r#"
        const table = document.getElementById('example');
        const style = table.style;
        if (style.tableLayout !== 'auto' || style.getPropertyPriority('table-layout') !== 'important')
            throw Error('important table layout lost to a later declaration');
        if (style.borderSpacing !== '3px' || getComputedStyle(table).borderSpacing !== '3px')
            throw Error('invalid spacing replaced the prior declaration');
        style.setProperty('table-layout', 'fixed', 'important');
        style.setProperty('table-layout', 'none', 'important');
        if (getComputedStyle(table).tableLayout !== 'fixed' ||
            style.getPropertyPriority('table-layout') !== 'important')
            throw Error('invalid write changed the fixed layout declaration');
    "#).unwrap();
}
